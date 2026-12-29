//! The settings of the package managers besides Homebrew and Scoop.

use super::Listing;
use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A pull request that asks another repository to take the files.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PullRequest {
    /// The repository to ask, as `owner/name`, such as `microsoft/winget-pkgs`.
    pub repository: String,
    /// The branch to merge into. The repository's default branch when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// The title. The placeholders are `{name}` and `{version}`. What the package manager's own repository asks for when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Pattern>,
    /// The text. The address of the release when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Pattern>,
    /// Whether it starts as a draft.
    #[serde(default)]
    pub draft: bool,
}

/// A WinGet package that installs what a build makes for Windows: its installer where it has one, and its zip archive.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Winget {
    /// What it says about the application. Its `repository` is your fork of `microsoft/winget-pkgs` when `pull_request` names that one.
    pub listing: Listing,
    /// The package's identifier, such as `Owner.Demo`. Needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Who publishes it. The first part of `id` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// The publisher's web page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher_url: Option<String>,
    /// Where users get help.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub support_url: Option<String>,
    /// The publisher's privacy policy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy_url: Option<String>,
    /// Who wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A short name to install it by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moniker: Option<String>,
    /// The page of the licence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    /// The copyright notice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    /// Words to find it by.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Identifiers of the packages it needs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// The oldest Windows it runs on, such as `10.0.17763.0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_os_version: Option<String>,
    /// What to tell the user after installation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installation_notes: Option<String>,
    /// The language of the texts.
    pub locale: String,
}

impl Default for Winget {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            id: None,
            publisher: None,
            publisher_url: None,
            support_url: None,
            privacy_url: None,
            author: None,
            title: None,
            moniker: None,
            license_url: None,
            copyright: None,
            tags: Vec::new(),
            dependencies: Vec::new(),
            minimum_os_version: None,
            installation_notes: None,
            locale: "en-US".to_owned(),
        }
    }
}

/// A package that a Chocolatey package needs.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChocolateyDependency {
    /// Its identifier.
    pub id: String,
    /// The oldest version that will do, or a range such as `[1.0,2.0)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// A Chocolatey package that installs a build's Windows archive.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Chocolatey {
    /// What it says about the application. It goes to `source` and to no repository.
    pub listing: Listing,
    /// Who wrote the application. Needed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The page of the licence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
    /// The page of the documentation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_url: Option<String>,
    /// Where to report a fault.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bug_tracker_url: Option<String>,
    /// Whether the user has to agree to the licence, which then needs `license_url`.
    pub require_license_acceptance: bool,
    /// The address of an icon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    /// The copyright notice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    /// Words to find it by.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Packages it needs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<ChocolateyDependency>,
    /// The feed to push it to. The key comes from `CHOCOLATEY_API_KEY`, and a feed other than the community's gets it only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
    pub source: String,
}

impl Default for Chocolatey {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            authors: Vec::new(),
            title: None,
            license_url: None,
            docs_url: None,
            bug_tracker_url: None,
            require_license_acceptance: false,
            icon_url: None,
            copyright: None,
            tags: Vec::new(),
            dependencies: Vec::new(),
            source: "https://push.chocolatey.org".to_owned(),
        }
    }
}

/// An Arch Linux package that installs a build's Linux archives. The AUR asks for a name that ends in `-bin`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Aur {
    /// What it says about the application. It goes to `address` unless this names a repository.
    pub listing: Listing,
    /// The git server of the packages, to which the package's name and `.git` are added. The SSH key comes from `AUR_SSH_PRIVATE_KEY`, and is used on another server only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
    pub address: String,
    /// Who maintains the package, each as `Name <address>`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maintainers: Vec<String>,
    /// Who else worked on the package.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contributors: Vec<String>,
    /// Packages it needs. A program that is built for glibc gets `glibc` and `libgcc` by itself, and one that holds C++ needs `libstdc++` here too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<String>,
    /// Packages that add something, each as `name: what for`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub optional_depends: Vec<String>,
    /// Packages it stands in for. The name without `-bin` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provides: Option<Vec<String>>,
    /// Packages it cannot be installed beside. The name without `-bin` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflicts: Option<Vec<String>>,
    /// Installed files that a person edits, from the root and without the first slash.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub backup: Vec<String>,
    /// The number of the package among those of one version.
    pub release: u32,
}

impl Default for Aur {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            address: "ssh://aur@aur.archlinux.org".to_owned(),
            maintainers: Vec::new(),
            contributors: Vec::new(),
            depends: Vec::new(),
            optional_depends: Vec::new(),
            provides: None,
            conflicts: None,
            backup: Vec::new(),
            release: 1,
        }
    }
}

/// A Nix package that installs a build's Linux and macOS archives.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Nix {
    /// What it says about the application.
    pub listing: Listing,
    /// Whether the file goes where nixpkgs keeps it, `pkgs/by-name/de/demo/package.nix`, in place of `pkgs/demo/default.nix`.
    pub by_name: bool,
    /// Packages whose programs it runs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

/// A Flatpak manifest that installs a build's Linux archives.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Flatpak {
    /// What it says about the application.
    pub listing: Listing,
    /// The application's identifier, such as `com.example.Demo`. Needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Who makes it. The owner of the repository when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    /// The runtime.
    pub runtime: String,
    /// The version of the runtime.
    pub runtime_version: String,
    /// The development kit that belongs to the runtime.
    pub sdk: String,
    /// What the sandbox lets it use, as `flatpak build-finish` takes it, such as `--share=network`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
}

impl Default for Flatpak {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            id: None,
            title: None,
            developer: None,
            runtime: "org.freedesktop.Platform".to_owned(),
            runtime_version: "26.08".to_owned(),
            sdk: "org.freedesktop.Sdk".to_owned(),
            permissions: Vec::new(),
        }
    }
}

/// How far a snap is shut off from the system.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Confinement {
    /// It uses only what its plugs allow.
    #[default]
    Strict,
    /// It may use everything. The store has to agree to it.
    Classic,
    /// It may use everything, and what `strict` would refuse is logged.
    Devmode,
}

/// How ready a snap is.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Grade {
    /// Fit for every channel.
    #[default]
    Stable,
    /// Kept out of the channels `stable` and `candidate`.
    Devel,
}

/// A snap of a build's Linux binaries. `build` makes it, and `tap` uploads it to the store.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Snap {
    /// What it says about the application. It goes to the store and to no repository.
    pub listing: Listing,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// How ready it is.
    pub grade: Grade,
    /// How far it is shut off from the system.
    pub confinement: Confinement,
    /// The base system it runs on.
    pub base: String,
    /// The interfaces that its programs use, such as `network`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugs: Vec<String>,
    /// The service that says what the store has.
    pub address: String,
    /// The channels to release it to. It is only attached to the release when there is none. The credentials come from `SNAPCRAFT_STORE_CREDENTIALS`.
    pub channels: Vec<String>,
}

impl Default for Snap {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            title: None,
            grade: Grade::default(),
            confinement: Confinement::default(),
            base: "core24".to_owned(),
            plugs: Vec::new(),
            address: "https://api.snapcraft.io".to_owned(),
            channels: vec!["stable".to_owned()],
        }
    }
}

/// An `AppImage` of a build's first Linux binary, which `build` makes and which is attached to the release.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppImage {
    /// What it says about the application. It goes to no repository.
    pub listing: Listing,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Its icon, a PNG or SVG file from the repository's root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The categories of the menu it belongs in, as the desktop menu specification names them.
    pub categories: Vec<String>,
    /// Whether it runs in a terminal.
    pub terminal: bool,
}

impl Default for AppImage {
    fn default() -> Self {
        Self { listing: Listing::default(), title: None, icon: None, categories: vec!["Utility".to_owned()], terminal: true }
    }
}

/// A `MacPorts` port that installs a build's macOS archives.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct MacPorts {
    /// What it says about the application.
    pub listing: Listing,
    /// The category, which is also the directory the port is in.
    pub category: String,
    /// Who maintains it, each as MacPorts writes one, such as `{@owner example.com:name}` or `openmaintainer`.
    pub maintainers: Vec<String>,
    /// The number of the port among those of one version.
    pub revision: u32,
    /// Ports it needs, as MacPorts writes them, such as `port:git`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

impl Default for MacPorts {
    fn default() -> Self {
        Self {
            listing: Listing::default(),
            category: "sysutils".to_owned(),
            maintainers: vec!["nomaintainer".to_owned()],
            revision: 0,
            depends_on: Vec::new(),
        }
    }
}

/// A kubectl plugin that Krew installs from a build's archives. The build's first binary is the plugin.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Krew {
    /// What it says about the plugin.
    pub listing: Listing,
    /// What the plugin does, in a few words. The description when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    /// What to tell the user after installation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caveats: Option<String>,
}

/// An SDKMAN candidate, whose archives `build` makes in the layout that SDKMAN asks for.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Sdkman {
    /// What it says about the application, of which SDKMAN takes only the build.
    pub listing: Listing,
    /// A release asset that runs on every platform, such as `{name}-{version}.zip`, in place of the archives that `build` makes. The placeholders are `{name}` and `{version}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<Pattern>,
    /// Whether people who name no version get this one.
    pub default: bool,
    /// The service that takes the versions. The account comes from `SDKMAN_VENDOR_EMAIL` and `SDKMAN_VENDOR_PASSWORD`, which another service gets only in a job whose variable `SENDFORTH_REGISTRIES` names its host.
    pub address: String,
}

impl Default for Sdkman {
    fn default() -> Self {
        Self { listing: Listing::default(), asset: None, default: true, address: "https://state.sdkman.io".to_owned() }
    }
}

/// An asdf plugin that installs a build's Linux and macOS archives, which mise reads too. It fills a repository of its own.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Asdf {
    /// What it says about the application. Its `repository` is needed, such as `owner/asdf-demo`.
    pub listing: Listing,
}

/// An alias in a JBang catalogue, beside those that are there.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct JBang {
    /// What it says about the application. Its `build` names a package here, since JBang runs no compiled program.
    pub listing: Listing,
    /// What it runs: the name of a jar or script among the release's assets, such as `demo-{version}.jar`, or coordinates such as `com.example:demo:{version}`. Needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<Pattern>,
    /// The class that starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// The Java version it needs, such as `17+`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java_version: Option<String>,
    /// Options for the Java virtual machine.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub java_options: Vec<String>,
}

/// A GoFish food that installs a build's archives. GoFish is archived, and its last release still reads these files.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GoFish {
    /// What it says about the application.
    pub listing: Listing,
}
