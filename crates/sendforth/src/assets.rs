//! The operations that attach files to a release and make it public.

use crate::digest;
use crate::forge::{Content, Forge, Published};
use crate::operation::{Context, Effect, Operation};
use crate::releasing::{StepInput, content, has_list, is_latest, moving_tags};
use crate::steps::{FAILURE_TITLE, Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::build::Prepared;
use sendforth_core::config::MovingTag;
use sendforth_core::filter;
use sendforth_core::plan::Plan;
use sendforth_core::unit::Unit;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

/// The file that lists every asset's checksum.
pub(crate) const CHECKSUMS: &str = "SHA256SUMS";

/// Attaches files.
#[derive(Debug)]
pub struct Upload;

/// What `upload` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The tag whose release gets the files. Needed only for a file that no build of the plan makes, when the plan has several releases.
    #[arg(long)]
    #[serde(default)]
    tag: Option<String>,
    /// The files to attach, or directories whose files to attach.
    #[arg(required = true)]
    files: Vec<PathBuf>,
}

/// Every file in these paths, by name.
fn collect(paths: &[PathBuf]) -> Result<BTreeMap<String, PathBuf>> {
    let mut found = BTreeMap::new();
    let mut pending = paths.to_vec();
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(&path).with_context(|| format!("{} cannot be read", path.display()))? {
                pending.push(entry?.path());
            }
            continue;
        }
        let name =
            path.file_name().and_then(|name| name.to_str()).with_context(|| format!("{} has no usable name", path.display()))?.to_owned();
        ensure!(path.is_file(), "{} does not exist", path.display());
        if let Some(other) = found.insert(name.clone(), path.clone()) {
            bail!("{} and {} would both be attached as `{name}`", other.display(), path.display());
        }
    }
    Ok(found)
}

/// The files that the builds of each tag make, by tag.
pub(crate) fn expected(plan: &Plan) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for job in &plan.jobs {
        let prepared = Prepared::new(plan, &job.build, &job.target)?;
        names.entry(prepared.release.tag.clone()).or_default().extend(prepared.assets());
    }
    Ok(names)
}

/// Attaches `file`, unless the same file is there. A draft's file is replaced; a public release's never is, since people may have it already. `rebuilt` files differ from one build to the next, so a public one that differs only means that this run repeats an earlier one.
fn attach(report: &mut Report, forge: &dyn Forge, release: &Published, name: &str, file: &Path, rebuilt: bool) -> Result<()> {
    let there = release.assets.iter().find(|attached| attached.asset.name == name);
    if let Some(there) = there {
        if there.complete && there.asset.sha256 == digest::of(File::open(file)?)? {
            report.already(format!("attach {name}"));
            return Ok(());
        }
        if !release.draft && there.complete && rebuilt {
            report.already(format!("attach {name}"));
            report.notes.push(format!("the release {} is public and keeps the `{name}` it has, which another build made", release.url));
            return Ok(());
        }
        ensure!(
            release.draft || !there.complete,
            "the release {} is public and has a different `{name}`; a public file is never replaced",
            release.url
        );
    }
    report.act(format!("attach {name}"), || {
        if let Some(there) = there {
            forge.detach(there.id)?;
        }
        forge.attach(release, file)
    })?;
    Ok(())
}

impl Operation for Upload {
    const NAME: &'static str = "upload";
    const ABOUT: &'static str = "Attach files to the drafted releases";
    const EFFECT: Effect = Effect::Remote;
    type Input = UploadInput;
    type Output = Report;

    fn run(input: UploadInput, context: &Context) -> Result<Report> {
        Session::open(context, &input.plan)?.guard(Self::NAME, |session| {
            let forge = session.forge()?;
            forge.check_access()?;
            let expected = expected(&session.plan)?;
            let units: Vec<String> = session.plan.units().iter().map(|unit| unit.tag.to_owned()).collect();
            let mut releases: BTreeMap<String, Option<Published>> = BTreeMap::new();
            for (name, file) in collect(&input.files)? {
                let made_for = |name: &str| expected.iter().find(|(_, names)| names.contains(name)).map(|(tag, _)| tag.clone());
                let by_name = made_for(&name).or_else(|| made_for(name.strip_suffix(".sha256")?));
                let rebuilt = by_name.is_some();
                let tag = match (by_name.or_else(|| input.tag.clone()), units.as_slice()) {
                    (Some(tag), _) => tag,
                    (None, [only]) => only.clone(),
                    _ => bail!("no build of the plan makes `{name}`; say with `--tag` which release it belongs to: {}", units.join(", ")),
                };
                ensure!(units.contains(&tag), "`{tag}` is not a tag of this plan; those are {}", units.join(", "));
                let release = match releases.get(&tag) {
                    Some(release) => release.clone(),
                    None => {
                        let release = forge.find(&tag)?;
                        releases.insert(tag.clone(), release.clone());
                        release
                    }
                };
                match release {
                    Some(release) => attach(&mut session.report, forge.as_ref(), &release, &name, &file, rebuilt)?,
                    None if session.report.dry_run => {
                        session.report.act(format!("attach {name}"), || Ok(()))?;
                    }
                    None => bail!("there is no release {tag} yet; `sendforth release` makes it"),
                }
            }
            Ok(())
        })
    }
}

/// Makes releases public.
#[derive(Debug)]
pub struct Finalise;

impl Operation for Finalise {
    const NAME: &'static str = "finalise";
    const ABOUT: &'static str = "Check the drafted releases, add checksums and make them public";
    const EFFECT: Effect = Effect::Remote;
    type Input = StepInput;
    type Output = Report;

    fn run(input: StepInput, context: &Context) -> Result<Report> {
        Session::open(context, input.plan())?.guard(Self::NAME, |session| {
            let plan = session.plan.clone();
            if plan.releases.is_empty() {
                return Ok(());
            }
            if plan.config.release.enabled {
                let forge = session.forge()?;
                forge.check_access()?;
                let expected = expected(&plan)?;
                for unit in plan.units() {
                    complete(session, forge.as_ref(), &plan, &unit, expected.get(unit.tag))?;
                }
                for unit in plan.units() {
                    move_tags(session, forge.as_ref(), &plan, &unit)?;
                    announce(session, forge.as_ref(), &plan, &unit)?;
                }
                if plan.config.release.failure_issue {
                    let text = format!("Released {}.", plan.units().iter().map(|unit| unit.tag).collect::<Vec<_>>().join(", "));
                    session
                        .report
                        .act("close the issue about a failing release, if one is open", || forge.resolve(FAILURE_TITLE, &text))?;
                }
            } else {
                for unit in plan.units() {
                    push_moving_tags(session, &plan, &unit)?;
                }
            }
            session.hooks("released", &plan.config.hooks.released)
        })
    }
}

/// Checks a release's files, adds the rest, and makes it public.
fn complete(session: &mut Session, forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>, expected: Option<&BTreeSet<String>>) -> Result<()> {
    let settings = &plan.config.release;
    let found = forge.find(unit.tag)?;
    let Some(release) = found else {
        ensure!(session.report.dry_run, "there is no release {}; `sendforth release` makes it", unit.tag);
        return session.report.act(format!("make the release {} public", unit.tag), || Ok(())).map(|_| ());
    };
    let extra = filter::globs(settings.assets.iter().map(String::as_str))?;
    let files = if settings.assets.is_empty() { Vec::new() } else { walk::files(session.git.directory())? };
    for path in files.into_iter().filter(|path| extra.is_match(path)) {
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        attach(&mut session.report, forge, &release, &name, &session.git.directory().join(&path), true)?;
    }
    let release = if session.report.dry_run { release } else { forge.find(unit.tag)?.context("the release is gone")? };
    let whole: BTreeSet<&str> =
        release.assets.iter().filter(|attached| attached.complete).map(|attached| attached.asset.name.as_str()).collect();
    let missing: Vec<&str> = expected.into_iter().flatten().map(String::as_str).filter(|name| !whole.contains(name)).collect();
    ensure!(
        missing.is_empty() || session.report.dry_run,
        "the release {} lacks {}; upload them and run this again",
        unit.tag,
        missing.join(", ")
    );

    let listed: BTreeMap<&str, &str> = release
        .assets
        .iter()
        .map(|attached| &attached.asset)
        .filter(|asset| asset.name != CHECKSUMS && !asset.name.ends_with(".sha256"))
        .map(|asset| (asset.name.as_str(), asset.sha256.as_str()))
        .collect();
    if has_list(settings.checksums) && !listed.is_empty() {
        let list: String = listed.iter().map(|(name, sha256)| format!("{sha256}  {name}\n")).collect();
        let directory = tempfile::tempdir()?;
        let file = directory.path().join(CHECKSUMS);
        std::fs::write(&file, list)?;
        attach(&mut session.report, forge, &release, CHECKSUMS, &file, false)?;
    }
    if release.draft {
        let mut content = content(plan, unit, is_latest(&session.git, plan, unit)?)?;
        // A person may have edited the draft's notes, and those are the ones to publish.
        content.body.clone_from(&release.body);
        session.report.act(format!("make the release {} public", unit.tag), || forge.update(release.id, &content, false))?;
    } else {
        session.report.already(format!("make the release {} public", unit.tag));
    }
    Ok(())
}

/// Moves the tags of a version line to its newest release. Returns those that lead to this release now.
fn push_moving_tags(session: &mut Session, plan: &Plan, unit: &Unit<'_>) -> Result<Vec<(MovingTag, String)>> {
    let mut moved = Vec::new();
    let git = session.git.clone();
    let author = session.author();
    let own = format!("refs/tags/{}", unit.tag);
    for (kind, tag) in moving_tags(plan, unit) {
        let reference = format!("refs/tags/{tag}");
        let remote = git.remote("origin", &[own.clone(), reference.clone()])?;
        let Some(target) = remote.get(&own).cloned() else {
            ensure!(session.report.dry_run, "the tag {} is not on the remote", unit.tag);
            session.report.act(format!("move the tag {tag}"), || Ok(()))?;
            continue;
        };
        let current = remote.get(&reference);
        if current == Some(&target) {
            session.report.already(format!("move the tag {tag} to {}", unit.tag));
            moved.push((kind, tag));
            continue;
        }
        if let Some(current) = current {
            for commit in [current, &target] {
                if git.commit_of(commit).is_none() {
                    git.run(["fetch", "--quiet", "--no-tags", "origin", commit], &[])?;
                }
            }
            if !is_older(&git, unit, current, &target)? {
                session.report.already(format!("move the tag {tag}, which leads to a newer release"));
                continue;
            }
        }
        // The lease refuses the push when another run has moved the tag since it was read.
        let lease = match git.text(["ls-remote", "origin", &reference]).ok().and_then(|line| line.split('\t').next().map(str::to_owned)) {
            Some(object) if !object.is_empty() => format!("--force-with-lease={reference}:{object}"),
            _ => format!("--force-with-lease={reference}:"),
        };
        session.report.act(format!("move the tag {tag} to {}", unit.tag), || {
            git.tag(&tag, &target, None, &author)?;
            git.run(["push", "--quiet", &lease, "origin", &format!("{reference}:{reference}")], &[])
        })?;
        moved.push((kind, tag));
    }
    Ok(moved)
}

/// Whether the release at `current` is older than `unit`, whose commit is `target`. A release commit off the branch has no order in history, so versions decide first.
fn is_older(git: &crate::git::Git, unit: &Unit<'_>, current: &str, target: &str) -> Result<bool> {
    let package = unit.releases.first().map(|release| &release.package).context("a release has no package")?;
    let tags = git.text(["ls-remote", "--tags", "origin"])?;
    let versions = tags.lines().filter_map(|line| line.split_once('\t')).filter(|(id, _)| *id == current).filter_map(|(_, name)| {
        let name = name.strip_prefix("refs/tags/")?;
        package.tag.parse(&package.tag_name, name.strip_suffix("^{}").unwrap_or(name))
    });
    match versions.max() {
        Some(version) => Ok(version < *unit.version),
        None => Ok(git.run(["merge-base", "--is-ancestor", current, target], &[]).is_ok()),
    }
}

/// Moves a release's tags and keeps the page of the major version on it.
fn move_tags(session: &mut Session, forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>) -> Result<()> {
    for (kind, tag) in push_moving_tags(session, plan, unit)? {
        if kind != MovingTag::Major {
            continue;
        }
        let release = content(plan, unit, false)?;
        let content = Content { tag: tag.clone(), title: format!("{tag} ({})", unit.tag), ..release };
        match forge.find(&tag)? {
            Some(page) if page.body == content.body => session.report.already(format!("describe {} on the page of {tag}", unit.tag)),
            Some(page) => {
                session.report.act(format!("describe {} on the page of {tag}", unit.tag), || forge.update(page.id, &content, false))?;
            }
            None => {
                session.report.act(format!("make the page of {tag}"), || forge.create(&content, false))?;
            }
        }
    }
    Ok(())
}

/// Tells the issues and pull requests in a release that it is out.
fn announce(session: &mut Session, forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>) -> Result<()> {
    let settings = &plan.config.release;
    if !settings.comment && settings.labels.is_empty() {
        return Ok(());
    }
    let issues: BTreeSet<u64> = unit.commits().iter().flat_map(|entry| entry.references.iter().copied()).collect();
    let page = plan.url.as_deref().map(|url| format!("{url}/releases/tag/{}", unit.tag)).unwrap_or_default();
    let text = format!("Released in [{}]({page}).", unit.tag);
    for issue in issues {
        if settings.comment {
            session.report.act(format!("comment on issue {issue}"), || forge.comment(issue, &text))?;
        }
        if !settings.labels.is_empty() {
            session.report.act(format!("label issue {issue}"), || forge.label(issue, &settings.labels))?;
        }
    }
    Ok(())
}

/// The files of a directory.
mod walk {
    use anyhow::Result;
    use std::path::Path;

    /// Every file below `root` outside git's own directory and `node_modules`, by its path from `root` with `/` between the parts.
    pub fn files(root: &Path) -> Result<Vec<String>> {
        let mut found = Vec::new();
        let mut pending = vec![(root.to_owned(), String::new())];
        while let Some((directory, prefix)) = pending.pop() {
            for entry in std::fs::read_dir(directory)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = format!("{prefix}{name}");
                let kind = entry.file_type()?;
                if kind.is_dir() && !matches!(name.as_str(), ".git" | "node_modules") {
                    pending.push((entry.path(), format!("{path}/")));
                } else if kind.is_file() {
                    found.push(path);
                }
            }
        }
        found.sort();
        Ok(found)
    }
}
