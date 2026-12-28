//! The operations and the values they take and return, read from their JSON Schemas, for the languages whose packages are written here.

use crate::code::Type;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth::operation::{ALL, COMMON};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Everything that a package offers.
#[derive(Debug, Default)]
pub struct Model {
    /// The operations, in the order of [`ALL`].
    pub operations: Vec<Operation>,
    /// The types of their outputs and of what those hold, by name.
    pub shapes: BTreeMap<String, Shape>,
    /// The types that only inputs use, by name.
    pub inputs: BTreeMap<String, Shape>,
}

/// One operation.
#[derive(Debug)]
pub struct Operation {
    /// Its name.
    pub name: &'static str,
    /// What it does.
    pub about: &'static str,
    /// What it takes, required fields first.
    pub input: Vec<Field>,
    /// The name of the type of its input.
    pub input_name: String,
    /// The type of its output.
    pub output: Type,
}

/// A type with a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// What it is.
    pub about: String,
    /// What it holds.
    pub kind: Kind,
}

/// What a named type holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Another type under a name of its own.
    Alias(Type),
    /// One of these texts, each with what it means.
    Choices(Vec<(String, String)>),
    /// These fields.
    Record(Vec<Field>),
}

/// A field of a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// Its name in JSON.
    pub key: String,
    /// What it is.
    pub about: String,
    /// Its type.
    pub kind: Type,
    /// Whether it is always there.
    pub required: bool,
}

fn about(schema: &Value) -> String {
    schema.get("description").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Puts a named type with those there are, unless it is there.
fn add(shapes: &mut BTreeMap<String, Shape>, name: &str, shape: Shape) -> Result<()> {
    if let Some(known) = shapes.get(name) {
        ensure!(*known == shape, "two operations give the name `{name}` to different types; rename one of the Rust types");
        return Ok(());
    }
    shapes.insert(name.to_owned(), shape);
    Ok(())
}

/// Whether every value that a schema in `root` allows is text.
fn is_text(root: &Value, schema: &Value) -> bool {
    let named = schema.get("$ref").and_then(Value::as_str).and_then(|name| root.pointer(name.strip_prefix('#')?));
    named.is_some_and(|schema| is_text(root, schema))
        || schema.get("enum").is_some()
        || schema.get("type").is_some_and(|kind| kind == "string")
}

/// The type that a schema in `root` describes. Its objects and choices have names, so they are only referred to here.
fn kind(root: &Value, schema: &Value) -> Result<Type> {
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        return Ok(Type::Own(name.rsplit('/').next().unwrap_or(name).to_owned()));
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        let is_nothing = |option: &&Value| option.get("type").is_some_and(|kind| kind == "null");
        let (nothing, others): (Vec<&Value>, Vec<&Value>) = options.iter().partition(is_nothing);
        return match others.as_slice() {
            [only] if !nothing.is_empty() => Ok(Type::Maybe(Box::new(kind(root, only)?))),
            // Text of one kind or another is text. Anything else has no single type.
            several if several.iter().all(|option| is_text(root, option)) => Ok(Type::Text),
            _ => Ok(Type::Any),
        };
    }
    let single = |name: &str| -> Result<Type> {
        Ok(match name {
            "string" => Type::Text,
            "integer" => Type::Number,
            "boolean" => Type::Flag,
            "array" => Type::List(Box::new(kind(root, schema.get("items").context("a list says nothing of its entries")?)?)),
            "object" => match schema.get("additionalProperties") {
                Some(values @ Value::Object(_)) => Type::Map(Box::new(kind(root, values)?)),
                _ => Type::Map(Box::new(Type::Any)),
            },
            other => bail!("the packages have no type for `{other}`"),
        })
    };
    match schema.get("type") {
        Some(Value::String(name)) => single(name),
        Some(Value::Array(names)) => {
            match names.iter().filter_map(Value::as_str).filter(|name| *name != "null").collect::<Vec<_>>().as_slice() {
                [name] => Ok(Type::Maybe(Box::new(single(name)?))),
                _ => bail!("a value has several types: {schema}"),
            }
        }
        _ => bail!("a value has no type: {schema}"),
    }
}

/// The fields of an object, required ones first.
fn fields(root: &Value, schema: &Value) -> Result<Vec<Field>> {
    let empty = Map::new();
    let properties = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let mut fields = properties
        .iter()
        .map(|(key, value)| {
            let kind = kind(root, value).with_context(|| format!("the field `{key}`"))?;
            Ok(Field { key: key.clone(), about: about(value), kind, required: required.contains(&key.as_str()) })
        })
        .collect::<Result<Vec<_>>>()?;
    fields.sort_by_key(|field| !field.required);
    Ok(fields)
}

/// The type that a schema with a name describes.
fn shape(root: &Value, schema: &Value) -> Result<Shape> {
    let held = if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
        let constant = |option: &Value| Some((option.get("const")?.as_str()?.to_owned(), about(option)));
        match options.iter().map(constant).collect::<Option<Vec<_>>>() {
            Some(choices) => Kind::Choices(choices),
            None => Kind::Record(variants(root, options)?),
        }
    } else if schema.get("properties").is_some() {
        Kind::Record(fields(root, schema)?)
    } else if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        Kind::Choices(values.iter().filter_map(Value::as_str).map(|value| (value.to_owned(), String::new())).collect())
    } else {
        Kind::Alias(kind(root, schema)?)
    };
    Ok(Shape { about: about(schema), kind: held })
}

/// The type that holds the values of both. Text of one kind or another is text.
fn joined(root: &Value, one: &Type, other: &Type) -> Option<Type> {
    let is_text = |kind: &Type| match kind {
        Type::Text => true,
        Type::Own(name) => is_text(root, &json!({ "$ref": format!("#/$defs/{name}") })),
        _ => false,
    };
    match (one, other) {
        _ if one == other => Some(one.clone()),
        (Type::Maybe(one), Type::Maybe(other)) => joined(root, one, other).map(|kind| Type::Maybe(Box::new(kind))),
        (Type::Maybe(one), other) | (other, Type::Maybe(one)) => joined(root, one, other).map(|kind| Type::Maybe(Box::new(kind))),
        (Type::List(one), Type::List(other)) => joined(root, one, other).map(|kind| Type::List(Box::new(kind))),
        (Type::Map(one), Type::Map(other)) => joined(root, one, other).map(|kind| Type::Map(Box::new(kind))),
        _ => (is_text(one) && is_text(other)).then_some(Type::Text),
    }
}

/// One record for the variants of an object, which a field tells apart. A field that not all of them have is not always there.
fn variants(root: &Value, options: &[Value]) -> Result<Vec<Field>> {
    let mut all: Vec<(Field, usize)> = Vec::new();
    for option in options {
        for mut field in fields(root, option)? {
            let constant = option.pointer(&format!("/properties/{}/const", field.key)).and_then(Value::as_str);
            if let Some(constant) = constant {
                let meaning = about(option);
                field.about = format!("`{constant}`: {meaning}");
            }
            match all.iter_mut().find(|(known, _)| known.key == field.key) {
                Some((known, seen)) => {
                    let kind = joined(root, &known.kind, &field.kind);
                    known.kind = kind.with_context(|| format!("the variants of an object give `{}` different types", field.key))?;
                    if constant.is_some() {
                        known.about = format!("{}\n{}", known.about, field.about);
                    }
                    known.required &= field.required;
                    *seen += 1;
                }
                None => all.push((field, 1)),
            }
        }
    }
    let finish = |(mut field, seen): (Field, usize)| {
        if seen < options.len() {
            field.required = false;
            if !matches!(field.kind, Type::Maybe(_)) {
                field.kind = Type::Maybe(Box::new(field.kind));
            }
        }
        field
    };
    let mut fields: Vec<Field> = all.into_iter().map(finish).collect();
    fields.sort_by_key(|field| !field.required);
    Ok(fields)
}

/// Reads one side of an operation: adds the types that the schema names, and returns the name of the whole.
fn read(schema: &Value, shapes: &mut BTreeMap<String, Shape>) -> Result<String> {
    for (name, named) in schema.get("$defs").and_then(Value::as_object).into_iter().flatten() {
        add(shapes, name, shape(schema, named).with_context(|| format!("the type `{name}`"))?)?;
    }
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        return Ok(name.rsplit('/').next().unwrap_or(name).to_owned());
    }
    let title = schema.get("title").and_then(Value::as_str).context("the type has no name")?;
    add(shapes, title, shape(schema, schema).with_context(|| format!("the type `{title}`"))?)?;
    Ok(title.to_owned())
}

/// Reads every operation.
///
/// # Errors
///
/// Fails when a schema holds something that the packages have no type for.
pub fn model() -> Result<Model> {
    let mut model = Model::default();
    for operation in ALL {
        let mut whole = || -> Result<()> {
            let output = read((operation.output_schema)().as_value(), &mut model.shapes)?;
            let schema = (operation.input_schema)();
            let input = read(schema.as_value(), &mut model.inputs)?;
            let input_fields = fields(schema.as_value(), schema.as_value())?;
            model.operations.push(Operation {
                name: operation.name,
                about: operation.about,
                input: input_fields,
                input_name: input,
                output: Type::Own(output),
            });
            Ok(())
        };
        whole().with_context(|| format!("the operation `{}`", operation.name))?;
    }
    for name in model.inputs.keys() {
        ensure!(!model.shapes.contains_key(name), "`{name}` names both an input and an output; rename one of the Rust types");
    }
    Ok(model)
}

/// What every operation takes besides its own input: the JSON name, the type and what it is for.
pub fn common() -> impl Iterator<Item = Field> {
    COMMON.into_iter().map(|(key, kind, about)| Field {
        key: key.to_owned(),
        about: about.to_owned(),
        kind: if kind == "boolean" { Type::Flag } else { Type::Text },
        required: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_kinds_of_text_are_text_and_nothing_else_is_joined() {
        let root = json!({ "$defs": { "Pattern": { "type": "string" }, "Size": { "type": "integer" } } });
        let own = |name: &str| Type::Own(name.to_owned());
        let map = |kind| Type::Map(Box::new(kind));
        assert_eq!(joined(&root, &own("Pattern"), &Type::Text), Some(Type::Text));
        assert_eq!(joined(&root, &map(Type::Text), &map(own("Pattern"))), Some(map(Type::Text)));
        assert_eq!(joined(&root, &own("Pattern"), &Type::Maybe(Box::new(own("Pattern")))), Some(Type::Maybe(Box::new(own("Pattern")))));
        assert_eq!(joined(&root, &own("Size"), &Type::Text), None);
    }
}
