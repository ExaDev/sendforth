//! The settings of the steps that carry a plan out: version files, the release commit, the changelog, hooks, builds, the forge release and taps.

use super::{
    AppImage, Asdf, Aur, BuildKind, Chocolatey, Flatpak, GoFish, InstallScripts, JBang, Jvm, Krew, MacPackages, MacPorts, Nix, PullRequest,
    SbomFormat, Sdkman, SelfExtracting, Snap, Upx, WindowsPackages, Winget,
};
use crate::pattern::Pattern;
use crate::plugin::PluginOptions;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A file outside the package's manifest that holds its version.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VersionFile {
    /// The file, from the repository's root.
    pub file: String,
    /// Where the version is, as keys joined with dots, in a TOML, JSON, YAML or XML file. A number picks an entry of a list, and `@name` an XML attribute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// A regular expression whose group `version` is the version, for any other file. Every match is rewritten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

/// What becomes of the rewritten version files.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CommitMode {
    /// They are not committed. The tag goes on the planned commit, and builds rewrite the files in their own checkout.
    #[default]
    TagOnly,
    /// They are committed to the release branch, and the tag goes on that commit.
    Commit,
    /// They are proposed in a pull request, and the tag is made once it has merged.
    PullRequest,
    /// They are committed on top of the planned commit and reached only from the tag, never from the branch.
    Detached,
}

/// How many commits a run makes.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CommitPer {
    /// One for everything.
    #[default]
    Run,
    /// One for each package, in release order.
    Package,
}

/// The release commit.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CommitBack {
    /// What becomes of the rewritten files.
    pub mode: CommitMode,
    /// How many commits a run makes.
    pub per: CommitPer,
    /// The subject, `chore(release): {releases} [skip ci]` when left out, or in the `pull-request` mode the same without the marker, which would stop the checks and the run that tags the merged release. `{releases}` lists what the commit releases, as `name version`, or the version alone when the repository releases one thing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Pattern>,
    /// The branch that releases are made from, where it is one and `branches` names none. The one checked out when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch of the pull request in the `pull-request` mode. For a release branch other than the first, the branch's own name follows after a hyphen.
    pub pull_request_branch: String,
    /// Whether the pull request in the `pull-request` mode is opened as a draft.
    pub draft: bool,
    /// A file, from the repository's root, with a Jinja template that writes the pull request body in place of the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_template: Option<String>,
    /// The labels of that pull request.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The author's name. The one git is configured with when left out, or the CI service's own account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    /// The author's email address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_email: Option<String>,
    /// Globs of files to commit besides those that sendforth rewrites, such as what a hook generates.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl CommitBack {
    /// The subject of a release commit.
    #[must_use]
    pub fn subject(&self) -> Pattern {
        self.message.clone().unwrap_or_else(|| {
            Pattern::known(if self.mode == CommitMode::PullRequest {
                "chore(release): {releases}"
            } else {
                "chore(release): {releases} [skip ci]"
            })
        })
    }
}

impl Default for CommitBack {
    fn default() -> Self {
        Self {
            mode: CommitMode::default(),
            per: CommitPer::default(),
            message: None,
            branch: None,
            pull_request_branch: "sendforth/release".to_owned(),
            draft: false,
            pull_request_template: None,
            labels: Vec::new(),
            author_name: None,
            author_email: None,
            files: Vec::new(),
        }
    }
}

/// The changelog files. A repository has none unless this is set.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Changelog {
    /// The file, from the directory of each package. A group with one tag writes one file at the root.
    pub file: String,
    /// The text at the top of a new file.
    pub title: String,
    /// The headings and the commit types under them, when they differ from those of the release notes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<super::Section>>,
    /// A file, from the repository's root, with a Jinja template that writes each release's section in place of the default. The section starts with a second-level heading that holds the version, by which it is found again. `sendforth schema template` shows what the template can use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

impl Default for Changelog {
    fn default() -> Self {
        Self { file: "CHANGELOG.md".to_owned(), title: "# Changelog".to_owned(), sections: None, template: None }
    }
}

/// Commands to run at points of a release, each by the system's shell in the repository's root. They get the versions in the environment: `SENDFORTH_PLAN` is the plan file, `SENDFORTH_STEP` the operation that runs the command, and for a repository that releases one thing `SENDFORTH_VERSION` and `SENDFORTH_TAG` are its version and tag.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Hooks {
    /// After the version files are rewritten and before the changelog is written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prepared: Vec<String>,
    /// After the changelog is written and before the commit, for example to format it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before_commit: Vec<String>,
    /// Before anything is pushed. A failure stops the release.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before_tag: Vec<String>,
    /// Before the drafted releases are made public. A failure leaves them drafts. `SENDFORTH_CHECKSUMS` is a file that lists the checksum of every file in them, in the form that `sha256sum --check` reads.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before_public: Vec<String>,
    /// After the release is complete. These run again when a release is resumed, so they must be safe to repeat.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<String>,
    /// When a step fails, with the reason in `SENDFORTH_ERROR`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

/// A program that takes part in the steps of a release.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PluginSettings {
    /// The program and its arguments. A program named with a `/` is a file of the repository, by its path from the root.
    #[schemars(length(min = 1))]
    pub command: Vec<String>,
    /// Settings of the plugin's own, which it gets with every call. They are part of the plan file, so a secret belongs in the environment instead.
    #[serde(default, skip_serializing_if = "PluginOptions::is_empty")]
    pub options: PluginOptions,
}

/// A platform to build for: a Rust target triple, or a triple with the runner to use.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BuildTarget {
    /// A Rust target triple, such as `x86_64-unknown-linux-gnu`, built on GitHub's runner for it. `universal-apple-darwin` joins the two macOS targets into one binary.
    Triple(String),
    /// A target with its own settings.
    Detailed(DetailedTarget),
}

/// A platform to build for, with its own settings.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetailedTarget {
    /// The Rust target triple.
    pub target: String,
    /// The label of the CI runner that builds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    /// The binaries to make for it, when they are not those of the other targets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binaries: Vec<String>,
}

impl BuildTarget {
    /// The Rust target triple.
    #[must_use]
    pub fn triple(&self) -> &str {
        match self {
            Self::Triple(triple) => triple,
            Self::Detailed(detailed) => &detailed.target,
        }
    }

    /// The binaries it has instead of the build's.
    #[must_use]
    pub fn binaries(&self) -> &[String] {
        match self {
            Self::Triple(_) => &[],
            Self::Detailed(detailed) => &detailed.binaries,
        }
    }
}

/// An archive format.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ArchiveFormat {
    /// A gzip-compressed tar file.
    #[serde(rename = "tar.gz")]
    TarGz,
    /// A zip file.
    #[serde(rename = "zip")]
    Zip,
    /// No archive: each binary is an asset of its own, with the archive's name and its own name for `{name}`.
    #[serde(rename = "none")]
    None,
}

/// How a build's files are packed.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Archive {
    /// The archive's name without its extension. The placeholders are `{name}`, `{version}`, `{target}`, `{os}` and `{arch}`.
    pub name: Pattern,
    /// The format. A zip file for Windows and `tar.gz` elsewhere when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<ArchiveFormat>,
    /// Whether the archive holds one directory with the archive's name, and the files in it.
    pub directory: bool,
    /// Files to add to the binaries, from the repository's root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl Default for Archive {
    fn default() -> Self {
        Self { name: Pattern::known("{name}-v{version}-{target}"), format: None, directory: true, files: Vec::new() }
    }
}

/// A Linux package format.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LinuxFormat {
    /// Debian and Ubuntu.
    Deb,
    /// Fedora, RHEL and openSUSE.
    Rpm,
    /// Alpine.
    Apk,
}

/// A file that a package or an image holds besides the binaries.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstalledFile {
    /// The file, from the repository's root.
    pub source: String,
    /// The absolute path it is installed at.
    pub destination: String,
    /// Its permissions, in octal.
    #[serde(default = "readable")]
    pub mode: String,
    /// Whether a person edits it, so that an upgrade of a Linux package keeps their version.
    #[serde(default)]
    pub config: bool,
}

fn readable() -> String {
    "644".to_owned()
}

/// Linux packages of a build's binaries.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinuxPackages {
    /// The formats to make.
    pub formats: Vec<LinuxFormat>,
    /// The package's name. The build's name when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Who to contact about the package, as `Name <address>`.
    pub maintainer: String,
    /// Packages it needs, by format-independent name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<String>,
    /// The absolute paths of the binaries that do not go into `/usr/bin`, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub locations: BTreeMap<String, String>,
    /// Files it installs besides the binaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<InstalledFile>,
    /// A shell script to run after installation, from the repository's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_install: Option<String>,
    /// A shell script to run before removal, from the repository's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_remove: Option<String>,
}

/// Something compiled for several platforms.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Build {
    /// The package whose version the build has. Needed only when the repository releases several things and none has the build's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// The tool that compiles it.
    pub kind: BuildKind,
    /// The platforms.
    pub targets: Vec<BuildTarget>,
    /// The binaries. One with the build's name when left out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub binaries: Vec<String>,
    /// The directory to build in, from the repository's root. The package's own when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// What the build starts from, from its directory: the script for the kinds `bun` and `deno`, which is `index.ts` or `main.ts` when left out, and the spec file for `source-rpm`. `{name}` stands for the binary, and the other placeholders are those of the archive's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<Pattern>,
    /// Cargo features or Go build tags to turn on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Arguments to add to the tool's own. The placeholders are those of the archive's name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<Pattern>,
    /// Environment variables for the tool. The placeholders are those of the archive's name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, Pattern>,
    /// The commands of the `command` kind, which write their results to the directory in `SENDFORTH_OUTPUT`. For the kinds that make a Java application, what compiles it first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub run: Vec<String>,
    /// The application, for the kinds `jlink`, `jpackage` and `native-image`.
    pub jvm: Jvm,
    /// Compression of the programs with UPX. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upx: Option<Upx>,
    /// How the files are packed.
    pub archive: Archive,
    /// An archive that unpacks itself, besides the plain one. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_extracting: Option<SelfExtracting>,
    /// Linux packages to make from the Linux targets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linux: Option<LinuxPackages>,
    /// Installers to make from the macOS targets, and how their binaries are signed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos: Option<MacPackages>,
    /// The installer to make from the Windows targets, and how their binaries are signed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsPackages>,
    /// Scripts that install the programs from the archives of the release, for people whose package manager does not have them. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_scripts: Option<InstallScripts>,
    /// Formats of the list of components to attach for each target. Only `cargo`, `go` and `maturin` builds have one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sbom: Vec<SbomFormat>,
}

/// The release on the forge.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ForgeRelease {
    /// Whether to make one. The tag is made either way.
    pub enabled: bool,
    /// The title. The placeholders are `{name}`, `{version}` and `{tag}`.
    pub title: Pattern,
    /// Whether the release stays a draft until `finalise` has checked every asset.
    pub draft: bool,
    /// Globs of files to attach, from the repository's root, besides what the builds make.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<String>,
    /// An archive of the source to attach. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<super::SourceArchive>,
    /// The checksums to publish.
    pub checksums: Checksums,
    /// Moving tags to keep on the newest release of each version line. Only actions have one when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moving_tags: Option<Vec<MovingTag>>,
    /// Whether to tell the issues and pull requests in a release that it is out.
    pub comment: bool,
    /// Labels to put on them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Whether to open an issue when a release fails, and to close it when one succeeds.
    pub failure_issue: bool,
    /// The title of the milestone to close with each release, such as `{tag}`. The placeholders are `{name}`, `{version}` and `{tag}`. None is closed when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub milestone: Option<Pattern>,
}

impl Default for ForgeRelease {
    fn default() -> Self {
        Self {
            enabled: true,
            title: Pattern::known("{tag}"),
            draft: true,
            assets: Vec::new(),
            source: None,
            checksums: Checksums::default(),
            moving_tags: None,
            comment: false,
            labels: Vec::new(),
            failure_issue: false,
            milestone: None,
        }
    }
}

/// How checksums are published.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Checksums {
    /// One `SHA256SUMS` file for the release.
    #[default]
    One,
    /// A `.sha256` file beside each asset.
    Each,
    /// Both.
    Both,
}

/// A tag that moves to the newest release of its line.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MovingTag {
    /// `v1`, with a forge release of its own that always describes the newest version.
    Major,
    /// `v1.2`.
    Minor,
}

/// The files to write for package managers.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Taps {
    /// Homebrew formulae, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub formula: BTreeMap<String, Formula>,
    /// Homebrew casks, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cask: BTreeMap<String, Cask>,
    /// Scoop manifests, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub scoop: BTreeMap<String, Scoop>,
    /// WinGet packages, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub winget: BTreeMap<String, Winget>,
    /// Chocolatey packages, by identifier.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub chocolatey: BTreeMap<String, Chocolatey>,
    /// Arch Linux packages, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub aur: BTreeMap<String, Aur>,
    /// Nix packages, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub nix: BTreeMap<String, Nix>,
    /// Flatpak manifests, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub flatpak: BTreeMap<String, Flatpak>,
    /// Snaps, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub snap: BTreeMap<String, Snap>,
    /// `AppImage` files, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub appimage: BTreeMap<String, AppImage>,
    /// `MacPorts` ports, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub macports: BTreeMap<String, MacPorts>,
    /// kubectl plugins, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub krew: BTreeMap<String, Krew>,
    /// SDKMAN candidates, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sdkman: BTreeMap<String, Sdkman>,
    /// asdf plugins, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub asdf: BTreeMap<String, Asdf>,
    /// JBang aliases, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub jbang: BTreeMap<String, JBang>,
    /// GoFish foods, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gofish: BTreeMap<String, GoFish>,
}

/// What every package manager says about an application.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Listing {
    /// The build it installs. The one with the same name, with or without `-bin`, or else the only one when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// One sentence about it. The manifest's description when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its web page. The repository when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Its licence, as an SPDX expression. The manifest's when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// The repository to commit to, as `owner/name`. This one when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// The directory in that repository. The package manager's usual one when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// The pull request that takes the files on to somebody else's repository, from a branch of `repository`, which is your fork of it. The files are committed to `repository` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequest>,
}

/// A Homebrew formula that installs a build's archives.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Formula {
    /// What it says about the application.
    pub listing: Listing,
    /// Formulae it needs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// The service to run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<Service>,
    /// What `brew test` runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test: Option<FormulaTest>,
    /// What to tell the user after installation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caveats: Option<String>,
}

/// A Homebrew service.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// The program and its arguments. `{bin}`, `{etc}` and `{var}` stand for Homebrew's directories.
    pub run: Vec<String>,
    /// Whether to start it again when it stops.
    #[serde(default)]
    pub keep_alive: bool,
    /// Whether it must run as root.
    #[serde(default)]
    pub require_root: bool,
    /// A comment above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// What `brew test` runs.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FormulaTest {
    /// The binary and its arguments.
    pub run: Vec<String>,
    /// Text that its output, errors included, must hold.
    pub output: String,
    /// The exit status it must have.
    #[serde(default)]
    pub status: u8,
}

/// A Homebrew cask that installs a macOS application or package.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Cask {
    /// What it says about the application.
    pub listing: Listing,
    /// The release asset to install, when it is one file for every Mac. The placeholders are `{name}` and `{version}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<Pattern>,
    /// The release asset for Macs with Apple silicon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_arm: Option<Pattern>,
    /// The release asset for Macs with an Intel processor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_intel: Option<Pattern>,
    /// The application's display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The application bundle to install, such as `Demo.app`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The installer package to run, such as `Demo.pkg`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
    /// Command-line programs to link, from the download's root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub binaries: Vec<String>,
    /// The identifiers of installer packages to remove on uninstall.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pkgutil: Vec<String>,
    /// The oldest macOS release it runs on, such as `sonoma`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos: Option<String>,
    /// Files that `brew uninstall --zap` removes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub zap: Vec<String>,
}

/// A Scoop manifest that installs a build's Windows archives.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Scoop {
    /// What it says about the application.
    pub listing: Listing,
}
