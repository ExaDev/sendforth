//! Code as data, for the few files in other languages that sendforth's packages need, and a printer for each of those languages.
//!
//! The tree holds what the languages have in common. Names are written as they are given, so whoever builds a tree follows the conventions of its language.

pub mod go;
pub mod java;
pub mod javascript;
pub mod ruby;
pub mod swift;
pub mod typescript;

/// A source file.
#[derive(Clone, Debug, Default)]
pub struct File {
    /// Lines for the tools, such as Go's build constraint. They come before anything else, each apart from the next.
    pub header: Vec<String>,
    /// What the file is, for its readers.
    pub about: String,
    /// The package or module that the items are in. Empty for a script.
    pub package: String,
    /// What it holds.
    pub items: Vec<Item>,
}

/// A type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Type {
    /// Text.
    Text,
    /// A whole number.
    Number,
    /// True or false.
    Flag,
    /// Any value.
    Any,
    /// A type of the same package, or one that the language has built in.
    Own(String),
    /// A type of another package.
    From(&'static str, &'static str),
    /// A list.
    List(Box<Type>),
    /// Values by text.
    Map(Box<Type>),
    /// A value or nothing. For a pointer, too.
    Maybe(Box<Type>),
    /// A type with a type as its parameter.
    Of(Box<Type>, Box<Type>),
    /// A function that takes these and returns that.
    Function(Vec<Type>, Option<Box<Type>>),
}

/// Something at the top of a file.
#[derive(Clone, Debug)]
pub enum Item {
    /// A value that never changes.
    Constant {
        /// What it is.
        about: String,
        /// Its name.
        name: String,
        /// Its type, where the language does not see it from the value.
        kind: Option<Type>,
        /// The value.
        value: Expression,
    },
    /// A place for a value that is set later.
    Variable {
        /// What it is.
        about: String,
        /// Its name.
        name: String,
        /// Its type.
        kind: Type,
    },
    /// A name for a type.
    Alias {
        /// What it is.
        about: String,
        /// Its name.
        name: String,
        /// Its type.
        kind: Type,
    },
    /// A type of text that is one of these, each with its name and what it means.
    Choices {
        /// What it is.
        about: String,
        /// Its name.
        name: String,
        /// The name, meaning and text of each.
        choices: Vec<(String, String, String)>,
    },
    /// A class, or a record.
    Class(Class),
    /// A function that belongs to no class.
    Function(Function),
    /// Something to do when the file is loaded.
    Do(Expression),
}

/// A class, or a record.
#[derive(Clone, Debug, Default)]
pub struct Class {
    /// What it is.
    pub about: String,
    /// Its name.
    pub name: String,
    /// What it extends.
    pub base: Option<Expression>,
    /// The interfaces it has.
    pub interfaces: Vec<Type>,
    /// Whether another class completes it.
    pub partial: bool,
    /// Its values.
    pub fields: Vec<Field>,
    /// What it does.
    pub methods: Vec<Function>,
}

/// A value in a class.
#[derive(Clone, Debug)]
pub struct Field {
    /// What it is.
    pub about: String,
    /// Its name.
    pub name: String,
    /// Its type.
    pub kind: Type,
    /// Its name in JSON, where the language reads JSON by the type's description.
    pub key: Option<String>,
    /// Whether JSON leaves it out when it is empty.
    pub optional: bool,
}

/// A function or a method.
#[derive(Clone, Debug, Default)]
pub struct Function {
    /// What it does.
    pub about: String,
    /// Notes for the language's tools.
    pub annotations: Vec<Expression>,
    /// Its name.
    pub name: String,
    /// What it takes.
    pub parameters: Vec<Parameter>,
    /// What it returns.
    pub result: Option<Type>,
    /// Whether it can fail.
    pub fails: bool,
    /// What it fails with, where the language says so and it is not just any failure.
    pub failure: Option<Type>,
    /// Whether it belongs to the class or module and not to one object.
    pub shared: bool,
    /// Whether only its own class or module may use it.
    pub private: bool,
    /// What it does. Nothing when another class says it.
    pub body: Option<Vec<Statement>>,
}

/// What a function takes.
#[derive(Clone, Debug)]
pub struct Parameter {
    /// Its name.
    pub name: String,
    /// Its type.
    pub kind: Type,
    /// Whether a call names it, where the language can.
    pub named: bool,
    /// Whether a call can leave it out, where the language can.
    pub optional: bool,
}

impl Parameter {
    /// A parameter that every call gives, by its place.
    pub fn new(name: &str, kind: Type) -> Self {
        Self { name: name.to_owned(), kind, named: false, optional: false }
    }
}

/// A step.
#[derive(Clone, Debug)]
pub enum Statement {
    /// Names a value, or the several that a call returns.
    Let(Vec<String>, Expression),
    /// Calls what can fail, names what it returns, and passes a failure on to the caller.
    Try(Vec<String>, Expression),
    /// Puts a value in a place.
    Set(Expression, Expression),
    /// Does something for its effect.
    Do(Expression),
    /// Does the first steps when the condition holds.
    If(Expression, Vec<Statement>),
    /// Does the steps for each entry of a list or map.
    Each(Vec<String>, Expression, Vec<Statement>),
    /// Does the steps, and the others when one fails. The text names the failure.
    Rescue(Vec<Statement>, Type, String, Vec<Statement>),
    /// Ends the function.
    Return(Option<Expression>),
    /// Ends the function with a failure.
    Fail(Expression),
}

/// A value.
#[derive(Clone, Debug)]
pub enum Expression {
    /// Text.
    Text(String),
    /// A name as a value, in a language that has those.
    Symbol(String),
    /// A whole number.
    Number(i64),
    /// True or false.
    Flag(bool),
    /// Nothing.
    Nothing,
    /// A name in this package.
    Name(String),
    /// A name in another package.
    From(&'static str, &'static str),
    /// A type as a value.
    Type(Type),
    /// Something that belongs to a value.
    Member(Box<Expression>, String),
    /// Something that belongs to a value which can be nothing, and then nothing.
    Maybe(Box<Expression>, String),
    /// An entry of a list or map.
    Entry(Box<Expression>, Box<Expression>),
    /// A call.
    Call(Box<Expression>, Vec<Expression>),
    /// An argument with its name.
    Named(String, Box<Expression>),
    /// A list.
    List(Type, Vec<Expression>),
    /// Values by text.
    Map(Type, Vec<(String, Expression)>),
    /// A new object with these values.
    New(Type, Vec<(String, Expression)>),
    /// Where a value is, in a language that says so.
    Address(Box<Expression>),
    /// Whether two values are the same.
    Same(Box<Expression>, Box<Expression>),
    /// Whether two values differ.
    Differ(Box<Expression>, Box<Expression>),
    /// Whether both hold.
    Both(Box<Expression>, Box<Expression>),
    /// Texts put together.
    Joined(Vec<Expression>),
    /// A function without a name.
    Function(Vec<String>, Vec<Statement>),
}

/// Names a value, or the several that a call returns.
pub fn bind(names: &[&str], value: Expression) -> Statement {
    Statement::Let(names.iter().map(|name| (*name).to_owned()).collect(), value)
}

/// Calls what can fail, and names what it returns.
pub fn attempt(names: &[&str], value: Expression) -> Statement {
    Statement::Try(names.iter().map(|name| (*name).to_owned()).collect(), value)
}

/// Text.
pub fn text(value: impl Into<String>) -> Expression {
    Expression::Text(value.into())
}

/// A name in this package.
pub fn name(value: impl Into<String>) -> Expression {
    Expression::Name(value.into())
}

impl Expression {
    /// Something that belongs to this value.
    pub fn member(self, member: &str) -> Self {
        Self::Member(Box::new(self), member.to_owned())
    }

    /// An entry of this list or map.
    pub fn entry(self, key: Self) -> Self {
        Self::Entry(Box::new(self), Box::new(key))
    }

    /// Calls this function.
    pub fn call(self, arguments: impl Into<Vec<Self>>) -> Self {
        Self::Call(Box::new(self), arguments.into())
    }

    /// Calls a method of this value.
    pub fn send(self, method: &str, arguments: impl Into<Vec<Self>>) -> Self {
        self.member(method).call(arguments)
    }

    /// Whether this is the same as another value.
    pub fn same(self, other: Self) -> Self {
        Self::Same(Box::new(self), Box::new(other))
    }

    /// Whether this differs from another value.
    pub fn differs(self, other: Self) -> Self {
        Self::Differ(Box::new(self), Box::new(other))
    }

    /// Whether this and another condition hold.
    pub fn and(self, other: Self) -> Self {
        Self::Both(Box::new(self), Box::new(other))
    }

    /// This value as the argument `argument`.
    pub fn named(self, argument: &str) -> Self {
        Self::Named(argument.to_owned(), Box::new(self))
    }
}

/// Source text that grows line by line.
#[derive(Debug, Default)]
struct Page {
    text: String,
    depth: usize,
    indent: &'static str,
}

impl Page {
    const fn new(indent: &'static str) -> Self {
        Self { text: String::new(), depth: 0, indent }
    }

    fn line(&mut self, line: impl AsRef<str>) {
        let line = line.as_ref();
        if !line.is_empty() {
            (0..self.depth).for_each(|_| self.text.push_str(self.indent));
            self.text.push_str(line);
        }
        self.text.push('\n');
    }

    /// Writes each line of prose after `mark`.
    fn prose(&mut self, mark: &str, prose: &str) {
        for line in prose.lines() {
            self.line(format!("{mark} {line}").trim_end());
        }
    }

    /// Writes the lines that `content` writes, one step further in.
    fn within(&mut self, content: impl FnOnce(&mut Self)) {
        self.depth += 1;
        content(self);
        self.depth -= 1;
    }

    /// The lines that `content` writes at this depth, without the first line's indent and the last line's end, to go on in a line.
    fn aside(&self, content: impl FnOnce(&mut Self)) -> String {
        let mut page = Self { text: String::new(), depth: self.depth, indent: self.indent };
        content(&mut page);
        page.text.trim().to_owned()
    }
}

/// Text between double quotes, with the escapes that Go, Java and Swift share.
fn quoted(value: &str) -> String {
    let mut text = String::from("\"");
    for character in value.chars() {
        match character {
            '"' | '\\' => text.extend(['\\', character]),
            '\n' => text.push_str("\\n"),
            '\t' => text.push_str("\\t"),
            _ => text.push(character),
        }
    }
    text.push('"');
    text
}

/// The parts with `separator` between them.
fn joined<T>(parts: &[T], separator: &str, write: impl FnMut(&T) -> String) -> String {
    parts.iter().map(write).collect::<Vec<_>>().join(separator)
}

/// The words of a name in any convention.
fn words(value: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut previous = None;
    for character in value.chars() {
        if !character.is_ascii_alphanumeric() {
            previous = None;
            continue;
        }
        let starts = previous.is_none_or(|before: char| before.is_ascii_lowercase() && character.is_ascii_uppercase());
        match words.last_mut() {
            Some(word) if !starts => word.push(character.to_ascii_lowercase()),
            _ => words.push(character.to_ascii_lowercase().to_string()),
        }
        previous = Some(character);
    }
    words
}

/// `check-message` as `CheckMessage`.
pub fn pascal(value: &str) -> String {
    let capital = |word: &String| {
        let mut characters = word.chars();
        characters.next().map(|first| first.to_ascii_uppercase()).into_iter().chain(characters).collect::<String>()
    };
    words(value).iter().map(capital).collect()
}

/// `check-message` as `check_message`.
pub fn snake(value: &str) -> String {
    words(value).join("_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_follows_the_convention_it_is_asked_for() {
        for (name, expected) in
            [("check-message", "CheckMessage"), ("$schema", "Schema"), ("tar.gz", "TarGz"), ("StepOutcome", "StepOutcome")]
        {
            assert_eq!(pascal(name), expected);
        }
        assert_eq!((snake("StepOutcome"), snake("github_output")), ("step_outcome".to_owned(), "github_output".to_owned()));
    }
}
