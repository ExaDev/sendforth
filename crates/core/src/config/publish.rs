//! The settings of the package registries.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The registries to publish to. A registry that is left out gets nothing.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Publish {
    /// crates.io, or another registry of crates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo: Option<CargoRegistry>,
    /// npm, or another registry with its interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub npm: Option<NpmRegistry>,
    /// PyPI, or another index with its interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub python: Option<PythonIndex>,
    /// Ansible Galaxy, or another server with its interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub galaxy: Option<GalaxyServer>,
}

/// A registry of crates. One other than crates.io gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CargoRegistry {
    /// The address of its sparse index.
    pub index: String,
}

impl Default for CargoRegistry {
    fn default() -> Self {
        Self { index: "https://index.crates.io".to_owned() }
    }
}

/// Who may install an npm package.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    /// Everyone.
    Public,
    /// Those with access to its scope.
    Restricted,
}

/// A registry of npm packages. One other than npm's own gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NpmRegistry {
    /// Its address.
    pub registry: String,
    /// Who may install the packages. What each one's `publishConfig` says when left out, or else the registry's own rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    /// Whether to publish a signed statement of where each package was built.
    pub attestations: bool,
}

impl Default for NpmRegistry {
    fn default() -> Self {
        Self { registry: "https://registry.npmjs.org".to_owned(), access: None, attestations: true }
    }
}

/// An index of Python distributions. One other than PyPI and TestPyPI gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its hosts, with spaces between them.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PythonIndex {
    /// The address that takes uploads.
    pub upload: String,
    /// The address of the simple index, which says what exists.
    pub index: String,
    /// Whether to publish a signed statement of who published each file.
    pub attestations: bool,
}

impl Default for PythonIndex {
    fn default() -> Self {
        Self { upload: "https://upload.pypi.org/legacy/".to_owned(), index: "https://pypi.org/simple".to_owned(), attestations: true }
    }
}

/// A server of Ansible collections and roles. One other than Ansible Galaxy gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GalaxyServer {
    /// Its address.
    pub server: String,
}

impl Default for GalaxyServer {
    fn default() -> Self {
        Self { server: "https://galaxy.ansible.com".to_owned() }
    }
}

impl Publish {
    /// Whether packages of this kind go to a registry.
    #[must_use]
    pub const fn takes(&self, ecosystem: super::Ecosystem) -> bool {
        match ecosystem {
            super::Ecosystem::Cargo => self.cargo.is_some(),
            super::Ecosystem::Npm => self.npm.is_some(),
            super::Ecosystem::Python => self.python.is_some(),
            super::Ecosystem::Galaxy | super::Ecosystem::GalaxyRole => self.galaxy.is_some(),
            _ => false,
        }
    }
}
