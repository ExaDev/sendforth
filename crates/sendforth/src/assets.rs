//! The operations that attach files to a release and make it public.

use crate::digest;
use crate::forge::{Content, Forge, Published};
use crate::images;
use crate::operation::{Context, Effect, Operation};
use crate::promoting;
use crate::releasing::{StepInput, content, has_list, is_latest, moving_tags};
use crate::steps::{FAILURE_TITLE, Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::build::{Prepared, RECORD, Record};
use sendforth_core::config::{BuildKind, MovingTag};
use sendforth_core::filter;
use sendforth_core::plan::Plan;
use sendforth_core::plugin::{Call, PluginStep};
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
pub(crate) fn collect(paths: &[PathBuf]) -> Result<BTreeMap<String, PathBuf>> {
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

/// These files and the signature that `sign` makes of each.
fn with_signatures(plan: &Plan, mut files: Vec<String>) -> Vec<String> {
    let signed = files.iter().filter(|name| !name.ends_with(".sha256"));
    let extensions = plan.config.sign.extensions();
    let signatures: Vec<String> = signed.flat_map(|name| extensions.iter().map(move |extension| format!("{name}{extension}"))).collect();
    files.extend(signatures);
    files
}

/// The files that the builds of each tag make and their signatures, by tag.
pub(crate) fn expected(plan: &Plan) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for job in &plan.jobs {
        let prepared = Prepared::new(plan, &job.build, &job.target)?;
        names.entry(prepared.release.tag.clone()).or_default().extend(with_signatures(plan, prepared.assets()));
    }
    Ok(names)
}

/// Attaches `file`, unless the same file is there. A draft's file is replaced; a public release's never is, since people may have it already. `rebuilt` files differ from one build to the next, so one that differs only means that this run repeats an earlier one. The one that is there stays, also in a draft, because the commit that was tagged can hold its checksum.
fn attach(report: &mut Report, forge: &dyn Forge, release: &Published, name: &str, file: &Path, rebuilt: bool) -> Result<()> {
    let there = release.assets.iter().find(|attached| attached.asset.name == name);
    if let Some(there) = there {
        if there.complete && there.asset.sha256 == digest::of(File::open(file)?)? {
            report.already(format!("attach {name}"));
            return Ok(());
        }
        if there.complete && rebuilt {
            report.already(format!("attach {name}"));
            report.notes.push(format!("the release {} keeps the `{name}` it has, which another build made", release.url));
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
            forge.detach(release, there)?;
        }
        forge.attach(release, file)
    })?;
    Ok(())
}

/// Reads the record of a build.
pub(crate) fn read_record(bytes: &[u8]) -> Result<Record> {
    serde_json::from_slice(bytes).context("the record of a build is not one that this version of sendforth wrote")
}

/// The checksum file `name` for the file that the release has, when that file is there already. The one that was built along with another file would not fit it.
fn own_checksum(release: &Published, name: &str, scratch: &Path) -> Result<Option<PathBuf>> {
    let Some(of) = name.strip_suffix(".sha256") else { return Ok(None) };
    let Some(there) = release.assets.iter().find(|attached| attached.complete && attached.asset.name == of) else { return Ok(None) };
    let file = scratch.join(name);
    std::fs::write(&file, format!("{}  {of}\n", there.asset.sha256))?;
    Ok(Some(file))
}

/// Why the signature `name` of the file `of` does not go to the release: the release keeps a file that another build made, and the signature is of this one's. `rebuilt` says whether a build makes the file.
fn unfit(release: &Published, name: &str, of: &str, signature: &Path, rebuilt: bool) -> Result<Option<String>> {
    let there = release.assets.iter().find(|attached| attached.complete && attached.asset.name == of);
    // A draft takes any other file as it is now.
    let Some(there) = there.filter(|_| rebuilt || !release.draft) else { return Ok(None) };
    let signed = signature.with_file_name(of);
    ensure!(signed.is_file(), "`{name}` is here without `{of}`, so nothing shows that it signs the one that the release has; give both");
    if there.asset.sha256 == digest::of(File::open(signed)?)? {
        return Ok(None);
    }
    let how = if release.draft { format!("; delete `{of}` from the draft to take both from this build") } else { String::new() };
    Ok(Some(format!("left out `{name}`, which does not sign the `{of}` that the release {} has from another build{how}", release.url)))
}

impl Operation for Upload {
    const NAME: &'static str = "upload";
    const ABOUT: &'static str = "Attach files to the drafted releases";
    const EFFECT: Effect = Effect::Remote;
    type Input = UploadInput;
    type Output = Report;

    fn run(input: UploadInput, context: &Context) -> Result<Report> {
        Session::open(context, &input.plan, Self::NAME)?.guard(|session| {
            if session.plan.proposed {
                return Ok(());
            }
            ensure!(session.plan.has_release_pages(), "this repository has no release on a forge that a file could be attached to");
            let forge = session.forge()?;
            forge.check_access()?;
            let mut expected = expected(&session.plan)?;
            let files = collect(&input.files)?;
            let mut records = BTreeMap::new();
            for (name, file) in files.iter().filter(|(name, _)| name.ends_with(RECORD)) {
                let record = read_record(&std::fs::read(file)?).with_context(|| format!("{} cannot be read", file.display()))?;
                records.insert(name.clone(), record.tag.clone());
                expected.entry(record.tag).or_default().extend(record.files);
            }
            let scratch = tempfile::tempdir()?;
            let units: Vec<String> = session.plan.units().iter().map(|unit| unit.tag.to_owned()).collect();
            let mut releases: BTreeMap<String, Option<Published>> = BTreeMap::new();
            // The record of a build is only for `finalise`.
            let made = files.iter().filter(|(name, _)| !name.ends_with(RECORD));
            let paths = made.map(|(_, file)| Ok(std::path::absolute(file)?.display().to_string())).collect::<Result<Vec<_>>>()?;
            for (name, file) in files {
                let made_for = |name: &str| expected.iter().find(|(_, names)| names.contains(name)).map(|(tag, _)| tag.clone());
                // Two signatures of one file differ, whoever made the file.
                let signed = session.plan.config.sign.signed(&name).map(str::to_owned);
                let by_name = match records.get(&name) {
                    Some(tag) => Some(tag.clone()),
                    None => made_for(&name).or_else(|| made_for(name.strip_suffix(".sha256").or(signed.as_deref())?)),
                };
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
                        let release = if session.report.dry_run { forge.find(&tag)? } else { forge.expect(&tag)? };
                        releases.insert(tag.clone(), release.clone());
                        release
                    }
                };
                match release {
                    // Only a draft is checked against its records, and nobody else has a use for them.
                    Some(release) if name.ends_with(RECORD) && !release.draft => {}
                    Some(release) => {
                        if let Some(of) = &signed
                            && let Some(note) = unfit(&release, &name, of, &file, rebuilt)?
                        {
                            session.report.notes.push(note);
                            continue;
                        }
                        // A draft takes the newest of a file that no build makes, and so its newest signature.
                        let rebuilt = rebuilt || (signed.is_some() && !release.draft);
                        let file = own_checksum(&release, &name, scratch.path())?.unwrap_or(file);
                        attach(&mut session.report, forge.as_ref(), &release, &name, &file, rebuilt)?;
                    }
                    None if session.report.dry_run => {
                        session.report.act(format!("attach {name}"), || Ok(()))?;
                    }
                    None => bail!("there is no release {tag} yet; `sendforth release` makes it"),
                }
            }
            session.plugins(PluginStep::Upload, |plan| Call::Upload { plan, files: paths.clone() }).map(|_| ())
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
        Session::open(context, input.plan(), Self::NAME)?.guard(|session| {
            let plan = session.plan.clone();
            if (plan.releases.is_empty() && plan.promotions.is_empty()) || plan.proposed {
                return Ok(());
            }
            if plan.has_release_pages() {
                let forge = session.forge()?;
                forge.check_access()?;
                let expected = expected(&plan)?;
                let mut listed = String::new();
                let mut ready = Vec::new();
                for unit in plan.units() {
                    if let Some(release) = complete(session, forge.as_ref(), &plan, &unit, expected.get(unit.tag))? {
                        listed.push_str(&list(&plan, &release));
                        ready.push((unit, release));
                    }
                }
                if ready.iter().any(|(_, release)| release.draft) && !session.report.dry_run {
                    images::check_pushed(&plan)?;
                }
                if ready.iter().any(|(_, release)| release.draft) || (session.report.dry_run && !plan.releases.is_empty()) {
                    let file = tempfile::NamedTempFile::new()?;
                    std::fs::write(file.path(), listed)?;
                    let more = [("SENDFORTH_CHECKSUMS", file.path().as_os_str())];
                    session.hooks("before_public", &plan.config.hooks.before_public, &more)?;
                }
                for (unit, release) in &ready {
                    make_public(session, forge.as_ref(), &plan, unit, release)?;
                }
                for unit in plan.units() {
                    move_tags(session, forge.as_ref(), &plan, &unit)?;
                    announce(session, forge.as_ref(), &plan, &unit)?;
                }
                promoting::on_forge(forge.as_ref(), &session.git, &plan, &mut session.report)?;
                if plan.config.release.failure_issue && !plan.releases.is_empty() {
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
            if plan.releases.is_empty() {
                return Ok(());
            }
            session.hooks("released", &plan.config.hooks.released, &[])?;
            session.plugins(PluginStep::Finalise, |plan| Call::Finalise { plan }).map(|_| ())
        })
    }
}

/// The checksum of each file of a release except the signatures, in the form that `sha256sum --check` reads.
fn list(plan: &Plan, release: &Published) -> String {
    let listed: BTreeMap<&str, &str> = release
        .assets
        .iter()
        .map(|attached| &attached.asset)
        .filter(|asset| asset.name != CHECKSUMS && !asset.name.ends_with(".sha256") && !asset.name.ends_with(RECORD))
        .filter(|asset| plan.config.sign.signed(&asset.name).is_none())
        .map(|asset| (asset.name.as_str(), asset.sha256.as_str()))
        .collect();
    listed.iter().map(|(name, sha256)| format!("{sha256}  {name}\n")).collect()
}

/// What the draft's records say it must have, and which builds have no record although they need one.
fn recorded(forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>, release: &Published) -> Result<BTreeSet<String>> {
    let has = |name: &str| release.assets.iter().find(|attached| attached.complete && attached.asset.name == name);
    let mut jobs = Vec::new();
    for job in plan.jobs.iter().filter(|job| job.commit.is_none()) {
        let prepared = Prepared::new(plan, &job.build, &job.target)?;
        if let Some(record) = prepared.record().filter(|_| prepared.release.tag == unit.tag) {
            jobs.push((prepared, record));
        }
    }
    let mut wanted = BTreeSet::new();
    for (job, record) in &jobs {
        // Wheels go to an index, and a release has them only when the workflow uploads them. Then it has those of every target.
        let is_used = !matches!(job.build.kind, BuildKind::Maturin | BuildKind::Poetry)
            || jobs.iter().any(|(other, record)| other.name == job.name && has(record).is_some());
        if !is_used {
            continue;
        }
        match has(record) {
            Some(attached) => wanted.extend(with_signatures(plan, read_record(&forge.read(release, attached)?)?.files)),
            None => {
                wanted.insert(record.clone());
            }
        }
    }
    Ok(wanted)
}

/// Checks a drafted release's files and adds the rest. Returns the release as it is then, or `None` when a dry run finds none.
fn complete(
    session: &mut Session,
    forge: &dyn Forge,
    plan: &Plan,
    unit: &Unit<'_>,
    expected: Option<&BTreeSet<String>>,
) -> Result<Option<Published>> {
    let settings = &plan.config.release;
    let found = if session.report.dry_run { forge.find(unit.tag)? } else { forge.expect(unit.tag)? };
    let Some(release) = found else {
        ensure!(session.report.dry_run, "there is no release {}; `sendforth release` makes it", unit.tag);
        session.report.act(format!("make the release {} public", unit.tag), || Ok(()))?;
        return Ok(None);
    };
    let extra = filter::globs(settings.assets.iter().map(String::as_str))?;
    let files = if settings.assets.is_empty() { Vec::new() } else { walk::files(session.git.directory())? };
    for path in files.into_iter().filter(|path| extra.is_match(path)) {
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        attach(&mut session.report, forge, &release, &name, &session.git.directory().join(&path), true)?;
    }
    let release = if session.report.dry_run { release } else { forge.expect(unit.tag)?.context("the release is gone")? };
    let whole: BTreeSet<&str> =
        release.assets.iter().filter(|attached| attached.complete).map(|attached| attached.asset.name.as_str()).collect();
    let recorded = if release.draft { recorded(forge, plan, unit, &release)? } else { BTreeSet::new() };
    let missing: Vec<&str> =
        expected.into_iter().flatten().chain(&recorded).map(String::as_str).filter(|name| !whole.contains(name)).collect();
    ensure!(
        missing.is_empty() || session.report.dry_run,
        "the release {} lacks {}; upload them and run this again",
        unit.tag,
        missing.join(", ")
    );

    let list = list(plan, &release);
    if has_list(settings.checksums) && !list.is_empty() {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join(CHECKSUMS);
        std::fs::write(&file, list)?;
        attach(&mut session.report, forge, &release, CHECKSUMS, &file, false)?;
    }
    Ok(Some(release))
}

/// Makes a complete release public, without the records of its builds.
fn make_public(session: &mut Session, forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>, release: &Published) -> Result<()> {
    if release.draft {
        for record in release.assets.iter().filter(|attached| attached.asset.name.ends_with(RECORD)) {
            session.report.act(format!("take away {}", record.asset.name), || forge.detach(release, record))?;
        }
        let mut content = content(plan, unit, is_latest(&session.git, plan, unit)?)?;
        // A person may have edited the draft's notes, and those are the ones to publish.
        content.body.clone_from(&release.body);
        session.report.act(format!("make the release {} public", unit.tag), || forge.update(release, &content, false))?;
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
            git.tag(&tag, &target, &[], &author)?;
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
                session.report.act(format!("describe {} on the page of {tag}", unit.tag), || forge.update(&page, &content, false))?;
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
    let page = plan.links().map(|links| links.release(unit.tag)).unwrap_or_default();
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
