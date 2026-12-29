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
    /// Maven Central.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maven: Option<MavenCentral>,
    /// pub.dev, or another repository of Dart packages with its interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dart: Option<DartRepository>,
    /// A repository of podspecs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cocoapods: Option<SpecsRepository>,
    /// JSR, or another registry with its interface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jsr: Option<JsrRegistry>,
    /// The proxy that Go modules are downloaded from. It takes a version from its tag as soon as it is asked for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub go: Option<GoProxy>,
}

/// A registry of crates. One other than crates.io gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CargoRegistry {
    /// The address of its sparse index.
    pub index: String,
    /// Features passed to `cargo package --features` when packing crates.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Whether to pass `--all-features` to `cargo package`.
    pub all_features: bool,
    /// Whether to pass `--no-verify` to `cargo package`.
    pub no_verify: bool,
}

impl Default for CargoRegistry {
    fn default() -> Self {
        Self { index: "https://index.crates.io".to_owned(), features: Vec::new(), all_features: false, no_verify: false }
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

/// Maven Central, through its Publisher Portal. Another portal gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct MavenCentral {
    /// The address of the portal, which takes uploads.
    pub portal: String,
    /// The address that packages are downloaded from, which says what exists.
    pub repository: String,
    /// Arguments that `pack` adds to Maven's or Gradle's, such as `-Prelease`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
}

impl Default for MavenCentral {
    fn default() -> Self {
        Self {
            portal: "https://central.sonatype.com".to_owned(),
            repository: "https://repo1.maven.org/maven2".to_owned(),
            arguments: Vec::new(),
        }
    }
}

/// A repository of Dart packages. One other than pub.dev gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DartRepository {
    /// Its address.
    pub server: String,
}

impl Default for DartRepository {
    fn default() -> Self {
        Self { server: "https://pub.dev".to_owned() }
    }
}

/// A git repository of podspecs. CocoaPods' own, the trunk, takes no new versions since 2 December 2026.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecsRepository {
    /// The repository, as `owner/name` on the forge that hosts this one. The token comes from `SENDFORTH_TAP_TOKEN`, which a forge other than GitHub gets only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
    pub repository: String,
}

/// A registry with the interface of JSR. One other than JSR gets a credential only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct JsrRegistry {
    /// Its address.
    pub registry: String,
    /// Whether to publish a signed statement of where each package was built.
    pub attestations: bool,
    /// Whether to publish a package although JSR cannot tell the types of all its exports without running a compiler.
    pub allow_slow_types: bool,
}

impl Default for JsrRegistry {
    fn default() -> Self {
        Self { registry: "https://jsr.io".to_owned(), attestations: true, allow_slow_types: false }
    }
}

/// A proxy of Go modules.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GoProxy {
    /// Its address.
    pub proxy: String,
}

impl Default for GoProxy {
    fn default() -> Self {
        Self { proxy: "https://proxy.golang.org".to_owned() }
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
            super::Ecosystem::Maven => self.maven.is_some(),
            super::Ecosystem::Dart => self.dart.is_some(),
            super::Ecosystem::Cocoapods => self.cocoapods.is_some(),
            super::Ecosystem::Jsr => self.jsr.is_some(),
            super::Ecosystem::Go => self.go.is_some(),
            _ => false,
        }
    }
}
