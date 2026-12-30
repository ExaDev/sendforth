//! The settings of the updates of what a repository depends on.

use super::Ecosystem;
use crate::pattern::Pattern;
use crate::version::Bump;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Which dependencies to keep up to date, and how. A kind of dependency that is left out is never touched, so a repository without this table gets no updates.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// The actions and reusable workflows that workflows and actions use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<UpdateRules>,
    /// Crates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo: Option<UpdateRules>,
    /// npm packages, with npm, pnpm, Yarn or Bun, whichever the lockfile belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub npm: Option<UpdateRules>,
    /// Python distributions, with uv or Poetry, whichever the lockfile belongs to, and the exact versions in requirements files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub python: Option<UpdateRules>,
    /// Go modules. A new major version is another module with other import paths, so it is never taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub go: Option<UpdateRules>,
    /// The plugins from other repositories and from npm in a Claude Code marketplace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_plugin: Option<UpdateRules>,
    /// Versions in other places, such as a tool that a workflow installs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<Pin>,
    /// How many days old a version must be before it is taken. Most malicious versions are found and removed sooner. A version whose registry does not say when it was published is never old enough. The age of an action, and of a plugin from a git repository, counts from its release on GitHub or from the commit that its tag leads to, whichever is later, because a tag can be moved to another commit. That does not protect against someone who moves a tag and forges the time of the commit. Only an immutable release does, whose tag cannot move.
    pub minimum_age: u32,
    /// Updates that arrive together, by name. An update goes into the first group that matches it, in the order of their names, and one that matches none arrives alone.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, UpdateGroup>,
    /// How an update arrives.
    pub delivery: Delivery,
    /// What the names of the pull requests' branches start with. No one else may use such a name.
    pub branch_prefix: String,
    /// The most pull requests to have open at once.
    pub limit: u32,
    /// The labels of the pull requests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The type of the commits. It decides whether an update releases anything, by the same rules as every other commit.
    pub commit_type: String,
    /// The scope of the commits. None when empty.
    pub commit_scope: String,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            action: None,
            cargo: None,
            npm: None,
            python: None,
            go: None,
            claude_plugin: None,
            pins: Vec::new(),
            minimum_age: 7,
            groups: BTreeMap::new(),
            delivery: Delivery::default(),
            branch_prefix: "sendforth/update".to_owned(),
            limit: 10,
            labels: Vec::new(),
            commit_type: "chore".to_owned(),
            commit_scope: "deps".to_owned(),
        }
    }
}

impl Updates {
    /// The rules for dependencies of this kind, or `None` when they are left alone.
    #[must_use]
    pub const fn rules(&self, ecosystem: Ecosystem) -> Option<&UpdateRules> {
        match ecosystem {
            Ecosystem::Action => self.action.as_ref(),
            Ecosystem::Cargo => self.cargo.as_ref(),
            Ecosystem::Npm => self.npm.as_ref(),
            Ecosystem::Python => self.python.as_ref(),
            Ecosystem::Go => self.go.as_ref(),
            Ecosystem::ClaudePlugin => self.claude_plugin.as_ref(),
            Ecosystem::Maven
            | Ecosystem::Dart
            | Ecosystem::Cocoapods
            | Ecosystem::Jsr
            | Ecosystem::ClaudeMarketplace
            | Ecosystem::Galaxy
            | Ecosystem::GalaxyRole
            | Ecosystem::Generic => None,
        }
    }
}

/// How updates arrive.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Delivery {
    /// Each in a pull request of its own, which later runs keep up to date.
    #[default]
    PullRequest,
    /// As commits on the branch.
    Commit,
}

/// Which updates of one kind of dependency to take.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateRules {
    /// Globs of the names to update. Every one when empty. An action's name is its repository.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// What not to take. It wins over `include`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<IgnoredUpdate>,
    /// The sizes of update to take. Below 1.0.0 a new minor version counts as major, because package managers read it so.
    pub bumps: Vec<Bump>,
    /// How many days old a version must be, in place of the setting for every kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_age: Option<u32>,
    /// Globs of names whose versions are taken at any age, such as your own packages.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trusted: Vec<String>,
    /// When to change the range in a manifest.
    pub ranges: RangePolicy,
    /// Whether to renew everything else that a lockfile holds too, as one update.
    pub refresh_lockfile: bool,
    /// Whether to replace the tag of an action or a plugin with the commit it leads to, and keep the version beside it.
    pub pin: bool,
    /// The address of the registry to ask for versions: a sparse index of crates, an npm registry, a simple index of Python distributions or a Go module proxy. The public one when left out. The package manager keeps to its own configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// The environment variable holding the credential for `registry`, which may not be a forge token. The host must be public or listed in `SENDFORTH_REGISTRIES`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    /// The user name for basic authentication against `registry`. When left out, the credential is sent as a bearer token (or raw token for Cargo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The environment variable holding the user name for basic authentication against `registry`, in place of `username`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username_env: Option<String>,
    /// The type of the commits that update only this kind, in place of the setting for every kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_type: Option<String>,
}

impl Default for UpdateRules {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            ignore: Vec::new(),
            bumps: vec![Bump::Patch, Bump::Minor, Bump::Major],
            minimum_age: None,
            trusted: Vec::new(),
            ranges: RangePolicy::default(),
            refresh_lockfile: false,
            pin: true,
            registry: None,
            token_env: None,
            username: None,
            username_env: None,
            commit_type: None,
        }
    }
}

/// Updates that are not taken. A condition that is left out matches every update of the name.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IgnoredUpdate {
    /// A glob of names.
    pub name: String,
    /// The versions, as a range such as `>=2` or `>=1.4, <1.6`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<String>,
    /// The sizes of update.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bumps: Vec<Bump>,
}

/// When an update changes the range in a manifest.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RangePolicy {
    /// When it does not allow the new version. Otherwise only the lockfile changes.
    #[default]
    WhenNeeded,
    /// Every time, so that the manifest names the version that was tested.
    Always,
    /// Never. Only versions that the ranges allow are taken.
    Never,
}

/// Updates that arrive together. A condition that is left out matches every update.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UpdateGroup {
    /// The kinds of dependency.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ecosystems: Vec<Ecosystem>,
    /// Globs of names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// Globs of names that are not in the group although `names` matches them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
    /// The sizes of update.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bumps: Vec<Bump>,
}

/// A version that no manifest holds.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// The file, from the repository's root.
    pub file: String,
    /// A regular expression whose group `version` is the version. Every match is rewritten.
    pub pattern: String,
    /// The kind of dependency, which says whom to ask for versions and which rules hold. For the kind `action` it is the tags of a repository on GitHub, which need not hold an action.
    pub ecosystem: Ecosystem,
    /// The name it has there.
    pub name: String,
    /// The download address for the pinned version, with `{version}` and `{name}` placeholders. When set, its SHA-256 digest is fetched and rewritten in the same change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<Pattern>,
    /// A regular expression whose group `digest` is the hexadecimal SHA-256 digest to rewrite when `url` is set. When left out, `pattern` must hold the group `digest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest_pattern: Option<String>,
}
