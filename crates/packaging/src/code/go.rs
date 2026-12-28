//! Writes Go.

use super::{Class, Expression, File, Function, Item, Page, Statement, Type, joined, quoted};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// The file as Go source, laid out as `gofmt` does.
pub fn print(file: &File) -> String {
    let printer = Printer::default();
    let mut body = Page::new("\t");
    for item in &file.items {
        body.line("");
        printer.item(&mut body, item);
    }
    let mut page = Page::new("\t");
    for line in &file.header {
        page.line(line);
        page.line("");
    }
    page.prose("//", &file.about);
    page.line(format!("package {}", file.package));
    let imports = printer.imports.into_inner();
    if !imports.is_empty() {
        page.line("");
        page.line("import (");
        page.within(|page| {
            // The standard library's paths have no dot.
            let (standard, others): (Vec<&str>, Vec<&str>) = imports.into_iter().partition(|path| !path.contains('.'));
            standard.iter().for_each(|path| page.line(quoted(path)));
            if !standard.is_empty() && !others.is_empty() {
                page.line("");
            }
            others.iter().for_each(|path| page.line(quoted(path)));
        });
        page.line(")");
    }
    page.text + &body.text
}

/// What a function returns when it fails.
#[derive(Clone, Copy)]
struct Ending {
    fails: bool,
    result: bool,
}

#[derive(Default)]
struct Printer {
    imports: RefCell<BTreeSet<&'static str>>,
}

impl Printer {
    fn from(&self, package: &'static str, name: &str) -> String {
        self.imports.borrow_mut().insert(package);
        format!("{}.{name}", package.rsplit('/').next().unwrap_or(package))
    }

    fn kind(&self, kind: &Type) -> String {
        match kind {
            Type::Text => "string".to_owned(),
            Type::Number => "int64".to_owned(),
            Type::Flag => "bool".to_owned(),
            Type::Any => "any".to_owned(),
            Type::Own(name) => name.clone(),
            Type::From(package, name) => self.from(package, name),
            Type::List(kind) => format!("[]{}", self.kind(kind)),
            Type::Map(kind) => format!("map[string]{}", self.kind(kind)),
            Type::Maybe(kind) => format!("*{}", self.kind(kind)),
            Type::Of(kind, parameter) => format!("{}[{}]", self.kind(kind), self.kind(parameter)),
            Type::Function(parameters, result) => {
                let result = result.as_ref().map(|kind| format!(" {}", self.kind(kind))).unwrap_or_default();
                format!("func({}){result}", joined(parameters, ", ", |kind| self.kind(kind)))
            }
        }
    }

    fn item(&self, page: &mut Page, item: &Item) {
        match item {
            Item::Constant { about, name, kind, value } => {
                page.prose("//", about);
                // Go has constants of the simple types alone.
                let word = if matches!(value, Expression::Text(_) | Expression::Number(_) | Expression::Flag(_)) { "const" } else { "var" };
                let kind = kind.as_ref().map(|kind| format!(" {}", self.kind(kind))).unwrap_or_default();
                page.line(format!("{word} {name}{kind} = {}", self.value(page, value)));
            }
            Item::Variable { about, name, kind } => {
                page.prose("//", about);
                page.line(format!("var {name} {}", self.kind(kind)));
            }
            Item::Alias { about, name, kind } => {
                page.prose("//", about);
                page.line(format!("type {name} {}", self.kind(kind)));
            }
            Item::Choices { about, name, choices } => {
                page.prose("//", about);
                page.line(format!("type {name} string"));
                for (choice, about, value) in choices {
                    page.line("");
                    page.prose("//", about);
                    page.line(format!("const {choice} {name} = {}", quoted(value)));
                }
            }
            Item::Class(class) => self.class(page, class),
            Item::Function(function) => self.function(page, function, None),
            Item::Do(value) => {
                page.line("func init() {");
                page.within(|page| page.line(self.value(page, value)));
                page.line("}");
            }
        }
    }

    fn class(&self, page: &mut Page, class: &Class) {
        page.prose("//", &class.about);
        if class.fields.is_empty() {
            page.line(format!("type {} struct{{}}", class.name));
        } else {
            page.line(format!("type {} struct {{", class.name));
            page.within(|page| {
                for (index, field) in class.fields.iter().enumerate() {
                    if index > 0 {
                        page.line("");
                    }
                    page.prose("//", &field.about);
                    let omit = if field.optional { ",omitempty" } else { "" };
                    let tag = field.key.as_ref().map(|key| format!(" `json:\"{key}{omit}\"`")).unwrap_or_default();
                    page.line(format!("{} {}{tag}", field.name, self.kind(&field.kind)));
                }
            });
            page.line("}");
        }
        for method in &class.methods {
            page.line("");
            self.function(page, method, Some(class));
        }
    }

    fn function(&self, page: &mut Page, function: &Function, class: Option<&Class>) {
        page.prose("//", &function.about);
        let receiver = class.map(|class| format!("({} {}) ", class.name.to_ascii_lowercase(), class.name)).unwrap_or_default();
        let parameters = joined(&function.parameters, ", ", |parameter| format!("{} {}", parameter.name, self.kind(&parameter.kind)));
        let result = match (&function.result, function.fails) {
            (Some(kind), true) => format!(" (output {}, err error)", self.kind(kind)),
            (Some(kind), false) => format!(" {}", self.kind(kind)),
            (None, true) => " error".to_owned(),
            (None, false) => String::new(),
        };
        page.line(format!("func {receiver}{}({parameters}){result} {{", function.name));
        let ending = Ending { fails: function.fails, result: function.result.is_some() };
        page.within(|page| self.steps(page, function.body.as_deref().unwrap_or_default(), ending));
        page.line("}");
    }

    fn steps(&self, page: &mut Page, steps: &[Statement], ending: Ending) {
        let failure = |error: &str| if ending.result { format!("return output, {error}") } else { format!("return {error}") };
        for step in steps {
            match step {
                Statement::Let(names, value) => page.line(format!("{} := {}", names.join(", "), self.value(page, value))),
                Statement::Try(names, value) => {
                    let value = self.value(page, value);
                    if names.is_empty() {
                        page.line(format!("if err := {value}; err != nil {{"));
                    } else {
                        page.line(format!("{}, err := {value}", names.join(", ")));
                        page.line("if err != nil {");
                    }
                    page.within(|page| page.line(failure("err")));
                    page.line("}");
                }
                Statement::Set(place, value) => page.line(format!("{} = {}", self.value(page, place), self.value(page, value))),
                Statement::Do(value) => page.line(self.value(page, value)),
                Statement::If(condition, steps) => {
                    page.line(format!("if {} {{", self.value(page, condition)));
                    page.within(|page| self.steps(page, steps, ending));
                    page.line("}");
                }
                Statement::Each(names, values, steps) => {
                    page.line(format!("for {} := range {} {{", names.join(", "), self.value(page, values)));
                    page.within(|page| self.steps(page, steps, ending));
                    page.line("}");
                }
                Statement::Rescue(steps, _, name, others) => {
                    page.line(format!("if {name} := func() error {{"));
                    page.within(|page| {
                        self.steps(page, steps, Ending { fails: true, result: false });
                        page.line("return nil");
                    });
                    page.line(format!("}}(); {name} != nil {{"));
                    page.within(|page| self.steps(page, others, ending));
                    page.line("}");
                }
                Statement::Return(value) => {
                    let value = value.as_ref().map(|value| self.value(page, value));
                    let parts: Vec<String> = value.into_iter().chain(ending.fails.then(|| "nil".to_owned())).collect();
                    page.line(format!("return {}", parts.join(", ")).trim_end());
                }
                Statement::Fail(value) => page.line(failure(&self.value(page, value))),
            }
        }
    }

    fn value(&self, page: &Page, value: &Expression) -> String {
        let write = |value: &Expression| self.value(page, value);
        let block = |opening: String, lines: Vec<String>| {
            page.aside(|page| {
                page.line(format!("{opening}{{"));
                page.within(|page| lines.into_iter().for_each(|line| page.line(format!("{line},"))));
                page.line("}");
            })
        };
        match value {
            Expression::Text(value) | Expression::Symbol(value) => quoted(value),
            Expression::Number(value) => value.to_string(),
            Expression::Flag(value) => value.to_string(),
            Expression::Nothing => "nil".to_owned(),
            Expression::Name(name) => name.clone(),
            Expression::From(package, name) => self.from(package, name),
            Expression::Type(kind) => self.kind(kind),
            Expression::Member(value, member) | Expression::Maybe(value, member) => format!("{}.{member}", write(value)),
            Expression::Entry(value, key) => format!("{}[{}]", write(value), write(key)),
            Expression::Call(function, arguments) => format!("{}({})", write(function), joined(arguments, ", ", write)),
            Expression::Named(_, value) => write(value),
            Expression::List(kind, values) => format!("[]{}{{{}}}", self.kind(kind), joined(values, ", ", write)),
            Expression::Map(kind, entries) => {
                // gofmt lines the values up, after keys of any width.
                let width = entries.iter().map(|(key, _)| quoted(key).len()).max().unwrap_or_default() + 1;
                let line = |(key, value): &(String, Expression)| {
                    let key = format!("{}:", quoted(key));
                    // Within an entry the type goes without saying.
                    let value = match value {
                        Expression::New(_, fields) => {
                            format!("{{{}}}", joined(fields, ", ", |(name, value)| format!("{name}: {}", write(value))))
                        }
                        value => write(value),
                    };
                    format!("{key:width$} {value}")
                };
                block(format!("map[string]{}", self.kind(kind)), entries.iter().map(line).collect())
            }
            Expression::New(kind, fields) => {
                format!("{}{{{}}}", self.kind(kind), joined(fields, ", ", |(name, value)| format!("{name}: {}", write(value))))
            }
            Expression::Address(value) => format!("&{}", write(value)),
            Expression::Same(one, other) => format!("{} == {}", write(one), write(other)),
            Expression::Differ(one, other) => format!("{} != {}", write(one), write(other)),
            Expression::Both(one, other) => format!("{} && {}", write(one), write(other)),
            Expression::Joined(values) => joined(values, " + ", write),
            Expression::Function(parameters, steps) => page.aside(|page| {
                page.line(format!("func({}) {{", parameters.join(", ")));
                page.within(|page| self.steps(page, steps, Ending { fails: false, result: false }));
                page.line("}");
            }),
        }
    }
}
