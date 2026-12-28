//! The Ruby gem, which holds the shared library of every platform and calls it through `fiddle`.

use crate::code::{Class, Expression, Field, File, Function, Item, Parameter, Statement, Type, bind, name, ruby, snake, text};
use crate::model::{self, Kind, Model, Operation};
use crate::release::{Release, extension};
use sendforth_core::target::{Arch, Os, Target};
use std::collections::BTreeMap;

/// The module that everything is in.
const MODULE: &str = "Sendforth";

/// The versions of Ruby that the gem runs on: those with `Data`.
const RUBY_VERSION: &str = ">= 3.2";

/// Turns `value`, which came from JSON, into what a type of the model stands for. Nothing when it is that already.
fn revived(model: &Model, kind: &Type, value: &Expression) -> Option<Expression> {
    let each = |method: &str, entry: &Type| {
        let revived = revived(model, entry, &name("entry"))?;
        let block = Expression::Function(vec!["entry".to_owned()], vec![Statement::Return(Some(revived))]);
        Some(value.clone().send(method, [block]))
    };
    match kind {
        Type::Own(kind) => match &model.shapes.get(kind)?.kind {
            Kind::Record(_) => Some(name(kind).send("from", [value.clone()])),
            Kind::Alias(kind) => revived(model, kind, value),
            Kind::Choices(_) => None,
        },
        Type::List(entry) => each("map", entry),
        Type::Map(entry) => each("transform_values", entry),
        Type::Maybe(kind) => {
            let present = revived(model, kind, &name("present"))?;
            let block = Expression::Function(vec!["present".to_owned()], vec![Statement::Return(Some(present))]);
            Some(Expression::Maybe(Box::new(value.clone()), "then".to_owned()).call([block]))
        }
        _ => None,
    }
}

/// The value that JSON leaves out when a field has it. For a record whose fields can all be left out, that is one without any.
fn absent(model: &Model, kind: &Type) -> Expression {
    match kind {
        Type::List(_) => Expression::List(Type::Any, Vec::new()),
        Type::Map(_) => Expression::Map(Type::Any, Vec::new()),
        Type::Own(name) => match model.shapes.get(name).map(|shape| &shape.kind) {
            Some(Kind::Alias(kind)) => absent(model, kind),
            Some(Kind::Record(fields)) if fields.iter().all(|field| !field.required) => Expression::Map(Type::Any, Vec::new()),
            _ => Expression::Nothing,
        },
        _ => Expression::Nothing,
    }
}

fn record(model: &Model, type_name: &str, about: &str, fields: &[model::Field]) -> Class {
    let values = fields.iter().map(|field| {
        let key = text(field.key.clone());
        let missing = absent(model, &field.kind);
        // What can be nothing is read only when it is something.
        let kind = match &field.kind {
            Type::Own(_) if !field.required && matches!(missing, Expression::Nothing) => Type::Maybe(Box::new(field.kind.clone())),
            kind => kind.clone(),
        };
        let value = if field.required { name("value").send("fetch", [key]) } else { name("value").send("fetch", [key, missing]) };
        (snake(&field.key), revived(model, &kind, &value).unwrap_or(value))
    });
    let from = Function {
        about: "Reads one from parsed JSON.".to_owned(),
        name: "from".to_owned(),
        parameters: vec![Parameter::new("value", Type::Any)],
        shared: true,
        body: Some(vec![Statement::Return(Some(Expression::New(Type::Own("self".to_owned()), values.collect())))]),
        ..Function::default()
    };
    let names: Vec<Expression> = fields.iter().map(|field| Expression::Symbol(snake(&field.key))).collect();
    Class {
        about: about.to_owned(),
        name: type_name.to_owned(),
        base: Some(Expression::From("", "Data").send("define", names)),
        fields: fields
            .iter()
            .map(|field| Field {
                about: field.about.clone(),
                name: snake(&field.key),
                kind: field.kind.clone(),
                key: None,
                optional: false,
            })
            .collect(),
        methods: vec![from],
        ..Class::default()
    }
}

fn shapes<'a>(model: &'a Model, shapes: &'a BTreeMap<String, model::Shape>) -> impl Iterator<Item = Item> + 'a {
    shapes.iter().map(|(key, shape)| {
        let (about, name) = (shape.about.clone(), key.clone());
        match &shape.kind {
            Kind::Alias(kind) => Item::Alias { about, name, kind: kind.clone() },
            Kind::Choices(choices) => {
                let choices = choices.iter().map(|(value, about)| (snake(value).to_ascii_uppercase(), about.clone(), value.clone()));
                Item::Choices { about, name, choices: choices.collect() }
            }
            Kind::Record(fields) => Item::Class(record(model, key, &shape.about, fields)),
        }
    })
}

/// The method that runs an operation.
fn method(model: &Model, operation: &Operation) -> Function {
    let given = |field: &model::Field| (field.key.clone(), name(snake(&field.key)));
    let input = Expression::Map(Type::Any, operation.input.iter().map(given).collect());
    let answer = name("call").call([text(operation.name), input]);
    let mut about = format!("{}.", operation.about);
    for field in &operation.input {
        about.push_str(&format!("\n\n@param {} {}", snake(&field.key), field.about));
    }
    if let Type::Own(output) = &operation.output {
        about.push_str(&format!("\n\n@return [{output}]"));
    }
    Function {
        about,
        name: snake(operation.name),
        parameters: operation
            .input
            .iter()
            .map(|field| Parameter { name: snake(&field.key), kind: field.kind.clone(), named: true, optional: !field.required })
            .collect(),
        result: Some(operation.output.clone()),
        fails: true,
        body: Some(vec![Statement::Return(Some(revived(model, &operation.output, &answer).unwrap_or(answer)))]),
        ..Function::default()
    }
}

/// What a platform's name in Ruby holds: the system and the processor.
const fn platform(target: &Target) -> (&'static str, &'static str) {
    match (target.os, target.arch) {
        (Os::Macos, Arch::Arm64) => ("darwin", "arm64"),
        (Os::Macos, _) => ("darwin", "x86_64"),
        (Os::Linux, Arch::Arm64) => ("linux", "aarch64"),
        (Os::Linux, _) => ("linux", "x86_64"),
        (Os::Windows, Arch::Arm64) => ("mingw", "aarch64"),
        (Os::Windows, _) => ("mingw", "x64"),
    }
}

/// Where the gem has the library for a target, from its `lib`.
#[must_use]
pub fn library(target: &Target) -> String {
    let (system, processor) = platform(target);
    format!("sendforth/{processor}-{system}/libsendforth.{}", extension(target))
}

/// The class whose methods are the operations.
fn repository(model: &Model) -> Class {
    let common: Vec<model::Field> = model::common().collect();
    let mut about = "Works on the repository that holds a directory, the current one unless another is given.".to_owned();
    for field in &common {
        about.push_str(&format!("\n\n@param {} {}", snake(&field.key), field.about));
    }
    let values = common.iter().map(|field| (field.key.clone(), name(snake(&field.key)))).collect();
    let initialize = Function {
        about,
        name: "initialize".to_owned(),
        parameters: common
            .iter()
            .map(|field| Parameter { name: snake(&field.key), kind: field.kind.clone(), named: true, optional: true })
            .collect(),
        body: Some(vec![Statement::Set(name("@common"), Expression::Map(Type::Any, values))]),
        ..Function::default()
    };
    let call = Function {
        name: "call".to_owned(),
        parameters: vec![Parameter::new("operation", Type::Text), Parameter::new("input", Type::Any)],
        private: true,
        body: Some(vec![Statement::Return(Some(
            name(MODULE).send("call", [name("operation"), name("input").send("merge", [name("@common")]).send("compact", [])]),
        ))]),
        ..Function::default()
    };
    let methods = std::iter::once(initialize).chain(model.operations.iter().map(|operation| method(model, operation))).chain([call]);
    Class {
        about: "A repository, and what sendforth can do with it.".to_owned(),
        name: "Repository".to_owned(),
        methods: methods.collect(),
        ..Class::default()
    }
}

/// The module's own functions: they find the library and call it.
fn runtime(release: &Release) -> Vec<Item> {
    let constant =
        |about: &str, name: &str, value: Expression| Item::Constant { about: about.to_owned(), name: name.to_owned(), kind: None, value };
    let imported = |symbol: &str, takes: usize, returns: &'static str| {
        let takes = Expression::List(Type::Any, vec![Expression::From("fiddle", "Fiddle::TYPE_VOIDP"); takes]);
        let function = Expression::From("fiddle", "Fiddle::Function");
        function.send("new", [name("LIBRARY").entry(text(symbol)), takes, Expression::From("fiddle", returns)])
    };
    let error = |message: Expression| Statement::Fail(name("Error").send("new", [message]));
    let table = release.targets.iter().map(|target| {
        let (system, processor) = platform(target);
        Expression::List(Type::Text, vec![text(system), text(processor), text(library(target))])
    });
    let holds = |part: &str| name("platform").send("include?", [name(part)]);
    let find = Function {
        about: "The path of the library for this platform.".to_owned(),
        name: "path".to_owned(),
        shared: true,
        private: true,
        body: Some(vec![
            bind(&["platform"], Expression::From("rbconfig", "RbConfig::CONFIG").entry(text("arch"))),
            Statement::Each(
                ["system", "processor", "file"].map(str::to_owned).to_vec(),
                Expression::List(Type::Any, table.collect()),
                vec![Statement::If(
                    holds("system").and(holds("processor")),
                    vec![Statement::Return(Some(Expression::From("", "File").send("join", [name("__dir__"), name("file")])))],
                )],
            ),
            error(Expression::Joined(vec![text("sendforth has no library for "), name("platform")])),
        ]),
        ..Function::default()
    };
    let call = Function {
        about: "Runs an operation of the library with a hash as its input, and returns its output as parsed JSON.\n\n@api private"
            .to_owned(),
        name: "call".to_owned(),
        parameters: vec![Parameter::new("operation", Type::Text), Parameter::new("input", Type::Any)],
        shared: true,
        body: Some(vec![
            bind(
                &["result"],
                name("CALL").send("call", [name("operation"), Expression::From("json", "JSON").send("generate", [name("input")])]),
            ),
            // The copy is Ruby's, and the library gets its own back.
            bind(&["copied"], name("result").send("to_s", []).send("force_encoding", [text("UTF-8")])),
            Statement::Do(name("FREE").send("call", [name("result")])),
            bind(&["answer"], Expression::From("json", "JSON").send("parse", [name("copied")])),
            Statement::If(name("answer").send("key?", [text("error")]), vec![error(name("answer").entry(text("error")))]),
            Statement::Return(Some(name("answer").entry(text("value")))),
        ]),
        ..Function::default()
    };
    vec![
        constant("The version of sendforth that this gem holds.", "VERSION", text(release.version.to_string())),
        Item::Class(Class {
            about: "Why an operation failed.".to_owned(),
            name: "Error".to_owned(),
            base: Some(Expression::From("", "StandardError")),
            ..Class::default()
        }),
        Item::Function(find),
        constant("@api private", "LIBRARY", Expression::From("fiddle", "Fiddle").send("dlopen", [name("path")])),
        constant("@api private", "CALL", imported("sendforth_call", 2, "Fiddle::TYPE_VOIDP")),
        constant("@api private", "FREE", imported("sendforth_free", 1, "Fiddle::TYPE_VOID")),
        Item::Function(call),
    ]
}

/// The gem's code.
#[must_use]
pub fn code(release: &Release, model: &Model) -> String {
    let mut items = runtime(release);
    items.extend(shapes(model, &model.shapes));
    items.push(Item::Class(repository(model)));
    ruby::print(&File {
        about: "Releases a repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop.\n\nGenerated by sendforth's release.".to_owned(),
        package: MODULE.to_owned(),
        items,
        ..File::default()
    })
}

/// The description of the gem that holds these files.
#[must_use]
pub fn specification(release: &Release, files: Vec<String>) -> String {
    let set = |field: &str, value: Expression| Statement::Set(name("gem").member(field), value);
    let steps = vec![
        set("name", text("sendforth")),
        set("version", text(release.version.to_string())),
        set("summary", text(crate::DESCRIPTION)),
        set("authors", Expression::List(Type::Text, vec![text("ExaDev")])),
        set("license", text("MIT")),
        set("homepage", text(release.url.clone())),
        set("required_ruby_version", text(RUBY_VERSION)),
        set("files", Expression::List(Type::Text, files.into_iter().map(text).collect())),
        // Ruby itself brings it, in newer versions as a gem of its own.
        Statement::Do(name("gem").send("add_dependency", [text("fiddle"), text("~> 1.1")])),
    ];
    let value = Expression::From("", "Gem::Specification").send("new", [Expression::Function(vec!["gem".to_owned()], steps)]);
    ruby::print(&File { items: vec![Item::Do(value)], ..File::default() })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed step in a fixture is a failed test")]

    use super::*;

    #[test]
    fn a_field_that_json_leaves_out_is_never_read_from_nothing() {
        let release = Release {
            version: semver::Version::new(1, 2, 3),
            tag: "v1.2.3".to_owned(),
            url: "https://github.com/o/r".to_owned(),
            targets: vec![Target::parse("x86_64-unknown-linux-gnu").unwrap()],
        };
        let code = code(&release, &crate::model::model().unwrap());
        let reads: Vec<&str> = code.split(".from(value.fetch(").skip(1).filter_map(|rest| rest.split(')').next()).collect();
        assert!(!reads.is_empty());
        for read in reads {
            assert!(!read.ends_with(", nil"), "{read}");
        }
        assert!(code.contains("Templates.from(value.fetch(\"templates\", {}))"));
    }
}
