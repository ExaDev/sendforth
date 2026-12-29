//! The parts of shell, PowerShell, Tcl, Lua and Nix that package manager files need, as data that writes itself.

/// A language to write in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// Bash, and what is written without a list or a table is for any POSIX shell.
    Shell,
    /// PowerShell.
    PowerShell,
    /// Tcl, as MacPorts reads it.
    Tcl,
    /// Lua.
    Lua,
    /// Nix.
    Nix,
}

/// A value.
#[derive(Clone, Debug)]
pub enum Value {
    /// A text, which is quoted so that nothing in it is run.
    Text(String),
    /// A name, a number or an expression, which is written as it is.
    Code(String),
    /// Several values of a text joined into one.
    Joined(Vec<Value>),
    /// A list.
    List(Vec<Value>),
    /// Keys and their values.
    Table(Vec<(String, Value)>),
}

/// A statement.
#[derive(Clone, Debug)]
pub enum Statement {
    /// Gives a name a value.
    Assign(String, Value),
    /// A command and its arguments.
    Call(String, Vec<Value>),
    /// Statements between an opening and a closing line.
    Block(String, Vec<Statement>, &'static str),
    /// Several such blocks after one another, each with its opening line, and one line that closes the last.
    Chain(Vec<(String, Vec<Statement>)>, &'static str),
    /// A comment.
    Comment(String),
    /// An empty line.
    Gap,
}

/// A text value.
pub fn text(value: impl Into<String>) -> Value {
    Value::Text(value.into())
}

/// A value that is written as it is.
pub fn code(value: impl Into<String>) -> Value {
    Value::Code(value.into())
}

/// A list of texts.
pub fn texts<T: AsRef<str>>(values: impl IntoIterator<Item = T>) -> Value {
    Value::List(values.into_iter().map(|value| text(value.as_ref())).collect())
}

/// Puts a backslash before each character that `special` names.
fn escaped(value: &str, special: &[char]) -> String {
    let mut text = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\n' => text.push_str("\\n"),
            _ => {
                text.extend(special.contains(&character).then_some('\\'));
                text.push(character);
            }
        }
    }
    text
}

impl Language {
    const fn comment(self) -> &'static str {
        if matches!(self, Self::Lua) { "--" } else { "#" }
    }

    const fn indent(self) -> &'static str {
        if matches!(self, Self::Nix) { "  " } else { "    " }
    }

    /// A text between quotes, in which nothing has a meaning.
    fn quote(self, value: &str) -> String {
        match self {
            Self::Shell => format!("'{}'", value.replace('\'', "'\\''")),
            // PowerShell ends a text at a curly quote too.
            Self::PowerShell => {
                let doubled = |sign: char| ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'].contains(&sign).then_some(sign);
                format!("'{}'", value.chars().flat_map(|sign| doubled(sign).into_iter().chain([sign])).collect::<String>())
            }
            Self::Tcl => format!("\"{}\"", escaped(value, &['\\', '"', '$', '[', ']', '{', '}'])),
            Self::Lua => format!("\"{}\"", escaped(value, &['\\', '"'])),
            Self::Nix => format!("\"{}\"", escaped(value, &['\\', '"']).replace("${", "\\${")),
        }
    }

    fn value(self, value: &Value, depth: usize) -> String {
        match value {
            Value::Text(text) => self.quote(text),
            Value::Code(code) => code.clone(),
            Value::Joined(parts) => {
                let between = match self {
                    Self::Shell | Self::Tcl => "",
                    Self::PowerShell | Self::Nix => " + ",
                    Self::Lua => " .. ",
                };
                parts.iter().map(|part| self.value(part, depth)).collect::<Vec<_>>().join(between)
            }
            Value::List(values) => {
                let (open, between, close) = match self {
                    Self::Shell => ("(", " ", ")"),
                    Self::PowerShell => ("@(", ", ", ")"),
                    Self::Tcl => ("", " ", ""),
                    Self::Lua => ("{ ", ", ", " }"),
                    Self::Nix => ("[ ", " ", " ]"),
                };
                let values: Vec<String> = values.iter().map(|value| self.value(value, depth)).collect();
                format!("{open}{}{close}", values.join(between))
            }
            Value::Table(entries) => self.table(entries, depth),
        }
    }

    fn table(self, entries: &[(String, Value)], depth: usize) -> String {
        let (inner, outer) = (self.indent().repeat(depth + 1), self.indent().repeat(depth));
        let entry = |(key, value): &(String, Value)| {
            let value = self.value(value, depth + 1);
            match self {
                Self::Shell => format!("{inner}[{key}]={value}\n"),
                Self::PowerShell => format!("{inner}{key} = {value}\n"),
                Self::Tcl => format!("{key} {value}"),
                Self::Lua if key.is_empty() => format!("{inner}{value},\n"),
                Self::Lua => format!("{inner}{key} = {value},\n"),
                Self::Nix => format!("{inner}{key} = {value};\n"),
            }
        };
        let entries: Vec<String> = entries.iter().map(entry).collect();
        match self {
            // The rest of a Tcl command goes on after a backslash.
            Self::Tcl => entries.join(&format!(" \\\n{inner}")),
            Self::Shell => format!("(\n{}{outer})", entries.concat()),
            Self::PowerShell => format!("@{{\n{}{outer}}}", entries.concat()),
            Self::Lua | Self::Nix => format!("{{\n{}{outer}}}", entries.concat()),
        }
    }

    fn statement(self, statement: &Statement, depth: usize, into: &mut String) {
        let indent = self.indent().repeat(depth);
        let line = match statement {
            Statement::Gap => String::new(),
            Statement::Comment(comment) => {
                comment.lines().map(|line| format!("{indent}{} {line}", self.comment())).collect::<Vec<_>>().join("\n")
            }
            Statement::Assign(name, value) => {
                let value = self.value(value, depth);
                match self {
                    Self::Shell => format!("{indent}{name}={value}"),
                    Self::PowerShell => format!("{indent}${name} = {value}"),
                    // MacPorts lines the values of a file up.
                    Self::Tcl => format!("{indent}{name:<19} {value}"),
                    Self::Lua => format!("{indent}{name} = {value}"),
                    Self::Nix => format!("{indent}{name} = {value};"),
                }
            }
            Statement::Call(name, arguments) => {
                let arguments = arguments.iter().map(|argument| self.value(argument, depth));
                format!("{indent}{}", std::iter::once(name.clone()).chain(arguments).collect::<Vec<_>>().join(" "))
            }
            Statement::Block(open, statements, close) => {
                into.push_str(&format!("{indent}{open}\n"));
                statements.iter().for_each(|statement| self.statement(statement, depth + 1, into));
                format!("{indent}{close}")
            }
            Statement::Chain(blocks, close) => {
                for (open, statements) in blocks {
                    into.push_str(&format!("{indent}{open}\n"));
                    statements.iter().for_each(|statement| self.statement(statement, depth + 1, into));
                }
                format!("{indent}{close}")
            }
        };
        into.push_str(&line);
        into.push('\n');
    }

    /// The text of a value inside a statement.
    #[must_use]
    pub fn expression(self, value: &Value) -> String {
        self.value(value, 0)
    }

    /// The text of a file with these statements.
    #[must_use]
    pub fn write(self, statements: &[Statement]) -> String {
        let mut text = String::new();
        statements.iter().for_each(|statement| self.statement(statement, 0, &mut text));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A text with the characters that mean something in one of the languages.
    const HOSTILE: &str = "a 'b' \"c\" \\ $HOME ${x} $(id) [id] {d} `id` #{e} %s";

    #[test]
    fn a_text_cannot_leave_its_quotes() {
        for (language, written) in [
            (Language::Shell, r#"'a '\''b'\'' "c" \ $HOME ${x} $(id) [id] {d} `id` #{e} %s'"#),
            (Language::PowerShell, r#"'a ''b'' "c" \ $HOME ${x} $(id) [id] {d} `id` #{e} %s'"#),
            (Language::Tcl, r#""a 'b' \"c\" \\ \$HOME \$\{x\} \$(id) \[id\] \{d\} `id` #\{e\} %s""#),
            (Language::Lua, r#""a 'b' \"c\" \\ $HOME ${x} $(id) [id] {d} `id` #{e} %s""#),
            (Language::Nix, r#""a 'b' \"c\" \\ $HOME \${x} $(id) [id] {d} `id` #{e} %s""#),
        ] {
            assert_eq!(language.value(&text(HOSTILE), 0), written, "{language:?}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_shell_reads_back_the_text_that_was_written() {
        let script = Language::Shell.write(&[
            Statement::Assign("list".to_owned(), texts([HOSTILE, "second"])),
            Statement::Call("printf".to_owned(), vec![text("%s|"), code("\"${list[@]}\"")]),
        ]);
        let output = Command::new("bash").args(["-c", &script]).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("{HOSTILE}|second|"));
    }

    #[test]
    fn tables_and_blocks_are_indented_in_every_language() {
        let table = || Value::Table(vec![("k".to_owned(), text("v")), ("l".to_owned(), texts(["w"]))]);
        let write = |language: Language| language.write(&[Statement::Assign("t".to_owned(), table())]);
        assert_eq!(write(Language::Lua), "t = {\n    k = \"v\",\n    l = { \"w\" },\n}\n");
        assert_eq!(write(Language::Nix), "t = {\n  k = \"v\";\n  l = [ \"w\" ];\n};\n");
        assert_eq!(write(Language::PowerShell), "$t = @{\n    k = 'v'\n    l = @('w')\n}\n");
        assert_eq!(write(Language::Tcl), "t                   k \"v\" \\\n    l \"w\"\n");
        let call = |name: &str| vec![Statement::Call(name.to_owned(), Vec::new())];
        let block = Statement::Block("f() {".to_owned(), call("true"), "}");
        assert_eq!(Language::Shell.write(&[block]), "f() {\n    true\n}\n");
        let chain = Statement::Chain(vec![("if a; then".to_owned(), call("b")), ("else".to_owned(), call("c"))], "fi");
        assert_eq!(Language::Shell.write(&[chain]), "if a; then\n    b\nelse\n    c\nfi\n");
        assert_eq!(Language::PowerShell.expression(&text("a\u{2019}b")), "'a\u{2019}\u{2019}b'");
    }
}
