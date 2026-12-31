//! The npm package, which holds the library of every platform and calls it in a worker thread.
//!
//! BoltFFI makes the module that loads the library. It blocks its thread while an operation runs, so the package's own entry point leaves that to `worker.js` and gives promises.

use crate::DESCRIPTION;
use crate::code::typescript::{Declaration, Property, Shape};
use crate::code::{
    Class, Expression, Field, File, Function, Item, Parameter, Statement, Type, bind, javascript, name, pascal, text, typescript,
};
use crate::model::{self, Model};
use crate::release::Release;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth::operation::ALL;
use sendforth_core::target::{Arch, Os, Target};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What the package's page on npm says.
const PAGE: &str = include_str!("node.md");

/// The module that BoltFFI makes.
const BINDINGS: &str = "./sendforth.js";

/// The oldest version of Node.js that is maintained.
const NODE_VERSION: &str = ">=22";

/// The name of the schema of a configuration, which people's files refer to.
const SCHEMA: &str = "sendforth.schema.json";

/// Where the package has the library for a target. BoltFFI's loader looks there.
#[must_use]
pub fn library(target: &Target) -> String {
    let system = match target.os {
        Os::Macos => "darwin",
        Os::Linux => "linux",
        Os::Windows => "win32",
    };
    format!("native/{system}-{}/sendforth.node", if target.arch == Arch::Arm64 { "arm64" } else { "x64" })
}

/// The last part of a reference, which is the type's name.
fn referred(schema: &Value) -> Option<&str> {
    schema.get("$ref")?.as_str()?.rsplit('/').next()
}

fn about(schema: &Value) -> String {
    schema.get("description").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The type that a schema describes.
fn shape(schema: &Value) -> Result<Shape> {
    let list = |key: &str| schema.get(key).and_then(Value::as_array);
    if let Some(name) = referred(schema) {
        return Ok(Shape::Named(name.to_owned()));
    }
    if let Some([only]) = list("allOf").map(Vec::as_slice) {
        return shape(only);
    }
    if let Some(value) = schema.get("const") {
        return Ok(Shape::Exactly(value.as_str().with_context(|| format!("not text: {value}"))?.to_owned()));
    }
    if let Some(values) = list("enum") {
        let exactly = |value: &Value| Some((String::new(), Shape::Exactly(value.as_str()?.to_owned())));
        return Ok(Shape::Either(values.iter().map(exactly).collect::<Option<_>>().with_context(|| format!("not text: {schema}"))?));
    }
    if let Some(options) = list("oneOf").or_else(|| list("anyOf")) {
        ensure!(schema.get("properties").is_none(), "an object has fields besides those of its variants: {schema}");
        return Ok(Shape::Either(options.iter().map(|option| Ok((about(option), shape(option)?))).collect::<Result<_>>()?));
    }
    let single = |name: &str| -> Result<Shape> {
        Ok(match name {
            "string" => Shape::Plain("string"),
            "integer" | "number" => Shape::Plain("number"),
            "boolean" => Shape::Plain("boolean"),
            "null" => Shape::Plain("null"),
            "array" => Shape::List(Box::new(shape(schema.get("items").context("a list says nothing of its entries")?)?)),
            "object" => object(schema)?,
            other => bail!("the package has no type for `{other}`"),
        })
    };
    match schema.get("type") {
        Some(Value::String(name)) => single(name),
        Some(Value::Array(names)) => {
            let names = names.iter().filter_map(Value::as_str);
            Ok(Shape::Either(names.map(|name| Ok((String::new(), single(name)?))).collect::<Result<_>>()?))
        }
        _ => bail!("a value has no type: {schema}"),
    }
}

fn object(schema: &Value) -> Result<Shape> {
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    match (schema.get("properties").and_then(Value::as_object), schema.get("additionalProperties")) {
        (Some(properties), Some(Value::Bool(false)) | None) => {
            let property = |(name, value): (&String, &Value)| {
                let shape = shape(value).with_context(|| format!("the field `{name}`"))?;
                Ok(Property { about: about(value), name: name.clone(), shape, optional: !required.contains(&name.as_str()) })
            };
            Ok(Shape::Object(properties.iter().map(property).collect::<Result<_>>()?))
        }
        (Some(_), Some(_)) => bail!("an object has fields with names and any others besides: {schema}"),
        (None, Some(values @ Value::Object(_))) => Ok(Shape::Map(Box::new(shape(values)?))),
        (None, Some(Value::Bool(false))) => Ok(Shape::Object(Vec::new())),
        (None, _) => Ok(Shape::Map(Box::new(Shape::Plain("unknown")))),
    }
}

/// Adds the types that a schema names, and the whole one as `name` unless it only refers to one of them.
fn declare(declared: &mut BTreeMap<String, Declaration>, schema: &Value, name: &str) -> Result<()> {
    let named = ["$defs", "definitions"].iter().filter_map(|key| schema.get(key)?.as_object()).flatten();
    let whole = referred(schema).is_none().then_some((name, schema));
    for (name, schema) in named.map(|(name, schema)| (name.as_str(), schema)).chain(whole) {
        let shape = shape(schema).with_context(|| format!("the type `{name}`"))?;
        let declaration = Declaration { about: about(schema), name: name.to_owned(), shape };
        if let Some(known) = declared.get(name) {
            ensure!(*known == declaration, "two operations give the name `{name}` to different types; rename one of the Rust types");
        }
        declared.insert(name.to_owned(), declaration);
    }
    Ok(())
}

/// The types of what the operations take and return.
fn types() -> Result<Vec<Declaration>> {
    let mut declared = BTreeMap::new();
    for operation in ALL {
        let (input, output) = ((operation.input_schema)().to_value(), (operation.output_schema)().to_value());
        // A method that takes nothing has no parameter.
        for schema in input.get("properties").is_some().then_some(input).into_iter().chain([output]) {
            let title = schema.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
            declare(&mut declared, &schema, &title).with_context(|| format!("the operation `{}`", operation.name))?;
        }
    }
    let option = |field: model::Field| Property {
        about: field.about,
        name: field.key,
        shape: Shape::Plain(if field.kind == Type::Flag { "boolean" } else { "string" }),
        optional: true,
    };
    let options = Declaration {
        about: "Where a repository is, and what holds for every operation on it.".to_owned(),
        name: "RepositoryOptions".to_owned(),
        shape: Shape::Object(model::common().map(option).collect()),
    };
    ensure!(declared.insert(options.name.clone(), options).is_none(), "an operation has a type with the name `RepositoryOptions`");
    Ok(declared.into_values().collect())
}

/// The name of an operation's method.
fn camel(value: &str) -> String {
    let name = pascal(value);
    let mut characters = name.chars();
    characters.next().map(|first| first.to_ascii_lowercase()).into_iter().chain(characters).collect()
}

/// What runs an operation in a thread of its own, so that several can run at once and none blocks the event loop.
fn call() -> Function {
    let on = |event: &str, action: Expression| Statement::Do(name("worker").send("once", [text(event), action]));
    let given = Expression::Map(
        Type::Any,
        vec![("operation".to_owned(), name("operation")), ("input".to_owned(), name("JSON").send("stringify", [name("input")]))],
    );
    let module = Expression::Type(Type::Own("URL".to_owned())).call([text("./worker.js"), name("import.meta.url")]);
    // A worker takes over the flags of its process, and Node.js refuses `--input-type` for a file. So the worker starts from text that imports the file. A list of flags of its own would lose `--permission` and `--no-experimental-ffi`.
    let program = Expression::Joined(vec![text("import("), name("JSON").send("stringify", [module]), text(")")]);
    let answered = Expression::Function(
        vec!["answer".to_owned()],
        vec![Statement::Do(name("resolve").call([name("JSON").send("parse", [name("answer").member("output")])]))],
    );
    let steps = vec![
        bind(
            &["worker"],
            Expression::Type(Type::From("node:worker_threads", "Worker")).call([
                program,
                Expression::Map(Type::Any, vec![("eval".to_owned(), Expression::Flag(true)), ("workerData".to_owned(), given)]),
            ]),
        ),
        on("message", answered),
        on("error", name("reject")),
    ];
    let promise = Expression::Type(Type::Own("Promise".to_owned()))
        .call([Expression::Function(vec!["resolve".to_owned(), "reject".to_owned()], steps)]);
    Function {
        name: "call".to_owned(),
        parameters: vec![Parameter::new("operation", Type::Text), Parameter::new("input", Type::Any)],
        private: true,
        body: Some(vec![Statement::Return(Some(promise))]),
        ..Function::default()
    }
}

/// The package's entry point. It loads no library, so a configuration file can use it on any platform.
fn entry(model: &Model) -> File {
    let optional = |name: &str, kind: Type| Parameter { optional: true, ..Parameter::new(name, kind) };
    let options = name("this").member("#options");
    let constructor = Function {
        about: "Takes the repository that holds the current directory unless `options` names another.".to_owned(),
        name: "constructor".to_owned(),
        parameters: vec![optional("options", Type::Own("RepositoryOptions".to_owned()))],
        body: Some(vec![Statement::Set(options.clone(), name("options"))]),
        ..Function::default()
    };
    let methods = model.operations.iter().map(|operation| {
        let input = (!operation.input.is_empty()).then(|| Parameter {
            optional: operation.input.iter().all(|field| !field.required),
            ..Parameter::new("input", Type::Own(operation.input_name.clone()))
        });
        let parts = std::iter::once(Expression::Map(Type::Any, Vec::new())).chain(input.is_some().then(|| name("input")));
        let given = name("Object").send("assign", parts.chain([options.clone()]).collect::<Vec<_>>());
        Function {
            about: format!("{}.", operation.about),
            name: camel(operation.name),
            parameters: input.into_iter().collect(),
            result: Some(Type::Of(Box::new(Type::Own("Promise".to_owned())), Box::new(operation.output.clone()))),
            body: Some(vec![Statement::Return(Some(name("call").call([text(operation.name), given])))]),
            ..Function::default()
        }
    });
    let repository = Class {
        about: "A repository, and what sendforth can do with it. A promise that is rejected says why the operation failed.".to_owned(),
        name: "Repository".to_owned(),
        fields: vec![Field { about: String::new(), name: "#options".to_owned(), kind: Type::Any, key: None, optional: true }],
        methods: std::iter::once(constructor).chain(methods).collect(),
        ..Class::default()
    };
    let configuration = Type::Own("Configuration".to_owned());
    let settings = Item::Alias {
        about: "What a configuration file can hold.".to_owned(),
        name: "Configuration".to_owned(),
        kind: Type::From("./config.js", "Configuration"),
    };
    let define = Function {
        about: "Returns `configuration` as it is. In a configuration file it has an editor check and complete the settings.".to_owned(),
        name: "defineConfig".to_owned(),
        parameters: vec![Parameter::new("configuration", configuration.clone())],
        result: Some(configuration),
        body: Some(vec![Statement::Return(Some(name("configuration")))]),
        ..Function::default()
    };
    File {
        about: format!("{DESCRIPTION}.\n\nGenerated by sendforth's release."),
        items: vec![settings, Item::Function(define), Item::Class(repository), Item::Function(call())],
        ..File::default()
    }
}

/// The thread that runs one operation. It says how it loaded the library too, which decides what a failure in there can mean.
fn worker() -> File {
    let given = |part: &str| Expression::From("node:worker_threads", "workerData").member(part);
    let answer = Expression::Map(
        Type::Any,
        vec![
            ("loader".to_owned(), Expression::From(BINDINGS, "__boltffiLoader")),
            ("output".to_owned(), Expression::From(BINDINGS, "call").call([given("operation"), given("input")])),
        ],
    );
    File {
        about: "Runs one operation. Generated by sendforth's release.".to_owned(),
        items: vec![Item::Do(Expression::From("node:worker_threads", "parentPort").send("postMessage", [answer]))],
        ..File::default()
    }
}

/// The files that the package holds besides those that BoltFFI made, by path.
///
/// # Errors
///
/// Fails when a schema holds something that TypeScript declarations have no word for here.
pub fn files(release: &Release) -> Result<BTreeMap<&'static str, String>> {
    let entry = entry(&model::model()?);
    let schema = sendforth::configuration::schema();
    let mut settings = BTreeMap::new();
    declare(&mut settings, &schema, "Configuration")?;
    let settings: Vec<Declaration> = settings.into_values().collect();
    let about = File { about: "What a configuration file can hold. Generated by sendforth's release.".to_owned(), ..File::default() };
    let manifest = json!({
        "name": "sendforth",
        "version": release.version,
        "description": DESCRIPTION,
        "license": "MIT",
        "author": "ExaDev",
        "homepage": format!("{}#readme", release.url),
        "repository": { "type": "git", "url": format!("git+{}.git", release.url) },
        "type": "module",
        "exports": {
            ".": "./index.js",
            format!("./{SCHEMA}"): format!("./{SCHEMA}"),
            "./package.json": "./package.json",
        },
        "types": "./index.d.ts",
        "engines": { "node": NODE_VERSION },
    });
    Ok(BTreeMap::from([
        ("package.json", serde_json::to_string_pretty(&manifest)? + "\n"),
        ("README.md", PAGE.to_owned()),
        ("index.js", javascript::print(&entry)),
        ("index.d.ts", typescript::print(&entry, &types()?)),
        ("config.d.ts", typescript::print(&about, &settings)),
        ("worker.js", javascript::print(&worker())),
        (SCHEMA, serde_json::to_string_pretty(&schema)? + "\n"),
    ]))
}
