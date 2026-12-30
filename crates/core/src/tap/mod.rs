//! The files that package managers install a release from, each made from the build's archives and one description of the application.

pub(crate) mod code;
mod homebrew;
mod manifests;
mod nix;
mod ports;
mod ruby;
mod scoop;
mod scripts;
mod windows;
mod xml;

pub(crate) use manifests::sdkman_platforms;
pub use manifests::{desktop_entry, snap_manifest};

use crate::build::{self, BuildError, Prepared};
use crate::config::{ForgeKind, Listing, Makes, Taps};
use crate::pattern::{Pattern, UnknownPlaceholder};
use crate::plan::{Plan, Release};
use crate::target::Os;
use std::collections::BTreeMap;

/// A file attached to a release.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Asset {
    /// Its name.
    pub name: String,
    /// Where to download it.
    pub url: String,
    /// Its SHA-256 digest in hexadecimal.
    pub sha256: String,
    /// Its size in bytes.
    pub size: u64,
}

/// A file that a package manager reads.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct File {
    /// Its path in the repository it belongs in.
    pub path: String,
    /// Its text.
    pub text: String,
    /// Whether it is a program.
    pub executable: bool,
    /// Whether it is a JSON object whose entries go beside those that the file there has.
    pub merged: bool,
}

/// A pull request to open.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Proposal {
    /// The repository to ask, as `owner/name`.
    pub repository: String,
    /// The branch to merge into, unless it is the default one.
    pub base: Option<String>,
    /// The title, which is the commit's message too.
    pub title: String,
    /// The text.
    pub body: String,
    /// Whether it starts as a draft.
    pub draft: bool,
}

/// How something gets to the users of a package manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Files on a branch of a repository.
    Repository {
        /// The repository, as `owner/name`. This one when absent.
        repository: Option<String>,
        /// The pull request that takes them on to another repository.
        proposal: Option<Proposal>,
        /// The files.
        files: Vec<File>,
    },
    /// The only files of a repository on the server of the Arch User Repository.
    Aur {
        /// The address of the repository.
        address: String,
        /// The files.
        files: Vec<File>,
    },
    /// A package for a Chocolatey feed.
    Chocolatey {
        /// The feed.
        source: String,
        /// The package's identifier.
        id: String,
        /// The files in the package.
        files: Vec<File>,
    },
    /// A version of an SDKMAN candidate.
    Sdkman {
        /// The service.
        address: String,
        /// The candidate.
        candidate: String,
        /// The tags to move to the version.
        tags: Vec<String>,
        /// The archive of each platform, by SDKMAN's name of it.
        platforms: Vec<(&'static str, Asset)>,
    },
    /// Snaps for the store.
    Snap {
        /// The service that says what the store has.
        address: String,
        /// The name in the store.
        name: String,
        /// The channels to release them to.
        channels: Vec<String>,
        /// The snap of each architecture, by the store's name of it.
        snaps: Vec<(&'static str, Asset)>,
    },
    /// Nothing more to do: the release carries it.
    Attached,
}

/// What one entry of the configuration gives its package manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// The package manager, as the configuration names it.
    pub manager: &'static str,
    /// The entry's name.
    pub name: String,
    /// The package it installs, by id.
    pub package: String,
    /// Where it goes.
    pub to: Destination,
}

/// Why a package manager's file cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum TapError {
    /// The build it installs cannot be found.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// An asset name holds an unknown placeholder.
    #[error(transparent)]
    Name(#[from] UnknownPlaceholder),
    /// The release or the configuration lacks something the file needs.
    #[error("taps.{entry}: {problem}")]
    Missing {
        /// The entry of the configuration.
        entry: String,
        /// What is missing, and what to do about it.
        problem: String,
    },
}

/// The settings of one entry, which know how to write its package manager's files.
trait Manager {
    /// What it says about the application.
    fn listing(&self) -> &Listing;

    /// The directory its files are in when `listing.directory` is left out; empty for the root.
    fn directory(&self, _: &str) -> String {
        String::new()
    }

    /// A glob, from that directory, of every file that the entry called `name` ever has in this repository. `None` for a package manager whose files go elsewhere unless the listing names a repository.
    fn files(&self, _: &str) -> Option<String> {
        None
    }

    /// The title of a pull request with its files.
    fn title(&self, context: &Context<'_>) -> String {
        format!("{} {}", context.name, context.version())
    }

    /// Writes what the package manager needs.
    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError>;
}

/// An entry of the configuration: its package manager, its name and its settings.
type Entry<'a> = (&'static str, &'a str, &'a dyn Manager);

/// Every entry of the configuration.
fn entries(taps: &Taps) -> Vec<Entry<'_>> {
    let Taps { formula, cask, scoop, winget, chocolatey, aur, nix, flatpak, snap, appimage, macports, krew, sdkman, asdf, jbang, gofish } =
        taps;
    fn all<'a, M: Manager>(kind: &'static str, entries: &'a BTreeMap<String, M>) -> impl Iterator<Item = Entry<'a>> {
        entries.iter().map(move |(name, settings)| {
            let manager: &dyn Manager = settings;
            (kind, name.as_str(), manager)
        })
    }
    let mut entries: Vec<Entry<'_>> = Vec::new();
    entries.extend(all("formula", formula));
    entries.extend(all("cask", cask));
    entries.extend(all("scoop", scoop));
    entries.extend(all("winget", winget));
    entries.extend(all("chocolatey", chocolatey));
    entries.extend(all("aur", aur));
    entries.extend(all("nix", nix));
    entries.extend(all("flatpak", flatpak));
    entries.extend(all("snap", snap));
    entries.extend(all("appimage", appimage));
    entries.extend(all("macports", macports));
    entries.extend(all("krew", krew));
    entries.extend(all("sdkman", sdkman));
    entries.extend(all("asdf", asdf));
    entries.extend(all("jbang", jbang));
    entries.extend(all("gofish", gofish));
    entries
}

/// Every package manager, as the configuration names it.
pub const MANAGERS: &[&str] = &[
    "formula",
    "cask",
    "scoop",
    "winget",
    "chocolatey",
    "aur",
    "nix",
    "flatpak",
    "snap",
    "appimage",
    "macports",
    "krew",
    "sdkman",
    "asdf",
    "jbang",
    "gofish",
];

/// The programs of some archives, without the extension they have on Windows: first those that every archive has, and then those that only some have.
fn programs<'b>(archives: &'b [(Prepared<'_>, &Asset)]) -> (Vec<&'b str>, Vec<&'b str>) {
    let mut all: Vec<&str> = Vec::new();
    for program in archives.iter().flat_map(|(job, _)| job.programs()) {
        if !all.contains(&program) {
            all.push(program);
        }
    }
    all.into_iter().partition(|program| archives.iter().all(|(job, _)| job.programs().contains(program)))
}

/// Puts `file` into `directory`, which is empty for the root.
fn place(directory: &str, file: &str) -> String {
    let directory = directory.trim_matches('/');
    if directory.is_empty() { file.to_owned() } else { format!("{directory}/{file}") }
}

/// Globs of the files that `taps` keeps in this repository. They change after a release, and no package is made from them.
#[must_use]
pub fn own_files(taps: &Taps) -> Vec<String> {
    let own = entries(taps).into_iter().filter(|(_, _, manager)| manager.listing().repository.is_none());
    own.filter_map(|(_, name, manager)| {
        let directory = manager.listing().directory.clone().unwrap_or_else(|| manager.directory(name));
        Some(place(&directory, &manager.files(name)?))
    })
    .collect()
}

/// The files that the release with `tag` will have, as far as the plan can tell, with made-up addresses and digests. Everything else about a package manager's files can be checked with them before there is a release.
///
/// # Errors
///
/// Fails when a build or a name in the configuration cannot be worked out.
pub fn assumed_assets(plan: &Plan, tag: &str) -> Result<Vec<Asset>, TapError> {
    let mut names = Vec::new();
    let taps = &plan.config.taps;
    for job in &plan.jobs {
        let job = Prepared::new(plan, &job.build, &job.target)?;
        names.extend((job.release.tag == tag).then(|| job.assets()).into_iter().flatten());
    }
    let casks = taps.cask.iter().flat_map(|(name, cask)| [&cask.asset, &cask.asset_arm, &cask.asset_intel].map(|asset| (name, asset)));
    let candidates = taps.sdkman.iter().map(|(name, candidate)| (name, &candidate.asset));
    let aliases = taps.jbang.iter().map(|(name, alias)| (name, &alias.script));
    for release in plan.releases.iter().filter(|release| release.tag == tag) {
        let version = release.version.to_string();
        for (name, asset) in casks.clone().chain(candidates.clone()).chain(aliases.clone()) {
            names.extend(asset.as_ref().map(|asset| asset.render(&[("name", name), ("version", &version)])).transpose()?);
        }
    }
    let made_up = |name: String| Asset { url: format!("https://example.com/{name}"), sha256: "0".repeat(64), size: 0, name };
    Ok(names.into_iter().map(made_up).collect())
}

/// What each entry whose package `plan` releases gives its package manager. `assets` gives the files attached to the release with a tag.
///
/// # Errors
///
/// Fails when an entry's build or an asset it installs does not exist, or a setting that the package manager needs is missing.
pub fn deliveries(plan: &Plan, assets: &dyn Fn(&str) -> Vec<Asset>) -> Result<Vec<Delivery>, TapError> {
    let ids: Vec<(&str, &str)> = plan.packages().collect();
    let mut found = Vec::new();
    for (kind, name, manager) in entries(&plan.config.taps) {
        let listing = manager.listing();
        let build = build::installed(&plan.config.build, listing.build.as_deref(), name);
        let settings = plan.config.build.get(build).cloned().unwrap_or_default();
        let package = build::package_of(build, &settings, &ids)?;
        let Some(release) = plan.releases.iter().find(|release| release.package.id == package) else { continue };
        let context = Context { plan, release, listing, kind, name, build, assets: assets(&release.tag) };
        let to = manager.deliver(&context)?;
        let stored = !matches!(to, Destination::Repository { .. } | Destination::Aur { .. });
        if stored && (listing.repository.is_some() || listing.pull_request.is_some() || listing.directory.is_some()) {
            return Err(
                context.missing("it goes to no repository, so its `listing` can have no `repository`, `directory` or `pull_request`")
            );
        }
        if listing.pull_request.is_some() && listing.repository.is_none() {
            return Err(context.missing("set `listing.repository` to your fork, from which the pull request is made"));
        }
        if listing.pull_request.is_some() && plan.forge != ForgeKind::Github {
            return Err(context.missing(
                "only a repository on GitHub can propose files with `listing.pull_request`; leave it out, and propose them from `listing.repository` yourself",
            ));
        }
        found.push(Delivery { manager: kind, name: name.to_owned(), package, to });
    }
    Ok(found)
}

struct Context<'a> {
    plan: &'a Plan,
    release: &'a Release,
    listing: &'a Listing,
    kind: &'static str,
    name: &'a str,
    build: &'a str,
    assets: Vec<Asset>,
}

impl<'a> Context<'a> {
    fn missing(&self, problem: impl Into<String>) -> TapError {
        TapError::Missing { entry: format!("{}.{}", self.kind, self.name), problem: problem.into() }
    }

    /// A setting that the package manager cannot do without.
    fn needed<'b>(&self, setting: &str, value: Option<&'b String>) -> Result<&'b str, TapError> {
        value.map(String::as_str).ok_or_else(|| self.missing(format!("set `{setting}`")))
    }

    fn version(&self) -> String {
        self.release.version.to_string()
    }

    fn description(&self) -> Result<&str, TapError> {
        self.listing
            .description
            .as_deref()
            .or(self.release.package.description.as_deref())
            .map(|description| description.trim_end_matches('.'))
            .ok_or_else(|| self.missing("nothing describes the package; set `listing.description`"))
    }

    fn homepage(&self) -> Result<&str, TapError> {
        self.listing.homepage.as_deref().or(self.plan.url.as_deref()).ok_or_else(|| self.missing("set `listing.homepage`"))
    }

    fn license(&self) -> Option<&str> {
        self.listing.license.as_deref().or(self.release.package.license.as_deref())
    }

    fn needed_license(&self) -> Result<&str, TapError> {
        self.license().ok_or_else(|| self.missing("set `listing.license`"))
    }

    /// The page of the release on the forge.
    fn page(&self) -> Option<String> {
        self.plan.links().map(|links| links.release(&self.release.tag))
    }

    fn asset(&self, name: &str) -> Result<&Asset, TapError> {
        self.assets.iter().find(|asset| asset.name == name).ok_or_else(|| {
            let names: Vec<&str> = self.assets.iter().map(|asset| asset.name.as_str()).collect();
            self.missing(format!("the release {} has no asset `{name}`; it has {}", self.release.tag, names.join(", ")))
        })
    }

    /// Each job of the build, in the order of the configuration.
    fn jobs(&self) -> Result<Vec<Prepared<'a>>, TapError> {
        let build = self.plan.config.build.get(self.build).ok_or_else(|| BuildError::Unknown(self.build.to_owned()))?;
        build.targets.iter().map(|target| Ok(Prepared::new(self.plan, self.build, target.triple())?)).collect()
    }

    /// The archives of the build for an operating system, each with the job that made it.
    fn archives(&self, os: Os) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        self.archives_with(os, false)
    }

    /// The archives of the build for an operating system, including directory builds such as `jlink` and `jpackage`.
    fn archives_allowing_tree(&self, os: Os) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        self.archives_with(os, true)
    }

    fn archives_with(&self, os: Os, allow_tree: bool) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        let mut archives = Vec::new();
        for job in self.jobs()?.into_iter().filter(|job| job.target.os == os) {
            if !allow_tree && job.build.makes() == Makes::Tree {
                return Err(self.missing(format!("build.{} makes a directory, and this installs programs", self.build)));
            }
            let name = job.archive().ok_or_else(|| self.missing(format!("build.{} makes no archive", self.build)))?;
            let asset = self.asset(&name)?;
            archives.push((job, asset));
        }
        // Homebrew's and Scoop's own order: Arm before Intel.
        archives.sort_by_key(|(job, _)| job.target.arch);
        Ok(archives)
    }

    /// The archives for these operating systems, of which there must be one.
    fn needed_archives(&self, systems: &[Os]) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        let mut archives = Vec::new();
        for os in systems {
            archives.extend(self.archives(*os)?);
        }
        if archives.is_empty() {
            let names: Vec<&str> = systems
                .iter()
                .map(|os| match os {
                    Os::Macos => "macOS",
                    Os::Linux => "Linux",
                    Os::Windows => "Windows",
                })
                .collect();
            return Err(self.missing(format!("build.{} has no {} target", self.build, names.join(" or "))));
        }
        Ok(archives)
    }

    /// Files, by their paths from the entry's directory, for the repository that its listing names.
    fn commit(&self, manager: &dyn Manager, files: Vec<(String, String)>) -> Result<Destination, TapError> {
        self.commit_files(manager, files.into_iter().map(|(path, text)| File { path, text, executable: false, merged: false }).collect())
    }

    fn commit_files(&self, manager: &dyn Manager, mut files: Vec<File>) -> Result<Destination, TapError> {
        let directory = self.listing.directory.clone().unwrap_or_else(|| manager.directory(self.name));
        for file in &mut files {
            file.path = place(&directory, &file.path);
        }
        let version = self.version();
        let fill = |pattern: &Pattern| pattern.render(&[("name", self.name), ("version", &version)]);
        let proposal = match &self.listing.pull_request {
            None => None,
            Some(request) => Some(Proposal {
                repository: request.repository.clone(),
                base: request.base.clone(),
                title: request.title.as_ref().map(fill).transpose()?.unwrap_or_else(|| manager.title(self)),
                body: request.body.as_ref().map(fill).transpose()?.or_else(|| self.page()).unwrap_or_default(),
                draft: request.draft,
            }),
        };
        Ok(Destination::Repository { repository: self.listing.repository.clone(), proposal, files })
    }
}
