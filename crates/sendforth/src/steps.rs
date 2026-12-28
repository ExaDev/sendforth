//! What the steps that carry out a plan share: reading it, checking that it still holds, and recording what is done.

use crate::forge::{self, Forge};
use crate::git::{Author, Git};
use crate::hooks;
use crate::operation::Context;
use crate::plugins;
use anyhow::{Context as _, Result, bail, ensure};
use schemars::JsonSchema;
use sendforth_core::config::ForgeKind;
use sendforth_core::plan::{FORMAT, Plan};
use sendforth_core::plugin::{Call, PluginStep};
pub use sendforth_core::plugin::{Step, StepOutcome};
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt::{self, Display, Formatter};
use std::path::Path;

/// What a step did, or would do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    /// Whether this was a dry run, which changes nothing.
    pub dry_run: bool,
    /// What was done, in order.
    pub steps: Vec<Step>,
    /// What a person should know or still has to do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Report {
    /// Does `action` unless this is a dry run, and records it either way. Returns `None` for a dry run.
    ///
    /// # Errors
    ///
    /// Fails when the action does.
    pub fn act<T>(&mut self, action: impl Into<String>, work: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
        let action = action.into();
        let result = if self.dry_run { None } else { Some(work().with_context(|| format!("could not {action}"))?) };
        let outcome = if self.dry_run { StepOutcome::Planned } else { StepOutcome::Done };
        self.steps.push(Step { action, outcome });
        Ok(result)
    }

    /// Records something that needs no doing, because it was done before.
    pub fn already(&mut self, action: impl Into<String>) {
        self.steps.push(Step { action: action.into(), outcome: StepOutcome::Already });
    }
}

impl Display for Report {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.steps.is_empty() {
            writeln!(formatter, "Nothing to do.")?;
        }
        self.steps.iter().try_for_each(|step| match step.outcome {
            StepOutcome::Done => writeln!(formatter, "done: {}", step.action),
            StepOutcome::Already => writeln!(formatter, "already done: {}", step.action),
            StepOutcome::Planned => writeln!(formatter, "would {}", step.action),
        })?;
        self.notes.iter().try_for_each(|note| writeln!(formatter, "note: {note}"))
    }
}

/// Reads a plan file.
///
/// # Errors
///
/// Fails when the file cannot be read, or another version of sendforth wrote it in a format this one does not know.
pub fn read_plan(path: &Path) -> Result<Plan> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("{} cannot be read; `sendforth plan --output` writes one", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("{} is not a plan", path.display()))?;
    let format = value.get("format").and_then(serde_json::Value::as_u64);
    ensure!(format == Some(u64::from(FORMAT)), "{} has a format that this version of sendforth does not know", path.display());
    serde_path_to_error::deserialize(value).with_context(|| format!("{} is not a plan", path.display()))
}

/// A plan on its way to being carried out.
pub(crate) struct Session {
    pub git: Git,
    pub plan: Plan,
    pub report: Report,
    plan_file: std::path::PathBuf,
    /// The name of the operation.
    step: &'static str,
}

impl Session {
    /// Opens the repository of `context` with the plan at `path`, for the operation `step`.
    pub fn open(context: &Context, path: &Path, step: &'static str) -> Result<Self> {
        let git = context.git()?;
        let plan = read_plan(path)?;
        let plan_file = std::path::absolute(path)?;
        Ok(Self { git, plan, report: Report { dry_run: context.dry_run, ..Report::default() }, plan_file, step })
    }

    /// A dry run of `plan`, which says what is left to do.
    pub fn rehearsal(git: Git, plan: Plan) -> Self {
        Self { git, plan, report: Report { dry_run: true, ..Report::default() }, plan_file: std::path::PathBuf::new(), step: "plan" }
    }

    /// Does `work` in a checkout of an earlier commit, with the part of the plan that was tagged there and not published.
    pub fn at(&mut self, commit: &str, work: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let checkout = self.git.checkout(commit)?;
        let mut session = Self {
            git: checkout.git().clone(),
            plan: self.plan.resumed(commit),
            report: self.report.clone(),
            plan_file: self.plan_file.clone(),
            step: self.step,
        };
        let result = work(&mut session);
        self.report = session.report;
        result
    }

    /// The forge that hosts the repository.
    pub fn forge(&self) -> Result<Box<dyn Forge>> {
        let url = self.plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
        forge::open(self.plan.forge, url, &self.plan.config.forge)
    }

    /// The branch that releases are made from.
    pub fn branch(&self) -> Result<&str> {
        let branch = self.plan.config.commit.branch.as_deref().or(self.plan.branch.as_deref());
        branch.context("this checkout is on no branch; set `commit.branch` to the one releases are made from")
    }

    /// Who the release's commits and tags are by.
    pub fn author(&self) -> Author {
        let settings = &self.plan.config.commit;
        Author::choose(&self.git, settings.author_name.as_deref(), settings.author_email.as_deref())
    }

    /// Runs hooks with `more` in their environment, or records them in a dry run.
    pub fn hooks(&mut self, name: &str, commands: &[String], more: &[(&str, &OsStr)]) -> Result<()> {
        for command in commands {
            let (git, plan, file, step) = (&self.git, &self.plan, &self.plan_file, self.step);
            self.report.act(format!("run the {name} hook `{command}`"), || hooks::run(git.directory(), command, plan, file, step, more))?;
        }
        Ok(())
    }

    /// Lets the plugins do their share of a step, and returns the files that they made.
    pub fn plugins(&mut self, step: PluginStep, call: impl Fn(Box<Plan>) -> Call) -> Result<Vec<String>> {
        plugins::take_part(self.git.directory(), &self.plan, &mut self.report, step, call)
    }

    /// Whether the plan is for a build between releases, which is never `what`. Says so in the report when it is.
    pub fn skips_unreleased(&mut self, what: &str) -> bool {
        let is_unreleased = self.plan.purpose != Purpose::Release;
        if is_unreleased {
            self.report.notes.push(format!("this plan is for a build between releases, which is not {what}"));
        }
        is_unreleased
    }

    /// Checks that the checkout is at the planned commit.
    pub fn check_head(&self) -> Result<()> {
        let head = self.git.commit_of("HEAD").context("the repository has no commit")?;
        ensure!(head == self.plan.head, "this checkout is at {head}, and the plan is for {}; check that commit out", self.plan.head);
        Ok(())
    }

    /// Does `work`. When it fails, runs the failure hooks, tells the plugins and opens the failure issue, and then fails with the reason `work` gave.
    pub fn guard(mut self, work: impl FnOnce(&mut Self) -> Result<()>) -> Result<Report> {
        let Err(error) = work(&mut self) else { return Ok(self.report) };
        if self.report.dry_run {
            return Err(error);
        }
        let (reason, step) = (format!("{error:#}"), self.step);
        let more = [("SENDFORTH_ERROR", OsStr::new(&reason))];
        let mut also = Vec::new();
        for command in &self.plan.config.hooks.failed {
            also.extend(hooks::run(self.git.directory(), command, &self.plan, &self.plan_file, step, &more).err());
        }
        also.extend(plugins::failed(self.git.directory(), &self.plan, step, &reason).err());
        if self.plan.config.release.failure_issue && self.plan.forge != ForgeKind::Git {
            let tags = self.plan.units().iter().map(|unit| unit.tag.to_owned()).collect::<Vec<_>>().join(", ");
            let text = format!("`sendforth {step}` failed while releasing {tags} from {}:\n\n```text\n{reason}\n```\n", self.plan.head);
            also.extend(self.forge().and_then(|forge| forge.report(FAILURE_TITLE, &text)).err());
        }
        if also.is_empty() {
            return Err(error);
        }
        let also = also.iter().map(|error| format!("{error:#}")).collect::<Vec<_>>().join("; ");
        bail!("{reason} (and reporting it failed: {also})")
    }
}

/// The title of the issue that says a release failed.
pub(crate) const FAILURE_TITLE: &str = "The release is failing";
