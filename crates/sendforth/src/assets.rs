//! The operations that attach files to a release and make it public.

use crate::digest;
use crate::forge::{Content, Forge, Published};
use crate::images;
use crate::operation::{Context, Effect, Operation};
use crate::promoting;
use crate::releasing::{StepInput, check_tagged, content, has_list, is_latest, moving_tags, page_tag};
use crate::scripting;
use crate::steps::{FAILURE_TITLE, Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
pub(crate) use sendforth_core::build::CHECKSUMS;
use sendforth_core::build::{Prepared, RECORD, Record};
use sendforth_core::config::{ArchiveFormat, BuildKind, MovingTag};
use sendforth_core::filter;
use sendforth_core::install::InstallScript;
use sendforth_core::plan::Plan;
use sendforth_core::plugin::{Call, PluginStep};
use sendforth_core::unit::Unit;
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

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

/// The files that the builds of each tag make, its install scripts, and their signatures, by tag.
pub(crate) fn expected(plan: &Plan) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for job in &plan.jobs {
        let prepared = Prepared::new(plan, &job.build, &job.target)?;
        names.entry(prepared.release.tag.clone()).or_default().extend(with_signatures(plan, prepared.assets()));
    }
    for script in InstallScript::all(plan)? {
        names.entry(script.tag.to_owned()).or_default().extend(with_signatures(plan, script.assets()));
    }
    Ok(names)
}

/// A file and the release that it belongs to.
pub(crate) struct Assigned {
    /// The tag of the release.
    pub tag: String,
    /// The file's name.
    pub name: String,
    /// Where it is.
    pub path: PathBuf,
    /// Whether another run would make it with other bytes.
    pub rebuilt: bool,
    /// The file that it is the signature of.
    pub signs: Option<String>,
}

impl Assigned {
    /// A file that sendforth made for the release of this tag.
    pub fn generated(tag: &str, path: PathBuf) -> Result<Self> {
        let name = path.file_name().and_then(|name| name.to_str()).context("a file has no usable name")?.to_owned();
        Ok(Self { tag: tag.to_owned(), name, path, rebuilt: true, signs: None })
    }

    /// Whether it only says what a build made.
    pub fn is_record(&self) -> bool {
        self.name.ends_with(RECORD)
    }
}

/// The files in `paths`, each with its release: the one whose build makes it, or else that of `tag`, or the only one.
pub(crate) fn assign(plan: &Plan, paths: &[PathBuf], tag: Option<&str>) -> Result<Vec<Assigned>> {
    let mut expected = expected(plan)?;
    let files = collect(paths)?;
    let mut records = BTreeMap::new();
    for (name, file) in files.iter().filter(|(name, _)| name.ends_with(RECORD)) {
        let record = read_record(&std::fs::read(file)?).with_context(|| format!("{} cannot be read", file.display()))?;
        records.insert(name.clone(), record.tag.clone());
        expected.entry(record.tag).or_default().extend(record.files);
    }
    let units: Vec<String> = plan.units().iter().map(|unit| unit.tag.to_owned()).collect();
    let made_for = |name: &str| expected.iter().find(|(_, names)| names.contains(name)).map(|(tag, _)| tag.clone());
    let mut assigned = Vec::new();
    for (name, path) in files {
        // Two signatures of one file differ, whoever made the file.
        let signs = plan.config.sign.signed(&name).map(str::to_owned);
        let by_name = match records.get(&name) {
            Some(tag) => Some(tag.clone()),
            None => made_for(&name).or_else(|| made_for(name.strip_suffix(".sha256").or(signs.as_deref())?)),
        };
        let rebuilt = by_name.is_some();
        let tag = match (by_name.or_else(|| tag.map(str::to_owned)), units.as_slice()) {
            (Some(tag), _) => tag,
            (None, [only]) => only.clone(),
            _ => bail!("no build of the plan makes `{name}`; say with `--tag` which release it belongs to: {}", units.join(", ")),
        };
        ensure!(units.contains(&tag), "`{tag}` is not a tag of this plan; those are {}", units.join(", "));
        assigned.push(Assigned { tag, name, path, rebuilt, signs });
    }
    Ok(assigned)
}

/// Makes the archive of a release's source in `directory`, when the configuration asks for one. `None` also in a dry run, which may come before there is a tag.
pub(crate) fn source_archive(session: &Session, unit: &Unit<'_>, directory: &Path) -> Result<Option<PathBuf>> {
    let Some(settings) = session.plan.config.release.source.as_ref().filter(|_| !session.report.dry_run) else { return Ok(None) };
    let (git, plan) = (&session.git, &session.plan);
    let version = unit.version.to_string();
    let name = settings.name.render(&[("name", unit.name), ("version", &version), ("tag", unit.tag)])?;
    let format = match settings.format {
        ArchiveFormat::TarGz => "tar.gz",
        ArchiveFormat::Zip => "zip",
        ArchiveFormat::None => bail!("`release.source.format` is `none`, and the source is many files; write `tar.gz` or `zip`"),
    };
    let commit = if plan.purpose == Purpose::Release {
        let reference = format!("refs/tags/{}", unit.tag);
        let commit = git.remote("origin", std::slice::from_ref(&reference))?.remove(&reference);
        commit.with_context(|| format!("the tag {} is not on the remote, so there is no source to pack", unit.tag))?
    } else {
        plan.head.clone()
    };
    if git.commit_of(&commit).is_none() {
        git.run(["fetch", "--quiet", "--no-tags", "origin", &commit], &[])?;
    }
    let path = directory.join(format!("{name}.{format}"));
    let archive = git.run(["archive", &format!("--format={format}"), &format!("--prefix={name}/"), &commit], &[])?;
    std::fs::write(&path, archive)?;
    Ok(Some(path))
}

/// The public nightly, when it is of this commit already.
fn in_place(plan: &Plan, unit: &Unit<'_>, forge: &dyn Forge) -> Result<Option<Published>> {
    if plan.purpose != Purpose::Nightly {
        return Ok(None);
    }
    Ok(forge.find(unit.tag)?.filter(|release| !release.draft && release.body.contains(&plan.head)))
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
            let plan = session.plan.clone();
            let scratch = tempfile::tempdir()?;
            let mut releases: BTreeMap<String, Option<Published>> = BTreeMap::new();
            let files = assign(&plan, &input.files, input.tag.as_deref())?;
            // The record of a build is only for `finalise`.
            let made = files.iter().filter(|file| !file.is_record());
            let paths = made.map(|file| Ok(std::path::absolute(&file.path)?.display().to_string())).collect::<Result<Vec<_>>>()?;
            for file in files {
                let release = match releases.get(&file.tag) {
                    Some(release) => release.clone(),
                    None => {
                        let unit = plan.units().into_iter().find(|unit| unit.tag == file.tag).context("the plan has no such release")?;
                        let page = page_tag(&plan, &unit);
                        let release = match in_place(&plan, &unit, forge.as_ref())? {
                            None if session.report.dry_run => forge.find(&page)?,
                            None => forge.expect(&page)?,
                            placed => placed,
                        };
                        releases.insert(file.tag.clone(), release.clone());
                        release
                    }
                };
                let is_record = file.is_record();
                let Assigned { tag, name, path: file, rebuilt, signs } = file;
                match release {
                    // Only a draft is checked against its records, and nobody else has a use for them.
                    Some(release) if is_record && !release.draft => {}
                    Some(release) => {
                        if let Some(of) = &signs
                            && let Some(note) = unfit(&release, &name, of, &file, rebuilt)?
                        {
                            session.report.notes.push(note);
                            continue;
                        }
                        // A draft takes the newest of a file that no build makes, and so its newest signature.
                        let rebuilt = rebuilt || (signs.is_some() && !release.draft);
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
            ensure!(plan.purpose != Purpose::Snapshot, "a snapshot is only built, and never released");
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
                if plan.purpose == Purpose::Nightly {
                    return Ok(());
                }
                for unit in plan.units() {
                    move_tags(session, forge.as_ref(), &plan, &unit)?;
                    announce(session, forge.as_ref(), &plan, &unit)?;
                    close_milestone(session, forge.as_ref(), &plan, &unit)?;
                }
                promoting::on_forge(forge.as_ref(), &session.git, &plan, &mut session.report)?;
                if plan.config.release.failure_issue && !plan.releases.is_empty() {
                    let text = format!("Released {}.", plan.units().iter().map(|unit| unit.tag).collect::<Vec<_>>().join(", "));
                    session
                        .report
                        .act("close the issue about a failing release, if one is open", || forge.resolve(FAILURE_TITLE, &text))?;
                }
            } else if plan.purpose == Purpose::Nightly {
                for unit in plan.units() {
                    move_nightly(session, &plan, &unit)?;
                }
                return Ok(());
            } else {
                // Before any tag moves and any hook says that the release is out.
                check_tagged(session, &plan)?;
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
    if in_place(plan, unit, forge)?.is_some() {
        session.report.already(format!("make the release {} public", unit.tag));
        return Ok(None);
    }
    let page = page_tag(plan, unit);
    let found = if session.report.dry_run { forge.find(&page)? } else { forge.expect(&page)? };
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
    let scratch = tempfile::tempdir()?;
    if let Some(path) = source_archive(session, unit, scratch.path())? {
        let archive = Assigned::generated(unit.tag, path)?;
        attach(&mut session.report, forge, &release, &archive.name, &archive.path, archive.rebuilt)?;
    }
    let release = if session.report.dry_run { release } else { forge.expect(&page)?.context("the release is gone")? };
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
    if release.draft {
        scripting::check(plan, &release, unit.tag)?;
    }

    let list = list(plan, &release);
    if has_list(settings.checksums) && !list.is_empty() {
        let file = scratch.path().join(CHECKSUMS);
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
        if plan.purpose == Purpose::Nightly {
            replace(session, forge, unit, plan)?;
        }
        session.report.act(format!("make the release {} public", unit.tag), || forge.update(release, &content, false))?;
    } else {
        session.report.already(format!("make the release {} public", unit.tag));
    }
    Ok(())
}

/// Removes the nightly before this one with its tag, which the forge then makes afresh for the new one. A forge has room for one release of a tag, so there is none for a moment.
fn replace(session: &mut Session, forge: &dyn Forge, unit: &Unit<'_>, plan: &Plan) -> Result<()> {
    if let Some(old) = forge.find(unit.tag)? {
        session.report.act(format!("remove the {} before this one, {}", unit.tag, old.title), || forge.remove(&old))?;
    }
    let git = session.git.clone();
    let reference = format!("refs/tags/{}", unit.tag);
    let left = git.remote("origin", std::slice::from_ref(&reference))?.remove(&reference);
    // A tag without a release, or one that the forge does not let this credential remove.
    if left.is_some_and(|left| left != plan.head) {
        let removal = format!(":{reference}");
        session.report.act(format!("remove the old tag {}", unit.tag), || git.run(["push", "--quiet", "origin", &removal], &[]))?;
    }
    Ok(())
}

/// Moves the tag of the nightly on a server that has no release pages.
fn move_nightly(session: &mut Session, plan: &Plan, unit: &Unit<'_>) -> Result<()> {
    let git = session.git.clone();
    let reference = format!("refs/tags/{}", unit.tag);
    let action = format!("move the tag {} to {}", unit.tag, plan.head);
    let current = git.remote("origin", std::slice::from_ref(&reference))?.remove(&reference).unwrap_or_default();
    if current == plan.head {
        session.report.already(action);
        return Ok(());
    }
    // The tag is one without a message, so what it leads to is what the lease compares.
    let lease = format!("--force-with-lease={reference}:{current}");
    session.report.act(action, || git.run(["push", "--quiet", &lease, "origin", &format!("{}:{reference}", plan.head)], &[]))?;
    Ok(())
}

/// Closes the milestone of a release.
fn close_milestone(session: &mut Session, forge: &dyn Forge, plan: &Plan, unit: &Unit<'_>) -> Result<()> {
    let Some(title) = &plan.config.release.milestone else { return Ok(()) };
    let version = unit.version.to_string();
    let title = title.render(&[("name", unit.name), ("version", &version), ("tag", unit.tag)])?;
    let action = format!("close the milestone {title}");
    match forge.milestone(&title)? {
        Some(milestone) if milestone.open => session.report.act(action, || forge.close(&milestone)).map(|_| ())?,
        Some(_) => session.report.already(action),
        None => session.report.notes.push(format!("there is no milestone {title} to close")),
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
