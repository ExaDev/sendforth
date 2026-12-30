//! The part of Ruby that Homebrew files need, as data that writes itself.

use std::fmt::{self, Display, Formatter};

/// An expression.
#[derive(Clone, Debug)]
pub enum Expression {
    /// A string.
    Text(String),
    /// A string that starts with the value of a method, as `"#{bin}/demo"`.
    Under(&'static str, String),
    /// A path below a directory that a method returns, as `etc/"demo.json"`.
    Path(&'static str, String),
    /// A symbol.
    Symbol(String),
    /// `true` or `false`.
    Flag(bool),
    /// A whole number.
    Number(u8),
    /// A list.
    List(Vec<Expression>),
    /// `key: value`, as an argument.
    Keyword(&'static str, Box<Expression>),
    /// A method call with parentheses.
    Call(&'static str, Vec<Expression>),
    /// An indexed constant or call, as `Dir["*"]`.
    Index(&'static str, Box<Expression>),
}

/// A statement.
#[derive(Clone, Debug)]
pub enum Statement {
    /// A method call without parentheses.
    Call(&'static str, Vec<Expression>),
    /// `name arguments do ... end`.
    Block(&'static str, Vec<Expression>, Vec<Statement>),
    /// A method call without parentheses, made only when the condition holds.
    CallIf(&'static str, Vec<Expression>, &'static str),
    /// `def name ... end`.
    Method(&'static str, Vec<Statement>),
    /// `class Name < Base ... end`.
    Class(String, &'static str, Vec<Statement>),
    /// A comment.
    Comment(String),
    /// An empty line.
    Gap,
}

/// A string argument.
pub fn text(value: impl Into<String>) -> Expression {
    Expression::Text(value.into())
}

/// Writes text between double quotes.
fn quoted(formatter: &mut Formatter<'_>, value: &str) -> fmt::Result {
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' | '\\' => write!(formatter, "\\{character}")?,
            '\n' => formatter.write_str("\\n")?,
            // `#` starts an interpolation only before one of these.
            '#' if characters.peek().is_some_and(|next| matches!(next, '{' | '$' | '@')) => formatter.write_str("\\#")?,
            _ => write!(formatter, "{character}")?,
        }
    }
    Ok(())
}

fn joined(formatter: &mut Formatter<'_>, values: &[Expression]) -> fmt::Result {
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            formatter.write_str(", ")?;
        }
        value.fmt(formatter)?;
    }
    Ok(())
}

impl Display for Expression {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(value) => {
                formatter.write_str("\"")?;
                quoted(formatter, value)?;
                formatter.write_str("\"")
            }
            Self::Under(method, rest) => {
                write!(formatter, "\"#{{{method}}}")?;
                quoted(formatter, rest)?;
                formatter.write_str("\"")
            }
            Self::Path(method, rest) => {
                write!(formatter, "{method}/\"")?;
                quoted(formatter, rest)?;
                formatter.write_str("\"")
            }
            Self::Symbol(name) => write!(formatter, ":{name}"),
            Self::Flag(value) => write!(formatter, "{value}"),
            Self::Number(value) => write!(formatter, "{value}"),
            Self::List(values) => {
                formatter.write_str("[")?;
                joined(formatter, values)?;
                formatter.write_str("]")
            }
            Self::Keyword(key, value) => write!(formatter, "{key}: {value}"),
            Self::Call(method, arguments) => {
                write!(formatter, "{method}(")?;
                joined(formatter, arguments)?;
                formatter.write_str(")")
            }
            Self::Index(target, index) => write!(formatter, "{target}[{index}]"),
        }
    }
}

impl Statement {
    fn write(&self, formatter: &mut Formatter<'_>, depth: usize) -> fmt::Result {
        let indent = "  ".repeat(depth);
        let body = |formatter: &mut Formatter<'_>, statements: &[Self]| {
            statements.iter().try_for_each(|statement| statement.write(formatter, depth + 1))?;
            writeln!(formatter, "{indent}end")
        };
        match self {
            Self::Gap => writeln!(formatter),
            Self::Comment(comment) => comment.lines().try_for_each(|line| writeln!(formatter, "{indent}# {line}")),
            Self::Call(method, arguments) => {
                write!(formatter, "{indent}{method}")?;
                if !arguments.is_empty() {
                    formatter.write_str(" ")?;
                    joined(formatter, arguments)?;
                }
                writeln!(formatter)
            }
            Self::CallIf(method, arguments, condition) => {
                write!(formatter, "{indent}{method} ")?;
                joined(formatter, arguments)?;
                writeln!(formatter, " if {condition}")
            }
            Self::Block(method, arguments, statements) => {
                write!(formatter, "{indent}{method}")?;
                if !arguments.is_empty() {
                    formatter.write_str(" ")?;
                    joined(formatter, arguments)?;
                }
                writeln!(formatter, " do")?;
                body(formatter, statements)
            }
            Self::Method(name, statements) => {
                writeln!(formatter, "{indent}def {name}")?;
                body(formatter, statements)
            }
            Self::Class(name, base, statements) => {
                writeln!(formatter, "{indent}class {name} < {base}")?;
                body(formatter, statements)
            }
        }
    }
}

impl Display for Statement {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.write(formatter, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cannot_leave_its_quotes_or_run_code() {
        assert_eq!(text("a \"b\" \\ #{c} #1").to_string(), r##""a \"b\" \\ \#{c} #1""##);
        assert_eq!(Expression::Under("bin", "/a".to_owned()).to_string(), "\"#{bin}/a\"");
    }
}
