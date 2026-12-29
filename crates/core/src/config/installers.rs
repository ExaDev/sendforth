//! The settings of the installers that a build makes for macOS and Windows, of the signatures inside them, and of the list of what a build is made of.

use super::InstalledFile;
use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A file that installs programs on macOS.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MacFormat {
    /// An installer package, which puts the binaries in place.
    Pkg,
    /// A disk image that holds the binaries and the files of the archive.
    Dmg,
}

/// Who vouches for a macOS program.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MacSignature {
    /// Nobody. The binaries stay as the compiler made them.
    #[default]
    None,
    /// Nobody, but the binaries are signed again without a certificate, which gives them their entitlements.
    AdHoc,
    /// The holder of a Developer ID certificate. The job needs the certificate in `APPLE_CERTIFICATE_P12`, encoded as Base64, and its password in `APPLE_CERTIFICATE_PASSWORD`. A `pkg` also needs an installer certificate, in the same file or in `APPLE_INSTALLER_CERTIFICATE_P12` with the password in `APPLE_INSTALLER_CERTIFICATE_PASSWORD`.
    DeveloperId,
}

/// What a build makes for macOS besides its archive, and how its binaries are signed.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct MacPackages {
    /// The formats to make.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<MacFormat>,
    /// What macOS knows the installed package by, such as `com.example.demo`. A `pkg` needs one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// The directory that a `pkg` installs the binaries into.
    pub install_location: String,
    /// Files that a `pkg` installs besides the binaries.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<InstalledFile>,
    /// A script that a `pkg` runs before installation, from the repository's root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pre_install: Option<String>,
    /// A script that a `pkg` runs after installation, from the repository's root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_install: Option<String>,
    /// Who signs the binaries and the formats.
    pub signature: MacSignature,
    /// The entitlements file of each binary that has one, by the binary's name, from the repository's root.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub entitlements: BTreeMap<String, String>,
    /// Whether to have Apple notarise the result, so that macOS opens it without a warning. The job needs a key of App Store Connect in `APPLE_NOTARY_KEY`, its id in `APPLE_NOTARY_KEY_ID` and the issuer in `APPLE_NOTARY_ISSUER_ID`.
    pub notarise: bool,
}

impl Default for MacPackages {
    fn default() -> Self {
        Self {
            formats: Vec::new(),
            identifier: None,
            install_location: "/usr/local/bin".to_owned(),
            files: Vec::new(),
            pre_install: None,
            post_install: None,
            signature: MacSignature::default(),
            entitlements: BTreeMap::new(),
            notarise: false,
        }
    }
}

/// What a build makes for Windows besides its archive, and how its files are signed.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct WindowsPackages {
    /// The installer to make. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msi: Option<Msi>,
    /// Commands that sign a file in place, such as one that runs `signtool`. They run for each binary before it is packed and for the installer, with the path in `SENDFORTH_FILE`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sign: Vec<String>,
}

/// A Windows Installer file, which the WiX Toolset makes. The runner needs the `wix` command.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Msi {
    /// The GUID that Windows knows the product by in every version. A new version replaces the installed one only when both have the same.
    #[schemars(regex(pattern = r"^[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}$"))]
    pub upgrade_code: String,
    /// Who makes the product.
    pub manufacturer: String,
    /// The product's name, and that of its directory in `Program Files`. The build's name when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether to add the directory to the `PATH` of every user.
    #[serde(default = "yes")]
    pub path: bool,
    /// Files to install beside the binaries, from the repository's root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Your own WiX source to use in place of the one that sendforth writes, from the repository's root. It gets the variables `Version`, `Binary` for the first binary and `Binaries` for the directory with all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// WiX extensions that your own source needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
}

const fn yes() -> bool {
    true
}

/// Scripts that install the programs of a build for one user, from the archives of the release: one for the shells of Linux and macOS and one for PowerShell, for those of the systems that the build has targets for. `sendforth install-scripts` writes them once every archive is there, because they hold its digest. Each installs the version that it belongs to.
///
/// They are files of the release, so the forge has them at an address that stays the same, such as `https://github.com/example/demo/releases/latest/download/install.sh`. In a repository that releases several things, that leads to the script of whichever release the forge calls the latest.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InstallScripts {
    /// The name of both files, which end in `.sh` and `.ps1`. The placeholder is `{name}`, for the build.
    pub name: Pattern,
    /// The environment variable that names another directory to install into. That of a build called `demo` is `DEMO_INSTALL_DIR` when left out. Without it the programs go into `~/.local/bin`, and on Windows into a directory with the build's name in `%LOCALAPPDATA%\Programs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[A-Za-z_][A-Za-z0-9_]*$"))]
    pub variable: Option<String>,
}

impl Default for InstallScripts {
    fn default() -> Self {
        Self { name: Pattern::known("install"), variable: None }
    }
}

/// A format for the list of the components in a build.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SbomFormat {
    /// SPDX, as JSON.
    Spdx,
    /// CycloneDX, as JSON.
    Cyclonedx,
}

impl SbomFormat {
    /// The end of the file's name.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Spdx => ".spdx.json",
            Self::Cyclonedx => ".cdx.json",
        }
    }
}
