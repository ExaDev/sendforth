//! Writes Java, one class to a file.

use super::{Class, Expression, Function, Page, Statement, Type, joined, quoted};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// The file that holds `class` in `package`.
pub fn print(package: &str, class: &Class) -> String {
    let printer = Printer::default();
    let mut body = Page::new("    ");
    printer.class(&mut body, class);
    let mut page = Page::new("    ");
    page.line(format!("package {package};"));
    page.line("");
    let imports = printer.imports.into_inner();
    imports.iter().for_each(|name| page.line(format!("import {name};")));
    if !imports.is_empty() {
        page.line("");
    }
    page.text + &body.text
}

#[derive(Default)]
struct Printer {
    imports: RefCell<BTreeSet<String>>,
}

/// The name of the kind that a type parameter needs, since Java's own numbers and flags are not objects.
fn boxed(kind: &str) -> &str {
    match kind {
        "long" => "Long",
        "boolean" => "Boolean",
        kind => kind,
    }
}

/// Writes documentation.
fn document(page: &mut Page, about: &str) {
    if !about.is_empty() {
        page.line("/**");
        page.prose(" *", about);
        page.line(" */");
    }
}

impl Printer {
    fn from(&self, package: &str, name: &str) -> String {
        if package != "java.lang" {
            self.imports.borrow_mut().insert(format!("{package}.{name}"));
        }
        name.to_owned()
    }

    fn kind(&self, kind: &Type) -> String {
        match kind {
            Type::Text => "String".to_owned(),
            Type::Number => "long".to_owned(),
            Type::Flag => "boolean".to_owned(),
            Type::Any | Type::Function(..) => "Object".to_owned(),
            Type::Own(name) => name.clone(),
            Type::From(package, name) => self.from(package, name),
            Type::List(kind) => format!("{}<{}>", self.from("java.util", "List"), boxed(&self.kind(kind))),
            Type::Map(kind) => format!("{}<String, {}>", self.from("java.util", "Map"), boxed(&self.kind(kind))),
            Type::Maybe(kind) => boxed(&self.kind(kind)).to_owned(),
            Type::Of(kind, parameter) => format!("{}<{}>", self.kind(kind), boxed(&self.kind(parameter))),
        }
    }

    fn class(&self, page: &mut Page, class: &Class) {
        document(page, &class.about);
        let base = class.base.as_ref().map(|base| format!(" extends {}", self.value(page, base))).unwrap_or_default();
        let interfaces = joined(&class.interfaces, ", ", |kind| self.kind(kind));
        let interfaces = if interfaces.is_empty() { interfaces } else { format!(" implements {interfaces}") };
        let partial = if class.partial { "abstract " } else { "" };
        page.line(format!("public {partial}class {}{base}{interfaces} {{", class.name));
        page.within(|page| {
            for field in &class.fields {
                document(page, &field.about);
                page.line(format!("private {} {};", self.kind(&field.kind), field.name));
                page.line("");
            }
            for (index, method) in class.methods.iter().enumerate() {
                if index > 0 {
                    page.line("");
                }
                self.function(page, method);
            }
        });
        page.line("}");
    }

    fn function(&self, page: &mut Page, function: &Function) {
        document(page, &function.about);
        for annotation in &function.annotations {
            page.line(format!("@{}", self.value(page, annotation)));
        }
        let access = if function.private { "private" } else { "public" };
        let owner = if function.shared { " static" } else { "" };
        let result = function.result.as_ref().map_or_else(|| "void".to_owned(), |kind| self.kind(kind));
        let parameters = joined(&function.parameters, ", ", |parameter| format!("{} {}", self.kind(&parameter.kind), parameter.name));
        let fails = if function.fails {
            format!(" throws {}", function.failure.as_ref().map_or_else(|| "Exception".to_owned(), |kind| self.kind(kind)))
        } else {
            String::new()
        };
        match &function.body {
            None => page.line(format!("{access} abstract {result} {}({parameters}){fails};", function.name)),
            Some(steps) => {
                page.line(format!("{access}{owner} {result} {}({parameters}){fails} {{", function.name));
                page.within(|page| self.steps(page, steps));
                page.line("}");
            }
        }
    }

    fn steps(&self, page: &mut Page, steps: &[Statement]) {
        for step in steps {
            match step {
                Statement::Let(names, value) => page.line(format!("var {} = {};", names.join(", "), self.value(page, value))),
                // An exception goes to the caller by itself, and a call returns one value.
                Statement::Try(names, value) => {
                    let place = names.first().map(|name| format!("var {name} = ")).unwrap_or_default();
                    page.line(format!("{place}{};", self.value(page, value)));
                }
                Statement::Set(place, value) => page.line(format!("{} = {};", self.value(page, place), self.value(page, value))),
                Statement::Do(value) => page.line(format!("{};", self.value(page, value))),
                Statement::If(condition, steps) => {
                    page.line(format!("if ({}) {{", self.value(page, condition)));
                    page.within(|page| self.steps(page, steps));
                    page.line("}");
                }
                Statement::Each(names, values, steps) => {
                    page.line(format!("for (var {} : {}) {{", names.join(", "), self.value(page, values)));
                    page.within(|page| self.steps(page, steps));
                    page.line("}");
                }
                Statement::Rescue(steps, kind, name, others) => {
                    page.line("try {");
                    page.within(|page| self.steps(page, steps));
                    page.line(format!("}} catch ({} {name}) {{", self.kind(kind)));
                    page.within(|page| self.steps(page, others));
                    page.line("}");
                }
                Statement::Return(None) => page.line("return;"),
                Statement::Return(Some(value)) => page.line(format!("return {};", self.value(page, value))),
                Statement::Fail(value) => page.line(format!("throw {};", self.value(page, value))),
            }
        }
    }

    fn value(&self, page: &Page, value: &Expression) -> String {
        let write = |value: &Expression| self.value(page, value);
        match value {
            Expression::Text(value) | Expression::Symbol(value) => quoted(value),
            Expression::Number(value) => value.to_string(),
            Expression::Flag(value) => value.to_string(),
            Expression::Nothing => "null".to_owned(),
            Expression::Name(name) => name.clone(),
            Expression::From(package, name) => self.from(package, name),
            Expression::Type(kind) => format!("{}.class", self.kind(kind)),
            Expression::Member(value, member) => format!("{}.{member}", write(value)),
            Expression::Maybe(value, member) => {
                let value = write(value);
                format!("({value} == null ? null : {value}.{member})")
            }
            Expression::Entry(value, key) => format!("{}.get({})", write(value), write(key)),
            Expression::Call(function, arguments) => format!("{}({})", write(function), joined(arguments, ", ", write)),
            Expression::Named(name, value) => format!("{name} = {}", write(value)),
            Expression::List(_, values) => format!("{}.of({})", self.from("java.util", "List"), joined(values, ", ", write)),
            Expression::Map(_, entries) => {
                let map = self.from("java.util", "Map");
                format!(
                    "{map}.ofEntries({})",
                    joined(entries, ", ", |(key, value)| format!("{map}.entry({}, {})", quoted(key), write(value)))
                )
            }
            Expression::New(kind, fields) => format!("new {}({})", self.kind(kind), joined(fields, ", ", |(_, value)| write(value))),
            Expression::Address(value) => write(value),
            Expression::Same(one, other) => format!("{}.equals({}, {})", self.from("java.util", "Objects"), write(one), write(other)),
            Expression::Differ(one, other) => format!("!{}.equals({}, {})", self.from("java.util", "Objects"), write(one), write(other)),
            Expression::Both(one, other) => format!("{} && {}", write(one), write(other)),
            Expression::Joined(values) => joined(values, " + ", write),
            Expression::Function(parameters, steps) => page.aside(|page| {
                page.line(format!("({}) -> {{", parameters.join(", ")));
                page.within(|page| self.steps(page, steps));
                page.line("}");
            }),
        }
    }
}
