//! The package registries: what they have, and how a package gets there.

pub(crate) mod attestation;
mod cargo;
mod cocoapods;
mod dart;
mod galaxy;
mod go;
mod identity;
mod jsr;
mod maven;
mod npm;
mod python;

pub(crate) use cargo::index_path;
pub(crate) use jsr::pack as pack_jsr;
pub(crate) use maven::bundle_name;
pub(crate) use npm::missing_files;
pub(crate) use python::split as wheel_or_source;

use crate::configuration::{self, Source};
use crate::git::Git;
use crate::http::{asked_to_wait, check_private};
use crate::operation::{Context, Effect, Operation};
use crate::plugins;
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
use sendforth_core::packages::Package;
use sendforth_core::plan::{Plan, Release, Repository, last_releases};
use sendforth_core::plugin::{Call, PluginStep};
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often and how long apart a registry is asked whether it shows a new version.
const LOOKS: (u32, Duration) = (60, Duration::from_secs(5));

/// The environment variable in which a job names the hosts of the registries, besides the public ones, that may have its credentials.
const TRUSTED: &str = "SENDFORTH_REGISTRIES";

/// The longest pause before a registry that names no time is asked again, as a power of two in seconds.
const LONGEST_PAUSE: u32 = 8;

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
    /// The package.
    pub package: &'a Package,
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

    /// Which of these files are the package's, all that make up the version and in the order to upload them. None for a kind of package that the registry fetches by itself.
    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>>;

    /// Fails when a file holds another package or version than its name says.
    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()>;

    /// Publishes a version from its files, unless the registry has it.
    fn publish(&self, plan: &Plan, release: &Release, files: &[PathBuf], report: &mut Report) -> Result<()> {
        files.iter().try_for_each(|file| self.upload(plan, release, file, report))
    }

    /// Publishes a version using an explicit dist-tag override when the registry supports dist-tags.
    fn publish_tagged(
        &self,
        plan: &Plan,
        release: &Release,
        files: &[PathBuf],
        tag: Option<&str>,
        report: &mut Report,
    ) -> Result<()> {
        let _ = tag;
        self.publish(plan, release, files, report)
    }

    /// Whether this registry supports dist-tags (such as npm), allowing snapshot builds to be published under an explicit non-`latest` tag.
    fn supports_dist_tags(&self) -> bool {
        false
    }

    /// Whether these files are of a package that the registry does not know yet.
    fn is_new(&self, wanted: &Wanted<'_>, _: &[PathBuf]) -> Result<bool> {
        Ok(self.presence(wanted)? == Presence::Nothing)
    }

    /// Whether the environment holds what a package needs that the registry does not know yet.
    fn has_credential(&self) -> bool;

    /// How the first version of the package `name` gets there. `None` where it gets there like every other.
    fn first(&self, name: &str) -> Option<First>;

    /// Uploads a file, unless the registry has it.
    fn upload(&self, plan: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()>;

    /// Gives a version that it has to the people of another channel. Most registries know no channels.
    fn promote(&self, _: &Release, _: &Track, _: &mut Report) -> Result<()> {
        Ok(())
    }
}

/// How the first version of a package gets to a registry.
pub(crate) struct First {
    /// What a person does before that, whatever the credential is.
    pub before: Option<String>,
    /// Where the token comes from and where it goes.
    pub token: String,
    /// What does without a token.
    pub instead: Option<String>,
    /// The page on which the package gets a trusted publisher once it exists.
    pub afterwards: Option<String>,
}

impl First {
    /// What a person has to do before the first version of the package `name` can be published.
    fn needed(&self, name: &str, registry: &str) -> String {
        let instead = self.instead.as_ref().map(|instead| format!(", or add {instead}")).unwrap_or_default();
        let reason = if self.afterwards.is_some() && self.instead.is_none() {
            ", because only a package that exists can have a trusted publisher"
        } else {
            ""
        };
        let before = self.before.as_ref().map(|before| format!("{before}. After that, ")).unwrap_or_default();
        format!("{registry} has no package named `{name}` yet; {before}its first version needs a token{reason}: {}{instead}", self.token)
    }

    /// What is left to do once the first version is there.
    fn left(&self, name: &str) -> Option<String> {
        let page = self.afterwards.as_ref()?;
        Some(format!(
            "{name} exists now; add {} as its trusted publisher at {page}, and later versions need no token",
            identity::workflow()
        ))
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
    /// Ansible Galaxy, or the server that the configuration names.
    Galaxy,
    /// Maven Central.
    Maven,
    /// pub.dev, or the repository that the configuration names.
    Dart,
    /// The repository of podspecs that the configuration names.
    Cocoapods,
    /// JSR, or the registry that the configuration names.
    Jsr,
    /// The proxy of Go modules, which fetches the tag.
    Go,
    /// Whatever the plugins that take part in this step publish to.
    Plugins,
}

/// Every registry that sendforth itself knows.
pub(crate) const KINDS: [Kind; 9] =
    [Kind::Cargo, Kind::Npm, Kind::Python, Kind::Galaxy, Kind::Maven, Kind::Dart, Kind::Cocoapods, Kind::Jsr, Kind::Go];

impl Kind {
    /// The kinds of packages that it takes, the first of which has its name.
    const fn ecosystems(self) -> &'static [Ecosystem] {
        match self {
            Self::Cargo => &[Ecosystem::Cargo],
            Self::Npm => &[Ecosystem::Npm],
            Self::Python => &[Ecosystem::Python],
            Self::Galaxy => &[Ecosystem::Galaxy, Ecosystem::GalaxyRole],
            Self::Maven => &[Ecosystem::Maven],
            Self::Dart => &[Ecosystem::Dart],
            Self::Cocoapods => &[Ecosystem::Cocoapods],
            Self::Jsr => &[Ecosystem::Jsr],
            Self::Go => &[Ecosystem::Go],
            Self::Plugins => &[],
        }
    }

    pub(crate) fn takes(self, package: &Package) -> bool {
        package.published && self.ecosystems().contains(&package.ecosystem)
    }
}

impl Display for Kind {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.ecosystems().first().map_or("plugins", |ecosystem| ecosystem.as_str()))
    }
}

/// Checks that a credential may be sent to `address`, whose host must be one of `public` or one that the environment names.
///
/// The address comes from the plan, and the job that wrote the plan runs the repository's code. So the plan cannot vouch for where a credential goes.
///
/// # Errors
///
/// Fails when the host is neither, and when the address is not encrypted.
pub(crate) fn check_trusted(address: &str, public: &[&str]) -> Result<()> {
    let host = Url::parse(address)?.host_str().unwrap_or_default().to_owned();
    // SSH encrypts what it sends, and proves that it has a key without sending it.
    if !address.starts_with("ssh://") {
        check_private(address)?;
    }
    let named = std::env::var(TRUSTED).unwrap_or_default();
    ensure!(
        public.contains(&host.as_str()) || named.split_whitespace().any(|named| named == host),
        "{address} came from the configuration, which cannot decide where a credential goes; if this job may publish to {host}, set {TRUSTED} to that name in the job's own environment"
    );
    Ok(())
}

/// The registry that the configuration names for this kind of package, for the repository at `url`.
fn open(config: &Config, kind: Kind, url: Option<&str>) -> Result<Box<dyn Registry>> {
    let missing = || format!("the configuration has no `publish.{kind}`");
    Ok(match kind {
        Kind::Cargo => Box::new(cargo::Crates::new(config.publish.cargo.as_ref().with_context(missing)?)?),
        Kind::Npm => Box::new(npm::Npm::new(config.publish.npm.as_ref().with_context(missing)?)?),
        Kind::Python => Box::new(python::Index::new(config.publish.python.as_ref().with_context(missing)?)?),
        Kind::Galaxy => Box::new(galaxy::Galaxy::new(config.publish.galaxy.as_ref().with_context(missing)?, url)?),
        Kind::Maven => Box::new(maven::Central::new(config.publish.maven.as_ref().with_context(missing)?)?),
        Kind::Dart => Box::new(dart::Pub::new(config.publish.dart.as_ref().with_context(missing)?)?),
        Kind::Cocoapods => Box::new(cocoapods::Specs::new(config.publish.cocoapods.as_ref().with_context(missing)?, config, url)),
        Kind::Jsr => Box::new(jsr::Jsr::new(config.publish.jsr.as_ref().with_context(missing)?)?),
        Kind::Go => Box::new(go::Proxy::new(config.publish.go.as_ref().with_context(missing)?)?),
        Kind::Plugins => bail!("plugins are no registry of sendforth's own"),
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
        if !kind.ecosystems().iter().any(|ecosystem| config.publish.takes(*ecosystem)) {
            continue;
        }
        let registry = open(config, kind, repository.url.as_deref())?;
        for (package, last) in &packages {
            if !kind.takes(package) {
                continue;
            }
            let version = last.as_ref().map_or(Version::new(0, 0, 0), |last| last.version.clone());
            let wanted = Wanted { package, version: &version, wheels: wheels(config, &ids, &package.id)? };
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
                    match last {
                        // What its build made is in no commit.
                        Some(last) if package.ecosystem == Ecosystem::Npm && package.manifest.is_none() => warnings.push(format!(
                            "{} does not have {} {}, which only the workflow run that built it can publish; run its failed job again, or leave it to the next release",
                            registry.name(),
                            package.published_name,
                            last.version
                        )),
                        Some(_) => repository.absent.push(package.id.clone()),
                        None => {}
                    }
                    if presence == Presence::Nothing
                        && let Some(first) = registry.first(&package.published_name)
                    {
                        warnings.push(first.needed(&package.published_name, registry.name()));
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
    /// The packages, or directories that hold them. Every planned package that is a file must be among them.
    #[arg(value_name = "FILES", default_value = "packages")]
    #[serde(default = "packages")]
    files: Vec<PathBuf>,
    /// How many minutes to wait in all when the registry limits how fast packages may arrive. What is left after that is published by running this again, or by the next release.
    #[arg(long, value_name = "MINUTES", default_value_t = wait())]
    #[serde(default = "wait")]
    wait: u64,
    /// Publish a snapshot plan under this explicit non-`latest` dist-tag, on a registry that supports dist-tags.
    #[arg(long, value_name = "TAG")]
    #[serde(default)]
    tag: Option<String>,
}

const fn wait() -> u64 {
    60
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
        let directory = std::path::absolute(context.directory.as_deref().unwrap_or(Path::new(".")))?;
        let plan = read_plan(&directory.join(&input.plan))?;
        match input.publish(&plan, &directory, context.dry_run) {
            // The job of a registry holds the identity that publishes, so nothing from the repository starts there.
            Err(error) if input.registry == Kind::Plugins && !context.dry_run => {
                match plugins::failed(&directory, &plan, Self::NAME, &format!("{error:#}")) {
                    Ok(()) => Err(error),
                    Err(also) => bail!("{error:#} (and reporting it failed: {also:#})"),
                }
            }
            result => result,
        }
    }
}

impl PublishInput {
    fn publish(&self, plan: &Plan, directory: &Path, dry_run: bool) -> Result<Report> {
        let mut report = Report { dry_run, ..Report::default() };
        let explicit_tag = match (plan.purpose, self.tag.as_deref().map(str::trim)) {
            (Purpose::Release, None) => None,
            (Purpose::Release, Some(_)) => bail!("`--tag` is only for snapshot plans made with `plan --snapshot`"),
            (Purpose::Nightly, _) => {
                report.notes.push("this plan is for a build between releases, which goes to no registry".to_owned());
                return Ok(report);
            }
            (Purpose::Snapshot, tag) => {
                ensure!(
                    self.registry != Kind::Plugins,
                    "a snapshot plan can only be published to a registry that supports dist-tags"
                );
                let registry = open(&plan.config, self.registry, plan.url.as_deref())?;
                ensure!(
                    registry.supports_dist_tags(),
                    "{} does not support dist-tags, so snapshot builds cannot be published there",
                    registry.name()
                );
                let tag = tag
                    .filter(|tag| !tag.is_empty())
                    .context("publishing a snapshot requires `--tag <TAG>` with a non-`latest` dist-tag")?;
                ensure!(!tag.eq_ignore_ascii_case("latest"), "snapshot builds cannot be published to the `latest` dist-tag");
                ensure!(semver::VersionReq::parse(tag).is_err(), "`{tag}` looks like a version range, which cannot be a dist-tag");
                Some(tag)
            }
        };
        if self.registry == Kind::Plugins {
            return through_plugins(directory, plan, &self.files, report);
        }
        let releases: Vec<&Release> = plan.pending().filter(|release| self.registry.takes(&release.package)).collect();
        if releases.is_empty() {
            if plan.purpose == Purpose::Release {
                promote(plan, &[self.registry], &mut report)?;
            }
            return Ok(report);
        }
        let registry = open(&plan.config, self.registry, plan.url.as_deref())?;
        registry.check()?;
        let ids: Vec<(&str, &str)> = plan.packages().collect();
        let files = collect(directory, &self.files)?;
        // Everything is found before anything is sent, because an upload cannot be taken back.
        let mut found = Vec::new();
        for release in &releases {
            let wheels = wheels(&plan.config, &ids, &release.package.id)?;
            let wanted = Wanted { package: &release.package, version: &release.version, wheels };
            let files = registry.files(&wanted, &files)?;
            files.iter().try_for_each(|file| registry.inspect(&wanted, file))?;
            found.push((*release, wanted, files));
        }
        let new = unknown(registry.as_ref(), &found, &mut report)?;
        let mut patience = Duration::from_secs(self.wait.saturating_mul(60));
        for (index, (release, _, files)) in found.iter().enumerate() {
            let mut refusals = 0;
            while let Err(error) = registry.publish_tagged(plan, release, files, explicit_tag, &mut report) {
                let Some(asked) = asked_to_wait(&error) else { return Err(error) };
                // A server that names no time is asked less and less often.
                let pause = asked.max(Duration::from_secs(1 << refusals.min(LONGEST_PAUSE)));
                refusals += 1;
                let Some(left) = patience.checked_sub(pause) else {
                    return Err(error.context(unfinished(registry.name(), &releases, index, pause)));
                };
                patience = left;
                eprintln!("{} takes the next package in {} seconds", registry.name(), pause.as_secs());
                std::thread::sleep(pause);
            }
        }
        if !report.dry_run {
            report.notes.extend(new.iter().filter_map(|name| registry.first(name)?.left(name)));
            settle(registry.as_ref(), found.iter().map(|(_, wanted, _)| wanted), &mut report);
        }
        if plan.purpose == Purpose::Release {
            promote(plan, &[self.registry], &mut report)?;
        }
        Ok(report)
    }
}

/// Lets the plugins publish.
fn through_plugins(directory: &Path, plan: &Plan, files: &[PathBuf], mut report: Report) -> Result<Report> {
    if plan.pending().next().is_none() {
        return Ok(report);
    }
    let takes_part = plan.plugins.iter().any(|plugin| plugin.steps.contains(&PluginStep::Publish));
    ensure!(takes_part, "no plugin of this plan takes part in `publish`");
    let mut plan = plan.clone();
    if plan.proposed {
        // Only the versions that were tagged before can be published now.
        plan.releases.clear();
    }
    let files: Vec<String> = collect(directory, files)?.iter().map(|path| path.display().to_string()).collect();
    let call = |plan| Call::Publish { plan, files: files.clone() };
    plugins::take_part(directory, &plan, &mut report, PluginStep::Publish, call)?;
    Ok(report)
}

/// The packages among `found` that the registry does not know. Fails when there is no credential for one, before anything is sent.
fn unknown(registry: &dyn Registry, found: &[(&Release, Wanted<'_>, Vec<PathBuf>)], report: &mut Report) -> Result<Vec<String>> {
    let mut new = Vec::new();
    for (_, wanted, files) in found {
        if registry.is_new(wanted, files)? {
            new.push(wanted.package.published_name.clone());
        }
    }
    if !new.is_empty() && !registry.has_credential() {
        let needed: Vec<String> = new.iter().filter_map(|name| Some(registry.first(name)?.needed(name, registry.name()))).collect();
        ensure!(report.dry_run, "{}", needed.join("\n"));
        report.notes.extend(needed);
    }
    Ok(new)
}

/// Says how far a run came that a registry's limit stopped.
fn unfinished(registry: &str, releases: &[&Release], done: usize, pause: Duration) -> String {
    let named = |releases: &[&Release]| {
        releases.iter().map(|release| format!("{} {}", release.package.published_name, release.version)).collect::<Vec<_>>().join(", ")
    };
    let (published, left) = releases.split_at_checked(done).unwrap_or((releases, &[]));
    let published = if published.is_empty() { "nothing".to_owned() } else { named(published) };
    format!(
        "{registry} takes no more packages for {} seconds, which is longer than `--wait` allows. It has {published}, and {} is left. Run this step again after that, or let the next release publish the rest",
        pause.as_secs(),
        named(left)
    )
}

/// Gives the versions that a merge has brought to the plan's branch to the people of its channel.
pub(crate) fn promote(plan: &Plan, kinds: &[Kind], report: &mut Report) -> Result<()> {
    let Some(track) = &plan.track else { return Ok(()) };
    for kind in kinds {
        // A newer version of the package takes the channel over by itself, and moving it here could move it back.
        let is_newer = |package: &Package| plan.releases.iter().any(|release| release.package.id == package.id);
        let releases = plan.promotions.iter().filter(|release| kind.takes(&release.package) && !is_newer(&release.package));
        for release in releases {
            open(&plan.config, *kind, plan.url.as_deref())?.promote(release, track, report)?;
        }
    }
    Ok(())
}

/// Every file among `paths` and in those that are directories. One that does not exist holds none, because not every kind of package has a file.
fn collect(directory: &Path, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in paths {
        let path = directory.join(path);
        if path.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                files.push(entry?.path());
            }
        } else if path.is_file() {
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
                    let (name, version) = (&wanted.package.published_name, wanted.version);
                    report.notes.push(format!("{} has taken {name} {version} and does not show it to everyone", registry.name()));
                    break;
                }
                _ if look == LOOKS.0 => {
                    let (name, version) = (&wanted.package.published_name, wanted.version);
                    report.notes.push(format!("{} has taken {name} {version} and does not show it yet", registry.name()));
                }
                _ => std::thread::sleep(LOOKS.1),
            }
        }
    }
}

/// Checks that a file holds what is wanted, by the name and the version that it gives itself.
fn check_content(file: &Path, name: Option<&str>, version: Option<&str>, wanted: &Wanted<'_>) -> Result<()> {
    let held = format!("{} {}", name.unwrap_or("nothing"), version.unwrap_or("without a version"));
    let planned = format!("{} {}", wanted.package.published_name, wanted.version);
    ensure!(held == planned, "{} holds {held}, and the plan has {planned}; run `sendforth pack` again", file.display());
    Ok(())
}

/// The manifest called `wanted` at the root of a `.tar.gz`.
fn packed_manifest(file: &Path, wanted: &str) -> Result<serde_json::Value> {
    for entry in tar::Archive::new(flate2::read::GzDecoder::new(std::fs::File::open(file)?)).entries()? {
        let mut entry = entry?;
        // Some tools put `./` before every name.
        let is_wanted =
            entry.path()?.components().filter(|part| *part != std::path::Component::CurDir).collect::<PathBuf>() == Path::new(wanted);
        if is_wanted {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text)?;
            return Ok(manifest::parse(wanted, &text)?);
        }
    }
    bail!("{} holds no {wanted}", file.display())
}

/// The text of a manifest's field.
fn field<'a>(manifest: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    manifest.get(name)?.as_str()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_version_is_explained_for_each_registry() {
        let publish = serde_json::json!({ "publish": { "cargo": {}, "npm": {}, "python": {}, "galaxy": {}, "maven": {}, "dart": {}, "jsr": {}, "go": {}, "cocoapods": { "repository": "o/specs" } } });
        let config: Config = serde_json::from_value(publish).unwrap();
        let needed = |kind| {
            let registry = open(&config, kind, None).unwrap();
            registry.first("demo").unwrap().needed("demo", registry.name())
        };
        let cargo = needed(Kind::Cargo);
        assert!(
            cargo.starts_with("crates.io has no package named `demo` yet")
                && cargo.contains("only a package that exists can have a trusted publisher")
        );
        assert!(cargo.contains("https://crates.io/settings/tokens") && cargo.contains("CARGO_REGISTRY_TOKEN"), "{cargo}");
        assert!(needed(Kind::Npm).contains("NPM_TOKEN"));
        // PyPI can trust a workflow with a project that does not exist yet.
        let python = needed(Kind::Python);
        assert!(
            python.contains("https://pypi.org/manage/account/publishing/") && !python.contains("only a package that exists"),
            "{python}"
        );
        assert!(needed(Kind::Galaxy).contains("ANSIBLE_GALAXY_TOKEN"));
        let maven = needed(Kind::Maven);
        assert!(
            maven.contains("https://central.sonatype.com/publishing/namespaces") && maven.contains("MAVEN_CENTRAL_PASSWORD"),
            "{maven}"
        );
        assert!(needed(Kind::Dart).contains("dart pub publish"));
        assert!(needed(Kind::Cocoapods).contains("SENDFORTH_TAP_TOKEN"));
        // JSR can trust a workflow with a package that has no version yet.
        let jsr = needed(Kind::Jsr);
        assert!(jsr.contains("make it at https://jsr.io/new") && !jsr.contains("only a package that exists"), "{jsr}");
        assert!(open(&config, Kind::Go, None).unwrap().first("demo").is_none());
        let left = |kind| open(&config, kind, None).unwrap().first("demo").unwrap().left("demo").unwrap();
        assert!(left(Kind::Cargo).contains("https://crates.io/crates/demo/settings"));
        assert!(left(Kind::Dart).contains("https://pub.dev/packages/demo/admin"));
    }
}
