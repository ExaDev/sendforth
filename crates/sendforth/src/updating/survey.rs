//! Finds what a repository depends on and which newer versions it may take.

use super::sources::{Offer, RegistryAuth, Sources, registry_auth};
use anyhow::{Context as _, Result};
use regex::Regex;
use semver::Version;
use sendforth_core::config::{Config, Ecosystem, Pin, RangePolicy};
use sendforth_core::manifest::{NOT_PACKAGES, parse};
use sendforth_core::update::locks::{Locked, locked};
use sendforth_core::update::manifests::{Project, Requirement, projects, requirements};
use sendforth_core::update::plugins::{self, Origin};
use sendforth_core::update::uses::{self, is_commit, standing, tag_for, tagged};
use sendforth_core::update::{Rules, Update};
use sendforth_core::{filter, version};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

/// Where a version stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Project(Project),
    Action,
    Plugin,
    Pin(Pin),
}

/// A version that can change, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub update: Update,
    pub place: Place,
}

/// What was found.
#[derive(Default)]
pub(super) struct Found {
    pub changes: Vec<Change>,
    /// The projects whose lockfile is renewed.
    pub refreshes: Vec<Project>,
    /// What a person should know.
    pub notes: BTreeSet<String>,
    /// What could not be looked up. The rest is updated all the same.
    pub problems: Vec<String>,
}

/// The versions that a lockfile holds of each package.
pub(super) fn versions(locked: &Locked) -> BTreeMap<&str, Vec<Version>> {
    let mut versions: BTreeMap<&str, Vec<Version>> = BTreeMap::new();
    for (name, written) in locked {
        versions.entry(name).or_default().extend(version::from_python(written));
    }
    versions
}

/// The version that a requirement leads to: the newest in the lockfile that it allows, or else the oldest that it names.
pub(super) fn current(requirement: &Requirement, versions: &BTreeMap<&str, Vec<Version>>) -> Option<Version> {
    let locked = versions.get(requirement.name.as_str()).into_iter().flatten();
    locked.filter(|version| requirement.allows(version) != Some(false)).max().cloned().or_else(|| requirement.floor())
}

/// The names that the repository's own manifests of a project have.
fn own_names(root: &Path, project: &Project) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for path in project.manifests.iter().filter(|path| path.ends_with(".json") || path.ends_with("pyproject.toml")) {
        let manifest = parse(path, &std::fs::read_to_string(root.join(path))?)?;
        let name = ["/name", "/project/name", "/tool/poetry/name"].iter().find_map(|at| manifest.pointer(at).and_then(Value::as_str));
        names.extend(name.map(|name| {
            if project.ecosystem == Ecosystem::Python { sendforth_core::manifest::normalise_python(name) } else { name.to_owned() }
        }));
    }
    Ok(names)
}

/// Looks at everything that the configuration names.
pub(super) fn survey(
    root: &Path,
    paths: &BTreeSet<String>,
    config: &Config,
    repository: Option<&str>,
    sources: &mut Sources,
    now: i64,
) -> Result<Found> {
    let mut found = Found::default();
    let settings = &config.update;
    for project in projects(paths, &config.ignore)? {
        let Some(rules) = Rules::new(settings, project.ecosystem) else { continue };
        if rules.settings.refresh_lockfile && project.lockfile.is_some() && project.ecosystem != Ecosystem::Go {
            found.refreshes.push(project.clone());
        }
        in_project(root, &project, rules, sources, now, &mut found)?;
    }
    let ignored = filter::globs(
        NOT_PACKAGES.iter().copied().filter(|glob| !glob.starts_with(".github")).chain(config.ignore.iter().map(String::as_str)),
    )?;
    if let Some(rules) = Rules::new(settings, Ecosystem::Action) {
        for path in paths.iter().filter(|path| uses::is_read(path) && !ignored.is_match(path)) {
            let text = std::fs::read_to_string(root.join(path))?;
            for used in uses::uses(path, &text)? {
                if repository == Some(&used.repository) || !rules.includes(&used.repository)? {
                    continue;
                }
                let url = sources.github(&used.repository);
                let reference =
                    Reference { url: &url, name: &used.repository, reference: &used.reference, comment: used.comment.as_deref() };
                let update = in_repository(&reference, rules, sources, now, &mut found.notes);
                match update.with_context(|| format!("could not look at {}", used.repository)) {
                    Ok(update) => found.changes.extend(update.map(|update| Change { update, place: Place::Action })),
                    Err(error) => found.problems.push(format!("{error:#}")),
                }
            }
        }
    }
    if let Some(rules) = Rules::new(settings, Ecosystem::ClaudePlugin).filter(|_| paths.contains(plugins::FILE)) {
        for plugin in plugins::plugins(&std::fs::read_to_string(root.join(plugins::FILE))?)? {
            if !rules.includes(&plugin.name)? {
                continue;
            }
            let update = match &plugin.origin {
                Origin::Git { url, reference, commit } => {
                    let at = commit.as_ref().or(reference.as_ref()).context("a plugin has no version")?;
                    let reference = Reference { url, name: &plugin.name, reference: at, comment: reference.as_deref() };
                    in_repository(&reference, rules, sources, now, &mut found.notes)
                }
                Origin::Npm { package, version } => of_package(package, version, &plugin.name, rules, sources, now),
            };
            match update.with_context(|| format!("could not look at the plugin {}", plugin.name)) {
                Ok(update) => found.changes.extend(update.map(|update| Change { update, place: Place::Plugin })),
                Err(error) => found.problems.push(format!("{error:#}")),
            }
        }
    }
    for pin in &settings.pins {
        match of_pin(root, pin, Rules::new(settings, pin.ecosystem), sources, now)
            .with_context(|| format!("update.pins: {} in {}", pin.name, pin.file))
        {
            Ok(update) => found.changes.extend(update.map(|update| Change { update, place: Place::Pin(pin.clone()) })),
            Err(error) => found.problems.push(format!("{error:#}")),
        }
    }
    Ok(found)
}

/// Rules and optional credential used when querying one registry.
struct Lookup<'a> {
    rules: Rules<'a>,
    auth: Option<&'a RegistryAuth>,
}

/// The newest offer that the rules take.
fn choose(
    lookup: &Lookup<'_>,
    name: &str,
    from: &Version,
    offers: &[Offer],
    usable: &dyn Fn(&Offer) -> bool,
    sources: &mut Sources,
    now: i64,
) -> Result<Option<Version>> {
    let registry = lookup.rules.settings.registry.as_deref();
    let written = |version: &Version| offers.iter().find(|offer| offer.version == *version).map(|offer| offer.written.clone());
    let available = offers.iter().filter(|offer| usable(offer)).map(|offer| offer.version.clone()).collect();
    lookup.rules.choose(name, from, available, now, |version| match written(version) {
        Some(written) => sources.published(lookup.rules.ecosystem, registry, lookup.auth, name, &written),
        None => Ok(None),
    })
}

fn in_project(root: &Path, project: &Project, rules: Rules<'_>, sources: &mut Sources, now: i64, found: &mut Found) -> Result<()> {
    let auth = match registry_auth(project.ecosystem, rules.settings) {
        Ok(auth) => auth,
        Err(error) => {
            found.problems.push(format!("{error:#}"));
            return Ok(());
        }
    };
    let locked = match &project.lockfile {
        Some(lockfile) => locked(lockfile, &std::fs::read_to_string(root.join(lockfile))?)?,
        None => Locked::new(),
    };
    let versions = versions(&locked);
    let own = own_names(root, project)?;
    let policy = rules.settings.ranges;
    for manifest in &project.manifests {
        for requirement in requirements(manifest, &std::fs::read_to_string(root.join(manifest))?)? {
            let name = requirement.name.as_str();
            if own.contains(name) || !rules.includes(name)? {
                continue;
            }
            let Some(from) = current(&requirement, &versions) else {
                found.notes.insert(format!("{manifest} asks for {name} as `{}`, which names no version", requirement.text));
                continue;
            };
            let offers = match sources.offers(project.ecosystem, rules.settings.registry.as_deref(), auth.as_ref(), name) {
                Ok(Some(offers)) => offers,
                Ok(None) => {
                    found.notes.insert(format!("{name}, which {manifest} asks for, is not on the registry"));
                    continue;
                }
                Err(error) => {
                    found.problems.push(format!("{error:#}"));
                    continue;
                }
            };
            let is_locked = project.lockfile.is_some();
            let usable = |offer: &Offer| {
                let allowed = requirement.allows(&offer.version) == Some(true);
                // Without a wheel, reading what a version needs means running its code.
                (!is_locked || offer.built) && (allowed || (policy != RangePolicy::Never && requirement.moved(&offer.version).is_some()))
            };
            let chosen = choose(&Lookup { rules, auth: auth.as_ref() }, name, &from, &offers, &usable, sources, now);
            match chosen {
                // A range that allows the version already, with no lockfile that holds another one, leaves nothing to change.
                Ok(Some(to)) if is_locked || policy == RangePolicy::Always || requirement.allows(&to) != Some(true) => {
                    let update = Update { ecosystem: project.ecosystem, name: name.to_owned(), from, to };
                    let change = Change { update, place: Place::Project(project.clone()) };
                    if !found.changes.contains(&change) {
                        found.changes.push(change);
                    }
                }
                Ok(_) => {}
                Err(error) => found.problems.push(format!("{error:#}")),
            }
        }
    }
    Ok(())
}

/// A reference to a repository whose tags are its versions.
pub(super) struct Reference<'a> {
    /// The repository's address.
    pub url: &'a str,
    /// What the configuration knows it by.
    pub name: &'a str,
    /// The tag, branch or commit.
    pub reference: &'a str,
    /// The version that stands beside a commit.
    pub comment: Option<&'a str>,
}

/// The update of a reference.
fn in_repository(
    used: &Reference<'_>,
    rules: Rules<'_>,
    sources: &mut Sources,
    now: i64,
    notes: &mut BTreeSet<String>,
) -> Result<Option<Update>> {
    let Reference { url, name, reference, comment } = *used;
    let tags = sources.tags(url)?;
    let Some(now_at) = standing(&tags, reference, comment) else {
        notes.insert(format!("{name}@{reference} names no version, so it is not updated"));
        return Ok(None);
    };
    if now_at.mismatched {
        notes.insert(format!("{name} is pinned to {reference}, which is not the commit of {}, the version beside it", now_at.tag));
    }
    let available = uses::offered(&tags, &now_at.tag);
    let to = rules.choose(name, &now_at.version, available, now, |version| match tag_for(&tags, &now_at.tag, version, true) {
        Some((tag, _)) => sources.tagged_at(url, &tag),
        None => Ok(None),
    })?;
    let mut to = to;
    if to.is_none()
        && rules.settings.pin
        && !is_commit(reference)
        && let Some((tag, _)) = tag_for(&tags, &now_at.tag, &now_at.version, true)
    {
        // A tag that has just moved is not one to hold on to.
        to = rules.is_old_enough(name, sources.tagged_at(url, &tag)?, now)?.then(|| now_at.version.clone());
    }
    Ok(to.map(|to| Update { ecosystem: rules.ecosystem, name: name.to_owned(), from: now_at.version, to }))
}

/// The update of a plugin that is an npm package.
fn of_package(package: &str, written: &str, plugin: &str, rules: Rules<'_>, sources: &mut Sources, now: i64) -> Result<Option<Update>> {
    let Ok(from) = Version::parse(written) else { return Ok(None) };
    let offers = sources.offers(Ecosystem::Npm, None, None, package)?.unwrap_or_else(|| Rc::new(Vec::new()));
    let available = offers.iter().map(|offer| offer.version.clone()).collect();
    let to = rules
        .choose(plugin, &from, available, now, |version| sources.published(Ecosystem::Npm, None, None, package, &version.to_string()))?;
    Ok(to.map(|to| Update { ecosystem: Ecosystem::ClaudePlugin, name: plugin.to_owned(), from, to }))
}

/// The places of the version in a pin's file.
pub(super) fn pinned(pin: &Pin, text: &str) -> Result<Vec<std::ops::Range<usize>>> {
    let pattern = Regex::new(&pin.pattern).with_context(|| format!("`{}` is not a regular expression", pin.pattern))?;
    let places: Vec<_> = pattern.captures_iter(text).filter_map(|found| Some(found.name("version")?.range())).collect();
    anyhow::ensure!(!places.is_empty(), "nothing in the file matches `{}` with a group named `version`", pin.pattern);
    Ok(places)
}

/// The places of the SHA-256 digest in a pin's file, when the pin downloads from a URL.
pub(super) fn pinned_digests(pin: &Pin, text: &str) -> Result<Vec<std::ops::Range<usize>>> {
    if pin.url.is_none() {
        anyhow::ensure!(pin.digest_pattern.is_none(), "`digest_pattern` needs `url`, which says what to download and hash");
        return Ok(Vec::new());
    }
    let raw = pin.digest_pattern.as_deref().unwrap_or(&pin.pattern);
    let pattern = Regex::new(raw).with_context(|| format!("`{raw}` is not a regular expression"))?;
    let places: Vec<_> = pattern.captures_iter(text).filter_map(|found| Some(found.name("digest")?.range())).collect();
    anyhow::ensure!(!places.is_empty(), "nothing in the file matches `{raw}` with a group named `digest`");
    Ok(places)
}

/// The version of `pin` as its kind writes it.
pub(super) fn written(pin: &Pin, version: &Version) -> String {
    if pin.ecosystem == Ecosystem::Python { version::python(version) } else { version.to_string() }
}

fn of_pin(root: &Path, pin: &Pin, rules: Option<Rules<'_>>, sources: &mut Sources, now: i64) -> Result<Option<Update>> {
    let kind = pin.ecosystem.as_str();
    let rules = rules.with_context(|| format!("set `update.{}`, which says how to update this kind", kind.replace('-', "_")))?;
    let text = std::fs::read_to_string(root.join(&pin.file)).context("the file cannot be read")?;
    let versions = pinned(pin, &text)?.into_iter().filter_map(|at| version::from_python(text.get(at)?));
    pinned_digests(pin, &text)?;
    if let Some(url) = &pin.url {
        url.render(&[("version", "0.0.0"), ("name", pin.name.as_str())])?;
    }
    let from = versions.min().context("what the pattern finds is not a version")?;
    let to = if pin.ecosystem == Ecosystem::Action {
        let url = sources.github(&pin.name);
        let tags = sources.tags(&url)?;
        let like = tags.keys().find(|tag| tagged(tag).is_some_and(|found| found.version == from));
        let like = like.with_context(|| format!("the repository has no tag for {from}"))?;
        rules.choose(&pin.name, &from, uses::offered(&tags, like), now, |version| match tag_for(&tags, like, version, true) {
            Some((tag, _)) => sources.tagged_at(&url, &tag),
            None => Ok(None),
        })?
    } else {
        let auth = registry_auth(pin.ecosystem, rules.settings)?;
        let offers = sources
            .offers(pin.ecosystem, rules.settings.registry.as_deref(), auth.as_ref(), &pin.name)?
            .context("the registry does not know it")?;
        choose(&Lookup { rules, auth: auth.as_ref() }, &pin.name, &from, &offers, &|_| true, sources, now)?
    };
    Ok(to.map(|to| Update { ecosystem: pin.ecosystem, name: pin.name.clone(), from, to }))
}
