//! The operation that tells people about a release.
//!
//! What has been announced is written down in the repository itself, as the reference `refs/notes/sendforth/<channel>/<tag>` on the remote, so that it holds on every kind of server and for every later run. It is made before the announcement goes out and only if it does not exist, which the server decides, so of two runs at once only one sends.

mod channel;

use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::releasing::{StepInput, is_for_some};
use crate::steps::{Report, Session, StepOutcome};
use anyhow::{Context as _, Result, bail, ensure};
use channel::{Announcement, is_uncertain, prepare};
use sendforth_core::config::{Announcements, Channel};
use sendforth_core::downloads::apart;
use sendforth_core::plan::Plan;
use sendforth_core::template;
use sendforth_core::unit::Unit;
use std::collections::BTreeMap;

/// Where it is written down which channel has heard of which tag.
const SAID: &str = "refs/notes/sendforth";

/// Announces releases.
#[derive(Debug)]
pub struct Announce;

impl Operation for Announce {
    const NAME: &'static str = "announce";
    const ABOUT: &'static str = "Announce the public releases in the configured channels, each once";
    const EFFECT: Effect = Effect::Remote;
    type Input = StepInput;
    type Output = Report;

    fn run(input: StepInput, context: &Context) -> Result<Report> {
        Session::open(context, input.plan(), Self::NAME)?.guard(|session| {
            let plan = session.plan.clone();
            if plan.proposed || plan.config.announce.channels.is_empty() || session.skips_unreleased("announced") {
                return Ok(());
            }
            // People who ask for no channel hear of a version when a merge brings it to them.
            announce(session, &plan)?;
            announce(session, &plan.brought())
        })
    }
}

/// The start of the names of the variables that hold the secrets.
pub(crate) const SECRETS: &str = "SENDFORTH_ANNOUNCE_";

/// The variable that holds the secret of a channel.
fn variable(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("{SECRETS}{name}")
}

/// The variables without which the channels in `settings` cannot be reached.
pub(crate) fn needed(settings: &Announcements) -> Vec<String> {
    let is_needed = |channel: &Channel| match channel {
        Channel::Webhook { url, .. } => url.is_none(),
        Channel::Email { username, .. } => username.is_some(),
        _ => true,
    };
    settings.channels.iter().filter(|(_, channel)| is_needed(channel)).map(|(name, _)| variable(name)).collect()
}

/// Announces every release of `plan`.
fn announce(session: &mut Session, plan: &Plan) -> Result<()> {
    let settings = &plan.config.announce;
    let mut said: Option<BTreeMap<String, String>> = None;
    let mut failures = Vec::new();
    for unit in plan.units() {
        if is_for_some(plan, unit.version) && !settings.prereleases {
            session.report.already(format!("leave {} unannounced, which is not for everyone", unit.tag));
            continue;
        }
        if said.is_none() {
            said = Some(listing(&session.git)?);
        }
        let released = released(session, plan, &unit)?;
        let announcement = facts(plan, &unit, released.as_ref())?;
        for (name, channel) in &settings.channels {
            let action = format!("announce {} in {name}", unit.tag);
            let reference = format!("{SAID}/{name}/{}", unit.tag);
            session
                .git
                .run(["check-ref-format", &reference], &[])
                .with_context(|| format!("`{name}` cannot be the name of a channel; use letters, digits and `-`"))?;
            if said.iter().any(|said| said.contains_key(&reference)) {
                session.report.already(action);
                continue;
            }
            let Some(Released { commit, .. }) = &released else {
                session.report.act(action, || Ok(()))?;
                continue;
            };
            let git = session.git.clone();
            let mut announcement = announcement.clone();
            if let Some(message) = channel.message() {
                announcement.message = announcement.render(message)?;
            }
            let send = || say(&git, channel, &announcement, name, &reference, commit);
            match session.report.act(action, send) {
                Ok(Some(false)) => session.report.steps.iter_mut().rev().take(1).for_each(|step| step.outcome = StepOutcome::Already),
                Ok(_) => {}
                // One channel that is broken is no reason to keep the news from the others.
                Err(error) => failures.push(format!("{error:#}")),
            }
        }
    }
    ensure!(failures.is_empty(), "{}", failures.join("; "));
    Ok(())
}

/// Every announcement that is written down.
fn listing(git: &Git) -> Result<BTreeMap<String, String>> {
    let listing =
        git.text(["ls-remote", "origin", &format!("{SAID}/*")]).context("the remote `origin` cannot be asked what was announced")?;
    Ok(listing.lines().filter_map(|line| line.split_once('\t')).map(|(id, name)| (name.to_owned(), id.to_owned())).collect())
}

/// A release that people can see.
struct Released {
    /// The commit that its tag is on.
    commit: String,
    /// The notes on its page, where it has one.
    notes: Option<String>,
}

/// What people can see of a release. `None` in a dry run before there is something.
fn released(session: &Session, plan: &Plan, unit: &Unit<'_>) -> Result<Option<Released>> {
    let reference = format!("refs/tags/{}", unit.tag);
    let commit = session.git.remote("origin", std::slice::from_ref(&reference))?.remove(&reference);
    let page = if commit.is_some() && plan.has_release_pages() { session.forge()?.find(unit.tag)? } else { None };
    let page = page.filter(|release| !release.draft);
    let commit = commit.filter(|_| page.is_some() || !plan.has_release_pages());
    ensure!(commit.is_some() || session.report.dry_run, "the release {} is not public yet; run `sendforth finalise` first", unit.tag);
    Ok(commit.map(|commit| Released { commit, notes: page.map(|page| page.body) }))
}

/// The facts about a release and the words for it.
fn facts(plan: &Plan, unit: &Unit<'_>, released: Option<&Released>) -> Result<Announcement> {
    let page = plan.links().map(|links| links.release(unit.tag)).or_else(|| plan.url.clone()).unwrap_or_default();
    let mut announcement = Announcement {
        event: "release",
        repository: plan.repository.clone(),
        name: unit.name.to_owned(),
        version: unit.version.to_string(),
        tag: unit.tag.to_owned(),
        commit: released.map_or_else(|| plan.head.clone(), |released| released.commit.clone()),
        prerelease: is_for_some(plan, unit.version),
        url: page,
        title: String::new(),
        message: String::new(),
        // Whoever wants the files follows the link to the release, which lists them.
        notes: match released.and_then(|released| released.notes.as_deref()) {
            Some(notes) => apart(notes).0,
            None => apart(&template::notes(plan, unit)?).0,
        },
    };
    announcement.title = announcement.render(&plan.config.announce.title)?;
    announcement.message = announcement.render(&plan.config.announce.message)?;
    Ok(announcement)
}

/// Writes a reference on the remote that is not there yet, and returns whether it was this call that did.
fn claim(git: &Git, reference: &str, commit: &str) -> Result<bool> {
    // The lease has nothing after the colon, so the server refuses when the reference has come since git looked.
    let lease = format!("--force-with-lease={reference}:");
    let said = git.text(["push", "--porcelain", &lease, "origin", &format!("{commit}:{reference}")])?;
    // Git does not ask the server for what is there as it should be, and marks only what it made with a star.
    Ok(said.lines().any(|line| line.starts_with("*\t")))
}

/// Writes down that the channel has the announcement, and sends it. When the channel definitely refuses, that is struck out again. Returns `false` when another run was faster.
fn say(git: &Git, channel: &Channel, announcement: &Announcement, name: &str, reference: &str, commit: &str) -> Result<bool> {
    let id = crate::digest::of(format!("{}\n{name}\n{}", announcement.repository, announcement.tag).as_bytes())?;
    let ready = prepare(channel, announcement, &variable(name), &format!("the channel `{name}`"), &id)?;
    if git.commit_of(commit).is_none() {
        git.run(["fetch", "--quiet", "--no-tags", "origin", commit], &[])?;
    }
    if !claim(git, reference, commit).context("another run is announcing it, or the server refused to write that down")? {
        return Ok(false);
    }
    let Err(error) = ready.send() else { return Ok(true) };
    if is_uncertain(&error) {
        bail!(
            "nobody can tell whether it arrived: {error:#}; look there, and if it did not, run `git push origin :{reference}` and this step again"
        );
    }
    git.run(["push", "--quiet", "origin", &format!(":{reference}")], &[]).with_context(|| {
        format!("{error:#}; that it was announced is still written down, and `git push origin :{reference}` strikes it out")
    })?;
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::{claim, variable};
    use crate::git::Git;
    use std::process::Command;

    #[test]
    fn of_two_runs_only_one_writes_an_announcement_down() {
        let directory = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"];
            assert!(Command::new("git").current_dir(directory.path()).args(identity).args(arguments).status().unwrap().success());
        };
        git(&["init", "--quiet", "--bare", "remote"]);
        git(&["init", "--quiet"]);
        git(&["remote", "add", "origin", "./remote"]);
        git(&["commit", "--quiet", "--allow-empty", "--message=one"]);
        let repository = Git::open(directory.path()).unwrap();
        let (reference, first) = ("refs/notes/sendforth/a/v1.0.0", repository.commit_of("HEAD").unwrap());
        assert!(claim(&repository, reference, &first).unwrap());
        assert!(!claim(&repository, reference, &first).unwrap());
        git(&["commit", "--quiet", "--allow-empty", "--message=two"]);
        assert!(claim(&repository, reference, &repository.commit_of("HEAD").unwrap()).is_err());
    }

    #[test]
    fn a_channel_has_a_variable_that_a_shell_can_set() {
        assert_eq!(variable("dev-chat"), "SENDFORTH_ANNOUNCE_DEV_CHAT");
    }
}
