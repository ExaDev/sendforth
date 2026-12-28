//! The operations that say what a release would be.

use crate::assets::expected;
use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::releasing::is_proposal;
use crate::tapping::is_behind;
use crate::{forge, plugins, promoting, registry};
use anyhow::{Context as _, Result, bail};
use clap::Args;
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::channel;
use sendforth_core::config::Config;
use sendforth_core::notes;
use sendforth_core::plan::{self, Cause, Plan, Release, Repository};
use sendforth_core::plugin::PluginStep;
use sendforth_core::template::{self, Template, Templates};
use sendforth_core::unit::Unit;
use sendforth_core::version::Bump;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The plan of what `HEAD` would release, and what is known besides.
pub(crate) struct Draft {
    /// The repository it was made from.
    pub repository: Repository,
    /// The plan, with everything that is wrong with it among its warnings.
    pub plan: Plan,
    /// What a person should know about the registries, although nothing in the repository is wrong.
    pub notes: Vec<String>,
}

/// Makes the plan of what `HEAD` would release, with everything worth a person's attention among its warnings.
pub(crate) fn make(context: &Context) -> Result<Plan> {
    let Draft { mut plan, notes, .. } = draft(context)?;
    plan.warnings.extend(notes);
    Ok(plan)
}

pub(crate) fn draft(context: &Context) -> Result<Draft> {
    let (mut repository, loaded) = context.read("HEAD")?;
    let git = context.git()?;
    let mut notes = Vec::new();
    if !channel::is_listed(&repository, &loaded.config)? {
        let branch =
            repository.branch.as_ref().map_or_else(|| "this checkout is on none".to_owned(), |name| format!("`{name}` is none of them"));
        notes.push(format!("releases are made from the branches that `branches` names, and {branch}, so there is nothing to release"));
    }
    if let Some(mut before) = repository.before_release(&channel::channel(&repository, &loaded.config)?) {
        let made = plugins::plan(git.directory(), &mut before, &loaded.config)?;
        let tags = made.units().iter().map(|unit| unit.tag).collect::<Vec<_>>().join(", ");
        match is_unfinished(&git, &repository, &made) {
            Ok(true) => {
                notes.push(format!("{tags} was tagged from this commit and its release is not finished, so this plan finishes it"));
                repository = before;
            }
            Ok(false) => {}
            Err(error) => notes.push(format!("could not see whether the release of {tags} is finished: {error:#}")),
        }
    }
    notes.extend(registry::survey(&mut repository, &loaded.config, &git)?);
    let mut plan = complete(&git, &mut repository, &loaded.config)?;
    let used = loaded.file.as_deref().unwrap_or_default();
    plan.warnings
        .extend(loaded.ignored.iter().map(|file| format!("{file} also holds a configuration and was ignored, because {used} comes first")));
    plan.config_file = loaded.file;
    notes.extend(promoting::outstanding(context, &mut plan)?);
    Ok(Draft { repository, plan, notes })
}

/// The plan of `repository`, which `git` has checked out, with what the plugins ask for and the templates that the configuration names.
pub(crate) fn complete(git: &Git, repository: &mut Repository, config: &Config) -> Result<Plan> {
    let mut plan = plugins::plan(git.directory(), repository, config)?;
    plan.templates = templates(git.directory(), config)?;
    plan.templates.check(&plan)?;
    if is_proposal(git, &plan)? {
        plan.propose();
    }
    Ok(plan)
}

/// The templates that the configuration names, from the working tree as the configuration itself is.
fn templates(directory: &Path, config: &Config) -> Result<Templates> {
    let read = |setting: &str, file: Option<&String>| {
        let read = |file: &String| {
            let text = std::fs::read_to_string(directory.join(file)).with_context(|| format!("{setting}: {file} cannot be read"))?;
            Ok::<_, anyhow::Error>(Template { file: file.clone(), text })
        };
        file.map(read).transpose()
    };
    Ok(Templates {
        notes: read("notes.template", config.notes.template.as_ref())?,
        changelog: read("changelog.template", config.changelog.as_ref().and_then(|settings| settings.template.as_ref()))?,
    })
}

/// Whether a step after the tags of `plan` failed. The tags must be all that this plan makes, or another version of the configuration or of sendforth made them.
fn is_unfinished(git: &Git, repository: &Repository, plan: &Plan) -> Result<bool> {
    let units = plan.units();
    let is_tagged = |tag: &str| repository.tags.iter().any(|made| made.name == tag && made.planned.as_ref() == Some(&repository.head));
    if !plan.config.release.enabled || units.is_empty() || !units.iter().all(|unit| is_tagged(unit.tag)) {
        return Ok(false);
    }
    let forge = forge::open(plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?)?;
    let expected = expected(plan)?;
    for unit in &units {
        // Without a token that may write, a draft looks as if it did not exist. Both are unfinished.
        let Some(release) = forge.find(unit.tag)?.filter(|release| !release.draft) else { return Ok(true) };
        let whole = |name: &String| release.assets.iter().any(|attached| attached.complete && attached.asset.name == *name);
        if !expected.get(unit.tag).into_iter().flatten().all(whole) {
            return Ok(true);
        }
    }
    is_behind(git, plan)
}

/// The releases of `plan`, or only the one of `package`.
fn select<'a>(plan: &'a Plan, package: Option<&str>) -> Result<Vec<&'a Release>> {
    let Some(package) = package else { return Ok(plan.releases.iter().collect()) };
    let found: Vec<&Release> =
        plan.releases.iter().filter(|release| release.package.id == package || release.package.name == package).collect();
    if found.is_empty() && !plan.unchanged.iter().any(|unchanged| unchanged.package.id == package || unchanged.package.name == package) {
        bail!("`{package}` is not a package of this repository; the packages are {}", names(plan).join(", "));
    }
    Ok(found)
}

fn names(plan: &Plan) -> Vec<&str> {
    plan.releases
        .iter()
        .map(|release| release.package.id.as_str())
        .chain(plan.unchanged.iter().map(|unchanged| unchanged.package.id.as_str()))
        .collect()
}

/// Works out what to release.
#[derive(Debug)]
pub struct MakePlan;

/// What `plan` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PlanInput {
    /// Also write the plan to this file, for the steps that carry it out.
    #[arg(long, value_name = "FILE")]
    output: Option<PathBuf>,
    /// Also set the outputs of this GitHub Actions step: `release`, `build` and `publish` say whether there is anything to do, `promote` whether a merge has brought versions from another channel, `matrix` lists the build jobs, and `tag` and `version` are those of a repository that releases one thing.
    #[arg(long)]
    github_output: bool,
}

/// Sets outputs of the running GitHub Actions step.
pub(crate) fn set_outputs(outputs: &[(&str, String)]) -> Result<()> {
    let path =
        std::env::var_os("GITHUB_OUTPUT").context("`--github-output` works only in a step of GitHub Actions, which sets GITHUB_OUTPUT")?;
    let text: String = outputs.iter().map(|(name, value)| format!("{name}={value}\n")).collect();
    std::fs::OpenOptions::new().append(true).create(true).open(path)?.write_all(text.as_bytes())?;
    Ok(())
}

fn write_outputs(plan: &Plan) -> Result<()> {
    let has_plugin = plan.plugins.iter().any(|plugin| plugin.steps.contains(&PluginStep::Publish)) && plan.pending().next().is_some();
    let mut outputs = vec![
        ("release", (!plan.releases.is_empty()).to_string()),
        ("build", (!plan.jobs.is_empty()).to_string()),
        ("publish", (has_plugin || plan.pending().chain(&plan.promotions).any(|release| release.package.published)).to_string()),
        ("promote", (!plan.promotions.is_empty()).to_string()),
        ("matrix", serde_json::json!({ "include": plan.jobs }).to_string()),
    ];
    if let [unit] = plan.units().as_slice() {
        outputs.extend([("tag", unit.tag.to_owned()), ("version", unit.version.to_string())]);
    }
    set_outputs(&outputs)
}

/// A plan, displayed for people.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct PlanReport(Plan);

impl Operation for MakePlan {
    const NAME: &'static str = "plan";
    const ABOUT: &'static str = "Work out which packages to release, at which versions, and why";
    const EFFECT: Effect = Effect::Read;
    type Input = PlanInput;
    type Output = PlanReport;

    fn run(input: PlanInput, context: &Context) -> Result<PlanReport> {
        let plan = make(context)?;
        if let Some(path) = input.output {
            let text = serde_json::to_string_pretty(&plan)?;
            std::fs::write(&path, text).with_context(|| format!("{} cannot be written", path.display()))?;
        }
        if input.github_output {
            write_outputs(&plan)?;
        }
        Ok(PlanReport(plan))
    }
}

const fn bump_name(bump: Bump) -> &'static str {
    match bump {
        Bump::Patch => "patch",
        Bump::Minor => "minor",
        Bump::Major => "major",
    }
}

/// Why a package releases, in words.
struct Reason<'a>(&'a Cause);

impl Display for Reason<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.0 {
            Cause::Commits { bump } => write!(formatter, "its commits call for a {} release", bump_name(*bump)),
            Cause::Dependency { package } => write!(formatter, "it depends on {package}, which releases"),
            Cause::Plugin { plugin, reason } => write!(formatter, "the plugin {plugin} asks for it: {reason}"),
            Cause::Group { group, member } => write!(formatter, "it is in the group {group} with {member}, which releases"),
        }
    }
}

impl Display for PlanReport {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let plan = &self.0;
        writeln!(formatter, "Configuration: {}", plan.config_file.as_deref().unwrap_or("none found, so the defaults apply"))?;
        for warning in &plan.warnings {
            writeln!(formatter, "Warning: {warning}")?;
        }
        for entry in &plan.unpublished {
            let release = &entry.release;
            writeln!(formatter, "\n{}  {}  (tag {})", release.package.id, release.version, release.tag)?;
            writeln!(formatter, "  because its registry does not have this version, although it is tagged")?;
        }
        for release in &plan.promotions {
            let channel = plan.track.as_ref().map(|track| track.channel.as_str()).unwrap_or_default();
            writeln!(formatter, "\n{}  {}  (tag {})", release.package.id, release.version, release.tag)?;
            writeln!(formatter, "  because a merge brought it to the channel {channel}")?;
        }
        if plan.releases.is_empty() {
            let new = if plan.unpublished.is_empty() && plan.promotions.is_empty() { "" } else { "new " };
            return writeln!(formatter, "Nothing {new}to release.");
        }
        if plan.proposed {
            writeln!(formatter, "\nThese are proposed in a pull request, and released once it has merged.")?;
        }
        for release in &plan.releases {
            let previous = release.previous.as_ref().map_or_else(|| "first release".to_owned(), |previous| previous.version.to_string());
            writeln!(formatter, "\n{}  {previous} -> {}  (tag {})", release.package.id, release.version, release.tag)?;
            for cause in &release.causes {
                writeln!(formatter, "  because {}", Reason(cause))?;
            }
            for entry in &release.commits {
                let mark = if entry.message.breaking.is_some() { "!" } else { "" };
                let id: String = entry.id.chars().take(7).collect();
                writeln!(formatter, "  {id} {}{mark}: {}", entry.message.kind, entry.message.description)?;
            }
        }
        Ok(())
    }
}

/// Predicts versions.
#[derive(Debug)]
pub struct Next;

/// What `next`, `notes` and `identity` take.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PackageInput {
    /// Only this package. Every package when left out.
    package: Option<String>,
}

/// The versions that would be released.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct NextVersions {
    /// One entry for each package that would release.
    versions: Vec<NextVersion>,
}

/// The version one package would release.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct NextVersion {
    /// The package.
    package: String,
    /// Its last released version.
    previous: Option<Version>,
    /// The version it would release.
    version: Version,
    /// The tag it would get.
    tag: String,
}

impl Operation for Next {
    const NAME: &'static str = "next";
    const ABOUT: &'static str = "Predict the version of the next release";
    const EFFECT: Effect = Effect::Read;
    type Input = PackageInput;
    type Output = NextVersions;

    fn run(input: PackageInput, context: &Context) -> Result<NextVersions> {
        let plan = make(context)?;
        let version = |release: &Release| NextVersion {
            package: release.package.id.clone(),
            previous: release.previous.as_ref().map(|previous| previous.version.clone()),
            version: release.version.clone(),
            tag: release.tag.clone(),
        };
        Ok(NextVersions { versions: select(&plan, input.package.as_deref())?.into_iter().map(version).collect() })
    }
}

impl Display for NextVersions {
    /// One version alone on its line, so that a script can read it. Several with their packages' names.
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.versions.as_slice() {
            [only] => writeln!(formatter, "{}", only.version),
            several => several.iter().try_for_each(|next| writeln!(formatter, "{} {}", next.package, next.version)),
        }
    }
}

/// Writes release notes.
#[derive(Debug)]
pub struct Notes;

/// The notes of the releases to come.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseNotes {
    /// One entry for each tag that would be made.
    releases: Vec<PackageNotes>,
}

/// The notes of what one tag releases.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PackageNotes {
    /// The packages.
    packages: Vec<String>,
    /// The tag they would get.
    tag: String,
    /// The notes as data.
    notes: notes::Document,
    /// The notes as Markdown.
    markdown: String,
}

impl Operation for Notes {
    const NAME: &'static str = "notes";
    const ABOUT: &'static str = "Write the notes of the next release";
    const EFFECT: Effect = Effect::Read;
    type Input = PackageInput;
    type Output = ReleaseNotes;

    fn run(input: PackageInput, context: &Context) -> Result<ReleaseNotes> {
        let plan = make(context)?;
        let wanted = select(&plan, input.package.as_deref())?;
        let units = plan.units().into_iter().filter(|unit| wanted.iter().any(|release| release.tag == unit.tag));
        let write = |unit: Unit<'_>| {
            let packages = unit.releases.iter().map(|release| release.package.id.clone()).collect();
            let markdown = template::notes(&plan, &unit)?;
            Ok(PackageNotes { packages, tag: unit.tag.to_owned(), markdown, notes: notes::document(&plan, &unit) })
        };
        Ok(ReleaseNotes { releases: units.map(write).collect::<Result<_>>()? })
    }
}

impl Display for ReleaseNotes {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.releases.as_slice() {
            [only] => formatter.write_str(&only.markdown),
            several => several.iter().try_for_each(|release| writeln!(formatter, "# {}\n\n{}", release.tag, release.markdown)),
        }
    }
}

/// Says what a build is.
#[derive(Debug)]
pub struct Identity;

/// What the current commit is.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct BuildIdentity {
    /// The full id of the commit.
    commit: String,
    /// One entry for each package.
    packages: Vec<PackageIdentity>,
}

/// What a build of one package from the current commit is.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PackageIdentity {
    /// The package.
    package: String,
    /// The version, only when the current commit carries that release's tag.
    release: Option<Version>,
    /// The version the next release would have. Absent when nothing would release.
    next: Option<Version>,
}

impl Operation for Identity {
    const NAME: &'static str = "identity";
    const ABOUT: &'static str = "Say whether the current commit is a release, and which";
    const EFFECT: Effect = Effect::Read;
    type Input = PackageInput;
    type Output = BuildIdentity;

    fn run(input: PackageInput, context: &Context) -> Result<BuildIdentity> {
        let (mut repository, loaded) = context.read("HEAD")?;
        let plan = plugins::plan(context.git()?.directory(), &mut repository, &loaded.config)?;
        select(&plan, input.package.as_deref())?;
        let next = |id: &str| plan.releases.iter().find(|release| release.package.id == id).map(|release| release.version.clone());
        let packages = plan::tagged_at_head(&repository, &loaded.config)?
            .into_iter()
            .filter(|(package, _)| input.package.as_ref().is_none_or(|wanted| *wanted == package.id || *wanted == package.name))
            .map(|(package, release)| PackageIdentity { next: next(&package.id), package: package.id, release })
            .collect();
        Ok(BuildIdentity { commit: repository.head, packages })
    }
}

impl Display for BuildIdentity {
    /// The version of a release, or else the short commit id, which claims no version.
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let commit: String = self.commit.chars().take(7).collect();
        let identity = |package: &PackageIdentity| package.release.as_ref().map_or_else(|| commit.clone(), ToString::to_string);
        match self.packages.as_slice() {
            [only] => writeln!(formatter, "{}", identity(only)),
            several => several.iter().try_for_each(|package| writeln!(formatter, "{} {}", package.package, identity(package))),
        }
    }
}
