//! Writes Ruby. A function's last argument that is itself a function becomes the call's block.

use super::{Class, Expression, File, Function, Item, Page, Statement, Type, joined};
use std::cell::RefCell;
use std::collections::BTreeSet;

/// The file as Ruby source.
pub fn print(file: &File) -> String {
    let printer = Printer::default();
    let mut body = Page::new("  ");
    let items = |page: &mut Page| {
        for (index, item) in file.items.iter().enumerate() {
            if index > 0 {
                page.line("");
            }
            printer.item(page, item);
        }
    };
    if file.package.is_empty() {
        items(&mut body);
    } else {
        body.line(format!("module {}", file.package));
        body.within(items);
        body.line("end");
    }
    let mut page = Page::new("  ");
    page.line("# frozen_string_literal: true");
    page.line("");
    let needs = printer.needs.into_inner();
    needs.iter().for_each(|library| page.line(format!("require \"{library}\"")));
    if !needs.is_empty() {
        page.line("");
    }
    page.prose("#", &file.about);
    page.text + &body.text
}

#[derive(Default)]
struct Printer {
    needs: RefCell<BTreeSet<&'static str>>,
}

/// Text between double quotes.
fn quoted(value: &str) -> String {
    // A `#` can start an expression in Ruby's text.
    super::quoted(value).replace('#', "\\#")
}

/// A name before a colon.
fn key(name: &str) -> String {
    if name.chars().all(|character| character.is_ascii_alphanumeric() || character == '_') { name.to_owned() } else { quoted(name) }
}

impl Printer {
    fn item(&self, page: &mut Page, item: &Item) {
        match item {
            Item::Constant { about, name, value, .. } => {
                page.prose("#", about);
                page.line(format!("{name} = {}", self.value(page, value)));
            }
            Item::Alias { about, name, kind } => {
                page.prose("#", about);
                let kind = if *kind == Type::Text { "String" } else { "Object" };
                page.line(format!("{name} = {kind}"));
            }
            Item::Choices { about, name, choices } => {
                page.prose("#", about);
                page.line(format!("module {name}"));
                page.within(|page| {
                    for (index, (choice, about, value)) in choices.iter().enumerate() {
                        if index > 0 {
                            page.line("");
                        }
                        page.prose("#", about);
                        page.line(format!("{choice} = {}", quoted(value)));
                    }
                });
                page.line("end");
            }
            Item::Variable { about, name, .. } => {
                page.prose("#", about);
                page.line(format!("{name} = nil"));
            }
            Item::Class(class) => self.class(page, class),
            Item::Function(function) => self.function(page, function),
            Item::Do(value) => page.line(self.value(page, value)),
        }
    }

    fn class(&self, page: &mut Page, class: &Class) {
        page.prose("#", &class.about);
        for field in &class.fields {
            page.line("#");
            page.line(format!("# @!attribute [r] {}", field.name));
            page.prose("#  ", &field.about);
        }
        let base = class.base.as_ref().map(|base| format!(" < {}", self.value(page, base))).unwrap_or_default();
        page.line(format!("class {}{base}", class.name));
        page.within(|page| {
            for (index, method) in class.methods.iter().enumerate() {
                if index > 0 {
                    page.line("");
                }
                self.function(page, method);
            }
        });
        page.line("end");
    }

    fn function(&self, page: &mut Page, function: &Function) {
        page.prose("#", &function.about);
        let parameters = joined(&function.parameters, ", ", |parameter| match (parameter.named, parameter.optional) {
            (true, true) => format!("{}: nil", parameter.name),
            (true, false) => format!("{}:", parameter.name),
            (false, true) => format!("{} = nil", parameter.name),
            (false, false) => parameter.name.clone(),
        });
        let parameters = if parameters.is_empty() { parameters } else { format!("({parameters})") };
        let owner = if function.shared { "self." } else { "" };
        page.line(format!("def {owner}{}{parameters}", function.name));
        page.within(|page| self.steps(page, function.body.as_deref().unwrap_or_default(), true));
        page.line("end");
        if function.private && function.shared {
            page.line(format!("private_class_method :{}", function.name));
        } else if function.private {
            page.line(format!("private :{}", function.name));
        }
    }

    /// Writes the steps. The last ones of a function are its `tail`, whose value is the result.
    fn steps(&self, page: &mut Page, steps: &[Statement], tail: bool) {
        for (index, step) in steps.iter().enumerate() {
            let last = tail && index + 1 == steps.len();
            match step {
                Statement::Let(names, value) => page.line(format!("{} = {}", names.join(", "), self.value(page, value))),
                Statement::Try(names, value) if names.is_empty() => page.line(self.value(page, value)),
                Statement::Try(names, value) => page.line(format!("{} = {}", names.join(", "), self.value(page, value))),
                Statement::Set(place, value) => page.line(format!("{} = {}", self.value(page, place), self.value(page, value))),
                Statement::Do(value) => page.line(self.value(page, value)),
                Statement::If(condition, steps) => {
                    page.line(format!("if {}", self.value(page, condition)));
                    page.within(|page| self.steps(page, steps, false));
                    page.line("end");
                }
                Statement::Each(names, values, steps) => {
                    page.line(format!("{}.each do |{}|", self.value(page, values), names.join(", ")));
                    page.within(|page| self.steps(page, steps, false));
                    page.line("end");
                }
                Statement::Rescue(steps, kind, name, others) => {
                    page.line("begin");
                    page.within(|page| self.steps(page, steps, false));
                    page.line(format!("rescue {} => {name}", self.value(page, &Expression::Type(kind.clone()))));
                    page.within(|page| self.steps(page, others, false));
                    page.line("end");
                }
                Statement::Return(None) => page.line("return"),
                Statement::Return(Some(value)) if last => page.line(self.value(page, value)),
                Statement::Return(Some(value)) => page.line(format!("return {}", self.value(page, value))),
                Statement::Fail(value) => page.line(format!("raise {}", self.value(page, value))),
            }
        }
    }
    fn value(&self, page: &Page, value: &Expression) -> String {
        let write = |value: &Expression| self.value(page, value);
        let pairs = |entries: &[(String, Expression)]| joined(entries, ", ", |(name, value)| format!("{}: {}", key(name), write(value)));
        match value {
            Expression::Text(value) => quoted(value),
            Expression::Symbol(value) => format!(":{value}"),
            Expression::Number(value) => value.to_string(),
            Expression::Flag(value) => value.to_string(),
            Expression::Nothing => "nil".to_owned(),
            Expression::Name(name) => name.clone(),
            Expression::From(library, name) => self.from(library, name),
            Expression::Type(Type::Own(name)) => name.clone(),
            Expression::Type(Type::From(library, name)) => self.from(library, name),
            // Every other type is a matter of what a value can do.
            Expression::Type(_) => "Object".to_owned(),
            Expression::Member(value, member) => format!("{}.{member}", write(value)),
            Expression::Maybe(value, member) => format!("{}&.{member}", write(value)),
            Expression::Entry(value, key) => format!("{}[{}]", write(value), write(key)),
            Expression::Call(function, arguments) => match arguments.split_last() {
                None => write(function),
                Some((Expression::Function(parameters, steps), arguments)) => {
                    let arguments = if arguments.is_empty() { String::new() } else { format!("({})", joined(arguments, ", ", write)) };
                    let parameters = if parameters.is_empty() { String::new() } else { format!(" |{}|", parameters.join(", ")) };
                    match steps.as_slice() {
                        [Statement::Return(Some(value))] => format!("{}{arguments} {{{parameters} {} }}", write(function), write(value)),
                        steps => page.aside(|page| {
                            page.line(format!("{}{arguments} do{parameters}", self.value(page, function)));
                            page.within(|page| self.steps(page, steps, true));
                            page.line("end");
                        }),
                    }
                }
                Some(_) => format!("{}({})", write(function), joined(arguments, ", ", write)),
            },
            Expression::Named(name, value) => format!("{}: {}", key(name), write(value)),
            Expression::List(_, values) => format!("[{}]", joined(values, ", ", write)),
            Expression::Map(_, entries) if entries.is_empty() => "{}".to_owned(),
            Expression::Map(_, entries) => {
                format!("{{ {} }}", joined(entries, ", ", |(name, value)| format!("{} => {}", quoted(name), write(value))))
            }
            Expression::New(kind, fields) => format!("{}.new({})", write(&Expression::Type(kind.clone())), pairs(fields)),
            Expression::Address(value) => write(value),
            Expression::Same(one, other) => format!("{} == {}", write(one), write(other)),
            Expression::Differ(one, other) => format!("{} != {}", write(one), write(other)),
            Expression::Both(one, other) => format!("{} && {}", write(one), write(other)),
            Expression::Joined(values) => joined(values, " + ", write),
            Expression::Function(parameters, steps) => page.aside(|page| {
                page.line(format!("lambda do |{}|", parameters.join(", ")));
                page.within(|page| self.steps(page, steps, true));
                page.line("end");
            }),
        }
    }

    /// A name that a library brings. A name of Ruby itself comes from no library.
    fn from(&self, library: &'static str, name: &str) -> String {
        if !library.is_empty() {
            self.needs.borrow_mut().insert(library);
        }
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::text;

    #[test]
    fn text_cannot_run_code() {
        assert_eq!(Printer::default().value(&Page::new("  "), &text("a \"b\" \\ #{c}")), r##""a \"b\" \\ \#{c}""##);
    }
}
