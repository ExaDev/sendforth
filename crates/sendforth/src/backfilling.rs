//! The operation that writes the notes and the changelog of versions that were released before.

use crate::forge::{self, Content, Forge, Page};
use crate::git::{Git, Surroundings};
use crate::operation::{Context, Effect, Operation};
use crate::planning::templates;
use crate::releasing::{changelog_path, content, existing, write};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use schemars::JsonSchema;
use sendforth_core::changelog::{holds, insert, section};
use sendforth_core::config::{Changelog, Config};
use sendforth_core::downloads::apart;
use sendforth_core::history::{Commits, Tag};
use sendforth_core::notes::is_bare;
use sendforth_core::packages::Packages;
use sendforth_core::plan::past::{Archive, Past, Since};
use sendforth_core::plan::{Plan, Repository};
use sendforth_core::template;
use sendforth_core::unit::Unit;
use serde::{Deserialize, Serialize};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

/// Describes earlier releases.
#[derive(Debug)]
pub struct Backfill;

/// What `backfill` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BackfillInput {
    /// Only these packages. Every package when left out.
    packages: Vec<String>,
    /// Only releases after this tag, or from this day on, such as `2026-01-31`. Every release when left out.
    #[arg(long, value_name = "TAG|DATE")]
    since: Option<String>,
    /// Only the notes on the forge. These and the changelog when left out.
    #[arg(long)]
    notes: bool,
    /// Only the changelog in the working tree, which is not committed.
    #[arg(long)]
    changelog: bool,
    /// Also replace notes that say something. Without it only those are written that are empty or hold just a link that compares two versions.
    #[arg(long)]
    replace: bool,
    /// Also make a public page for a tag that has none.
    #[arg(long)]
    create: bool,
}

/// A release that was made before, and the plan that describes it.
struct Release<'a> {
    past: Past<'a>,
    plan: Plan,
}

impl Release<'_> {
    fn unit(&self) -> Result<Unit<'_>> {
        self.plan.units().into_iter().next().with_context(|| format!("the tag {} releases nothing", self.past.tag.name))
    }
}

/// What to do on the forge.
enum Change<'a> {
    Rewrite(&'a Page, String),
    Create(Content),
}

/// The start that `--since` means.
fn start(text: &str, repository: &Repository) -> Result<Since> {
    if repository.tags.iter().any(|tag| tag.name == text) {
        return Ok(Since::Tag(text.to_owned()));
    }
    let day = text.parse::<Date>().and_then(|day| TimeZone::UTC.to_timestamp(day.at(0, 0, 0, 0)));
    let time = text.parse::<Timestamp>().or(day);
    let time = time.ok().with_context(|| format!("`{text}` is neither a tag of this clone nor a day such as `2026-01-31`"))?;
    Ok(Since::Time(time.as_second()))
}

/// Whether two texts are the same to a reader. A forge may change how lines end.
fn is_same(one: &str, other: &str) -> bool {
    one.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim()
        == other.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim()
}

/// `action`, and in a dry run also the texts that it is about, because nothing else shows them before they are there.
fn shown(report: &Report, action: String, texts: &[(&str, &str)]) -> String {
    if !report.dry_run {
        return action;
    }
    texts.iter().fold(action, |shown, (what, text)| {
        let text: String =
            text.trim().lines().map(|line| if line.is_empty() { "\n".to_owned() } else { format!("    {line}\n") }).collect();
        format!("{shown}\n  {what}:\n\n{text}")
    })
}

fn listed<'a>(tags: impl IntoIterator<Item = &'a str>) -> String {
    tags.into_iter().collect::<Vec<_>>().join(", ")
}

/// Whether a tag ends in a version, although no package has tags like it.
fn ends_in_version(tag: &str) -> bool {
    tag.char_indices().any(|(at, _)| tag.get(at..).is_some_and(|rest| semver::Version::parse(rest).is_ok()))
}

/// The releases that `input` asks for, oldest first.
fn find<'a>(git: &Git, archive: &Archive<'a>, tags: &[&'a Tag], input: &BackfillInput, report: &mut Report) -> Result<Vec<Past<'a>>> {
    let mut found = Vec::new();
    let (mut strange, mut misfits): (Vec<&str>, Vec<(&str, String)>) = (Vec::new(), Vec::new());
    let mut files = (String::new(), BTreeMap::new());
    for tag in tags {
        let from = archive.start(tag);
        // The tags of one release lead to the same commit.
        if files.0 != from {
            files = (from.to_owned(), git.files(from)?);
        }
        match archive.look(tag, &files.1) {
            Ok(Some(past)) => {
                if input.packages.is_empty() || input.packages.iter().any(|name| past.is_of(name)) {
                    misfits.extend(past.misfit.as_ref().map(|reason| (tag.name.as_str(), reason.to_string())));
                    found.push(past);
                }
            }
            Ok(None) => strange.extend(Some(tag.name.as_str()).filter(|name| ends_in_version(name))),
            Err(error) => report.notes.push(format!("{} is left out: {error}", tag.name)),
        }
    }
    if let Some((_, reason)) = misfits.first() {
        let tags = listed(misfits.iter().map(|(tag, _)| *tag));
        report
            .notes
            .push(format!("the configuration does not fit the files of {tags} ({reason}), so the packages of `HEAD` are used for them"));
    }
    if !strange.is_empty() && input.packages.is_empty() {
        report.notes.push(format!("left out, because no package has tags like this in the configuration: {}", listed(strange)));
    }
    Ok(found)
}

/// Fails unless every name is one of a package or group, now or in one of the releases.
fn check_names(input: &BackfillInput, now: &Packages, found: &[Past<'_>]) -> Result<()> {
    for name in &input.packages {
        let is_now = now.groups.contains_key(name) || now.ordered.iter().any(|package| package.id == *name || package.name == *name);
        if !is_now && !found.iter().any(|past| past.is_of(name)) {
            bail!(
                "`{name}` is not a package of this repository; the packages are {}",
                listed(now.ordered.iter().map(|package| package.id.as_str()))
            );
        }
    }
    Ok(())
}

/// Writes the notes of `releases` on their pages.
fn describe(
    git: &Git,
    forge: &dyn Forge,
    pages: &[Page],
    releases: &[Release<'_>],
    input: &BackfillInput,
    report: &mut Report,
) -> Result<()> {
    let pushed = if input.create { git.remote_tags("origin")? } else { BTreeSet::new() };
    let mut changes = Vec::new();
    let (mut others, mut missing, mut local): (Vec<&str>, Vec<&str>, Vec<&str>) = Default::default();
    for release in releases {
        let (tag, unit) = (release.past.tag.name.as_str(), release.unit()?);
        let body = template::notes(&release.plan, &unit)?;
        let page = pages.iter().find(|page| page.tag == tag);
        // A list of the files says nothing of what changed, and nothing but the release itself knows what is in it.
        let (there, downloads) = page.map(|page| apart(&page.body)).unwrap_or_default();
        match page {
            Some(_) if is_same(&there, &body) => {}
            // Nothing is known of what changed, so a link that is there says as much.
            Some(_) if is_bare(&body) && (body.trim().is_empty() || !there.trim().is_empty()) => {}
            Some(page) if input.replace || is_bare(&there) => {
                let kept = downloads.filter(|_| apart(&body).1.is_none());
                let body = kept.map_or_else(|| body.clone(), |list| format!("{}\n\n{}\n", body.trim_end(), list.trim_end()));
                changes.push(Change::Rewrite(page, body));
            }
            Some(_) => others.push(tag),
            None if !input.create => missing.push(tag),
            // The forge would make the tag.
            None if !pushed.contains(tag) => local.push(tag),
            None if forge.hides_draft(tag)? => report.notes.push(format!("{tag} has a draft, which `finalise` makes public")),
            None => changes.push(Change::Create(Content {
                prerelease: !unit.version.pre.is_empty(),
                released: Some(release.plan.time),
                ..content(&release.plan, &unit, false)?
            })),
        }
    }
    if !report.dry_run && !changes.is_empty() {
        forge.check_access()?;
    }
    for change in changes {
        match change {
            Change::Rewrite(page, body) => {
                let action = format!("write the notes of {} ({})", page.tag, page.url);
                let old = Some(("in place of", page.body.as_str())).filter(|(_, old)| !old.trim().is_empty());
                let texts: Vec<(&str, &str)> = old.into_iter().chain([("the new notes", body.as_str())]).collect();
                report.act(shown(report, action, &texts), || forge.rewrite(page, &body))?;
            }
            Change::Create(content) => {
                let action = format!("make the page of {}", content.tag);
                report.act(shown(report, action, &[("its notes", &content.body)]), || forge.create(&content, false))?;
            }
        }
    }
    if !others.is_empty() {
        report.notes.push(format!("left alone, because the notes say something else, which `--replace` writes over: {}", listed(others)));
    }
    if !missing.is_empty() {
        report.notes.push(format!("without a page, which `--create` makes: {}", listed(missing)));
    }
    if !local.is_empty() {
        report.notes.push(format!("left without a page, because the remote has no such tag: {}", listed(local)));
    }
    Ok(())
}

/// Adds the sections that the changelogs lack.
fn record(
    git: &Git,
    settings: &Changelog,
    archive: &Archive<'_>,
    now: &Packages,
    releases: &[Release<'_>],
    report: &mut Report,
) -> Result<()> {
    let mut files: BTreeMap<String, (String, Vec<&str>, Vec<String>)> = BTreeMap::new();
    let mut gone = Vec::new();
    for release in releases.iter().filter(|release| archive.is_on_branch(release.past.tag)) {
        let Some(directory) = release.past.directory(now) else {
            gone.push(release.past.tag.name.as_str());
            continue;
        };
        let path = changelog_path(settings, directory)?;
        let (text, tags, sections) = match files.entry(path) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let text = existing(git, entry.key())?.unwrap_or_default();
                entry.insert((text, Vec::new(), Vec::new()))
            }
        };
        let unit = release.unit()?;
        if holds(text, unit.version) {
            continue;
        }
        let section = section(settings, &release.plan, &unit)?;
        *text = insert(settings, text, &section, unit.version);
        tags.push(&release.past.tag.name);
        sections.push(section);
    }
    for (path, (text, tags, sections)) in files.iter().filter(|(_, (_, tags, _))| !tags.is_empty()) {
        let action = format!("add {} to {path}", listed(tags.iter().copied()));
        report.act(shown(report, action, &[("the new sections", &sections.join("\n"))]), || write(git, path, text))?;
    }
    if !gone.is_empty() {
        report.notes.push(format!("left out of any changelog, because the package is gone: {}", listed(gone)));
    }
    Ok(())
}

/// Which of the two parts to do. One that the repository does not have is left out with a note, unless it was asked for by name.
fn parts(input: &BackfillInput, config: &Config, has_pages: bool, report: &mut Report) -> Result<(bool, bool)> {
    ensure!(has_pages || !input.notes, "this repository has no release pages, so there are no notes to write");
    ensure!(
        config.changelog.is_some() || !input.changelog,
        "the configuration has no `changelog`, so there is no file to write; add `[changelog]`"
    );
    let both = input.notes == input.changelog;
    if both && !has_pages {
        report.notes.push("this repository has no release pages, so only the changelog is looked at".to_owned());
    }
    if both && config.changelog.is_none() {
        report.notes.push("the configuration has no `changelog`, so only the notes are looked at".to_owned());
    }
    Ok((has_pages && (both || input.notes), config.changelog.is_some() && (both || input.changelog)))
}

impl Operation for Backfill {
    const NAME: &'static str = "backfill";
    const ABOUT: &'static str = "Write the notes and changelog of versions that were released before";
    const EFFECT: Effect = Effect::Remote;
    type Input = BackfillInput;
    type Output = Report;

    fn run(input: BackfillInput, context: &Context) -> Result<Report> {
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        let (git, loaded) = context.open()?;
        let config = &loaded.config;
        let (repository, times) = git.archive(config, &Surroundings::read()?)?;
        let has_pages = Plan::empty(&repository, config).has_release_pages();
        let (with_notes, with_changelog) = parts(&input, config, has_pages, &mut report)?;
        let since = input.since.as_deref().map(|text| start(text, &repository)).transpose()?;

        let archive = Archive::new(&repository, config, &times)?;
        let found = find(&git, &archive, &archive.tags(since.as_ref()), &input, &mut report)?;
        let now = Packages::find(config, &repository.name, &repository.files)?;
        check_names(&input, &now, &found)?;

        let forge = if has_pages {
            let url = repository.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
            Some(forge::open(repository.forge, url, &config.forge)?)
        } else {
            None
        };
        let pages = forge.as_ref().map(|forge| forge.pages()).transpose()?.unwrap_or_default();
        let mut public: BTreeSet<&str> = pages.iter().filter(|page| !page.draft).map(|page| page.tag.as_str()).collect();
        if input.create && with_notes {
            public.extend(found.iter().map(|past| past.tag.name.as_str()));
        }

        let needed: BTreeSet<&str> = found.iter().flat_map(Past::commits).collect();
        let details = git.commits(&needed.into_iter().map(str::to_owned).collect::<Vec<_>>())?;
        let commits = Commits::new(&details);
        let templates = templates(git.directory(), config)?;
        let mut releases = Vec::new();
        for past in found {
            let mut plan = archive.plan(&past, &commits)?;
            plan.templates = templates.clone();
            plan.without_page =
                plan.releases.iter().map(|release| release.tag.clone()).filter(|tag| !public.contains(tag.as_str())).collect();
            releases.push(Release { past, plan });
        }

        if let Some(forge) = forge.as_ref().filter(|_| with_notes) {
            describe(&git, forge.as_ref(), &pages, &releases, &input, &mut report)?;
        }
        if let Some(settings) = config.changelog.as_ref().filter(|_| with_changelog) {
            record(&git, settings, &archive, &now, &releases, &mut report)?;
        }
        report.notes.push(format!("looked at {} {}", releases.len(), if releases.len() == 1 { "release" } else { "releases" }));
        Ok(report)
    }
}
