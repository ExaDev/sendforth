//! How types that check their own text cross into other languages: as that text.

use crate::pattern::Pattern;
use crate::plugin::PluginOptions;
use crate::tag::TagFormat;
use boltffi::{CustomTypeConversionError, custom_type};
use semver::Version;
use serde_json::{Map, Value};

custom_type!(
    // A semantic version, such as `1.2.3-beta.1`.
    pub SemanticVersion,
    remote = Version,
    repr = String,
    into_ffi = |version: &Version| version.to_string(),
    try_from_ffi = |text: String| Version::parse(&text).map_err(|_| CustomTypeConversionError),
);

custom_type!(
    // A tag name with one `{version}` placeholder and an optional `{name}`.
    pub TagPattern,
    remote = TagFormat,
    repr = String,
    into_ffi = |format: &TagFormat| format.as_str().to_owned(),
    try_from_ffi = |text: String| TagFormat::try_from(text).map_err(|_| CustomTypeConversionError),
);

custom_type!(
    // A name in which words between braces stand for values.
    pub NamePattern,
    remote = Pattern,
    repr = String,
    into_ffi = |pattern: &Pattern| pattern.as_str().to_owned(),
    try_from_ffi = |text: String| Ok::<_, CustomTypeConversionError>(Pattern::known(&text)),
);

custom_type!(
    // The settings that a plugin defines for itself, as a JSON object.
    pub PluginSettingsObject,
    remote = PluginOptions,
    repr = String,
    into_ffi = |options: &PluginOptions| Value::Object(options.clone().into()).to_string(),
    try_from_ffi = |text: String| serde_json::from_str::<Map<String, Value>>(&text).map(PluginOptions::from).map_err(|_| CustomTypeConversionError),
);
