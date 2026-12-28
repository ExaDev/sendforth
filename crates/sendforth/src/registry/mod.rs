//! The package registries: what they have, and how a package gets there.

mod attestation;
mod cargo;
mod identity;
mod npm;
mod python;

pub(crate) use cargo::index_path;
pub(crate) use npm::missing_files;
pub(crate) use python::split as wheel_or_source;

use crate::configuration::{self, Source};
use crate::git::Git;
use crate::http::check_private;
use crate::operation::{Context, Effect, Operation};
use crate::steps::{Report, read_plan};
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, ValueEnum};
use reqwest::Url;
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::build::wheels;
use sendforth_core::channel::Track;
use sendforth_core::config::{Config, Ecosystem};
use sendforth_core::manifest;
use sendforth_core::plan::{Plan, Release, Repository, last_releases};
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often and how long apart a registry is asked whether it shows a new version.
const LOOKS: (u32, Duration) = (60, Duration::from_secs(5));

/// The environment variable in which a job names the hosts of the registries, besides the public ones, that may have its credentials.
const TRUSTED: &str = "SENDFORTH_REGISTRIES";

/// What a registry has of a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    /// The version, complete.
    Version,
    /// The package, without the version.
    Package,
    /// Nothing by that name.
    Nothing,
    /// Nothing that it shows to everyone, so the package is either private or not there.
    Hidden,
}

/// A version of a package to look for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wanted<'a> {
    /// The name that the registry knows the package by.
    pub name: &'a str,
    /// The version.
    pub version: &'a Version,
    /// How many wheels it has at least. Always 0 for what is not built by maturin.
    pub wheels: usize,
}

/// A place that packages of one kind are published to.
pub(crate) trait Registry {
    /// What people call it.
    fn name(&self) -> &str;

    /// Fails when a credential may not be sent to it, for which [`check_trusted`] decides.
    fn check(&self) -> Result<()>;

    /// What it has of the package.
    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence>;

    /// Which of these files are the package's, all that make up the version and in the order to upload them.
    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>>;

    /// Uploads a file, unless the registry has it.
    fn upload(&self, plan: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()>;

    /// Gives a version that it has to the people of another channel. Most registries know no channels.
    fn promote(&self, _: &Release, _: &Track, _: &mut Report) -> Result<()> {
        Ok(())
    }
}

/// The registries, as the command line names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// crates.io, or the registry of crates that the configuration names.
    Cargo,
    /// npm, or the registry that the configuration names.
    Npm,
    /// PyPI, or the index that the configuration names.
    Python,
}

/// Every registry.
pub(crate) const KINDS: [Kind; 3] = [Kind::Cargo, Kind::Npm, Kind::Python];

impl Kind {
    const fn ecosystem(self) -> Ecosystem {
        match self {
            Self::Cargo => Ecosystem::Cargo,
            Self::Npm => Ecosystem::Npm,
            Self::Python => Ecosystem::Python,
        }
    }
}

impl Display for Kind {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.ecosystem().as_str())
    }
}

/// Checks that a credential may be sent to `address`, whose host must be one of `public` or one that the environment names.
///
/// The address comes from the plan, and the job that wrote the plan runs the repository's code. So the plan cannot vouch for where a credential goes.
///
/// # Errors
///
/// Fails when the host is neither, and when the address is not encrypted.
fn check_trusted(address: &str, public: &[&str]) -> Result<()> {
    check_private(address)?;
    let host = Url::parse(address)?.host_str().unwrap_or_default().to_owned();
    let named = std::env::var(TRUSTED).unwrap_or_default();
    ensure!(
        public.contains(&host.as_str()) || named.split_whitespace().any(|named| named == host),
        "{address} came from the configuration, which cannot decide where a credential goes; if this job may publish to {host}, set {TRUSTED} to that name in the job's own environment"
    );
    Ok(())
}

/// The registry that the configuration names for this kind of package.
fn open(config: &Config, kind: Kind) -> Result<Box<dyn Registry>> {
    let missing = || format!("the configuration has no `publish.{kind}`");
    Ok(match kind {
        Kind::Cargo => Box::new(cargo::Crates::new(config.publish.cargo.as_ref().with_context(missing)?)?),
        Kind::Npm => Box::new(npm::Npm::new(config.publish.npm.as_ref().with_context(missing)?)?),
        Kind::Python => Box::new(python::Index::new(config.publish.python.as_ref().with_context(missing)?)?),
    })
}

/// Fills in which packages were tagged and never reached their registry, and returns what a person should know about the rest.
///
/// # Errors
///
/// Fails when the packages cannot be determined. A registry that does not answer is only a warning, because each upload asks again.
pub(crate) fn survey(repository: &mut Repository, config: &Config, git: &Git) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let packages = last_releases(repository, config)?;
    let ids: Vec<(&str, &str)> = packages.iter().map(|(package, _)| (package.id.as_str(), package.name.as_str())).collect();
    for kind in KINDS {
        if !config.publish.takes(kind.ecosystem()) {
            continue;
        }
        let registry = open(config, kind)?;
        for (package, last) in &packages {
            if !package.published || package.ecosystem != kind.ecosystem() {
                continue;
            }
            let version = last.as_ref().map_or(Version::new(0, 0, 0), |last| last.version.clone());
            let wanted = Wanted { name: &package.published_name, version: &version, wheels: wheels(config, &ids, &package.id)? };
            let found = registry.presence(&wanted).and_then(|presence| match (presence, last) {
                // The version may be from before the configuration had this many targets.
                (Presence::Package, Some(last)) if wanted.wheels > 0 => {
                    let wheels = wheels_at(git, &last.commit, &ids, &package.id)?.min(wanted.wheels);
                    registry.presence(&Wanted { wheels, ..wanted })
                }
                (Presence::Hidden, _) if is_public(repository, &package.directory) => Ok(Presence::Nothing),
                _ => Ok(presence),
            });
            match found {
                Ok(Presence::Version) => {}
                Ok(Presence::Hidden) => warnings.push(format!(
                    "{} shows no package named `{}`, so it is private or not there; a version of it that is missing is not published again",
                    registry.name(),
                    package.published_name
                )),
                Ok(presence) => {
                    if last.is_some() {
                        repository.absent.push(package.id.clone());
                    }
                    if presence == Presence::Nothing {
                        warnings.push(format!(
                            "{} has no package named `{}` yet; the first version needs a token, because a trusted publisher is set up on a package that exists",
                            registry.name(),
                            package.published_name
                        ));
                    }
                }
                Err(error) => {
                    warnings.push(format!(
                        "could not see whether {} has every version, so one that is missing is not published again: {error:#}",
                        registry.name()
                    ));
                    break;
                }
            }
        }
    }
    Ok(warnings)
}

/// How many wheels the configuration at `commit` makes for a package.
fn wheels_at(git: &Git, commit: &str, ids: &[(&str, &str)], package: &str) -> Result<usize> {
    let checkout = git.checkout(commit)?;
    let config = configuration::load(checkout.git().directory(), &Source::default())?.config;
    Ok(wheels(&config, ids, package)?)
}

/// Whether the npm package in `directory` says that everyone may see it.
fn is_public(repository: &Repository, directory: &str) -> bool {
    let text = manifest::join(directory, "package.json").and_then(|path| repository.files.get(&path)?.as_deref());
    let manifest: Option<serde_json::Value> = text.and_then(|text| serde_json::from_str(text).ok());
    manifest.is_some_and(|manifest| manifest.pointer("/publishConfig/access").is_some_and(|access| access == "public"))
}

/// Publishes packages.
#[derive(Debug)]
pub struct Publish;

/// What `publish` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishInput {
    /// The registry.
    #[arg(value_enum)]
    registry: Kind,
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The packages, or directories that hold them. Every planned package must be among them.
    #[arg(value_name = "FILES", default_value = "packages")]
    #[serde(default = "packages")]
    files: Vec<PathBuf>,
}

fn packages() -> Vec<PathBuf> {
    vec!["packages".into()]
}

impl Operation for Publish {
    const NAME: &'static str = "publish";
    const ABOUT: &'static str = "Upload the packages of the plan to a registry, each after those it needs";
    const EFFECT: Effect = Effect::Remote;
    type Input = PublishInput;
    type Output = Report;

    fn run(input: PublishInput, context: &Context) -> Result<Report> {
        // There is no checkout where the credentials are, so this reads the plan and the packages and nothing else.
        let directory = context.directory.clone().unwrap_or_default();
        let plan = read_plan(&directory.join(&input.plan))?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        let releases: Vec<&Release> =
            plan.pending().filter(|release| release.package.published && release.package.ecosystem == input.registry.ecosystem()).collect();
        if releases.is_empty() {
            promote(&plan, &[input.registry], &mut report)?;
            return Ok(report);
        }
        let registry = open(&plan.config, input.registry)?;
        registry.check()?;
        let ids: Vec<(&str, &str)> = plan.packages().collect();
        let files = collect(&directory, &input.files)?;
        // Everything is found before anything is sent, because an upload cannot be taken back.
        let mut found = Vec::new();
        for release in releases {
            let wheels = wheels(&plan.config, &ids, &release.package.id)?;
            let wanted = Wanted { name: &release.package.published_name, version: &release.version, wheels };
            found.push((release, wanted, registry.files(&wanted, &files)?));
        }
        for (release, _, files) in &found {
            for file in files {
                registry.upload(&plan, release, file, &mut report)?;
            }
        }
        if !report.dry_run {
            settle(registry.as_ref(), found.iter().map(|(_, wanted, _)| wanted), &mut report);
        }
        promote(&plan, &[input.registry], &mut report)?;
        Ok(report)
    }
}

/// Gives the versions that a merge has brought to the plan's branch to the people of its channel.
pub(crate) fn promote(plan: &Plan, kinds: &[Kind], report: &mut Report) -> Result<()> {
    let Some(track) = &plan.track else { return Ok(()) };
    for kind in kinds {
        // A newer version of the package takes the channel over by itself, and moving it here could move it back.
        let is_newer = |release: &Release| plan.releases.iter().any(|newer| newer.package.id == release.package.id);
        let takes = |release: &&Release| release.package.published && release.package.ecosystem == kind.ecosystem();
        let releases = plan.promotions.iter().filter(takes).filter(|release| !is_newer(release));
        for release in releases {
            open(&plan.config, *kind)?.promote(release, track, report)?;
        }
    }
    Ok(())
}

/// Every file among `paths` and in those that are directories.
fn collect(directory: &Path, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        let path = directory.join(path);
        if path.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                files.push(entry?.path());
            }
        } else {
            ensure!(path.is_file(), "{} does not exist; `sendforth pack` makes the packages", path.display());
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Waits until the registry shows what it was given, so that a later job can install it.
fn settle<'a>(registry: &dyn Registry, versions: impl Iterator<Item = &'a Wanted<'a>>, report: &mut Report) {
    for wanted in versions {
        for look in 1..=LOOKS.0 {
            match registry.presence(wanted) {
                Ok(Presence::Version) => break,
                Ok(Presence::Hidden) => {
                    let (name, version) = (wanted.name, wanted.version);
                    report.notes.push(format!("{} has taken {name} {version} and does not show it to everyone", registry.name()));
                    break;
                }
                _ if look == LOOKS.0 => {
                    let (name, version) = (wanted.name, wanted.version);
                    report.notes.push(format!("{} has taken {name} {version} and does not show it yet", registry.name()));
                }
                _ => std::thread::sleep(LOOKS.1),
            }
        }
    }
}

/// The one file among `files` with this name.
fn only(files: &[PathBuf], name: &str) -> Result<Vec<PathBuf>> {
    let mut found = files.iter().filter(|file| file.file_name().is_some_and(|other| other == name));
    match (found.next(), found.next()) {
        (Some(file), None) => Ok(vec![file.clone()]),
        (None, _) => bail!("{name} is not among the packages; `sendforth pack` makes it"),
        (Some(first), Some(second)) => bail!("{} and {} have one name", first.display(), second.display()),
    }
}

/// A credential from the first of these environment variables that is set.
fn token(names: &[&str]) -> Option<String> {
    // `actions/setup-node` sets this when it is given no token.
    const PLACEHOLDER: &str = "XXXXX-XXXXX-XXXXX-XXXXX";
    names.iter().filter_map(|name| std::env::var(name).ok()).find(|value| !value.is_empty() && value != PLACEHOLDER)
}
