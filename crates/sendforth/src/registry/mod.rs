//! The package registries: what they have, and how a package gets there.

mod attestation;
mod cargo;
mod identity;
mod npm;
mod python;

pub(crate) use npm::missing_files;

use crate::operation::{Context, Effect, Operation};
use crate::steps::{Report, read_plan};
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::config::{Config, Ecosystem};
use sendforth_core::plan::{Plan, Release, Repository, last_releases};
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often and how long apart a registry is asked whether it shows a new version.
const LOOKS: (u32, Duration) = (60, Duration::from_secs(5));

/// What a registry has of a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Presence {
    /// The version, complete.
    Version,
    /// The package, without the version.
    Package,
    /// Nothing by that name.
    Nothing,
}

/// A place that packages of one kind are published to.
pub(crate) trait Registry {
    /// What people call it.
    fn name(&self) -> &str;

    /// What it has of the package.
    fn presence(&self, name: &str, version: &Version) -> Result<Presence>;

    /// Which of these files are the package's, at least one and in the order to upload them.
    fn files(&self, release: &Release, files: &[PathBuf]) -> Result<Vec<PathBuf>>;

    /// Uploads a file, unless the registry has it.
    fn upload(&self, plan: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()>;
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
pub(crate) fn survey(repository: &mut Repository, config: &Config) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for kind in [Kind::Cargo, Kind::Npm, Kind::Python] {
        if !config.publish.takes(kind.ecosystem()) {
            continue;
        }
        let registry = open(config, kind)?;
        for (package, last) in last_releases(repository, config)? {
            if !package.published || package.ecosystem != kind.ecosystem() {
                continue;
            }
            let version = last.as_ref().map_or(Version::new(0, 0, 0), |last| last.version.clone());
            match registry.presence(&package.published_name, &version) {
                Ok(Presence::Version) => {}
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
            return Ok(report);
        }
        let registry = open(&plan.config, input.registry)?;
        let files = collect(&directory, &input.files)?;
        // Everything is found before anything is sent, because an upload cannot be taken back.
        let found = releases.iter().map(|release| Ok((*release, registry.files(release, &files)?))).collect::<Result<Vec<_>>>()?;
        for (release, files) in &found {
            for file in files {
                registry.upload(&plan, release, file, &mut report)?;
            }
        }
        if !report.dry_run {
            settle(registry.as_ref(), &releases, &mut report);
        }
        Ok(report)
    }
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
fn settle(registry: &dyn Registry, releases: &[&Release], report: &mut Report) {
    for release in releases {
        let package = &release.package.published_name;
        let mut looks = 0;
        while !registry.presence(package, &release.version).is_ok_and(|presence| presence == Presence::Version) {
            looks += 1;
            if looks == LOOKS.0 {
                report.notes.push(format!("{} has taken {package} {} and does not show it yet", registry.name(), release.version));
                break;
            }
            std::thread::sleep(LOOKS.1);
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
