//! Writes TypeScript declarations: the types of data, and the signatures of what a JavaScript file exports.

use super::{Class, File, Function, Item, Page, Parameter, Type, joined, quoted};

/// The type of a value in JSON. TypeScript has a word for everything that JSON Schema can say, so nothing is lost here as it is in [`Type`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A type of the language itself, such as `string`.
    Plain(&'static str),
    /// This text and no other.
    Exactly(String),
    /// A declared type.
    Named(String),
    /// A list.
    List(Box<Shape>),
    /// Values by text.
    Map(Box<Shape>),
    /// An object with these fields.
    Object(Vec<Property>),
    /// One of these, each with what it means.
    Either(Vec<(String, Shape)>),
}

/// A field of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    /// What it is.
    pub about: String,
    /// Its name.
    pub name: String,
    /// Its type.
    pub shape: Shape,
    /// Whether it can be left out.
    pub optional: bool,
}

/// A type with a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    /// What it is.
    pub about: String,
    /// Its name.
    pub name: String,
    /// The type.
    pub shape: Shape,
}

/// Declares `types`, and what `file` exports.
pub fn print(file: &File, types: &[Declaration]) -> String {
    let mut page = Page::new("  ");
    documentation(&mut page, &file.about);
    for declaration in types {
        page.line("");
        documentation(&mut page, &declaration.about);
        if let Shape::Object(_) = declaration.shape {
            page.line(format!("export interface {} {}", declaration.name, shape(&page, &declaration.shape)));
        } else {
            page.line(format!("export type {} ={};", declaration.name, spaced(&page, &declaration.shape)));
        }
    }
    for item in &file.items {
        match item {
            Item::Alias { about, name, kind } => {
                page.line("");
                documentation(&mut page, about);
                page.line(format!("export type {name} = {};", self::kind(kind)));
            }
            Item::Function(function) if !function.private => {
                page.line("");
                documentation(&mut page, &function.about);
                page.line(format!("export declare function {}{};", function.name, signature(function)));
            }
            Item::Class(declared) => {
                page.line("");
                class(&mut page, declared);
            }
            // Nothing else is for the file's users.
            _ => {}
        }
    }
    page.text
}

/// Writes a comment that editors show. Its end cannot be part of it, which a glob such as `**/*.md` has.
pub(super) fn documentation(page: &mut Page, about: &str) {
    if about.is_empty() {
        return;
    }
    let about = about.replace("*/", "*\\/");
    if about.contains('\n') {
        page.line("/**");
        page.prose(" *", &about);
        page.line(" */");
    } else {
        page.line(format!("/** {about} */"));
    }
}

fn class(page: &mut Page, class: &Class) {
    documentation(page, &class.about);
    page.line(format!("export declare class {} {{", class.name));
    page.within(|page| {
        for (index, method) in class.methods.iter().filter(|method| !method.private).enumerate() {
            if index > 0 {
                page.line("");
            }
            documentation(page, &method.about);
            page.line(format!("{}{};", method.name, signature(method)));
        }
    });
    page.line("}");
}

fn signature(function: &Function) -> String {
    let parameter = |parameter: &Parameter| {
        let mark = if parameter.optional { "?" } else { "" };
        format!("{}{mark}: {}", parameter.name, kind(&parameter.kind))
    };
    let result = function.result.as_ref().map(|result| format!(": {}", kind(result))).unwrap_or_default();
    format!("({}){result}", joined(&function.parameters, ", ", parameter))
}

fn kind(kind: &Type) -> String {
    match kind {
        Type::Text => "string".to_owned(),
        Type::Number => "number".to_owned(),
        Type::Flag => "boolean".to_owned(),
        Type::Any => "unknown".to_owned(),
        Type::Own(name) => name.clone(),
        Type::From(module, name) => format!("import({}).{name}", quoted(module)),
        Type::List(entry) => format!("Array<{}>", self::kind(entry)),
        Type::Map(entry) => format!("{{ [name: string]: {} }}", self::kind(entry)),
        Type::Maybe(value) => format!("{} | null", self::kind(value)),
        Type::Of(outer, inner) => format!("{}<{}>", self::kind(outer), self::kind(inner)),
        Type::Function(parameters, result) => {
            let parameters: Vec<String> =
                parameters.iter().enumerate().map(|(index, parameter)| format!("value{index}: {}", self::kind(parameter))).collect();
            format!("({}) => {}", parameters.join(", "), result.as_ref().map_or_else(|| "void".to_owned(), |result| self::kind(result)))
        }
    }
}

fn shape(page: &Page, shape: &Shape) -> String {
    let write = |shape: &Shape| self::shape(page, shape);
    match shape {
        Shape::Plain(name) => (*name).to_owned(),
        Shape::Exactly(value) => quoted(value),
        Shape::Named(name) => name.clone(),
        Shape::List(entry) => format!("Array<{}>", write(entry)),
        Shape::Map(entry) => format!("{{ [name: string]: {} }}", write(entry)),
        Shape::Object(fields) => page.aside(|page| {
            page.line("{");
            page.within(|page| {
                for field in fields {
                    documentation(page, &field.about);
                    let mark = if field.optional { "?" } else { "" };
                    page.line(format!("{}{mark}:{};", key(&field.name), spaced(page, &field.shape)));
                }
            });
            page.line("}");
        }),
        Shape::Either(options) if options.iter().all(|(about, _)| about.is_empty()) => joined(options, " | ", |(_, option)| write(option)),
        Shape::Either(options) => {
            let mut lines = Page { text: String::new(), depth: page.depth + 1, indent: page.indent };
            for (about, option) in options {
                documentation(&mut lines, about);
                let option = format!("|{}", spaced(&lines, option));
                lines.line(option);
            }
            format!("\n{}", lines.text.trim_end())
        }
    }
}

/// A type after a colon or an equals sign: on the same line, or on lines of its own.
fn spaced(page: &Page, shape: &Shape) -> String {
    let written = self::shape(page, shape);
    if written.starts_with('\n') { written } else { format!(" {written}") }
}

/// A name before a colon.
pub(super) fn key(name: &str) -> String {
    let is_plain = |character: char| character.is_ascii_alphanumeric() || matches!(character, '_' | '$');
    if name.chars().all(is_plain) && !name.starts_with(|first: char| first.is_ascii_digit()) { name.to_owned() } else { quoted(name) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_ends_where_it_should() {
        let mut page = Page::new("  ");
        documentation(&mut page, "Such as `**/*.md`.");
        assert_eq!(page.text, "/** Such as `**\\/*.md`. */\n");
    }

    #[test]
    fn each_option_has_its_own_comment() {
        let either = Shape::Either(vec![
            ("One.".to_owned(), Shape::Exactly("one".to_owned())),
            (
                "Two.".to_owned(),
                Shape::Object(vec![Property {
                    about: String::new(),
                    name: "a-b".to_owned(),
                    shape: Shape::Plain("string"),
                    optional: true,
                }]),
            ),
        ]);
        let declaration = Declaration { about: "Either.".to_owned(), name: "Both".to_owned(), shape: either };
        let text = print(&File::default(), &[declaration]);
        assert_eq!(
            text,
            "\n/** Either. */\nexport type Both =\n  /** One. */\n  | \"one\"\n  /** Two. */\n  | {\n    \"a-b\"?: string;\n  };\n"
        );
    }
}
