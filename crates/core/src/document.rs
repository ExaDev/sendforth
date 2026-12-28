//! JSON, TOML, YAML and XML files as one kind of tree that knows where each value stands in the text, so that one value can be replaced and everything else kept as its author wrote it.

use jsonc_parser::ast;
use quick_xml::events::Event;
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use serde_saphyr::Spanned;
use std::fmt;
use std::ops::Range;

/// A file that does not parse.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {problem}")]
pub struct DocumentError {
    path: String,
    problem: String,
}

/// One value of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Where the value stands, with its quotes. `None` for one that has no text of its own.
    span: Option<Range<usize>>,
    /// The values in it: by key, or by number for a list.
    children: Vec<(String, Node)>,
}

impl Node {
    /// The first value with this key. A YAML file of several documents is read as one, with the keys of the first document before those of the next.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.children.iter().find(|(name, _)| name == key).map(|(_, node)| node)
    }

    /// The entries under this key in each of the YAML documents that has it.
    pub fn each(&self, key: &str) -> impl Iterator<Item = (&str, &Self)> {
        self.entries().filter(move |(name, _)| *name == key).flat_map(|(_, node)| node.entries())
    }

    /// The value at the end of these keys.
    #[must_use]
    pub fn at(&self, keys: &[&str]) -> Option<&Self> {
        keys.iter().try_fold(self, |node, key| node.get(key))
    }

    /// The keys and values in it.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &Self)> {
        self.children.iter().map(|(key, node)| (key.as_str(), node))
    }
}

/// A file's text, the tree in it, and the replacements to make.
#[derive(Clone, Debug)]
pub struct Document {
    text: String,
    root: Node,
    json: bool,
    edits: Vec<(Range<usize>, String)>,
}

impl Document {
    /// Whether [`Document::read`] reads files with this name.
    #[must_use]
    pub fn reads(path: &str) -> bool {
        format(path).is_some()
    }

    /// Reads a file in the format its extension names.
    ///
    /// # Errors
    ///
    /// Fails when the text does not parse or the format is none of the four.
    pub fn read(path: &str, text: &str) -> Result<Self, DocumentError> {
        let failed = |problem: String| DocumentError { path: path.to_owned(), problem };
        let root = match format(path) {
            Some(Format::Json) => json(text).map_err(failed)?,
            Some(Format::Toml) => toml(text).map_err(failed)?,
            Some(Format::Yaml) => yaml(text).map_err(failed)?,
            Some(Format::Xml) => xml(text).map_err(failed)?,
            None => return Err(failed("only JSON, TOML, YAML and XML files have keys; use `pattern` for this one".to_owned())),
        };
        Ok(Self { text: text.to_owned(), root, json: format(path) == Some(Format::Json), edits: Vec::new() })
    }

    /// The tree.
    #[must_use]
    pub const fn root(&self) -> &Node {
        &self.root
    }

    /// The text of a scalar, without its quotes.
    #[must_use]
    pub fn scalar(&self, node: &Node) -> Option<&str> {
        let raw = self.text.get(node.span.clone().filter(|_| node.children.is_empty())?)?;
        // A value can end in a quote of its own, as a Python requirement with a marker does.
        let inside = |quote: &str| raw.strip_prefix(quote)?.strip_suffix(quote);
        Some(["\"\"\"", "'''", "\"", "'"].into_iter().find_map(inside).unwrap_or(raw))
    }

    /// Where the text that [`Document::scalar`] gives stands in the file.
    #[must_use]
    pub fn place(&self, node: &Node) -> Option<Range<usize>> {
        let (span, text) = (node.span.clone()?, self.scalar(node)?);
        let quotes = (span.len() - text.len()) / 2;
        Some(span.start + quotes..span.end - quotes)
    }

    /// Writes `value` in place of a scalar, in the quotes it had. `value` must need no escapes, which holds for versions and version ranges.
    pub fn replace(&mut self, node: &Node, value: &str) {
        let Some(span) = node.span.clone() else { return };
        let raw = self.text.get(span.clone()).unwrap_or_default();
        let quote = raw.chars().next().filter(|first| matches!(first, '"' | '\'')).map(String::from).unwrap_or_default();
        let new = format!("{quote}{value}{quote}");
        if raw != new {
            self.edits.push((span, new));
        }
    }

    /// Sets a string in a JSON object: in place when the key exists, and otherwise after the key `after`, indented as that one is.
    pub fn set(&mut self, object: &Node, key: &str, after: &str, value: &str) {
        if let Some(existing) = object.get(key) {
            self.replace(existing, value);
            return;
        }
        let places = object.get(after).and_then(|node| node.span.clone()).zip(object.span.clone());
        let Some((neighbour, object)) = places.filter(|_| self.json) else { return };
        let start = object.start + 1;
        let inside = self.text.get(start..neighbour.start).unwrap_or_default();
        // The space before the neighbour's own key.
        let before = inside.rfind(&format!("\"{after}\"")).and_then(|key| inside.get(..key)).unwrap_or_default();
        let space = before.get(before.trim_end().len()..).unwrap_or_default().to_owned();
        self.edits.push((neighbour.end..neighbour.end, format!(",{space}\"{key}\": \"{value}\"")));
    }

    /// The text with every replacement made.
    #[must_use]
    pub fn finish(mut self) -> String {
        self.edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        self.edits.dedup();
        for (span, new) in self.edits {
            self.text.replace_range(span, &new);
        }
        self.text
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Toml,
    Yaml,
    Xml,
}

fn format(path: &str) -> Option<Format> {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit('.').next()? {
        "json" | "jsonc" | "json5" | "webmanifest" => Some(Format::Json),
        "toml" => Some(Format::Toml),
        "yaml" | "yml" => Some(Format::Yaml),
        "xml" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "nuspec" | "plist" | "wxs" | "xcprivacy" => Some(Format::Xml),
        "lock" if name == "bun.lock" => Some(Format::Json),
        "lock" if matches!(name, "Cargo.lock" | "uv.lock" | "poetry.lock") => Some(Format::Toml),
        _ => None,
    }
}

fn json(text: &str) -> Result<Node, String> {
    fn node(value: &ast::Value<'_>) -> Node {
        let (range, children) = match value {
            ast::Value::Object(object) => {
                let entries = object.properties.iter().map(|property| (property.name.as_str().to_owned(), node(&property.value)));
                (object.range, entries.collect())
            }
            ast::Value::Array(array) => {
                (array.range, array.elements.iter().enumerate().map(|(index, element)| (index.to_string(), node(element))).collect())
            }
            ast::Value::StringLit(literal) => (literal.range, Vec::new()),
            ast::Value::NumberLit(literal) => (literal.range, Vec::new()),
            ast::Value::BooleanLit(literal) => (literal.range, Vec::new()),
            ast::Value::NullKeyword(literal) => (literal.range, Vec::new()),
        };
        Node { span: Some(range.start..range.end), children }
    }
    let parsed = jsonc_parser::parse_to_ast(text, &jsonc_parser::CollectOptions::default(), &jsonc_parser::ParseOptions::default());
    parsed.map_err(|error| error.to_string())?.value.as_ref().map(node).ok_or_else(|| "the file is empty".to_owned())
}

fn toml(text: &str) -> Result<Node, String> {
    fn scalar(value: &toml_edit::Value) -> Node {
        let children = match value {
            toml_edit::Value::Array(array) => {
                array.iter().enumerate().map(|(index, element)| (index.to_string(), scalar(element))).collect()
            }
            toml_edit::Value::InlineTable(table) => table.iter().map(|(key, element)| (key.to_owned(), scalar(element))).collect(),
            _ => Vec::new(),
        };
        Node { span: value.span(), children }
    }
    fn table(entries: &toml_edit::Table) -> Vec<(String, Node)> {
        entries.iter().map(|(key, entry)| (key.to_owned(), item(entry))).collect()
    }
    fn item(entry: &toml_edit::Item) -> Node {
        match entry {
            toml_edit::Item::None => Node { span: None, children: Vec::new() },
            toml_edit::Item::Value(value) => scalar(value),
            toml_edit::Item::Table(entries) => Node { span: None, children: table(entries) },
            toml_edit::Item::ArrayOfTables(tables) => Node {
                span: None,
                children: tables
                    .iter()
                    .enumerate()
                    .map(|(index, entries)| (index.to_string(), Node { span: None, children: table(entries) }))
                    .collect(),
            },
        }
    }
    let document = toml_edit::Document::parse(text).map_err(|error| error.to_string())?;
    Ok(Node { span: None, children: table(document.as_table()) })
}

fn yaml(text: &str) -> Result<Node, String> {
    let documents: Vec<Spanned<Yaml>> = serde_saphyr::from_multiple(text).map_err(|error| error.to_string())?;
    let mut documents: Vec<Node> = documents.into_iter().map(Node::from).collect();
    Ok(match documents.len() {
        1 => documents.remove(0),
        _ => Node { span: None, children: documents.into_iter().flat_map(|document| document.children).collect() },
    })
}

/// A YAML value, of which only the shape matters: a scalar's text is read from its place in the file.
enum Yaml {
    Scalar,
    Map(Vec<(String, Spanned<Yaml>)>),
    List(Vec<Spanned<Yaml>>),
}

impl<'de> Deserialize<'de> for Yaml {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Shape;
        impl<'de> Visitor<'de> for Shape {
            type Value = Yaml;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a value")
            }

            fn visit_bool<E>(self, _: bool) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_i128<E>(self, _: i128) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_u128<E>(self, _: u128) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_str<E>(self, _: &str) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_bytes<E>(self, _: &[u8]) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_none<E>(self) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_unit<E>(self) -> Result<Yaml, E> {
                Ok(Yaml::Scalar)
            }

            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Yaml, D::Error> {
                Yaml::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut elements: A) -> Result<Yaml, A::Error> {
                let mut list = Vec::new();
                while let Some(element) = elements.next_element()? {
                    list.push(element);
                }
                Ok(Yaml::List(list))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Yaml, A::Error> {
                let mut map = Vec::new();
                while let Some(entry) = entries.next_entry()? {
                    map.push(entry);
                }
                Ok(Yaml::Map(map))
            }
        }
        deserializer.deserialize_any(Shape)
    }
}

impl From<Spanned<Yaml>> for Node {
    fn from(value: Spanned<Yaml>) -> Self {
        let place = value.defined.span();
        let start = place.byte_offset().and_then(|start| usize::try_from(start).ok());
        let length = place.byte_len().and_then(|length| usize::try_from(length).ok());
        let children = match value.value {
            Yaml::Scalar => Vec::new(),
            Yaml::Map(entries) => entries.into_iter().map(|(key, entry)| (key, entry.into())).collect(),
            Yaml::List(elements) => elements.into_iter().enumerate().map(|(index, element)| (index.to_string(), element.into())).collect(),
        };
        Self { span: start.zip(length).map(|(start, length)| start..start + length), children }
    }
}

fn xml(text: &str) -> Result<Node, String> {
    let mut reader = quick_xml::Reader::from_str(text);
    let position = |reader: &quick_xml::Reader<&[u8]>| usize::try_from(reader.buffer_position()).map_err(|error| error.to_string());
    let mut open = vec![(String::new(), Node { span: None, children: Vec::new() })];
    loop {
        let start = position(&reader)?;
        let event = reader.read_event().map_err(|error| error.to_string())?;
        let end = position(&reader)?;
        let (empty, name) = match &event {
            Event::Start(tag) => (false, tag.name()),
            Event::Empty(tag) => (true, tag.name()),
            Event::Text(_) | Event::CData(_) => {
                let source = text.get(start..end).unwrap_or_default();
                let trimmed = source.trim();
                if let Some((_, element)) = open.last_mut().filter(|(_, element)| !trimmed.is_empty() && element.span.is_none()) {
                    let from = start + (source.len() - source.trim_start().len());
                    element.span = Some(from..from + trimmed.len());
                }
                continue;
            }
            Event::End(_) => {
                if let Some((name, element)) = open.pop()
                    && let Some((_, parent)) = open.last_mut()
                {
                    parent.children.push((name, element));
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let name = name.0.to_owned();
        let element = Node { span: None, children: attributes(text, start..end) };
        if empty {
            if let Some((_, parent)) = open.last_mut() {
                parent.children.push((name, element));
            }
        } else {
            open.push((name, element));
        }
    }
    if open.len() > 1 { Err("an element is not closed".to_owned()) } else { open.pop().map(|(_, root)| root).ok_or_else(String::new) }
}

/// The attributes of the tag that stands at `tag`, each named with `@`.
fn attributes(text: &str, tag: Range<usize>) -> Vec<(String, Node)> {
    let mut found = Vec::new();
    let mut at = tag.start;
    while let Some(rest) = text.get(at..tag.end)
        && let Some((before, after)) = rest.split_once('=')
        && let Some(name) = before.split_whitespace().next_back()
    {
        let value = at + before.len() + 1 + (after.len() - after.trim_start().len());
        let Some(quote) = text.get(value..tag.end).and_then(|value| value.chars().next()) else { break };
        let Some(length) = text.get(value + 1..tag.end).and_then(|value| value.find(quote)) else { break };
        found.push((format!("@{name}"), Node { span: Some(value..value + length + 2), children: Vec::new() }));
        at = value + length + 2;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(path: &str, text: &str, keys: &[&str]) -> String {
        let mut document = Document::read(path, text).unwrap_or_else(|error| panic!("{error}"));
        let node = document.root().at(keys).cloned().unwrap_or_else(|| panic!("{path} has no {keys:?}"));
        document.replace(&node, "2.0.0");
        document.finish()
    }

    #[test]
    fn a_value_is_replaced_and_everything_else_kept() {
        for (path, before, keys, after) in [
            (
                "a.json",
                "{\n\t\"b\" : {\"c\": [1, \"1.0.0\"]}, \"d\": 1\n}\n",
                &["b", "c", "1"][..],
                "{\n\t\"b\" : {\"c\": [1, \"2.0.0\"]}, \"d\": 1\n}\n",
            ),
            ("a.jsonc", "{ // why\n\"v\": \"1.0.0\", }", &["v"], "{ // why\n\"v\": \"2.0.0\", }"),
            ("a.toml", "[a.b] # why\nv = '1.0.0' # é\nw = 1\n", &["a", "b", "v"], "[a.b] # why\nv = '2.0.0' # é\nw = 1\n"),
            ("a.toml", "[[p]]\nv='1'\n[[p]]\nd = { v = \"1.0.0\" }", &["p", "1", "d", "v"], "[[p]]\nv='1'\n[[p]]\nd = { v = \"2.0.0\" }"),
            (
                "a.yaml",
                "# é\na:\n  - b: x\n    v: 1.0  # why\nc: |\n  text\n",
                &["a", "0", "v"],
                "# é\na:\n  - b: x\n    v: 2.0.0  # why\nc: |\n  text\n",
            ),
            ("a.yml", "v: \"1.0.0\"\n", &["v"], "v: \"2.0.0\"\n"),
            ("a.yml", "---\na: é\n---\nv: 1.0.0\n", &["v"], "---\na: é\n---\nv: 2.0.0\n"),
            (
                "a.xml",
                "<?xml version=\"1.0\"?>\n<p a='1'>\n <v> 1.0.0 </v><w/></p>",
                &["p", "v"],
                "<?xml version=\"1.0\"?>\n<p a='1'>\n <v> 2.0.0 </v><w/></p>",
            ),
            ("a.csproj", "<P><Q R = \"x\" V=\"1.0.0\"/></P>", &["P", "Q", "@V"], "<P><Q R = \"x\" V=\"2.0.0\"/></P>"),
        ] {
            assert_eq!(set(path, before, keys), after, "{path}");
        }
        assert!(Document::read("a.txt", "").is_err() && Document::read("a.xml", "<a>").is_err() && Document::read("a.json", "{").is_err());
    }

    #[test]
    fn a_missing_key_is_added_beside_another() {
        let mut document = Document::read("a.json", "{\"a\": 1, \"ref\": \"x\"}").unwrap();
        let root = document.root().clone();
        document.set(&root, "sha", "ref", "y");
        assert_eq!(document.finish(), "{\"a\": 1, \"ref\": \"x\", \"sha\": \"y\"}");

        let mut document = Document::read("a.json", "{\n    \"name\": \"x\",\n    \"b\": 1\n}").unwrap();
        let root = document.root().clone();
        document.set(&root, "version", "name", "1.0.0");
        assert_eq!(document.finish(), "{\n    \"name\": \"x\",\n    \"version\": \"1.0.0\",\n    \"b\": 1\n}");
    }
}
