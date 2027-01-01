//! The operations that write a plan's versions, commit them, tag them and make the forge's releases.

use crate::forge::{BranchCommit, BranchFile, Content, Forge, Proposal};
use crate::git::{self, Git};
use crate::operation::{Context, Effect, Operation};
use crate::steps::{Report, Session, Step, StepOutcome};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::channel::{Track, TrackKind};
use sendforth_core::config::{Changelog, Checksums, CommitMode, CommitPer, Ecosystem, MovingTag};
use sendforth_core::manifest::Files;
use sendforth_core::packages::Package;
use sendforth_core::plan::{Plan, Release};
use sendforth_core::plugin::{Call, PluginStep};
use sendforth_core::unit::Unit;
use sendforth_core::unreleased::Purpose;
use sendforth_core::{changelog, filter, manifest, rewrite, tap, template};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the steps that carry out a plan take.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepInput {
    /// The plan file that `plan --output` wrote. The step refuses to run when the branch has moved since.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
}

impl StepInput {
    /// The plan file.
    #[must_use]
    pub fn plan(&self) -> &Path {
        &self.plan
    }
}

/// The files that a rewrite needs, as they are in the working tree.
pub(crate) fn working_files(git: &Git, plan: &Plan) -> Result<Files> {
    let listing = git.run(["ls-files", "-z"], &[])?;
    let mut files = Files::new();
    for path in listing.split(|byte| *byte == 0).filter(|path| !path.is_empty()) {
        let path = String::from_utf8_lossy(path).into_owned();
        let full = git.directory().join(&path);
        let is_file = std::fs::symlink_metadata(&full).is_ok_and(|details| details.is_file());
        let text = if is_file && rewrite::reads(&plan.config, &path) {
            let bytes = std::fs::read(&full).with_context(|| format!("{path} cannot be read"))?;
            match String::from_utf8(bytes) {
                Ok(text) => Some(text),
                // A document in another encoding keeps the version it mentions, if it mentions one.
                Err(_) if path.ends_with(".md") => None,
                Err(error) => return Err(error).with_context(|| format!("{path} cannot be read")),
            }
        } else {
            None
        };
        files.insert(path, text);
    }
    Ok(files)
}

/// The text of a file in the last commit, or `None` when it is not there.
fn committed(git: &Git, path: &str) -> Option<String> {
    let text = git.run(["cat-file", "blob", &format!("HEAD:{path}")], &[]).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The files that a rewrite needs, as they are in the last commit. `files` are those of the working tree.
fn committed_files(git: &Git, plan: &Plan, files: &Files) -> Result<Files> {
    let mut there = files.clone();
    for path in git.changed()?.into_iter().filter(|path| rewrite::reads(&plan.config, path)) {
        let text = committed(git, &path);
        there.insert(path, text);
    }
    Ok(there)
}

/// The changelog of the package in `directory`, from the repository's root.
pub(crate) fn changelog_path(settings: &Changelog, directory: &str) -> Result<String> {
    manifest::join(directory, &settings.file).with_context(|| format!("`{}` is outside the repository", settings.file))
}

/// The text of a file in the working tree, or `None` when it is not there.
pub(crate) fn existing(git: &Git, path: &str) -> Result<Option<String>> {
    match std::fs::read_to_string(git.directory().join(path)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("{path} cannot be read")),
    }
}

/// Writes a file of the working tree, whose directory need not exist.
pub(crate) fn write(git: &Git, path: &str, text: &str) -> Result<()> {
    let full = git.directory().join(path);
    if let Some(directory) = full.parent() {
        std::fs::create_dir_all(directory)?;
    }
    Ok(std::fs::write(full, text)?)
}

/// The changelog files for `units`, each with its new text.
pub(crate) fn changelogs(git: &Git, plan: &Plan, units: &[Unit<'_>]) -> Result<BTreeMap<String, String>> {
    let Some(settings) = &plan.config.changelog else { return Ok(BTreeMap::new()) };
    let mut written: BTreeMap<String, String> = BTreeMap::new();
    for unit in units {
        let directory = match unit.releases.as_slice() {
            [release] => release.package.directory.as_str(),
            _ => "",
        };
        let path = changelog_path(settings, directory)?;
        let existing = match written.remove(&path) {
            Some(text) => Some(text),
            None => existing(git, &path)?,
        };
        let text = changelog::add(settings, plan, unit, existing.as_deref())?;
        written.insert(path, text);
    }
    Ok(written)
}

/// The files in the working tree that differ from the last commit and that the release may commit.
fn committable(git: &Git, plan: &Plan, written: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let extra = filter::globs(plan.config.commit.files.iter().map(String::as_str))?;
    let untracked = git.run(["ls-files", "--others", "--exclude-standard", "-z"], &[])?;
    let untracked =
        untracked.split(|byte| *byte == 0).filter(|path| !path.is_empty()).map(|path| String::from_utf8_lossy(path).into_owned());
    let mut paths = git.changed()?;
    paths.extend(untracked);
    paths.retain(|path| written.contains(path) || extra.is_match(path));
    Ok(paths)
}

/// The last releases of the packages that stay as they are, where a release writes those too. Where versions are not committed to the branch, the manifests of these packages hold old ones, and a package that needs them would ask for those.
fn standing(plan: &Plan) -> Vec<Release> {
    match plan.config.commit.mode {
        CommitMode::TagOnly | CommitMode::Detached => plan.standing(),
        CommitMode::Commit | CommitMode::PullRequest => Vec::new(),
    }
}

/// Fails when the versions of `plan` cannot be written into the files of the last commit.
pub(crate) fn check_writable(git: &Git, plan: &Plan) -> Result<()> {
    let standing = standing(plan);
    let releases: Vec<&Release> = plan.releases.iter().chain(&standing).collect();
    rewrite::rewrite(plan, &releases, &mut committed_files(git, plan, &working_files(git, plan)?)?)?;
    Ok(())
}

/// Writes the versions of these units into the manifests of the working tree, runs the hook after them, and returns the files that now differ from the last commit or, in a dry run, would.
fn write_units(session: &mut Session, units: &[Unit<'_>]) -> Result<BTreeSet<String>> {
    let (git, plan) = (session.git.clone(), session.plan.clone());
    let standing = standing(&plan);
    let releases: Vec<&Release> = units.iter().flat_map(|unit| unit.releases.iter().copied()).chain(&standing).collect();
    let mut files = working_files(&git, &plan)?;
    // An earlier step may have written some of them already, so the last commit says which files the release changes.
    let mut committed = committed_files(&git, &plan, &files)?;
    let mut written = rewrite::rewrite(&plan, &releases, &mut committed)?;
    for path in rewrite::rewrite(&plan, &releases, &mut files)? {
        let text = files.get(&path).cloned().flatten().unwrap_or_default();
        session.report.act(format!("write the new versions into {path}"), || Ok(std::fs::write(git.directory().join(&path), text)?))?;
    }
    session.hooks("prepared", &plan.config.hooks.prepared, &[])?;
    let tags: Vec<String> = units.iter().map(|unit| unit.tag.to_owned()).collect();
    for file in session.plugins(PluginStep::Prepare, |plan| Call::Prepare { plan, tags: tags.clone() })? {
        let path = manifest::join("", &file).filter(|_| !Path::new(&file).is_absolute());
        let path = path.with_context(|| format!("a plugin wrote {file}, which is not a path from the repository's root"))?;
        ensure!(session.report.dry_run || git.directory().join(&path).exists(), "a plugin says that it wrote {path}, which does not exist");
        written.insert(path);
    }
    Ok(written)
}

/// Writes every version of the plan into the manifests, for a build, and returns the files that this and the plugins changed.
pub(crate) fn write_manifests(session: &mut Session) -> Result<BTreeSet<String>> {
    let plan = session.plan.clone();
    write_units(session, &plan.units())
}

/// Writes the versions of the units with these tags and their changelogs into the working tree, runs the hooks around them, and returns the files it wrote.
fn write_versions(session: &mut Session, tags: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let (git, plan) = (session.git.clone(), session.plan.clone());
    let units: Vec<Unit<'_>> = plan.units().into_iter().filter(|unit| tags.contains(unit.tag)).collect();
    let mut written = write_units(session, &units)?;
    for (path, text) in changelogs(&git, &plan, &units)? {
        let full = git.directory().join(&path);
        if std::fs::read_to_string(&full).is_ok_and(|existing| existing == text) {
            // An earlier step wrote it, or the last commit has it.
            written.extend((committed(&git, &path) != Some(text)).then_some(path));
            continue;
        }
        session.report.act(format!("add the new section to {path}"), || write(&git, &path, &text))?;
        written.insert(path);
    }
    // A file can wait for several packages, so the commit for the last of them removes it.
    let is_last = plan.units().last().is_some_and(|last| tags.contains(last.tag));
    for path in plan.change_files.iter().filter(|_| is_last) {
        let full = git.directory().join(path);
        if full.exists() || committed(&git, path).is_some() {
            written.insert(path.clone());
        }
        if full.exists() {
            session.report.act(format!("remove {path}, which is released"), || Ok(std::fs::remove_file(&full)?))?;
        }
    }
    session.hooks("before_commit", &plan.config.hooks.before_commit, &[])?;
    Ok(written)
}

fn all_tags(plan: &Plan) -> BTreeSet<String> {
    plan.units().iter().map(|unit| unit.tag.to_owned()).collect()
}

/// Writes versions.
#[derive(Debug)]
pub struct Prepare;

impl Operation for Prepare {
    const NAME: &'static str = "prepare";
    const ABOUT: &'static str = "Write the planned versions and changelogs into the working tree";
    const EFFECT: Effect = Effect::Local;
    type Input = StepInput;
    type Output = Report;

    fn run(input: StepInput, context: &Context) -> Result<Report> {
        let mut session = Session::open(context, &input.plan, Self::NAME)?;
        session.check_head()?;
        let tags = all_tags(&session.plan);
        write_versions(&mut session, &tags)?;
        Ok(session.report)
    }
}

/// Commits, tags and drafts the release.
#[derive(Debug)]
pub struct MakeRelease;

impl Operation for MakeRelease {
    const NAME: &'static str = "release";
    const ABOUT: &'static str = "Commit and tag the planned versions, and draft their releases";
    const EFFECT: Effect = Effect::Remote;
    type Input = StepInput;
    type Output = Report;

    fn run(input: StepInput, context: &Context) -> Result<Report> {
        Session::open(context, &input.plan, Self::NAME)?.guard(|session| {
            if session.plan.releases.is_empty() {
                return Ok(());
            }
            ensure!(session.plan.purpose != Purpose::Snapshot, "a snapshot is only built, and never released");
            let forge = if session.plan.has_release_pages() || session.plan.config.commit.mode == CommitMode::PullRequest {
                let forge = session.forge()?;
                forge.check_access()?;
                Some(forge)
            } else {
                None
            };
            if session.plan.purpose == Purpose::Nightly {
                // Its tag moves once its files are there, which `finalise` checks.
                session.check_head()?;
            } else if !tag(session, forge.as_deref())? {
                return Ok(());
            }
            let plan = session.plan.clone();
            for unit in plan.units().iter().filter(|_| plan.has_release_pages()) {
                let Some(forge) = &forge else { continue };
                let mut content = content(&plan, unit, is_latest(&session.git, &plan, unit)?)?;
                let is_nightly = plan.purpose == Purpose::Nightly;
                content.tag = page_tag(&plan, unit);
                let there = if session.report.dry_run { None } else { forge.find(&content.tag)? };
                match there {
                    Some(release) => session.report.already(format!("make the release {} ({})", unit.tag, release.url)),
                    None => {
                        let draft = plan.config.release.draft || is_nightly;
                        let kind = if draft { "draft" } else { "publish" };
                        session.report.act(format!("{kind} the release {}", unit.tag), || forge.create(&content, draft))?;
                    }
                }
            }
            if plan.purpose == Purpose::Nightly {
                return Ok(());
            }
            session.plugins(PluginStep::Release, |plan| Call::Release { plan }).map(|_| ())
        })
    }
}

/// The tag under which the release of `unit` is drafted. The page of a nightly's own tag shows the one before it until the new one is complete.
pub(crate) fn page_tag(plan: &Plan, unit: &Unit<'_>) -> String {
    match plan.purpose {
        Purpose::Nightly => format!("{}-{}", unit.tag, unit.version),
        Purpose::Release | Purpose::Snapshot => unit.tag.to_owned(),
    }
}

/// Whether `unit` is what people should find first: the last one in the plan, which nothing else in it depends on, unless it is for another channel or its package has a newer version.
pub(crate) fn is_latest(git: &Git, plan: &Plan, unit: &Unit<'_>) -> Result<bool> {
    let package = unit.releases.first().map(|release| &release.package).context("a release has no package")?;
    Ok(plan.track.as_ref().is_none_or(Track::is_default)
        && plan.units().last().is_some_and(|last| last.tag == unit.tag)
        && is_newest(git, plan, package, unit.version)?)
}

/// Whether the forge should say that a version from this plan's branch is not for everyone.
pub(crate) fn is_for_some(plan: &Plan, version: &Version) -> bool {
    !version.pre.is_empty() || plan.track.as_ref().is_some_and(|track| track.kind != TrackKind::Maintenance && !track.is_default())
}

/// What the forge's release of `unit` says.
pub(crate) fn content(plan: &Plan, unit: &Unit<'_>, latest: bool) -> Result<Content> {
    let version = unit.version.to_string();
    let mut title = plan.config.release.title.render(&[("name", unit.name), ("version", &version), ("tag", unit.tag)])?;
    let mut body = template::notes(plan, unit)?;
    if plan.purpose == Purpose::Nightly {
        // The tag says nothing about what this is, and the next run finds the commit here.
        title = format!("{} {version}", unit.name);
        body.push_str(&format!("\nBuilt from {}.\n", plan.head));
    }
    let prerelease = is_for_some(plan, unit.version);
    Ok(Content { tag: unit.tag.to_owned(), commit: plan.head.clone(), title, body, prerelease, latest, released: None })
}

/// Whether `release` only opens a pull request for this plan, which is so in the `pull-request` mode until the versions and the changelogs are on the branch.
pub(crate) fn is_proposal(git: &Git, plan: &Plan) -> Result<bool> {
    if plan.config.commit.mode != CommitMode::PullRequest || plan.releases.is_empty() {
        return Ok(false);
    }
    let units = plan.units();
    let releases: Vec<&Release> = plan.releases.iter().collect();
    let mut files = committed_files(git, plan, &working_files(git, plan)?)?;
    if !rewrite::rewrite(plan, &releases, &mut files)?.is_empty() {
        return Ok(true);
    }
    let changelogs = changelogs(git, plan, &units)?;
    if changelogs.iter().any(|(path, text)| committed(git, path).as_deref() != Some(text)) {
        return Ok(true);
    }
    Ok(plan.change_files.iter().any(|path| committed(git, path).is_some()))
}

/// Checks that `tag`, which is at `commit` on the remote, was made for this plan.
fn check_is_planned(git: &Git, plan: &Plan, tag: &str, commit: &str) -> Result<()> {
    ensure!(
        commit == plan.head || git.planned_at("origin", tag)?.as_ref() == Some(&plan.head),
        "the tag {tag} exists and is not this release: it is at {commit}, which was not made from {}",
        plan.head
    );
    Ok(())
}

/// Checks that `release` has pushed every tag of the plan. Where a release has no page, its tag alone shows that it was made. A dry run passes over a tag that is not there, because the steps before it have made nothing.
pub(crate) fn check_tagged(session: &Session, plan: &Plan) -> Result<()> {
    let tags = all_tags(plan);
    let references: Vec<String> = tags.iter().map(|tag| format!("refs/tags/{tag}")).collect();
    let remote = session.git.remote("origin", &references)?;
    for (tag, reference) in tags.iter().zip(&references) {
        match remote.get(reference) {
            Some(commit) => check_is_planned(&session.git, plan, tag, commit)?,
            None => ensure!(session.report.dry_run, "the tag {tag} is not on the remote; `sendforth release` makes it"),
        }
    }
    Ok(())
}

/// Makes and pushes the tags, with the release commit where there is one. Returns whether the tags exist now, which they do not when the release was only proposed.
fn tag(session: &mut Session, forge: Option<&dyn Forge>) -> Result<bool> {
    let plan = session.plan.clone();
    let git = session.git.clone();
    ensure!(git.text(["remote", "get-url", "origin"]).is_ok(), "the repository has no remote named `origin` to push to");
    let branch = session.branch()?.to_owned();
    let branch_reference = format!("refs/heads/{branch}");
    let tags = all_tags(&plan);
    let references: Vec<String> = tags.iter().map(|tag| format!("refs/tags/{tag}")).chain([branch_reference.clone()]).collect();
    let remote = git.remote("origin", &references).context("the remote `origin` cannot be asked for its branches and tags")?;

    let (there, missing): (Vec<&String>, Vec<&String>) = tags.iter().partition(|tag| remote.contains_key(&format!("refs/tags/{tag}")));
    if missing.is_empty() {
        for tag in there {
            let commit = remote.get(&format!("refs/tags/{tag}")).cloned().unwrap_or_default();
            check_is_planned(&git, &plan, tag, &commit)?;
            session.report.already(format!("push the tag {tag}"));
        }
        return Ok(true);
    }
    if !there.is_empty() {
        // sendforth pushes all of a plan's tags in one transaction, so something else made these.
        let names = there.iter().map(|tag| tag.as_str()).collect::<Vec<_>>().join(", ");
        bail!("the tags {names} exist already and the others of this plan do not; run `sendforth plan` again to release the rest");
    }
    let tip = remote.get(&branch_reference).with_context(|| format!("the remote has no branch `{branch}`"))?;
    ensure!(
        *tip == plan.head || only_taps(&git, &plan, tip)?,
        "the branch {branch} has moved from {} to {tip} since the plan was made; a run for the newer commit releases everything",
        plan.head
    );
    session.check_head()?;

    let author = session.author();
    let settings = &plan.config.commit;
    let mut parent = if settings.mode == CommitMode::Detached { plan.head.clone() } else { tip.clone() };
    let mut commits: BTreeMap<String, String> = BTreeMap::new();
    if settings.mode == CommitMode::TagOnly {
        session.hooks("before_tag", &plan.config.hooks.before_tag, &[])?;
        commits.extend(tags.iter().map(|tag| (tag.clone(), plan.head.clone())));
    } else {
        let target = if plan.proposed { Some(resolve_proposal_branch(session, &branch)?) } else { None };
        let mut pushed_by_forge = false;
        let mut sent_files: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
        let batches: Vec<BTreeSet<String>> = match settings.per {
            CommitPer::Run => vec![tags.clone()],
            CommitPer::Package => plan.units().iter().map(|unit| BTreeSet::from([unit.tag.to_owned()])).collect(),
        };
        for batch in batches {
            let written = write_versions(session, &batch)?;
            let paths = if session.report.dry_run { written.clone() } else { committable(&git, &plan, &written)? };
            // Everything the release would write is in the commit already, so the tag goes on it as it is.
            if !paths.is_empty() {
                let base_message = message(&plan, &batch)?;
                let commit_message = if plan.proposed { with_proposed_trailer(&base_message) } else { base_message.clone() };
                let mut handled_by_forge = false;
                if plan.proposed
                    && !session.report.dry_run
                    && let (Some(target), Some(forge)) = (&target, forge)
                {
                    let files = branch_files(&git, &paths, &sent_files)?;
                    let action = format!("commit {} on {} as `{base_message}`", listed(&paths), target.branch);
                    let request = BranchCommit {
                        branch: target.branch.clone(),
                        expected_head: parent.clone(),
                        message: commit_message.clone(),
                        files: files.clone(),
                    };
                    if let Some(oid) = forge.commit_branch(&request).with_context(|| format!("could not {action}"))? {
                        session.report.steps.push(Step { action, outcome: StepOutcome::Done });
                        for file in files {
                            sent_files.insert(file.path, file.content);
                        }
                        parent = oid;
                        pushed_by_forge = true;
                        handled_by_forge = true;
                    }
                }
                if !handled_by_forge {
                    let made = session.report.act(format!("commit {} as `{base_message}`", listed(&paths)), || {
                        let commit = git.commit_files(&parent, &paths, &commit_message, &author)?;
                        // The working tree already holds these files, so moving to the commit changes only what git compares them with.
                        if settings.per == CommitPer::Package {
                            git.run(["reset", "--quiet", "--soft", &commit], &[])?;
                        }
                        Ok(commit)
                    })?;
                    parent = made.unwrap_or(parent);
                }
            } else if settings.mode == CommitMode::PullRequest && !holds_versions(&plan) {
                bail!(
                    "the `pull-request` mode has nothing to propose: no file of this repository holds a version, and `changelog` is not set"
                );
            }
            commits.extend(batch.into_iter().map(|tag| (tag, parent.clone())));
        }
        if plan.proposed {
            let target = target.context("missing proposal branch")?;
            propose(session, &branch, &parent, &tags, &target, pushed_by_forge, forge)?;
            return Ok(false);
        }
        // The other steps go by the plan, so a tag that they do not know of would be released without its files.
        ensure!(
            settings.mode != CommitMode::PullRequest || parent == *tip,
            "a hook or a plugin changes files that the merged pull request has already; it has to write the same each time"
        );
        session.hooks("before_tag", &plan.config.hooks.before_tag, &[])?;
    }

    let names = tags.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    let mut trailers = vec![(git::PLANNED, plan.head.as_str())];
    trailers.extend(plan.track.iter().filter(|track| !track.is_default()).map(|track| (git::CHANNEL, track.channel.as_str())));
    session.report.act(format!("push the tags {names}"), || {
        // The branch is in the push even when it does not move, so that one which has moved meanwhile stops the tags too.
        let tip = if settings.mode == CommitMode::Detached { tip } else { &parent };
        let mut updates = vec![format!("{tip}:{branch_reference}")];
        for (tag, commit) in &commits {
            git.tag(tag, commit, &trailers, &author)?;
            updates.push(format!("refs/tags/{tag}:refs/tags/{tag}"));
        }
        git.push("origin", &updates)
    })?;
    Ok(true)
}

/// Whether any file holds a version that a release would change.
fn holds_versions(plan: &Plan) -> bool {
    plan.config.changelog.is_some()
        || plan.releases.iter().any(|release| release.package.version_file.is_some() && release.package.ecosystem != Ecosystem::Go)
        || plan.config.packages.values().any(|settings| !settings.version_files.is_empty())
}

/// Whether no tag of the remote is a higher version of the package, prereleases left out. Where branches have channels, a version counts only once it is on this plan's branch.
pub(crate) fn is_newest(git: &Git, plan: &Plan, package: &Package, version: &Version) -> Result<bool> {
    let tags = git.text(["ls-remote", "--tags", "--refs", "origin"])?;
    let tags = tags.lines().filter_map(|line| Some(line.split_once("\trefs/tags/")?.1));
    let parsed = |tag: &&str| package.tag.parse(&package.tag_name, tag);
    let newer: Vec<&str> = tags.filter(|tag| parsed(tag).is_some_and(|other| other.pre.is_empty() && other > *version)).collect();
    let (Some(_), Some(branch), [_, ..]) = (&plan.track, &plan.branch, newer.as_slice()) else { return Ok(newer.is_empty()) };
    let commits = newer.iter().map(|tag| git.released_from("origin", tag)).collect::<Result<Vec<_>>>()?;
    git.run(["fetch", "--quiet", "--no-tags", "origin", &format!("refs/heads/{branch}")], &[])?;
    let tip = git.commit_of("FETCH_HEAD").with_context(|| format!("the remote has no branch `{branch}`"))?;
    Ok(!commits.iter().any(|commit| git.run(["merge-base", "--is-ancestor", commit, &tip], &[]).is_ok()))
}

/// Whether the branch has moved to `tip` only because the tap files of an earlier release were written. They change nothing that this plan releases, and a workflow's own push starts no run that would release the rest.
fn only_taps(git: &Git, plan: &Plan, tip: &str) -> Result<bool> {
    if git.commit_of(tip).is_none() {
        git.run(["fetch", "--quiet", "--no-tags", "origin", tip], &[])?;
    }
    if git.run(["merge-base", "--is-ancestor", &plan.head, tip], &[]).is_err() {
        return Ok(false);
    }
    let own = tap::own_files(&plan.config.taps);
    let own = filter::globs(own.iter().map(String::as_str))?;
    let changed = git.run(["diff", "--name-only", "-z", &plan.head, tip], &[])?;
    Ok(changed.split(|byte| *byte == 0).filter(|path| !path.is_empty()).all(|path| own.is_match(String::from_utf8_lossy(path).as_ref())))
}

/// The commit message for the units with these tags.
fn message(plan: &Plan, tags: &BTreeSet<String>) -> Result<String> {
    let all = plan.units();
    let releases = if let [only] = all.as_slice() {
        only.version.to_string()
    } else {
        all.iter()
            .filter(|unit| tags.contains(unit.tag))
            .map(|unit| format!("{} {}", unit.name, unit.version))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Ok(plan.config.commit.subject().render(&[("releases", &releases)])?)
}

fn listed(paths: &BTreeSet<String>) -> String {
    paths.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// Appends the `Sendforth-Release: proposed` trailer to a release pull request commit message.
fn with_proposed_trailer(message: &str) -> String {
    format!("{}\n\n{}: proposed", message.trim_end(), git::PROPOSED)
}

/// Builds the file changes for a forge API branch commit, skipping files already sent with identical content or absent from `HEAD`.
fn branch_files(git: &Git, paths: &BTreeSet<String>, sent: &BTreeMap<String, Option<Vec<u8>>>) -> Result<Vec<BranchFile>> {
    let mut files = Vec::new();
    for path in paths {
        let full = git.directory().join(path);
        let content = if full.exists() { Some(std::fs::read(&full).with_context(|| format!("{path} cannot be read"))?) } else { None };
        if content.is_none() && (sent.get(path) == Some(&None) || (!sent.contains_key(path) && committed(git, path).is_none())) {
            continue;
        }
        if sent.get(path) == Some(&content) {
            continue;
        }
        files.push(BranchFile { path: path.clone(), content });
    }
    Ok(files)
}

/// The branch to propose a release pull request from, and any superseded branch holding human commits.
struct ProposalTarget {
    branch: String,
    superseded: Option<String>,
}

/// Checks whether the remote release PR branch holds commits without `Sendforth-Release: proposed`, picking a fresh branch instead of overwriting them.
fn resolve_proposal_branch(session: &Session, base: &str) -> Result<ProposalTarget> {
    let plan = &session.plan;
    let settings = &plan.config.commit;
    // Each release branch has a pull request of its own.
    let first = plan.track.as_ref().is_none_or(Track::is_default);
    let head = if first { settings.pull_request_branch.clone() } else { format!("{}-{base}", settings.pull_request_branch) };
    ensure!(head != base, "`commit.pull_request_branch` is the branch releases are made from");
    let head_ref = format!("refs/heads/{head}");
    if !session.git.remote("origin", std::slice::from_ref(&head_ref))?.contains_key(&head_ref) {
        return Ok(ProposalTarget { branch: head, superseded: None });
    }
    let check_base = "refs/sendforth/check-base";
    let check_head = "refs/sendforth/check-head";
    session.git.run(
        [
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "origin",
            &format!("+refs/heads/{base}:{check_base}"),
            &format!("+refs/heads/{head}:{check_head}"),
        ],
        &[],
    )?;
    let log = session.git.text([
        "log",
        &format!("--format=%H%x00%(trailers:key={},valueonly,separator=%2C)", git::PROPOSED),
        &format!("{check_base}..{check_head}"),
    ]);
    session.git.run(["update-ref", "-d", check_base], &[]).ok();
    session.git.run(["update-ref", "-d", check_head], &[]).ok();
    let log = log?;
    let has_human = log.lines().filter(|line| !line.is_empty()).any(|line| {
        let Some((_, trailer)) = line.split_once('\0') else { return true };
        !trailer.split(',').any(|value| value.trim() == "proposed")
    });
    if !has_human {
        return Ok(ProposalTarget { branch: head, superseded: None });
    }
    let short: String = plan.head.chars().take(7).collect();
    let fresh = format!("{head}-{short}");
    ensure!(fresh != base, "`commit.pull_request_branch` is the branch releases are made from");
    Ok(ProposalTarget { branch: fresh, superseded: Some(head) })
}

/// Pushes the release commit to its own branch (unless the forge already committed it) and opens the pull request, or brings the open one up to date.
fn propose(
    session: &mut Session,
    base: &str,
    commit: &str,
    tags: &BTreeSet<String>,
    target: &ProposalTarget,
    pushed_by_forge: bool,
    forge: Option<&dyn Forge>,
) -> Result<()> {
    let plan = session.plan.clone();
    let settings = &plan.config.commit;
    if !pushed_by_forge {
        let git = session.git.clone();
        let head = &target.branch;
        session.report.act(format!("push the branch {head}"), || {
            // Only sendforth writes this branch, and any branch holding human commits was already replaced with a fresh name.
            git.run(["push", "--force", "--quiet", "origin", &format!("{commit}:refs/heads/{head}")], &[])
        })?;
    }
    let units = plan.units();
    let mut default = String::from("Merging this releases:\n");
    for unit in &units {
        default.push_str(&format!("\n# {}\n\n{}", unit.tag, template::notes(&plan, unit)?));
    }
    let body = template::pull_request(&plan, &units, default)?;
    let proposal = Proposal {
        head: target.branch.clone(),
        base: base.to_owned(),
        title: message(&plan, tags)?,
        body,
        labels: settings.labels.clone(),
        draft: settings.draft,
    };
    let owned;
    let forge = match forge {
        Some(forge) => forge,
        None => {
            owned = session.forge()?;
            owned.as_ref()
        }
    };
    let page = session.report.act("open or update the release's pull request", || forge.propose(&proposal))?;
    if let (Some(page), Some(step)) = (page, session.report.steps.last_mut()) {
        step.action = format!("{} ({page})", step.action);
    }
    if let Some(old) = &target.superseded {
        let notice = format!(
            "Closing this pull request because {old} has commits that sendforth did not make. Those commits are preserved on {old}, and a new release pull request is opened from {}.",
            target.branch
        );
        for pull in forge.proposals(old)?.into_iter().filter(|pull| pull.branch == *old) {
            session.report.act(format!("close pull request #{} on {old} to preserve human commits", pull.number), || {
                forge.withdraw(pull.number, &notice)
            })?;
        }
    }
    Ok(())
}

/// The tags of each release that move along with it, with the page each gets.
pub(crate) fn moving_tags(plan: &Plan, unit: &Unit<'_>) -> Vec<(MovingTag, String)> {
    let [first, ..] = unit.releases.as_slice() else { return Vec::new() };
    let kinds = match &plan.config.release.moving_tags {
        Some(kinds) => kinds.clone(),
        None if first.package.ecosystem == Ecosystem::Action => vec![MovingTag::Major],
        None => Vec::new(),
    };
    // A prerelease is for those who ask for it by name.
    if !unit.version.pre.is_empty() {
        return Vec::new();
    }
    let name = |kind| match kind {
        MovingTag::Major => unit.version.major.to_string(),
        MovingTag::Minor => format!("{}.{}", unit.version.major, unit.version.minor),
    };
    kinds.into_iter().map(|kind| (kind, first.package.tag.fill(&first.package.tag_name, &name(kind)))).collect()
}

/// Whether the release has a file with every checksum.
pub(crate) const fn has_list(checksums: Checksums) -> bool {
    matches!(checksums, Checksums::One | Checksums::Both)
}
