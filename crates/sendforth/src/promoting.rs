//! Gives a version that was released for one channel to the people of another, once a merge has brought it to that channel's branch.

use crate::forge::{Content, Forge, open};
use crate::git::Git;
use crate::images;
use crate::operation::Context;
use crate::registry::{self, KINDS};
use crate::releasing::{is_for_some, is_newest};
use crate::steps::{Report, StepOutcome};
use crate::tapping;
use anyhow::{Context as _, Result};
use sendforth_core::channel::Track;
use sendforth_core::plan::Plan;
use std::collections::BTreeSet;

/// Changes whom the forge says each promoted release is for.
pub(crate) fn on_forge(forge: &dyn Forge, git: &Git, plan: &Plan, report: &mut Report) -> Result<()> {
    let Some(track) = &plan.track else { return Ok(()) };
    // A group's members share one release.
    let mut seen = BTreeSet::new();
    for release in plan.promotions.iter().filter(|release| seen.insert(&release.tag)) {
        let Some(published) = forge.find(&release.tag)? else { continue };
        let action = format!("give the release {} to the channel {}", release.tag, track.channel);
        let prerelease = is_for_some(plan, &release.version);
        if published.prerelease.is_none_or(|is| is == prerelease) {
            report.already(action);
            continue;
        }
        let content = Content {
            tag: release.tag.clone(),
            commit: plan.head.clone(),
            title: published.title.clone(),
            body: published.body.clone(),
            prerelease,
            latest: track.is_default() && is_newest(git, plan, &release.package, &release.version)?,
            released: None,
        };
        report.act(action, || forge.update(&published, &content, published.draft))?;
    }
    Ok(())
}

/// Leaves the promotions of `plan` out when every one of them is done, and returns what a person should know.
///
/// # Errors
///
/// Fails when the repository cannot be read. A service that does not answer is only a note, because each step asks again.
pub(crate) fn outstanding(context: &Context, plan: &mut Plan) -> Result<Vec<String>> {
    if plan.promotions.is_empty() {
        return Ok(Vec::new());
    }
    let git = context.git()?;
    let mut report = Report { dry_run: true, ..Report::default() };
    let mut look = || -> Result<bool> {
        let mut is_behind = false;
        if plan.has_release_pages() {
            let url = plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
            on_forge(open(plan.forge, url, &plan.config.forge)?.as_ref(), &git, plan, &mut report)?;
            is_behind = tapping::is_behind(&git, &plan.brought())?;
        }
        registry::promote(plan, &KINDS, &mut report)?;
        images::promote(&git, plan, &mut report)?;
        Ok(is_behind || report.steps.iter().any(|step| step.outcome == StepOutcome::Planned))
    };
    let channel = plan.track.as_ref().map(|track: &Track| track.channel.clone()).unwrap_or_default();
    match look() {
        Ok(true) => Ok(report.notes),
        Ok(false) => {
            plan.promotions.clear();
            Ok(report.notes)
        }
        Err(error) => Ok(vec![format!("could not see whether the channel {channel} has every version that is on its branch: {error:#}")]),
    }
}
