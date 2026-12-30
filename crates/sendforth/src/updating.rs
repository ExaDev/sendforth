//! The operation that keeps what a repository depends on up to date.

mod managers;
mod sources;
mod survey;

use crate::checking::{NoInput, problem};
use crate::digest;
use crate::forge::place::{github_token, locate};
use crate::forge::{self, Forge, Proposal, Proposed};
use crate::git::{Author, Git, Surroundings};
use crate::operation::{Context, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use managers::{Manager, TooYoung};
use schemars::JsonSchema;
use sendforth_core::commit::Parser;
use sendforth_core::config::{Config, Delivery, Ecosystem, ForgeKind, Updates};

use sendforth_core::update::plugins::{self, Move, Origin};
use sendforth_core::update::uses::{self, Target, is_commit, standing, tag_for};
use sendforth_core::update::{Rules, Unit, Update, units};
use serde::{Deserialize, Serialize};
use sources::Sources;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};
use std::path::Path;
use survey::{Change, Found, Place, Reference};

/// The token that pushes the updates and opens their pull requests. The token of a workflow may not change a workflow file, and the checks of the pull requests it opens wait for a person.
pub(crate) const TOKEN: &str = "SENDFORTH_UPDATE_TOKEN";

/// The trailer of an update's commit and pull request, which says what is in it.
const MARK: &str = "Sendforth-Update";

/// Updates dependencies.
#[derive(Debug)]
pub struct MakeUpdates;

/// What became of the updates.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdateReport {
    /// The versions that may be taken.
    updates: Vec<Update>,
    /// What was done with them.
    report: Report,
    /// What went wrong. Every other update was made all the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    problems: Vec<String>,
}

impl Operation for MakeUpdates {
    const NAME: &'static str = "update";
    const ABOUT: &'static str = "Update the dependencies that the configuration names, by pull request or commit";
    const EFFECT: Effect = Effect::Remote;
    type Input = NoInput;
    type Output = UpdateReport;

    fn run(_: NoInput, context: &Context) -> Result<UpdateReport> {
        let (git, loaded) = context.open()?;
        let token = std::env::var(TOKEN).ok().filter(|token| !token.is_empty());
        Run::new(git, loaded.config, token, context.dry_run)?.all()
    }

    fn passed(output: &UpdateReport) -> bool {
        output.problems.is_empty()
    }
}

impl Display for UpdateReport {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.updates.iter().try_for_each(|update| writeln!(formatter, "{}", line(update)))?;
        self.report.fmt(formatter)?;
        self.problems.iter().try_for_each(|problem| writeln!(formatter, "problem: {problem}"))
    }
}

fn line(update: &Update) -> String {
    let (kind, name, to) = (update.ecosystem.as_str(), &update.name, &update.to);
    if update.from == update.to { format!("{kind} {name}: pin {to}") } else { format!("{kind} {name}: {} -> {to}", update.from) }
}

/// One run.
struct Run {
    /// The kind of forge that hosts the repository.
    kind: ForgeKind,
    git: Git,
    config: Config,
    token: Option<String>,
    author: Author,
    report: Report,
    problems: Vec<String>,
    sources: Sources,
    now: i64,
    /// The commit that the updates are made on, and its branch.
    base: String,
    branch: String,
    /// The repository's address.
    url: String,
}

/// What became of the pull request for one unit.
enum Outcome {
    /// It is open, or would be if a person had not closed it.
    Stands {
        /// Whether it was opened now.
        new: bool,
    },
    /// There is nothing in it.
    Empty,
}

impl Run {
    fn new(git: Git, config: Config, token: Option<String>, dry_run: bool) -> Result<Self> {
        let settings = &config.update;
        let kinds = [Ecosystem::Action, Ecosystem::Cargo, Ecosystem::Npm, Ecosystem::Python, Ecosystem::Go, Ecosystem::ClaudePlugin];
        ensure!(
            kinds.iter().any(|kind| settings.rules(*kind).is_some()),
            "the configuration names nothing to update; add a table such as `[update.cargo]` for each kind of dependency"
        );
        let url = git.address().context("the repository has no remote named `origin` on a forge")?;
        let (kind, url) = locate(&config.forge, &url)?;
        let host = url.split('/').take(3).collect::<Vec<_>>().join("/");
        let author = Author::choose(&git, config.commit.author_name.as_deref(), config.commit.author_email.as_deref());
        let git = match &token {
            Some(token) => git.with_token(&host, token),
            None => git,
        };
        let surroundings = Surroundings::read()?;
        let checked_out = git.text(["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().or(surroundings.branch);
        let branch = config.commit.branch.clone().or(checked_out);
        let branch = branch.context("this checkout is on no branch; set `commit.branch` to the one to update")?;
        let base = git.commit_of("HEAD").context("the repository has no commit")?;
        // The versions of actions are looked up on GitHub, which must not get the token of another forge.
        let api_token = token.clone().filter(|_| kind == ForgeKind::Github).or_else(github_token);
        Ok(Self {
            author,
            report: Report { dry_run, ..Report::default() },
            problems: Vec::new(),
            kind,
            sources: Sources::new(api_token.as_deref())?,
            now: surroundings.time,
            git,
            config,
            token,
            base,
            branch,
            url,
        })
    }

    fn all(mut self) -> Result<UpdateReport> {
        let reference = format!("refs/heads/{}", self.branch);
        let remote = self.git.remote("origin", std::slice::from_ref(&reference))?;
        ensure!(
            remote.get(&reference) == Some(&self.base),
            "this checkout is not at the newest commit of {}; check that out first, because updates are made on it",
            self.branch
        );
        let paths: BTreeSet<String> = self.git.files(&self.base)?.into_keys().collect();
        let checkout = self.git.checkout(&self.base)?;
        let own = self.url.splitn(4, '/').nth(3).map(str::to_owned);
        let mut found = survey::survey(checkout.git().directory(), &paths, &self.config, own.as_deref(), &mut self.sources, self.now)?;
        drop(checkout);
        self.problems.append(&mut found.problems);
        self.report.notes.extend(std::mem::take(&mut found.notes));
        let updates: Vec<Update> = found.changes.iter().map(|change| change.update.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let mut units = units(&self.config.update, updates.clone())?;
        let refreshed: BTreeSet<Ecosystem> = found.refreshes.iter().map(|project| project.ecosystem).collect();
        units.extend(refreshed.into_iter().map(Unit::refresh));
        self.check_headers(&units)?;
        match self.config.update.delivery {
            Delivery::Commit => self.commit(&units, &found)?,
            Delivery::PullRequest => self.propose(&units, &found)?,
        }
        Ok(UpdateReport { updates, report: self.report, problems: self.problems })
    }

    fn settings(&self) -> &Updates {
        &self.config.update
    }

    /// Checks that the commits are ones that `check-message` accepts.
    fn check_headers(&self, units: &[Unit]) -> Result<()> {
        let parser = Parser::new(&self.config.commits)?;
        for unit in units {
            let header = unit.header(self.settings());
            if let Some(problem) = problem(&parser, &self.config, &header)? {
                bail!(
                    "the commit `{header}` would not pass `sendforth check-message`: {problem}; change `update.commit_type` or `update.commit_scope`"
                );
            }
        }
        Ok(())
    }

    /// Makes a unit's changes in a checkout of `parent`, and returns its commit, or `None` when nothing changes.
    fn make(&mut self, unit: &Unit, found: &Found, parent: &str) -> Result<Option<String>> {
        let checkout = self.git.checkout(parent)?;
        let git = checkout.git();
        let made = apply(git.directory(), unit, found, &self.config, &mut self.sources, self.now)?;
        let mut paths = git.changed()?;
        paths.extend(made);
        if paths.is_empty() {
            return Ok(None);
        }
        let mark = if unit.refreshes.is_some() { mark_of_files(git.directory(), &paths)? } else { mark(unit) };
        let body: String = unit.updates.iter().map(|update| format!("- {}\n", line(update))).collect();
        let separator = if body.is_empty() { "" } else { "\n" };
        let message = format!("{}\n\n{body}{separator}{MARK}: {mark}\n", unit.header(&self.config.update));
        git.commit_files(parent, &paths, &message, &self.author).map(Some)
    }

    /// Puts each unit on the branch as a commit.
    fn commit(&mut self, units: &[Unit], found: &Found) -> Result<()> {
        let mut tip = self.base.clone();
        for unit in units {
            let header = unit.header(self.settings());
            if self.report.dry_run {
                self.report.act(format!("commit `{header}`"), || Ok(()))?;
                continue;
            }
            match self.make(unit, found, &tip) {
                Ok(Some(made)) => {
                    self.report.act(format!("commit `{header}`"), || Ok(()))?;
                    tip = made;
                }
                Ok(None) => self.report.already(header),
                Err(error) => self.failed(&header, &error),
            }
        }
        if tip != self.base {
            let (git, branch) = (self.git.clone(), self.branch.clone());
            self.report.act(format!("push {branch}"), || git.push("origin", &[format!("{tip}:refs/heads/{branch}")]))?;
        }
        Ok(())
    }

    /// Records why an update was not made. One that only has to wait is no problem.
    fn failed(&mut self, header: &str, error: &anyhow::Error) {
        let text = format!("`{header}`: {error:#}");
        if error.is::<TooYoung>() { self.report.notes.push(text) } else { self.problems.push(text) }
    }

    /// Opens a pull request for each unit, or brings the one that is open up to date.
    fn propose(&mut self, units: &[Unit], found: &Found) -> Result<()> {
        let forge = forge::open_as(self.kind, &self.url, &self.config.forge, self.token.clone())?;
        if !self.report.dry_run {
            forge.check_access()?;
        }
        let prefix = format!("{}/", self.settings().branch_prefix);
        let open: Vec<Proposed> = forge.proposals(&prefix)?;
        let mut count = open.len();
        let mut wanted = BTreeSet::new();
        for unit in units {
            let branch = format!("{prefix}{}", unit.slug);
            wanted.insert(branch.clone());
            let there = open.iter().find(|proposed| proposed.branch == branch);
            if there.is_none() && count >= usize::try_from(self.settings().limit)? {
                let limit = self.settings().limit;
                self.report
                    .notes
                    .push(format!("`{}` waits, because {limit} pull requests are open, which is the limit", unit.header(self.settings())));
                continue;
            }
            match self.propose_one(unit, found, forge.as_ref(), &branch, there) {
                Ok(Outcome::Stands { new }) => count += usize::from(new),
                Ok(Outcome::Empty) => {
                    wanted.remove(&branch);
                }
                Err(error) => self.failed(&unit.header(&self.config.update), &error),
            }
        }
        if !self.problems.is_empty() {
            // An update that could not be looked up is not one that nobody needs.
            return Ok(());
        }
        // What nothing asks for any more was updated in another way, or is no longer in use.
        for proposed in open.iter().filter(|proposed| !wanted.contains(&proposed.branch)) {
            let Some(tip) = self.own_tip(&proposed.branch)? else { continue };
            let git = self.git.clone();
            self.report.act(format!("close {}, which is no longer needed", proposed.url), || {
                forge.withdraw(proposed.number, "Nothing is left to update here.")?;
                git.replace("origin", &proposed.branch, None, Some(&tip))
            })?;
        }
        Ok(())
    }

    /// The newest commit of an update's branch, or `None` when there is no such branch or someone else has put a commit on it.
    fn own_tip(&mut self, branch: &str) -> Result<Option<String>> {
        let reference = format!("refs/heads/{branch}");
        let Some(tip) = self.git.remote("origin", std::slice::from_ref(&reference))?.remove(&reference) else { return Ok(None) };
        self.git.run(["fetch", "--quiet", "--no-tags", "origin", &reference], &[])?;
        let message = self.git.text(["show", "--no-patch", "--format=%B", &tip])?;
        if message.contains(&format!("\n{MARK}: ")) {
            return Ok(Some(tip));
        }
        self.report.notes.push(format!("{branch} has a commit that sendforth did not make, so it is left as it is"));
        Ok(None)
    }

    /// Opens the pull request of one unit, or brings it up to date.
    fn propose_one(&mut self, unit: &Unit, found: &Found, forge: &dyn Forge, branch: &str, there: Option<&Proposed>) -> Result<Outcome> {
        let header = unit.header(self.settings());
        if self.report.dry_run {
            self.report.act(format!("open or update the pull request `{header}`"), || Ok(()))?;
            return Ok(Outcome::Stands { new: there.is_none() });
        }
        let reference = format!("refs/heads/{branch}");
        let exists = self.git.remote("origin", std::slice::from_ref(&reference))?.contains_key(&reference);
        let tip = self.own_tip(branch)?;
        if exists && tip.is_none() {
            return Ok(Outcome::Stands { new: false });
        }
        let Some(made) = self.make(unit, found, &self.base.clone())? else { return Ok(Outcome::Empty) };
        let message = self.git.text(["show", "--no-patch", "--format=%b", &made])?;
        let mark = message.lines().find(|line| line.starts_with(MARK)).unwrap_or_default().to_owned();
        if there.is_none() && forge.declined(branch)?.iter().any(|text| text.contains(&mark)) {
            self.report.already(format!("propose `{header}`, which was closed without being merged"));
            return Ok(Outcome::Stands { new: false });
        }
        let git = self.git.clone();
        let is_current = match &tip {
            Some(tip) => git.change_of(tip)? == git.change_of(&made)?,
            None => false,
        };
        if is_current && there.is_some_and(|there| there.body.contains(&mark)) {
            self.report.already(format!("propose `{header}`"));
            return Ok(Outcome::Stands { new: false });
        }
        if !is_current {
            self.report.act(format!("push the branch {branch}"), || {
                git.replace("origin", branch, Some(&made), tip.as_deref()).with_context(|| {
                    format!("if the forge refuses a change to a workflow, set {TOKEN} to a token that may make one, which the token of a workflow never may")
                })
            })?;
        }
        let proposal = Proposal {
            head: branch.to_owned(),
            base: self.branch.clone(),
            title: header.clone(),
            body: message,
            labels: self.settings().labels.clone(),
            draft: false,
        };
        let page = self.report.act(format!("open or update the pull request `{header}`"), || forge.propose(&proposal))?;
        if let (Some(page), Some(step)) = (page, self.report.steps.last_mut()) {
            step.action = format!("{} ({page})", step.action);
        }
        Ok(Outcome::Stands { new: there.is_none() })
    }
}

/// What tells the content of a unit from any other: a digest of the versions it moves to.
fn mark(unit: &Unit) -> String {
    let versions: String =
        unit.updates.iter().map(|update| format!("{} {} {}\n", update.ecosystem.as_str(), update.name, update.to)).collect();
    short(&digest::hex(&<sha2::Sha256 as sha2::Digest>::digest(versions)))
}

/// The same for a renewed lockfile, whose content no list of updates says.
fn mark_of_files(root: &Path, paths: &BTreeSet<String>) -> Result<String> {
    let digests = paths.iter().map(|path| digest::of(std::fs::File::open(root.join(path))?)).collect::<Result<Vec<_>>>()?;
    Ok(short(&digest::of(digests.concat().as_bytes())?))
}

fn short(digest: &str) -> String {
    digest.chars().take(16).collect()
}

/// Makes the changes of `unit` in the working tree at `root`, and returns the new files among what it wrote.
fn apply(root: &Path, unit: &Unit, found: &Found, config: &Config, sources: &mut Sources, now: i64) -> Result<Vec<String>> {
    let mut made = Vec::new();
    if let Some(ecosystem) = unit.refreshes {
        let rules = Rules::new(&config.update, ecosystem).context("the lockfile has no rules")?;
        let auth = sources::registry_auth(ecosystem, rules.settings)?;
        for project in found.refreshes.iter().filter(|project| project.ecosystem == ecosystem) {
            Manager { root, project, rules, auth: auth.as_ref(), now }.refresh(sources)?;
        }
        return Ok(made);
    }
    let changes: Vec<&Change> = found.changes.iter().filter(|change| unit.updates.contains(&change.update)).collect();
    let mut projects = Vec::new();
    for change in &changes {
        match &change.place {
            Place::Project(project) if !projects.contains(&project) => projects.push(project),
            Place::Pin(pin) => {
                let path = root.join(&pin.file);
                let mut text = std::fs::read_to_string(&path)?;
                let version = survey::written(pin, &change.update.to);
                let mut edits: Vec<(std::ops::Range<usize>, String)> =
                    survey::pinned(pin, &text)?.into_iter().map(|at| (at, version.clone())).collect();
                if let Some(url) = &pin.url {
                    let address = url.render(&[("version", version.as_str()), ("name", pin.name.as_str())])?;
                    let sha256 = sources.download(&address)?;
                    edits.extend(survey::pinned_digests(pin, &text)?.into_iter().map(|at| (at, sha256.clone())));
                }
                edits.sort_by_key(|(at, _)| std::cmp::Reverse(at.start));
                for pair in edits.windows(2) {
                    if let [later, earlier] = pair {
                        ensure!(later.0.start >= earlier.0.end, "update.pins: `version` and `digest` matches overlap in {}", pin.file);
                    }
                }
                for (at, value) in edits {
                    text.replace_range(at, &value);
                }
                std::fs::write(&path, text)?;
            }
            _ => {}
        }
    }
    for project in projects {
        let own: Vec<&Update> = changes
            .iter()
            .filter(|change| matches!(&change.place, Place::Project(place) if place == project))
            .map(|change| &change.update)
            .collect();
        let rules = Rules::new(&config.update, project.ecosystem).context("the project has no rules")?;
        let auth = sources::registry_auth(project.ecosystem, rules.settings)?;
        let manager = Manager { root, project, rules, auth: auth.as_ref(), now };
        manager.update(&own, sources)?;
        made.extend(manager.made());
    }
    let of = |place: &Place| changes.iter().filter(|change| change.place == *place).map(|change| &change.update).collect::<Vec<_>>();
    let actions = of(&Place::Action);
    if !actions.is_empty() {
        move_actions(root, &actions, config, sources)?;
    }
    let moved = of(&Place::Plugin);
    if !moved.is_empty() {
        move_plugins(root, &moved, config, sources)?;
    }
    Ok(made)
}

/// Where a reference to a repository moves for one of `updates`.
fn target(used: &Reference<'_>, updates: &[&Update], pin: bool, sources: &mut Sources) -> Result<Option<Target>> {
    let Reference { url, name, reference, comment } = *used;
    let tags = sources.tags(url)?;
    let Some(at) = standing(&tags, reference, comment) else { return Ok(None) };
    let Some(update) = updates.iter().find(|update| update.name == name && update.from == at.version) else { return Ok(None) };
    let commit = pin || is_commit(reference);
    let (tag, id) = tag_for(&tags, &at.tag, &update.to, commit).with_context(|| format!("{name} has no tag for {}", update.to))?;
    Ok(Some(if commit { Target { reference: id, comment: Some(tag) } } else { Target { reference: tag, comment: None } }))
}

fn move_actions(root: &Path, updates: &[&Update], config: &Config, sources: &mut Sources) -> Result<()> {
    let pin = config.update.action.as_ref().is_some_and(|rules| rules.pin);
    let git = Git::open(root)?;
    let listing = git.text(["ls-files", "--", "*.yml", "*.yaml"])?;
    for path in listing.lines().filter(|path| uses::is_read(path)) {
        let text = std::fs::read_to_string(root.join(path))?;
        let used = uses::uses(path, &text)?;
        let mut targets: BTreeMap<(String, String), Target> = BTreeMap::new();
        for one in &used {
            let url = sources.github(&one.repository);
            // Every other repository has none of the updates, and is not asked for its tags.
            if updates.iter().any(|update| update.name == one.repository)
                && let Some(target) = target(
                    &Reference { url: &url, name: &one.repository, reference: &one.reference, comment: one.comment.as_deref() },
                    updates,
                    pin,
                    sources,
                )?
            {
                targets.insert((one.repository.clone(), one.reference.clone()), target);
            }
        }
        let new = uses::rewrite(&text, &used, &|one| targets.get(&(one.repository.clone(), one.reference.clone())).cloned());
        if new != text {
            std::fs::write(root.join(path), new)?;
        }
    }
    Ok(())
}

fn move_plugins(root: &Path, updates: &[&Update], config: &Config, sources: &mut Sources) -> Result<()> {
    let pin = config.update.claude_plugin.as_ref().is_some_and(|rules| rules.pin);
    let path = root.join(plugins::FILE);
    let text = std::fs::read_to_string(&path)?;
    let all = plugins::plugins(&text)?;
    let mut moves: BTreeMap<&str, Move> = BTreeMap::new();
    for plugin in &all {
        let to = match &plugin.origin {
            Origin::Npm { .. } => {
                updates.iter().find(|update| update.name == plugin.name).map(|update| Move::Version(update.to.to_string()))
            }
            Origin::Git { url, reference, commit } => {
                let current = commit.as_ref().or(reference.as_ref()).context("a plugin has no version")?;
                target(&Reference { url, name: &plugin.name, reference: current, comment: reference.as_deref() }, updates, pin, sources)?
                    .map(Move::Tag)
            }
        };
        moves.extend(to.map(|to| (plugin.name.as_str(), to)));
    }
    Ok(std::fs::write(&path, plugins::rewrite(&text, &all, &|plugin| moves.get(plugin.name.as_str()).cloned())?)?)
}
