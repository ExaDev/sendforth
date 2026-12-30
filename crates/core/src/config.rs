//! The configuration every file format, preset and language binding loads into.
//!
//! These types are the single definition: the JSON Schema, the TypeScript types and the loader's errors all derive from them.

use crate::tag::TagFormat;
use crate::version::Bump;
use globset::Glob;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use std::borrow::Cow;
use std::collections::BTreeMap;

mod affected;
mod announce;
mod branches;
mod build;
mod forge;
mod images;
mod installers;
mod issues;
mod managers;
mod publish;
mod signing;
mod steps;
mod stores;
mod update;
pub use affected::*;
pub use announce::*;
pub use branches::*;
pub use build::*;
pub use forge::*;
pub use images::*;
pub use installers::*;
pub use issues::*;
pub use managers::*;
pub use publish::*;
pub use signing::*;
pub use steps::*;
pub use stores::*;
pub use update::*;

/// The file extensions of formats that hold data, in the order the search tries them.
pub const DATA_EXTENSIONS: &[&str] = &["json", "jsonc", "yaml", "yml", "toml"];

/// The file extensions of scripts that a JavaScript runtime evaluates, in the order the search tries them, after every data format.
pub const SCRIPT_EXTENSIONS: &[&str] = &["js", "ts", "cjs", "mjs", "cts", "mts"];

/// Every file name the search tries after the manifests, in order, relative to the repository's root.
#[must_use]
pub fn file_names() -> Vec<String> {
    let every = || DATA_EXTENSIONS.iter().chain(SCRIPT_EXTENSIONS);
    let mut names = Vec::new();
    for stem in [".sendforthrc", ".config/sendforthrc"] {
        names.push(stem.to_owned());
        names.extend(every().map(|extension| format!("{stem}.{extension}")));
    }
    for stem in [".sendforth.config", "sendforth.config"] {
        names.extend(every().map(|extension| format!("{stem}.{extension}")));
    }
    names.extend(DATA_EXTENSIONS.iter().map(|extension| format!("sendforth.{extension}")));
    names
}

/// The whole configuration. Every setting has a default, so an empty file is valid.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "sendforth configuration")]
pub struct Config {
    /// The JSON Schema this file follows. Editors read it; sendforth ignores it.
    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Configurations this one builds on. A later one overrides an earlier one, and this file overrides them all. Tables merge key by key; any other value is replaced.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extends: Vec<Preset>,
    /// The service that hosts the repository.
    pub forge: ForgeSettings,
    /// The branches that releases are made from. Any branch when left out. On another branch than these there is nothing to release.
    ///
    /// Release branches come in the order in which a change reaches people: each may only release versions below the ones that the next has released. A branch with a `prerelease` releases prereleases, and one with a `range` or a name such as `1.x` or `1.2.x` releases further versions of an older line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<Branch>,
    /// How commits turn into versions.
    pub versioning: Versioning,
    /// How commit messages are read.
    pub commits: CommitSettings,
    /// Whether files in `.changeset` say what to release.
    pub change_files: ChangeFiles,
    /// Issues, and the branches that people work on them in.
    pub issues: Issues,
    /// Which changed files make a commit count towards a release.
    pub user_facing: UserFacing,
    /// Whether to check the public API of Rust library crates against their last release with `cargo-semver-checks`.
    pub semver_check: SemverCheck,
    /// What the release notes hold.
    pub notes: Notes,
    /// Whether to find packages from the manifests in the repository. On unless `packages` names some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discover: Option<bool>,
    /// Globs of directories whose manifests are not packages, in addition to test, fixture, example and vendored directories.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    /// Packages by name. An entry for a package that discovery also finds changes that package's settings.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub packages: BTreeMap<String, PackageSettings>,
    /// Packages that share versions, by group name. A package belongs to at most one group; a package in none is independent.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, Group>,
    /// Corrections to the dependencies between packages that sendforth reads from their manifests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<DependencyRule>,
    /// The tag format of every package that sets none. Defaults to `v{version}` when the repository releases one thing and `{name}-v{version}` when it releases several, with `{name}--v{version}` for a Claude Code plugin and `<directory>/v{version}` for a Go module below the root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<TagFormat>,
    /// The release commit.
    pub commit: CommitBack,
    /// The changelog files. None when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changelog: Option<Changelog>,
    /// Commands to run at points of a release.
    pub hooks: Hooks,
    /// Programs that take part in the steps of a release, in the order they are asked. Where a hook is a command that works or fails, a plugin gets the plan as data and answers with data: it can raise a version, refuse a release, add notes and files, and say what it did or would do.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSettings>,
    /// What to compile, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub build: BTreeMap<String, Build>,
    /// The container images to make from the builds, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub images: BTreeMap<String, Image>,
    /// How files and images are signed.
    pub sign: Signing,
    /// The release on the forge.
    pub release: ForgeRelease,
    /// The registries that packages are published to.
    pub publish: Publish,
    /// The package manager files to write for each release.
    pub taps: Taps,
    /// Which packages a pull request affects.
    pub affected: AffectedSettings,
    /// The updates of what the repository depends on.
    pub update: Updates,
    /// Servers to copy the files of each release to, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub uploads: BTreeMap<String, Store>,
    /// Where each release is announced.
    pub announce: Announcements,
    /// Builds between releases.
    pub unreleased: Unreleased,
}

impl Config {
    /// Whether to look for packages of this kind.
    #[must_use]
    pub fn looks_for(&self, ecosystem: Ecosystem) -> bool {
        let named = |(key, settings): (&String, &PackageSettings)| settings.is_for(key, ecosystem);
        !ecosystem.is_asked_for() || self.publish.takes(ecosystem) || self.packages.iter().any(named)
    }
}

/// A configuration to build on.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Preset {
    /// A file in this repository, relative to the file that names it.
    File(String),
    /// A file in another repository, at one commit.
    Repository(RepositoryPreset),
}

/// A configuration file in another repository.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepositoryPreset {
    /// The repository, as a URL git can fetch or as `owner/name` on GitHub.
    pub repository: String,
    /// The full object id of the commit to read. A branch or tag is refused, because it could change what is released.
    #[schemars(regex(pattern = r"^[0-9a-f]{40}([0-9a-f]{24})?$"))]
    pub commit: String,
    /// The file's path in that repository.
    pub path: String,
}

/// How commits turn into versions.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Versioning {
    /// What each commit type releases. Added to the defaults: `feat` releases a minor version; `fix`, `perf` and `revert` release a patch. The type `*` stands for every type that neither this table nor the defaults name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub types: BTreeMap<String, Level>,
    /// What a breaking change releases.
    pub breaking: Level,
    /// Exceptions, tried in order before `types` and `breaking`. The first that matches a commit decides.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<ReleaseRule>,
    /// What each bump becomes while the version is below 1.0.0.
    pub initial_development: InitialDevelopment,
    /// The version of a package that has never been released.
    pub first_release: FirstRelease,
    /// Policies for internal and peer dependency bumps and range rewriting.
    pub dependencies: DependencyPolicy,
}

impl Default for Versioning {
    fn default() -> Self {
        Self {
            types: BTreeMap::new(),
            breaking: Level::Major,
            rules: Vec::new(),
            initial_development: InitialDevelopment::default(),
            first_release: FirstRelease::default(),
            dependencies: DependencyPolicy::default(),
        }
    }
}

/// What bump an internal dependency release gives its dependents.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum InternalBump {
    /// Release dependents with a patch bump.
    #[default]
    Patch,
    /// Release dependents with a minor bump.
    Minor,
}

impl InternalBump {
    /// The corresponding version bump.
    #[must_use]
    pub const fn bump(self) -> Bump {
        match self {
            Self::Patch => Bump::Patch,
            Self::Minor => Bump::Minor,
        }
    }
}

/// What bump a peer dependency release gives its dependents.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PeerBump {
    /// Follow `versioning.dependencies.internal_bump`.
    #[default]
    Internal,
    /// Release dependents with a major bump.
    Major,
}

/// Policies for internal and peer dependency releases and range rewriting.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DependencyPolicy {
    /// The bump given to a dependent when an internal dependency releases.
    pub internal_bump: InternalBump,
    /// When true, npm range rewriting changes only `workspace:` protocol ranges.
    pub workspace_only: bool,
    /// The bump given to a dependent when a peer dependency releases.
    pub peer_bump: PeerBump,
}

/// What a commit releases.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// Nothing.
    None,
    /// A patch version.
    Patch,
    /// A minor version.
    Minor,
    /// A major version.
    Major,
}

impl Level {
    /// The bump, or `None` for a commit that releases nothing.
    #[must_use]
    pub const fn bump(self) -> Option<Bump> {
        match self {
            Self::None => None,
            Self::Patch => Some(Bump::Patch),
            Self::Minor => Some(Bump::Minor),
            Self::Major => Some(Bump::Major),
        }
    }
}

/// An exception to what a commit type releases. A condition that is left out matches every commit.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRule {
    /// The commit type.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// A glob the commit's scope matches. A commit without a scope does not match one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Whether the commit is a breaking change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaking: Option<bool>,
    /// What a matching commit releases.
    pub release: Level,
}

impl Versioning {
    /// Whether a setting or a default says what this type releases.
    #[must_use]
    pub fn names(&self, kind: &str) -> bool {
        self.types.contains_key(kind) || self.types.contains_key("*") || matches!(kind, "feat" | "fix" | "perf" | "revert")
    }

    /// What a commit with this type, scope and breaking mark releases.
    #[must_use]
    pub fn release(&self, kind: &str, scope: Option<&str>, breaking: bool) -> Level {
        let exception = self.rules.iter().find(|rule| {
            rule.kind.as_deref().is_none_or(|wanted| wanted.eq_ignore_ascii_case(kind))
                && rule.breaking.is_none_or(|wanted| wanted == breaking)
                && rule.scope.as_deref().is_none_or(|pattern| {
                    scope.is_some_and(|scope| Glob::new(pattern).is_ok_and(|glob| glob.compile_matcher().is_match(scope)))
                })
        });
        if let Some(rule) = exception {
            return rule.release;
        }
        let by_type = self.types.get(kind).copied().or(match kind {
            "feat" => Some(Level::Minor),
            "fix" | "perf" | "revert" => Some(Level::Patch),
            _ => None,
        });
        let by_type = by_type.or_else(|| self.types.get("*").copied()).unwrap_or(Level::None);
        if breaking && self.breaking.bump() > by_type.bump() { self.breaking } else { by_type }
    }
}

/// What each bump becomes while the version is below 1.0.0. A patch stays a patch.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InitialDevelopment {
    /// What a breaking change moves. The default, `minor`, is how Cargo reads a version below 1.0.0; `major` leaves 0.x on the first breaking change, as semantic-release does.
    pub major: Bump,
    /// What a feature moves.
    pub minor: Bump,
}

impl Default for InitialDevelopment {
    fn default() -> Self {
        Self { major: Bump::Minor, minor: Bump::Minor }
    }
}

impl InitialDevelopment {
    /// The bump to apply below 1.0.0 in place of `bump`.
    #[must_use]
    pub const fn effective(&self, bump: Bump) -> Bump {
        match bump {
            Bump::Patch => Bump::Patch,
            Bump::Minor => self.minor,
            Bump::Major => self.major,
        }
    }
}

/// The version of a package that has never been released: `manifest`, `baseline`, or a version such as `1.0.0`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FirstRelease {
    /// The version in the package's manifest, or 0.1.0 when it has none or holds 0.0.0.
    #[default]
    Manifest,
    /// No version. A package without a tag is an error, so the repository must have a baseline tag first.
    Baseline,
    /// This version.
    Version(Version),
}

impl Serialize for FirstRelease {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Manifest => serializer.serialize_str("manifest"),
            Self::Baseline => serializer.serialize_str("baseline"),
            Self::Version(version) => serializer.collect_str(version),
        }
    }
}

impl<'de> Deserialize<'de> for FirstRelease {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "manifest" => Ok(Self::Manifest),
            "baseline" => Ok(Self::Baseline),
            text => Version::parse(text)
                .map(Self::Version)
                .map_err(|error| D::Error::custom(format!("`{text}` is not `manifest`, `baseline` or a version: {error}"))),
        }
    }
}

impl JsonSchema for FirstRelease {
    fn schema_name() -> Cow<'static, str> {
        "FirstRelease".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The version of a package that has never been released: the one in its manifest (0.1.0 when it has none), a required baseline tag, or a fixed version.",
            "anyOf": [{ "enum": ["manifest", "baseline"] }, generator.subschema_for::<Version>()]
        })
    }
}

/// How commit messages are read.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CommitSettings {
    /// A regular expression for the header, with the named groups `type` and `description`, and optionally `scope` and `breaking`. Defaults to the Conventional Commits header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_pattern: Option<String>,
    /// The words that, at the start of a line in the body and followed by a colon, mark a breaking change.
    pub breaking_keywords: Vec<String>,
    /// The commit types that `check-message` accepts. Any type when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    /// Globs of the scopes that `check-message` accepts. Any scope when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

impl Default for CommitSettings {
    fn default() -> Self {
        Self {
            header_pattern: None,
            breaking_keywords: vec!["BREAKING CHANGE".to_owned(), "BREAKING-CHANGE".to_owned()],
            types: Vec::new(),
            scopes: Vec::new(),
        }
    }
}

/// Files in `.changeset` that say what a change releases, in the form of changesets, knope or monochange. One counts for each package that it names, from the commit that adds it until the next release of the package.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ChangeFiles {
    /// Whether to read them.
    pub enabled: bool,
    /// Whether commits count besides them. The commit that adds a change file never counts for the packages that the file names, because the file says what it means to them.
    pub with_commits: bool,
}

impl Default for ChangeFiles {
    fn default() -> Self {
        Self { enabled: true, with_commits: true }
    }
}

/// Which changed files reach the people who use a package. A commit that changes none of them releases nothing.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UserFacing {
    /// Whether to look at the changed files at all. When off, every commit to a package counts.
    pub enabled: bool,
    /// Globs that always count. They win over `exclude` and the defaults.
    pub include: Vec<String>,
    /// Globs that never count, in addition to the defaults: tests, documentation, repository metadata, lockfiles and the configuration of development tools.
    pub exclude: Vec<String>,
}

impl Default for UserFacing {
    fn default() -> Self {
        Self { enabled: true, include: Vec::new(), exclude: Vec::new() }
    }
}

/// Whether to check the public API of Rust library crates with `cargo-semver-checks`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SemverCheck {
    /// Whether to run `cargo-semver-checks` against each crate's last released commit.
    pub enabled: bool,
    /// Feature sets to check separately. When empty, `cargo-semver-checks` runs once with its default feature selection. An empty inner list checks with `--no-default-features`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<Vec<String>>,
}

/// Per-package overrides for `semver_check`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PackageSemverCheck {
    /// Whether to run `cargo-semver-checks` on this crate, in place of the repository's setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Feature sets to check separately for this crate, in place of the repository's setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<Vec<String>>>,
}

/// What the release notes hold.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Notes {
    /// Markdown placed before the first section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preamble: Option<String>,
    /// The heading over breaking changes, which always come first.
    pub breaking_title: String,
    /// The sections, in order. A commit goes into the first that matches it, and one that matches none is left out.
    pub sections: Vec<Section>,
    /// The order of the commits in a section.
    pub order: Order,
    /// Whether to gather the commits of a section under their scopes.
    pub group_by_scope: bool,
    /// Which changed files make a commit appear, when that differs from what makes it release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_facing: Option<UserFacing>,
    /// Whether the notes end with a list of the files to install from: a table for each system, with a link to each installer and archive that the builds make, and the install scripts. A changelog never has one. The files of a build whose tool names them itself are not listed.
    pub downloads: bool,
    /// Whether to append `by @username` from the forge and populate contributor usernames in templates. Off by default to avoid extra forge requests.
    pub contributors: bool,
    /// A file, from the repository's root, with a Jinja template that writes the notes in place of the default. `sendforth schema template` shows what it can use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

impl Default for Notes {
    fn default() -> Self {
        let section = |title: &str, kind: &str| Section { title: title.to_owned(), types: vec![kind.to_owned()], scopes: Vec::new() };
        Self {
            preamble: None,
            breaking_title: "Breaking changes".to_owned(),
            sections: vec![
                section("Features", "feat"),
                section("Bug fixes", "fix"),
                section("Performance", "perf"),
                section("Reverts", "revert"),
            ],
            order: Order::default(),
            group_by_scope: false,
            user_facing: None,
            downloads: false,
            contributors: false,
            template: None,
        }
    }
}

/// A heading in the release notes and the commits under it.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// The heading.
    pub title: String,
    /// The commit types it holds. `*` stands for every type.
    pub types: Vec<String>,
    /// Globs of the scopes it holds. Empty for every commit, with or without a scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// The order of commits in a section of the release notes.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Order {
    /// Oldest first.
    #[default]
    Oldest,
    /// Newest first.
    Newest,
    /// By scope, then by description.
    Scope,
}

/// The settings of one package.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PackageSettings {
    /// The package's directory from the repository's root. Needed for a package that discovery does not find; `.` is the root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The kind of package. Read from the manifest in `path` when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ecosystem: Option<Ecosystem>,
    /// Globs of files outside `path` that are part of the package, from the repository's root.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// The tag format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<TagFormat>,
    /// Which changed files make a commit count towards a release of this package, in place of the repository's setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_facing: Option<UserFacing>,
    /// Overrides for `cargo-semver-checks` on this Rust library crate, in place of the repository's setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semver_check: Option<PackageSemverCheck>,
    /// Whether sendforth releases the package. `false` leaves out one that discovery finds; `true` keeps one whose manifest marks it private.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<bool>,
    /// Whether to publish the package, when `publish` names its registry. On unless its manifest marks it private.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publish: Option<bool>,
    /// Files besides the manifest that hold the version.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub version_files: Vec<VersionFile>,
    /// Other packages or globs whose entries are folded into this package's release notes without adding a dependency bump.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changelog_include: Vec<String>,
    /// The build that makes a package which has no manifest in the repository, such as the generated bindings of a crate. For a Python package each of its targets makes at least one wheel, and nothing is published before all are there. For an npm package its files are put together in `path`, with their `package.json`, before `pack` packs them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Overrides for packing this crate with `cargo package`, in place of `publish.cargo`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo: Option<CargoPack>,
}

/// Overrides for how `pack` invokes `cargo package` for a crate. Fields left out inherit from `publish.cargo`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CargoPack {
    /// Features passed to `cargo package --features`, replacing `publish.cargo.features`. An empty list clears inherited features.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    /// Whether to pass `--all-features` to `cargo package`, overriding `publish.cargo.all_features`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_features: Option<bool>,
    /// Whether to pass `--no-verify` to `cargo package`, overriding `publish.cargo.no_verify`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_verify: Option<bool>,
}

impl PackageSettings {
    /// Whether these settings, which the configuration has under `key`, say that the package is of this kind.
    pub(crate) fn is_for(&self, key: &str, ecosystem: Ecosystem) -> bool {
        self.ecosystem == Some(ecosystem) || key.split_once(':').is_some_and(|(kind, _)| kind == ecosystem.as_str())
    }
}

/// A kind of package, which decides its manifest, its registry and the files that reach its users.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Ecosystem {
    /// A Rust crate with a `Cargo.toml`.
    Cargo,
    /// An npm package with a `package.json`.
    Npm,
    /// A Python distribution with a `pyproject.toml`.
    Python,
    /// A Go module with a `go.mod`.
    Go,
    /// A Java or Kotlin library with a `pom.xml` or a Gradle build that publishes it.
    Maven,
    /// A Dart package with a `pubspec.yaml`.
    Dart,
    /// A CocoaPods library with a `.podspec`.
    Cocoapods,
    /// A JSR package with a `jsr.json` or `deno.json`.
    Jsr,
    /// A Claude Code plugin with a `.claude-plugin/plugin.json`.
    ClaudePlugin,
    /// A Claude Code plugin marketplace with a `.claude-plugin/marketplace.json`.
    ClaudeMarketplace,
    /// An Ansible collection with a `galaxy.yml`.
    Galaxy,
    /// An Ansible role that is a repository of its own, with a `meta/main.yml`.
    GalaxyRole,
    /// A GitHub action or a repository of reusable workflows.
    Action,
    /// Files with no manifest: the tag is the version.
    Generic,
}

impl Ecosystem {
    /// Every kind.
    pub const ALL: [Self; 14] = [
        Self::Cargo,
        Self::Npm,
        Self::Python,
        Self::Go,
        Self::Maven,
        Self::Dart,
        Self::Cocoapods,
        Self::Jsr,
        Self::ClaudePlugin,
        Self::ClaudeMarketplace,
        Self::Galaxy,
        Self::GalaxyRole,
        Self::Action,
        Self::Generic,
    ];

    /// Whether packages of this kind are looked for only when the configuration speaks of them: `publish` names their registry, or `packages` one of them. Their manifests often stand in packages of another kind, as a podspec does in a Flutter plugin.
    #[must_use]
    pub const fn is_asked_for(self) -> bool {
        matches!(self, Self::Maven | Self::Dart | Self::Cocoapods | Self::Jsr)
    }

    /// The name used in configuration and in a package id.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Python => "python",
            Self::Go => "go",
            Self::Maven => "maven",
            Self::Dart => "dart",
            Self::Cocoapods => "cocoapods",
            Self::Jsr => "jsr",
            Self::ClaudePlugin => "claude-plugin",
            Self::ClaudeMarketplace => "claude-marketplace",
            Self::Galaxy => "galaxy",
            Self::GalaxyRole => "galaxy-role",
            Self::Action => "action",
            Self::Generic => "generic",
        }
    }
}

/// Packages that share versions. Members are package names, or globs of them.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Group {
    /// Every member releases when any of them changes, all at one version.
    Fixed {
        /// The members.
        members: Vec<String>,
        /// The format of a single tag for the whole group, in which `{name}` is the group's name. Each member has its own tag when this is left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<TagFormat>,
    },
    /// Only the members that changed release, all at the group's next version.
    Linked {
        /// The members.
        members: Vec<String>,
    },
    /// The members release when the leader does, at the leader's version. Their own commits release the leader too.
    Follows {
        /// The package whose version the members take.
        leader: String,
        /// The members, without the leader.
        members: Vec<String>,
    },
}

impl Group {
    /// The configured member names and globs, without a leader.
    #[must_use]
    pub fn members(&self) -> &[String] {
        match self {
            Self::Fixed { members, .. } | Self::Linked { members } | Self::Follows { members, .. } => members,
        }
    }
}

/// A correction to one dependency between two packages.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencyRule {
    /// The package that depends.
    pub package: String,
    /// The package it depends on.
    pub on: String,
    /// How it depends.
    #[serde(default)]
    pub relation: Relation,
}

/// How one package depends on another.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Relation {
    /// It does not, whatever the manifests say.
    None,
    /// A release of the dependency releases the dependent according to `versioning.dependencies.internal_bump`.
    #[default]
    Depends,
    /// A peer dependency; releases the dependent with `versioning.dependencies.peer_bump`.
    Peer,
    /// The dependent ships the dependency's code inside its own, so it takes the dependency's bump.
    Bundles,
}

/// Lays `over` on `base`: objects merge key by key, and anything else is replaced.
#[must_use]
pub fn merge(base: serde_json::Value, over: serde_json::Value) -> serde_json::Value {
    use serde_json::Value::Object;
    match (base, over) {
        (Object(mut base), Object(over)) => {
            for (key, value) in over {
                let merged = match base.remove(&key) {
                    Some(existing) => merge(existing, value),
                    None => value,
                };
                base.insert(key, merged);
            }
            Object(base)
        }
        (_, over) => over,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(value: serde_json::Value) -> Result<Config, serde_json::Error> {
        serde_json::from_value(value)
    }

    #[test]
    fn an_empty_configuration_is_the_default() {
        assert_eq!(load(json!({})).unwrap(), Config::default());
        assert_eq!(load(json!({"$schema": "x"})).unwrap().schema.as_deref(), Some("x"));
        assert!(load(json!({"unknown": 1})).is_err());
        assert!(load(json!({"versioning": {"typo": {}}})).is_err());
    }

    #[test]
    fn which_types_release_is_configurable() {
        let default = Versioning::default();
        assert_eq!(default.release("feat", None, false), Level::Minor);
        assert_eq!(default.release("chore", None, false), Level::None);
        assert_eq!(default.release("chore", None, true), Level::Major);
        let config = load(json!({"versioning": {"types": {"docs": "patch", "*": "patch", "perf": "none"}, "rules": [{"scope": "no-*", "release": "none"}, {"type": "feat", "breaking": true, "release": "minor"}]}})).unwrap();
        let rules = config.versioning;
        assert_eq!(rules.release("docs", None, false), Level::Patch);
        assert_eq!(rules.release("chore", None, false), Level::Patch);
        assert_eq!(rules.release("feat", None, false), Level::Minor);
        assert_eq!(rules.release("perf", None, false), Level::None);
        assert_eq!(rules.release("fix", Some("no-release"), true), Level::None);
        assert_eq!(rules.release("feat", None, true), Level::Minor);
    }

    #[test]
    fn a_first_release_is_the_manifests_a_baseline_or_a_version() {
        let first = |value| load(json!({"versioning": {"first_release": value}})).map(|config| config.versioning.first_release);
        assert_eq!(first("manifest").unwrap(), FirstRelease::Manifest);
        assert_eq!(first("baseline").unwrap(), FirstRelease::Baseline);
        assert_eq!(first("1.0.0").unwrap(), FirstRelease::Version(Version::new(1, 0, 0)));
        assert!(first("one").is_err());
    }

    #[test]
    fn groups_and_presets_load_in_each_form() {
        let config = load(json!({
            "extends": ["base.toml", {"repository": "o/r", "commit": "0".repeat(40), "path": "p.json"}],
            "groups": {"a": {"mode": "fixed", "members": ["x"], "tag": "v{version}"}, "b": {"mode": "follows", "leader": "y", "members": ["z"]}}
        }));
        let config = config.unwrap();
        assert!(matches!(config.extends.as_slice(), [Preset::File(_), Preset::Repository(_)]));
        assert_eq!(serde_json::from_value::<Config>(serde_json::to_value(&config).unwrap()).unwrap(), config);
        assert!(load(json!({"groups": {"a": {"mode": "linked", "members": [], "leader": "x"}}})).is_err());
    }

    #[test]
    fn merging_goes_key_by_key_and_replaces_lists() {
        let merged = merge(json!({"a": {"b": 1, "c": [1, 2]}, "d": 1}), json!({"a": {"c": [3]}, "d": {"e": 1}}));
        assert_eq!(merged, json!({"a": {"b": 1, "c": [3]}, "d": {"e": 1}}));
    }

    #[test]
    fn cargo_pack_flags_default_round_trip_and_allow_clearing_features() {
        let defaults = load(json!({"publish": {"cargo": {}}})).unwrap().publish.cargo.unwrap();
        assert_eq!(defaults.features, Vec::<String>::new());
        assert!(!defaults.all_features);
        assert!(!defaults.no_verify);
        let serialised = serde_json::to_value(&defaults).unwrap();
        assert!(serialised.get("features").is_none());

        let config = load(json!({
            "publish": {"cargo": {"features": ["serde", "tokio"], "all_features": true, "no_verify": true}},
            "packages": {
                "a": {"cargo": {"features": [], "all_features": false}},
                "b": {"cargo": {"no_verify": false}},
            }
        }))
        .unwrap();
        let cargo = config.publish.cargo.as_ref().unwrap();
        assert_eq!(cargo.features, vec!["serde".to_owned(), "tokio".to_owned()]);
        assert!(cargo.all_features);
        assert!(cargo.no_verify);
        assert_eq!(config.packages["a"].cargo, Some(CargoPack { features: Some(Vec::new()), all_features: Some(false), no_verify: None }));
        assert_eq!(config.packages["b"].cargo, Some(CargoPack { features: None, all_features: None, no_verify: Some(false) }));
        assert_eq!(serde_json::from_value::<Config>(serde_json::to_value(&config).unwrap()).unwrap(), config);
        assert!(load(json!({"publish": {"cargo": {"no_verfy": true}}})).is_err());
        assert!(load(json!({"packages": {"a": {"cargo": {"unknown": true}}}})).is_err());
    }
}
