//! The settings of the operation that says which packages a change affects.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Corrections to which packages a changed file affects. Without them it affects the package that holds it and every package that needs that one. A lockfile, a toolchain file or a workspace's manifest affects every package beneath it, and a file that no package holds affects them all unless it is a document.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AffectedSettings {
    /// Globs of files that affect nothing.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    /// Globs of files that affect every package. `ignore` wins over them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub everything: Vec<String>,
}
