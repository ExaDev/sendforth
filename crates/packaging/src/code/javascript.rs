//! Writes JavaScript modules. Everything at the top of a file that is not private is exported.

use super::typescript::{documentation, key};
use super::{Class, Expression, File, Item, Page, Parameter, Statement, Type, joined, quoted};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// The file as a JavaScript module. TypeScript has the types, which [`super::typescript::print`] writes for the same file.
pub fn print(file: &File) -> String {
    let printer = Printer::default();
    let mut body = Page::new("  ");
    // A type leaves nothing behind in JavaScript.
    for item in file.items.iter().filter(|item| !matches!(item, Item::Alias { .. })) {
        body.line("");
        printer.item(&mut body, item);
    }
    let mut page = Page::new("  ");
    documentation(&mut page, &file.about);
    for (module, names) in printer.imports.into_inner() {
        let names: Vec<&str> = names.into_iter().collect();
        page.line(format!("import {{ {} }} from {};", names.join(", "), quoted(module)));
    }
    page.text + &body.text
}

#[derive(Default)]
struct Printer {
    imports: RefCell<BTreeMap<&'static str, BTreeSet<&'static str>>>,
}

impl Printer {
    fn item(&self, page: &mut Page, item: &Item) {
        match item {
            Item::Constant { about, name, value, .. } => {
                documentation(page, about);
                page.line(format!("export const {name} = {};", self.value(page, value)));
            }
            Item::Variable { about, name, .. } => {
                documentation(page, about);
                page.line(format!("export let {name};"));
            }
            Item::Choices { about, name, choices } => {
                documentation(page, about);
                page.line(format!("export const {name} = {{"));
                page.within(|page| {
                    for (choice, about, value) in choices {
                        documentation(page, about);
                        page.line(format!("{}: {},", key(choice), quoted(value)));
                    }
                });
                page.line("};");
            }
            Item::Alias { .. } => {}
            Item::Class(class) => self.class(page, class),
            Item::Function(function) => {
                documentation(page, &function.about);
                let export = if function.private { "" } else { "export " };
                page.line(format!("{export}function {}({}) {{", function.name, parameters(&function.parameters)));
                page.within(|page| self.steps(page, function.body.as_deref().unwrap_or_default()));
                page.line("}");
            }
            Item::Do(value) => page.line(format!("{};", self.value(page, value))),
        }
    }

    fn class(&self, page: &mut Page, class: &Class) {
        documentation(page, &class.about);
        let base = class.base.as_ref().map(|base| format!(" extends {}", self.value(page, base))).unwrap_or_default();
        page.line(format!("export class {}{base} {{", class.name));
        page.within(|page| {
            for field in &class.fields {
                documentation(page, &field.about);
                page.line(format!("{};", field.name));
            }
            for (index, method) in class.methods.iter().enumerate() {
                if index > 0 || !class.fields.is_empty() {
                    page.line("");
                }
                documentation(page, &method.about);
                let owner = if method.shared { "static " } else { "" };
                page.line(format!("{owner}{}({}) {{", method.name, parameters(&method.parameters)));
                page.within(|page| self.steps(page, method.body.as_deref().unwrap_or_default()));
                page.line("}");
            }
        });
        page.line("}");
    }

    fn steps(&self, page: &mut Page, steps: &[Statement]) {
        for step in steps {
            match step {
                Statement::Let(names, value) | Statement::Try(names, value) => {
                    let value = self.value(page, value);
                    match names.as_slice() {
                        [] => page.line(format!("{value};")),
                        [name] => page.line(format!("const {name} = {value};")),
                        names => page.line(format!("const [{}] = {value};", names.join(", "))),
                    }
                }
                Statement::Set(place, value) => page.line(format!("{} = {};", self.value(page, place), self.value(page, value))),
                Statement::Do(value) => page.line(format!("{};", self.value(page, value))),
                Statement::If(condition, steps) => {
                    page.line(format!("if ({}) {{", self.value(page, condition)));
                    page.within(|page| self.steps(page, steps));
                    page.line("}");
                }
                Statement::Each(names, values, steps) => {
                    let names = if let [name] = names.as_slice() { name.clone() } else { format!("[{}]", names.join(", ")) };
                    page.line(format!("for (const {names} of {}) {{", self.value(page, values)));
                    page.within(|page| self.steps(page, steps));
                    page.line("}");
                }
                Statement::Rescue(steps, _, name, others) => {
                    page.line("try {");
                    page.within(|page| self.steps(page, steps));
                    page.line(format!("}} catch ({name}) {{"));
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
        let object = |entries: &[(String, Expression)]| {
            if entries.is_empty() {
                return "{}".to_owned();
            }
            format!("{{ {} }}", joined(entries, ", ", |(name, value)| format!("{}: {}", key(name), write(value))))
        };
        match value {
            Expression::Text(value) | Expression::Symbol(value) => quoted(value),
            Expression::Number(value) => value.to_string(),
            Expression::Flag(value) => value.to_string(),
            Expression::Nothing => "undefined".to_owned(),
            Expression::Name(name) => name.clone(),
            Expression::From(module, name) => self.from(module, name),
            Expression::Type(Type::Own(name)) => name.clone(),
            Expression::Type(Type::From(module, name)) => self.from(module, name),
            // Every other type is a matter of what a value can do.
            Expression::Type(_) => "Object".to_owned(),
            Expression::Member(value, member) => format!("{}.{member}", write(value)),
            Expression::Maybe(value, member) => format!("{}?.{member}", write(value)),
            Expression::Entry(value, key) => format!("{}[{}]", write(value), write(key)),
            // A class makes an object when it is called.
            Expression::Call(function, arguments) => {
                let word = if matches!(**function, Expression::Type(_)) { "new " } else { "" };
                format!("{word}{}({})", write(function), joined(arguments, ", ", write))
            }
            Expression::Named(_, value) | Expression::Address(value) => write(value),
            Expression::List(_, values) => format!("[{}]", joined(values, ", ", write)),
            Expression::Map(_, entries) => object(entries),
            Expression::New(kind, fields) => format!("new {}({})", write(&Expression::Type(kind.clone())), object(fields)),
            Expression::Same(one, other) => format!("{} === {}", write(one), write(other)),
            Expression::Differ(one, other) => format!("{} !== {}", write(one), write(other)),
            Expression::Both(one, other) => format!("{} && {}", write(one), write(other)),
            Expression::Joined(values) => joined(values, " + ", write),
            Expression::Function(parameters, steps) => match steps.as_slice() {
                [Statement::Return(Some(value))] => format!("({}) => {}", parameters.join(", "), write(value)),
                steps => page.aside(|page| {
                    page.line(format!("({}) => {{", parameters.join(", ")));
                    page.within(|page| self.steps(page, steps));
                    page.line("}");
                }),
            },
        }
    }

    /// A name that a module brings. One of the language itself comes from no module.
    fn from(&self, module: &'static str, name: &'static str) -> String {
        if !module.is_empty() {
            self.imports.borrow_mut().entry(module).or_default().insert(name);
        }
        name.to_owned()
    }
}

fn parameters(parameters: &[Parameter]) -> String {
    joined(parameters, ", ", |parameter| parameter.name.clone())
}
