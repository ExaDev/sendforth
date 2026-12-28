//! Starts plugins and speaks with them. What is said is defined in [`sendforth_core::plugin`].

use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth_core::config::{Config, PluginSettings};
use sendforth_core::plan::{self, Plan, Repository};
use sendforth_core::plugin::{
    Call, Description, FilesAnswer, PROTOCOL, Participant, PlanAnswer, PluginStep, Request, Step, StepAnswer, StepOutcome,
};
use sendforth_core::unreleased::Purpose;
use serde::de::DeserializeOwned;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Makes one call and reads the answer. `name` is what messages call the plugin.
fn ask<T: DeserializeOwned>(directory: &Path, settings: &PluginSettings, name: &str, dry_run: bool, call: Call) -> Result<T> {
    let Some((program, arguments)) = settings.command.split_first() else { bail!("a plugin has an empty `command`") };
    let request = Request { protocol: PROTOCOL, dry_run, options: settings.options.clone(), call };
    let request = serde_json::to_vec(&request)?;
    // Whether a path that starts in the current directory means the old one or the new one differs from system to system.
    let is_path = program.contains(['/', '\\']);
    let mut command = if is_path { Command::new(directory.join(program)) } else { Command::new(program) };
    command.args(arguments).current_dir(directory).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = command.spawn().with_context(|| format!("the plugin `{name}` cannot start"))?;
    let mut input = child.stdin.take().context("a plugin has no standard input")?;
    let output = std::thread::scope(|scope| {
        // A plugin may end without reading everything, and then its status and its answer say whether that was right.
        scope.spawn(move || input.write_all(&request).ok());
        child.wait_with_output()
    })?;
    ensure!(output.status.success(), "the plugin `{name}` failed ({})", output.status);
    let mut answer = serde_json::Deserializer::from_slice(&output.stdout);
    let parsed = serde_path_to_error::deserialize(&mut answer).map_err(anyhow::Error::from);
    parsed.and_then(|parsed| Ok(answer.end().map(|()| parsed)?)).with_context(|| {
        format!("the plugin `{name}` did not write one answer as `sendforth schema plugin` describes it; what it says to people belongs on standard error")
    })
}

/// Asks every configured plugin who it is.
fn describe(directory: &Path, config: &Config) -> Result<Vec<Participant>> {
    let describe = |settings: &PluginSettings| {
        let command = settings.command.join(" ");
        let Description { protocol, name, steps } = ask(directory, settings, &command, true, Call::Describe)?;
        ensure!(
            protocol == PROTOCOL,
            "the plugin `{name}` speaks version {protocol} of the protocol, and this sendforth speaks version {PROTOCOL}; use versions of the two that go together"
        );
        Ok(Participant { name, steps })
    };
    config.plugins.iter().map(describe).collect()
}

/// The plugins of `plan` that take part in `step`, with their settings.
fn taking_part(plan: &Plan, step: PluginStep) -> impl Iterator<Item = (&PluginSettings, &Participant)> {
    plan.config.plugins.iter().zip(&plan.plugins).filter(move |(_, plugin)| plugin.steps.contains(&step))
}

/// Plans a release of `repository`, or a build of it between releases, with what the plugins ask for.
///
/// # Errors
///
/// Fails when no plan can be made, or when a plugin refuses it.
pub(crate) fn plan(directory: &Path, repository: &mut Repository, config: &Config, purpose: Purpose) -> Result<Plan> {
    let mut plan = plan::plan(repository, config)?.between_releases(purpose)?;
    if config.plugins.is_empty() {
        return Ok(plan);
    }
    plan.plugins = describe(directory, config)?;
    let mut warnings = Vec::new();
    let (mut requests, mut added) = (Vec::new(), Vec::new());
    for (settings, plugin) in taking_part(&plan, PluginStep::Plan) {
        let answer: PlanAnswer = ask(directory, settings, &plugin.name, true, Call::Plan { plan: Box::new(plan.clone()) })?;
        if let Some(reason) = answer.refuse {
            bail!("the plugin `{}` refuses the release: {reason}", plugin.name);
        }
        requests.extend(answer.bumps.into_iter().map(|request| (plugin.name.clone(), request)));
        added.extend(answer.notes);
        warnings.extend(answer.warnings.into_iter().map(|warning| format!("{}: {warning}", plugin.name)));
    }
    (repository.requests, repository.added) = (requests, added);
    let mut asked = plan::plan(repository, config)?.between_releases(purpose)?;
    asked.plugins = plan.plugins;
    asked.warnings.extend(warnings);
    Ok(asked)
}

/// Lets every plugin that takes part in `step` do its share, puts what each did into `report`, and returns the files that they made.
pub(crate) fn take_part(
    directory: &Path,
    plan: &Plan,
    report: &mut Report,
    step: PluginStep,
    call: impl Fn(Box<Plan>) -> Call,
) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for (settings, plugin) in taking_part(plan, step) {
        let call = call(Box::new(plan.clone()));
        let name = &plugin.name;
        let answer: FilesAnswer = if matches!(step, PluginStep::Prepare | PluginStep::Build) {
            ask(directory, settings, name, report.dry_run, call)?
        } else {
            ask::<StepAnswer>(directory, settings, name, report.dry_run, call)?.into()
        };
        for Step { action, outcome } in answer.steps {
            let wrong = if report.dry_run { StepOutcome::Done } else { StepOutcome::Planned };
            let run = if report.dry_run { "a dry run, which changes nothing" } else { "not a dry run" };
            ensure!(outcome != wrong, "the plugin `{name}` answered `{action}` with the wrong outcome for {run}");
            report.steps.push(Step { action: format!("{name}: {action}"), outcome });
        }
        report.notes.extend(answer.notes.into_iter().map(|note| format!("{name}: {note}")));
        files.extend(answer.files);
    }
    Ok(files)
}

/// Tells the plugins that an operation failed.
pub(crate) fn failed(directory: &Path, plan: &Plan, operation: &str, error: &str) -> Result<()> {
    let call = |plan| Call::Failure { plan, step: operation.to_owned(), error: error.to_owned() };
    take_part(directory, plan, &mut Report::default(), PluginStep::Failure, call).map(|_| ())
}
