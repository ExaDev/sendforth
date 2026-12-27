//! How types that check their own text cross into other languages: as that text.

use crate::pattern::Pattern;
use crate::tag::TagFormat;
use boltffi::{CustomTypeConversionError, custom_type};
use semver::Version;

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
