//! The operation that gives package managers the files of a release, each in the way its users get them.

mod stores;

pub use stores::nupkg;

use crate::forge::Forge;
use crate::forge::contribution::Contribution;
use crate::forge::place::{Place, github_token, place};
use crate::git::{Author, Content, Git};
use crate::operation::{Context, Effect, Operation};
use crate::releasing::is_newest;
use crate::steps::{Report, Session, StepOutcome};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::channel::Track;
use sendforth_core::config::ForgeKind;
use sendforth_core::plan::Plan;
use sendforth_core::tap::{self, Asset, Delivery, Destination, File, MANAGERS, Proposal};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How often a push that lost a race is made again on the new tip.
const ATTEMPTS: u32 = 5;

/// The token for other repositories, which a workflow's own token cannot write to.
const TOKEN: &str = "SENDFORTH_TAP_TOKEN";

/// Writes package manager files.
#[derive(Debug)]
pub struct Tap;

/// What `tap` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The package managers to write for, as the configuration names them, so that each job holds only the credentials it needs. All of them when left out.
    #[arg(value_name = "MANAGER")]
    #[serde(default)]
    managers: Vec<String>,
}

impl Operation for Tap {
    const NAME: &'static str = "tap";
    const ABOUT: &'static str = "Give Homebrew, Scoop and other package managers the public releases";
    const EFFECT: Effect = Effect::Remote;
    type Input = TapInput;
    type Output = Report;

    fn run(input: TapInput, context: &Context) -> Result<Report> {
        for name in &input.managers {
            ensure!(MANAGERS.contains(&name.as_str()), "`{name}` is not a package manager; those are {}", MANAGERS.join(", "));
        }
        Session::open(context, &input.plan, Self::NAME)?.guard(|session| write(session, &input.managers))
    }
}

/// Whether a package manager lacks a file of these public releases, or has an older one.
pub(crate) fn is_behind(git: &Git, plan: &Plan) -> Result<bool> {
    let mut session = Session::rehearsal(git.clone(), plan.clone());
    write(&mut session, &[])?;
    Ok(session.report.steps.iter().any(|step| step.outcome == StepOutcome::Planned))
}

/// Does what every entry of the configuration asks for, or only those of these package managers, for what the plan releases and for what a merge has brought to its branch.
fn write(session: &mut Session, managers: &[String]) -> Result<()> {
    write_files(session, managers)?;
    let brought = session.plan.brought();
    let own = std::mem::replace(&mut session.plan, brought);
    let result = write_files(session, managers);
    session.plan = own;
    result
}

fn write_files(session: &mut Session, managers: &[String]) -> Result<()> {
    let plan = session.plan.clone();
    let is_empty = plan.config.taps == Default::default();
    if plan.releases.is_empty() || plan.proposed || is_empty || session.skips_unreleased("in any tap") {
        return Ok(());
    }
    let forge = session.forge()?;
    let assets = assets(forge.as_ref(), &plan, session.report.dry_run)?;
    let mut repositories: BTreeMap<Option<String>, Vec<(String, File)>> = BTreeMap::new();
    let mut others = Vec::new();
    for delivery in tap::deliveries(&plan, &|tag| assets.get(tag).cloned().unwrap_or_default())? {
        if !managers.is_empty() && !managers.iter().any(|name| name == delivery.manager) {
            continue;
        }
        let Delivery { manager, name, package, to } = delivery;
        let what = match &to {
            Destination::Repository { files, .. } => listed(files),
            _ => format!("the {manager} package {name}"),
        };
        let unit = plan.units().into_iter().find(|unit| unit.releases.iter().any(|release| release.package.id == package));
        let unit = unit.with_context(|| format!("{what} install a package that does not release"))?;
        // A package manager gives everyone the version it got last, so only one that is for everyone goes there.
        if !plan.track.as_ref().is_none_or(Track::is_default) {
            session.report.already(format!("leave {what} at the newest release for everyone"));
            continue;
        }
        if !unit.version.pre.is_empty() {
            session.report.already(format!("leave {what} at the newest release that is not a prerelease"));
            continue;
        }
        let released = unit.releases.first().map(|release| &release.package).context("a release has no package")?;
        if !is_newest(&session.git, &plan, released, unit.version)? {
            session.report.already(format!("write {what}, which has a newer release than {}", unit.tag));
            continue;
        }
        let version = unit.version.to_string();
        if let Destination::Repository { repository, proposal: None, files } = to {
            repositories.entry(repository).or_default().extend(files.into_iter().map(|file| (package.clone(), file)));
        } else {
            others.push((manager, name, version, to));
        }
    }
    for (repository, files) in repositories {
        push(session, repository.as_deref(), &files)?;
    }
    // Each of these has a service and a credential of its own, so one that fails keeps none of the others from their files.
    let mut failures = Vec::new();
    for (manager, name, version, to) in others {
        failures.extend(send(session, manager, &name, &version, to).err().map(|error| format!("{manager}: {error:#}")));
    }
    ensure!(failures.is_empty(), "{}", failures.join("; "));
    Ok(())
}

/// Gives one version to a package manager that does not read it from a branch of the user's own.
fn send(session: &mut Session, manager: &str, name: &str, version: &str, to: Destination) -> Result<()> {
    match to {
        Destination::Repository { repository, proposal, files } => {
            let (fork, proposal) = repository.zip(proposal).context("a pull request needs a repository to come from")?;
            propose(session, &fork, &proposal, &format!("sendforth/{manager}/{name}-{version}"), &files)
        }
        Destination::Aur { address, files } => stores::aur(session, &address, &files, &format!("Update to {version}")),
        Destination::Chocolatey { source, id, files } => stores::chocolatey(session, &source, &id, version, &files),
        Destination::Sdkman { address, candidate, tags, platforms } => {
            stores::sdkman(session, &address, &candidate, version, &tags, &platforms)
        }
        Destination::Snap { address, name, channels, snaps } => stores::snap(session, &address, &name, version, &channels, &snaps),
        Destination::Attached => Ok(()),
    }
}

/// The files of each release, by tag. A dry run before the release makes up the digests, so that everything else about the files is still checked.
fn assets(forge: &dyn Forge, plan: &Plan, dry_run: bool) -> Result<BTreeMap<String, Vec<Asset>>> {
    let mut assets = BTreeMap::new();
    for unit in plan.units() {
        let found = forge.find(unit.tag)?.filter(|release| !release.draft);
        let files = match found {
            Some(release) => release.assets.into_iter().map(|attached| attached.asset).collect(),
            None if dry_run => tap::assumed_assets(plan, unit.tag)?,
            None => bail!("the release {} is not public; run `sendforth finalise` first, or its users would download nothing", unit.tag),
        };
        assets.insert(unit.tag.to_owned(), files);
    }
    Ok(assets)
}

/// Where the repository of the plan is. Every other one that it names is on the same server.
fn home(plan: &Plan) -> Result<Place> {
    let url = plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
    place(plan.forge, url, &plan.config.forge)
}

fn check_repository(forge: ForgeKind, name: &str) -> Result<()> {
    // A project of GitLab can be in a group of a group.
    let parts = name.split('/').count();
    ensure!(parts == 2 || (parts > 2 && forge == ForgeKind::Gitlab), "`{name}` is not a repository; write it as `owner/name`");
    Ok(())
}

/// The token for other repositories.
pub(crate) fn tap_token() -> Option<String> {
    std::env::var(TOKEN).ok().filter(|token| !token.is_empty())
}

/// Asks another repository to take the files.
fn propose(session: &mut Session, fork: &str, proposal: &Proposal, branch: &str, files: &[File]) -> Result<()> {
    let home = home(&session.plan)?;
    check_repository(home.kind, fork)?;
    check_repository(home.kind, &proposal.repository)?;
    let own = tap_token();
    // Any token may look, and GitHub answers few questions without one.
    let token = own.clone().or_else(github_token);
    let contribution = Contribution { home: &home, fork, branch, proposal, files, token };
    let action = format!("ask {} to take {}", proposal.repository, listed(files));
    if contribution.is_done()? {
        session.report.already(action);
        return Ok(());
    }
    let page = session.report.act(action, || {
        ensure!(
            own.is_some(),
            "set {TOKEN} to a token that may write to {fork} and open pull requests; a workflow's own token can do neither"
        );
        contribution.propose()
    })?;
    session.report.notes.extend(page.map(|page| format!("{page} waits for {}", proposal.repository)));
    Ok(())
}

fn listed(files: &[File]) -> String {
    files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>().join(", ")
}

/// Commits the files, each with the package it belongs to, on the newest commit of a repository's default branch, or of this repository's release branch.
fn push(session: &mut Session, repository: Option<&str>, files: &[(String, File)]) -> Result<()> {
    let plan = session.plan.clone();
    let scratch = tempfile::tempdir()?;
    let (git, remote, branch) = match repository {
        None => (session.git.clone(), "origin".to_owned(), session.branch()?.to_owned()),
        Some(repository) => elsewhere(&home(&plan)?, repository, scratch.path(), tap_token().as_deref())?,
    };
    let mut releases: Vec<String> = Vec::new();
    for unit in plan.units() {
        if files.iter().any(|(package, _)| unit.releases.iter().any(|release| release.package.id == *package)) {
            releases.push(format!("{} {}", unit.name, unit.version));
        }
    }
    let files: Vec<File> = files.iter().map(|(_, file)| file.clone()).collect();
    let place = repository.map_or_else(|| "this repository".to_owned(), str::to_owned);
    let message = format!("chore(tap): {} [skip ci]", releases.join(", "));
    let target = Target { git: &git, remote: &remote, branch: &branch };
    let author = session.author();
    target.bring_up_to_date(&mut session.report, &files, &place, &message, &author)
}

/// An empty clone in `scratch`, the address and the default branch of another repository on the server of `home`.
pub(crate) fn elsewhere(home: &Place, repository: &str, scratch: &Path, token: Option<&str>) -> Result<(Git, String, String)> {
    check_repository(home.kind, repository)?;
    let host = &home.server;
    let git = Git::bare(scratch);
    git.run(["init", "--quiet", "--bare"], &[])?;
    let git = if let Some(token) = token { git.with_token(host, token) } else { git };
    let url = format!("{host}/{repository}.git");
    let head = git.text(["ls-remote", "--symref", &url, "HEAD"])?;
    let branch = head.lines().find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"));
    let branch = branch.with_context(|| format!("{repository} has no commit yet; give it one first"))?.to_owned();
    Ok((git, url, branch))
}

/// A branch of a repository that gets files.
pub(crate) struct Target<'a> {
    pub git: &'a Git,
    pub remote: &'a str,
    pub branch: &'a str,
}

impl Target<'_> {
    /// The newest commit of the branch, fetched. `None` when there is no such branch.
    pub fn tip(&self) -> Result<Option<String>> {
        let reference = format!("refs/heads/{}", self.branch);
        if self.git.text(["ls-remote", self.remote, &reference])?.is_empty() {
            return Ok(None);
        }
        self.git.run(["fetch", "--quiet", "--no-tags", self.remote, &reference], &[])?;
        Ok(self.git.commit_of("FETCH_HEAD"))
    }

    /// The files that are not at `tip` as they should be, with what they should hold.
    fn stale(&self, tip: Option<&str>, files: &[File]) -> Result<BTreeMap<String, Option<Content>>> {
        let mut wanted: BTreeMap<String, Content> = BTreeMap::new();
        for file in files {
            let there = || tip.and_then(|tip| self.git.run(["cat-file", "blob", &format!("{tip}:{}", file.path)], &[]).ok());
            let earlier = wanted.remove(&file.path).map(|content| content.bytes);
            let bytes = match (file.merged, earlier.or_else(there)) {
                (true, Some(there)) => merged(&there, &file.text).with_context(|| format!("{} cannot get another entry", file.path))?,
                _ => file.text.clone().into_bytes(),
            };
            wanted.insert(file.path.clone(), Content { bytes, executable: file.executable });
        }
        wanted.retain(|path, content| {
            let there = tip.and_then(|tip| self.git.run(["cat-file", "blob", &format!("{tip}:{path}")], &[]).ok());
            there.as_ref() != Some(&content.bytes)
        });
        Ok(wanted.into_iter().map(|(path, content)| (path, Some(content))).collect())
    }

    /// Commits and pushes the files unless the branch has them.
    pub fn bring_up_to_date(&self, report: &mut Report, files: &[File], place: &str, message: &str, author: &Author) -> Result<()> {
        let action = format!("write {} in {place}", listed(files));
        let tip = self.tip()?;
        if self.stale(tip.as_deref(), files)?.is_empty() {
            report.already(action);
            return Ok(());
        }
        report.act(action, || self.commit(tip, files, message, author))?;
        Ok(())
    }

    fn commit(&self, mut tip: Option<String>, files: &[File], message: &str, author: &Author) -> Result<()> {
        let mut attempt = 1;
        loop {
            let contents = self.stale(tip.as_deref(), files)?;
            if contents.is_empty() {
                return Ok(());
            }
            let made = self.git.commit_contents(tip.as_deref(), &contents, message, author)?;
            match self.git.push(self.remote, &[format!("{made}:refs/heads/{}", self.branch)]) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let newer = self.tip()?;
                    // Only a branch that moved is worth another try. Anything else is refused the same way again.
                    if newer == tip || attempt == ATTEMPTS {
                        return Err(error);
                    }
                    tip = newer;
                }
            }
            attempt += 1;
        }
    }
}

/// A JSON object with the entries of another, table by table. The text stays as it is when it has them all.
fn merged(there: &[u8], added: &str) -> Result<Vec<u8>> {
    fn add(to: &mut Value, from: Value, depth: u8) {
        match (to, from) {
            (Value::Object(to), Value::Object(from)) if depth > 0 => {
                for (key, value) in from {
                    add(to.entry(key).or_insert(Value::Null), value, depth - 1);
                }
            }
            (to, from) => *to = from,
        }
    }
    let before: Value = serde_json::from_slice(there)?;
    ensure!(before.is_object(), "it holds something else than a JSON object");
    let mut after = before.clone();
    // An entry is replaced as a whole, and the tables around it are kept.
    add(&mut after, serde_json::from_str(added)?, 2);
    if after == before {
        return Ok(there.to_vec());
    }
    let mut text = serde_json::to_vec_pretty(&after)?;
    text.push(b'\n');
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_joins_the_others_and_replaces_its_own_earlier_one() {
        let there = br#"{"catalogs": {}, "aliases": {"other": {"script-ref": "o"}, "demo": {"script-ref": "old", "main": "M"}}}"#;
        let added = r#"{"aliases": {"demo": {"script-ref": "new"}}}"#;
        let first = merged(there, added).unwrap();
        let expected = serde_json::json!({"catalogs": {}, "aliases": {"other": {"script-ref": "o"}, "demo": {"script-ref": "new"}}});
        assert_eq!(serde_json::from_slice::<Value>(&first).unwrap(), expected);
        assert_eq!(merged(&first, added).unwrap(), first);
        assert!(merged(b"[]", added).is_err());
    }
}
