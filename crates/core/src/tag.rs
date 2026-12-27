//! Tag names: how a version is written into one and read back out.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// What the JSON Schema accepts as a [`TagFormat`]: `{version}` once, any number of `{name}`, and no other brace.
const SCHEMA_PATTERN: &str = r"^(?:[^{}]|\{name\})*\{version\}(?:[^{}]|\{name\})*$";

/// A tag name with one `{version}` placeholder and an optional `{name}`, such as `{name}-v{version}`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TagFormat(String);

/// A tag format that cannot name a version.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("tag format `{0}` must hold {{version}} exactly once and no placeholder other than {{name}}")]
pub struct TagFormatError(String);

impl TagFormat {
    /// A format that the caller knows holds `{version}` once.
    pub(crate) fn known(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The format as configured.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The tag of `name` at `version`.
    #[must_use]
    pub fn render(&self, name: &str, version: &Version) -> String {
        self.0.replace("{name}", name).replace("{version}", &version.to_string())
    }

    /// Reads the version out of `tag` when it was written by this format for `name`.
    #[must_use]
    pub fn parse(&self, name: &str, tag: &str) -> Option<Version> {
        let filled = self.0.replace("{name}", name);
        let (before, after) = filled.split_once("{version}")?;
        Version::parse(tag.strip_prefix(before)?.strip_suffix(after)?).ok()
    }
}

impl TagFormat {
    /// The part of `tag` that stands where the version goes, whatever it holds.
    pub(crate) fn shape<'a>(&self, name: &str, tag: &'a str) -> Option<&'a str> {
        let filled = self.0.replace("{name}", name);
        let (before, after) = filled.split_once("{version}")?;
        tag.strip_prefix(before)?.strip_suffix(after)
    }

    /// The tag with `text` where the version goes, for a tag that names only part of a version.
    #[must_use]
    pub fn fill(&self, name: &str, text: &str) -> String {
        self.0.replace("{name}", name).replace("{version}", text)
    }
}

impl TryFrom<String> for TagFormat {
    type Error = TagFormatError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let rest = value.replacen("{version}", "", 1).replace("{name}", "");
        if value.contains("{version}") && !rest.contains(['{', '}']) { Ok(Self(value)) } else { Err(TagFormatError(value)) }
    }
}

impl From<TagFormat> for String {
    fn from(value: TagFormat) -> Self {
        value.0
    }
}

impl JsonSchema for TagFormat {
    fn schema_name() -> Cow<'static, str> {
        "TagFormat".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A tag name with one {version} placeholder and an optional {name}.",
            "type": "string",
            "pattern": SCHEMA_PATTERN,
            "examples": ["v{version}", "{name}-v{version}"]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_version_through_each_format() {
        let version = Version::parse("1.2.3-beta.4").unwrap();
        for format in ["v{version}", "{name}-v{version}", "{name}@{version}", "{name}--v{version}", "crates/{name}/v{version}", "{version}"]
        {
            let format = TagFormat::try_from(format.to_owned()).unwrap();
            let tag = format.render("core", &version);
            assert_eq!(format.parse("core", &tag), Some(version.clone()), "{tag}");
        }
    }

    #[test]
    fn does_not_read_another_packages_tag() {
        let format = TagFormat::try_from("{name}-v{version}".to_owned()).unwrap();
        assert_eq!(format.parse("core", "core-extra-v1.0.0"), None);
        assert_eq!(format.parse("core", "v1.0.0"), None);
        assert_eq!(format.parse("core", "core-v1"), None);
    }

    #[test]
    fn the_schema_pattern_accepts_what_the_loader_accepts() {
        let pattern = regex::Regex::new(SCHEMA_PATTERN).unwrap();
        for format in
            ["v{version}", "{name}-v{version}", "v", "{version}{version}", "{tag}{version}", "{name}", "v{version", "{version}-{name}"]
        {
            assert_eq!(pattern.is_match(format), TagFormat::try_from(format.to_owned()).is_ok(), "{format}");
        }
    }
}
