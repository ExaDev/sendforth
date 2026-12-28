//! The operation that writes Homebrew and Scoop files into the repositories that hold them.

use crate::forge::Forge;
use crate::git::{Author, Git};
use crate::operation::{Context, Effect, Operation};
use crate::releasing::{StepInput, is_newest};
use crate::steps::{Report, Session, StepOutcome};
use anyhow::{Context as _, Result, bail, ensure};
use sendforth_core::build::Prepared;
use sendforth_core::channel::Track;
use sendforth_core::plan::Plan;
use sendforth_core::tap::{self, Asset, File};
use std::collections::BTreeMap;

/// How often a push that lost a race is made again on the new tip.
const ATTEMPTS: u32 = 5;

/// The token for taps in other repositories, which a workflow's own token cannot write to.
const TOKEN: &str = "SENDFORTH_TAP_TOKEN";

/// Writes tap files.
#[derive(Debug)]
pub struct Tap;

impl Operation for Tap {
    const NAME: &'static str = "tap";
    const ABOUT: &'static str = "Write the Homebrew and Scoop files of the public releases, and push them";
    const EFFECT: Effect = Effect::Remote;
    type Input = StepInput;
    type Output = Report;

    fn run(input: StepInput, context: &Context) -> Result<Report> {
        Session::open(context, input.plan(), Self::NAME)?.guard(write)
    }
}

/// Whether a tap lacks a file of these public releases, or has an older one.
pub(crate) fn is_behind(git: &Git, plan: &Plan) -> Result<bool> {
    let mut session = Session::rehearsal(git.clone(), plan.clone());
    write(&mut session)?;
    Ok(session.report.steps.iter().any(|step| step.outcome == StepOutcome::Planned))
}

/// Writes the files of every tap, for what the plan releases and for what a merge has brought to its branch.
fn write(session: &mut Session) -> Result<()> {
    write_files(session)?;
    let brought = session.plan.brought();
    let own = std::mem::replace(&mut session.plan, brought);
    let result = write_files(session);
    session.plan = own;
    result
}

fn write_files(session: &mut Session) -> Result<()> {
    let plan = session.plan.clone();
    let taps = &plan.config.taps;
    if plan.releases.is_empty() || plan.proposed || (taps.formula.is_empty() && taps.cask.is_empty() && taps.scoop.is_empty()) {
        return Ok(());
    }
    let forge = session.forge()?;
    let assets = assets(forge.as_ref(), &plan, session.report.dry_run)?;
    let mut repositories: BTreeMap<Option<String>, Vec<File>> = BTreeMap::new();
    for file in tap::files(&plan, &|tag| assets.get(tag).cloned().unwrap_or_default())? {
        let unit = plan.units().into_iter().find(|unit| unit.releases.iter().any(|release| release.package.id == file.package));
        let unit = unit.with_context(|| format!("{} installs a package that does not release", file.path))?;
        let package = unit.releases.first().map(|release| &release.package).context("a release has no package")?;
        if !plan.track.as_ref().is_none_or(Track::is_default) {
            session.report.already(format!("leave {} at the newest release for everyone", file.path));
        } else if !unit.version.pre.is_empty() {
            session.report.already(format!("leave {} at the newest release that is not a prerelease", file.path));
        } else if !is_newest(&session.git, &plan, package, unit.version)? {
            session.report.already(format!("write {}, which has a newer release than {}", file.path, unit.tag));
        } else {
            repositories.entry(file.repository.clone()).or_default().push(file);
        }
    }
    for (repository, files) in repositories {
        push(session, repository.as_deref(), &files)?;
    }
    Ok(())
}

/// The files of each release, by tag. A dry run before the release makes up the digests, so that everything else about the files is still checked.
fn assets(forge: &dyn Forge, plan: &Plan, dry_run: bool) -> Result<BTreeMap<String, Vec<Asset>>> {
    let mut assets = BTreeMap::new();
    for unit in plan.units() {
        let found = forge.find(unit.tag)?.filter(|release| !release.draft);
        let files = match found {
            Some(release) => release.assets.into_iter().map(|attached| attached.asset).collect(),
            None if dry_run => {
                let mut made = Vec::new();
                for job in &plan.jobs {
                    let job = Prepared::new(plan, &job.build, &job.target)?;
                    if job.release.tag == unit.tag {
                        made.extend(job.assets().into_iter().map(|name| Asset {
                            url: format!("https://example.com/{name}"),
                            sha256: "0".repeat(64),
                            name,
                        }));
                    }
                }
                made
            }
            None => bail!("the release {} is not public; run `sendforth finalise` first, or its users would download nothing", unit.tag),
        };
        assets.insert(unit.tag.to_owned(), files);
    }
    Ok(assets)
}

/// Commits the files on the newest commit of a repository's default branch, or of this repository's release branch.
fn push(session: &mut Session, repository: Option<&str>, files: &[File]) -> Result<()> {
    let plan = session.plan.clone();
    let author = session.author();
    let scratch = tempfile::tempdir()?;
    let (git, remote, branch) = match repository {
        None => (session.git.clone(), "origin".to_owned(), session.branch()?.to_owned()),
        Some(repository) => {
            ensure!(repository.split('/').count() == 2, "`{repository}` is not a repository; write it as `owner/name`");
            let url = plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
            let host = url.split('/').take(3).collect::<Vec<_>>().join("/");
            let git = Git::bare(scratch.path());
            git.run(["init", "--quiet", "--bare"], &[])?;
            let git = match std::env::var(TOKEN) {
                Ok(token) if !token.is_empty() => git.with_token(&host, &token),
                _ => git,
            };
            let url = format!("{host}/{repository}.git");
            let head = git.text(["ls-remote", "--symref", &url, "HEAD"])?;
            let branch = head.lines().find_map(|line| line.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"));
            let branch = branch.with_context(|| format!("{repository} has no commit yet; give it one first"))?.to_owned();
            (git, url, branch)
        }
    };
    let place = repository.map_or_else(|| "this repository".to_owned(), str::to_owned);
    let mut releases: Vec<String> = Vec::new();
    for unit in plan.units() {
        if files.iter().any(|file| unit.releases.iter().any(|release| release.package.id == file.package)) {
            releases.push(format!("{} {}", unit.name, unit.version));
        }
    }
    let message = format!("chore(tap): {} [skip ci]", releases.join(", "));
    let wanted: BTreeMap<String, Option<Vec<u8>>> =
        files.iter().map(|file| (file.path.clone(), Some(file.text.clone().into_bytes()))).collect();
    let paths = files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>().join(", ");
    let stale = |tip: &str| wanted.iter().any(|(path, text)| git.run(["cat-file", "blob", &format!("{tip}:{path}")], &[]).ok() != *text);
    let tip = tip(&git, &remote, &branch)?;
    if !stale(&tip) {
        session.report.already(format!("write {paths} in {place}"));
        return Ok(());
    }
    session.report.act(format!("write {paths} in {place}"), || commit(&git, &remote, &branch, tip, &wanted, &stale, &message, &author))?;
    Ok(())
}

/// The newest commit of a remote's branch, fetched.
fn tip(git: &Git, remote: &str, branch: &str) -> Result<String> {
    let reference = format!("refs/heads/{branch}");
    git.run(["fetch", "--quiet", "--no-tags", remote, &reference], &[])?;
    git.commit_of("FETCH_HEAD").with_context(|| format!("{remote} has no branch `{branch}`"))
}

#[allow(clippy::too_many_arguments, reason = "each is one thing about the push, and only one caller passes them")]
fn commit(
    git: &Git,
    remote: &str,
    branch: &str,
    mut tip: String,
    files: &BTreeMap<String, Option<Vec<u8>>>,
    stale: &dyn Fn(&str) -> bool,
    message: &str,
    author: &Author,
) -> Result<()> {
    let mut attempt = 1;
    while stale(&tip) {
        let made = git.commit_contents(&tip, files, message, author)?;
        match git.push(remote, &[format!("{made}:refs/heads/{branch}")]) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let newer = self::tip(git, remote, branch)?;
                // Only a branch that moved is worth another try. Anything else is refused the same way again.
                if newer == tip || attempt == ATTEMPTS {
                    return Err(error);
                }
                tip = newer;
            }
        }
        attempt += 1;
    }
    Ok(())
}
