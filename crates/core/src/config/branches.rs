//! The settings of the branches that releases are made from.

use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A branch that releases are made from: its name, or its name with settings.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Branch {
    /// The name, or a glob of names.
    Name(String),
    /// A branch with its own settings.
    Detailed(BranchSettings),
}

/// A branch with its own settings.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BranchSettings {
    /// The name, or a glob of names, in which `*` stays within one part of a name such as `feature/x`.
    pub name: String,
    /// The versions that a maintenance branch may release, as `1.x` or `1.2.x`. The name when that is such a range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d+(\.(\d+|x))?\.x$"))]
    pub range: Option<String>,
    /// What stands after the hyphen in the versions of a branch that releases prereleases: `beta` gives `1.3.0-beta.1`. `{name}` is the branch's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease: Option<Pattern>,
    /// The channel that the branch's versions go to, which is a dist-tag on npm. `latest` is the one of people who ask for none. The first release branch has that one, and every other branch the one with its name, which `{name}` stands for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Pattern>,
    /// The packages that `range` is for, by name or glob. All of them when left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

impl Branch {
    /// The settings, which are all left out for a bare name.
    #[must_use]
    pub fn settings(&self) -> BranchSettings {
        match self {
            Self::Name(name) => BranchSettings { name: name.clone(), range: None, prerelease: None, channel: None, packages: Vec::new() },
            Self::Detailed(settings) => settings.clone(),
        }
    }
}
