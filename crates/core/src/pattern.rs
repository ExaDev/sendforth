//! Names with placeholders.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// A name in which words between braces stand for values.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pattern(String);

/// A placeholder that nothing gives a value to.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{pattern}` holds `{{{placeholder}}}`, which has no value here; the placeholders are {known}")]
pub struct UnknownPlaceholder {
    pattern: String,
    placeholder: String,
    known: String,
}

impl Pattern {
    /// The pattern `text`.
    #[must_use]
    pub fn known(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The pattern as it is written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Replaces each `{word}` with its value. A brace that starts no word stands for itself.
    ///
    /// # Errors
    ///
    /// Fails when the pattern holds a word that `values` does not.
    pub fn render(&self, values: &[(&str, &str)]) -> Result<String, UnknownPlaceholder> {
        let mut text = String::with_capacity(self.0.len());
        let mut rest = self.0.as_str();
        while let Some((before, after)) = rest.split_once('{') {
            text.push_str(before);
            let word =
                after.split_once('}').filter(|(word, _)| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            let Some((word, following)) = word else {
                text.push('{');
                rest = after;
                continue;
            };
            let value = values.iter().find(|(name, _)| *name == word).ok_or_else(|| UnknownPlaceholder {
                pattern: self.0.clone(),
                placeholder: word.to_owned(),
                known: values.iter().map(|(name, _)| format!("{{{name}}}")).collect::<Vec<_>>().join(", "),
            })?;
            text.push_str(value.1);
            rest = following;
        }
        text.push_str(rest);
        Ok(text)
    }
}

impl JsonSchema for Pattern {
    fn schema_name() -> Cow<'static, str> {
        "Pattern".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string", "description": "A name in which words between braces stand for values." })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_replaced_once_and_unknown_ones_refused() {
        let render = |text: &str| Pattern::known(text).render(&[("name", "{version}"), ("version", "1.0.0")]);
        assert_eq!(render("{name}-v{version}").unwrap(), "{version}-v1.0.0");
        assert_eq!(render("a { b {} ${HOME}").unwrap(), "a { b {} ${HOME}");
        assert!(render("{nmae}").unwrap_err().to_string().contains("{name}, {version}"));
    }
}
