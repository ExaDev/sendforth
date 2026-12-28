//! Which updates of a repository's dependencies to take, and which of them arrive together.

pub mod locks;
pub mod manifests;
pub mod plugins;
pub mod uses;

use crate::config::{Ecosystem, IgnoredUpdate, UpdateGroup, UpdateRules, Updates};
use crate::filter::{self, GlobError};
use crate::version::Bump;
use schemars::JsonSchema;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

/// The seconds in a day.
const DAY: i64 = 24 * 60 * 60;

/// Why the settings of updates are not usable.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// A glob is not valid.
    #[error(transparent)]
    Glob(#[from] GlobError),
    /// A range is not one.
    #[error("update.{ecosystem}.ignore: `{range}` is not a range of versions: {source}")]
    Range {
        /// The kind of dependency.
        ecosystem: &'static str,
        /// The range.
        range: String,
        /// The reason.
        source: semver::Error,
    },
}

/// One dependency that moves to a newer version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct Update {
    /// The kind of dependency.
    pub ecosystem: Ecosystem,
    /// Its name.
    pub name: String,
    /// The version in use.
    pub from: Version,
    /// The version to take. The one in use when only the reference to it changes, from a tag to a commit.
    pub to: Version,
}

impl Update {
    /// How large it is, or `None` when the version stays.
    #[must_use]
    pub fn size(&self) -> Option<Bump> {
        size(&self.from, &self.to)
    }
}

/// How large the step between two versions is for those who use them. Below 1.0.0 a new minor version may break as much as a major one.
#[must_use]
pub fn size(from: &Version, to: &Version) -> Option<Bump> {
    if to <= from {
        None
    } else if from.major != to.major || (from.major == 0 && from.minor != to.minor) {
        Some(Bump::Major)
    } else if from.minor != to.minor {
        Some(Bump::Minor)
    } else {
        Some(Bump::Patch)
    }
}

/// The rules for one kind of dependency.
#[derive(Clone, Copy, Debug)]
pub struct Rules<'a> {
    /// The kind.
    pub ecosystem: Ecosystem,
    /// Its settings.
    pub settings: &'a UpdateRules,
    /// How many days old a version must be.
    age: u32,
}

impl<'a> Rules<'a> {
    /// The rules for this kind of dependency, or `None` when it is left alone.
    #[must_use]
    pub fn new(settings: &'a Updates, ecosystem: Ecosystem) -> Option<Self> {
        let rules = settings.rules(ecosystem)?;
        Some(Self { ecosystem, settings: rules, age: rules.minimum_age.unwrap_or(settings.minimum_age) })
    }

    /// How many days old a version of anything but the trusted names must be.
    #[must_use]
    pub const fn age(&self) -> u32 {
        self.age
    }

    /// Whether the dependency `name` is updated at all.
    ///
    /// # Errors
    ///
    /// Fails when a glob is not valid.
    pub fn includes(&self, name: &str) -> Result<bool, UpdateError> {
        let whole = |rule: &&IgnoredUpdate| rule.versions.is_none() && rule.bumps.is_empty();
        let ignored = filter::names(self.settings.ignore.iter().filter(whole).map(|rule| rule.name.as_str()))?;
        let included = filter::names(self.settings.include.iter().map(String::as_str))?;
        Ok((self.settings.include.is_empty() || included.is_match(name)) && !ignored.is_match(name))
    }

    /// Whether `name` may move between these versions.
    fn allows(&self, name: &str, from: &Version, to: &Version) -> Result<bool, UpdateError> {
        let Some(size) = size(from, to).filter(|size| self.settings.bumps.contains(size)) else { return Ok(false) };
        // A prerelease is for those who chose one, and only as far as the version it leads to.
        if !to.pre.is_empty() && (from.pre.is_empty() || (from.major, from.minor, from.patch) != (to.major, to.minor, to.patch)) {
            return Ok(false);
        }
        for rule in &self.settings.ignore {
            let in_range = match &rule.versions {
                Some(range) => requirement(range)
                    .map_err(|source| UpdateError::Range { ecosystem: self.ecosystem.as_str(), range: range.clone(), source })?
                    .matches(to),
                None => true,
            };
            if in_range && (rule.bumps.is_empty() || rule.bumps.contains(&size)) && filter::names([rule.name.as_str()])?.is_match(name) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a version of `name` published at this time, in seconds since the Unix epoch, has been out for long enough at `now`.
    ///
    /// # Errors
    ///
    /// Fails when a glob is not valid.
    pub fn is_old_enough(&self, name: &str, published: Option<i64>, now: i64) -> Result<bool, UpdateError> {
        let trusted = self.age == 0 || filter::names(self.settings.trusted.iter().map(String::as_str))?.is_match(name);
        Ok(trusted || published.is_some_and(|published| now - published >= i64::from(self.age) * DAY))
    }

    /// The newest of the versions `available` that `name` may move to from `from`. `published` says when one was published, and is asked only until one is old enough.
    ///
    /// # Errors
    ///
    /// Fails when a setting is not usable, or `published` does.
    pub fn choose<E: From<UpdateError>>(
        &self,
        name: &str,
        from: &Version,
        mut available: Vec<Version>,
        now: i64,
        mut published: impl FnMut(&Version) -> Result<Option<i64>, E>,
    ) -> Result<Option<Version>, E> {
        available.sort_by(|a, b| b.cmp(a));
        for to in available.into_iter().filter(|to| to > from) {
            if self.allows(name, from, &to)? && self.is_old_enough(name, published(&to)?, now)? {
                return Ok(Some(to));
            }
        }
        Ok(None)
    }
}

/// A range whose parts a comma or a space separates.
pub(crate) fn requirement(range: &str) -> Result<VersionReq, semver::Error> {
    // An operator can stand apart from its version, and then the space between them separates nothing.
    let mut clauses: Vec<String> = Vec::new();
    for word in range.split([',', ' ']).filter(|word| !word.is_empty()) {
        match clauses.last_mut().filter(|clause| clause.ends_with(['>', '<', '=', '^', '~'])) {
            Some(operator) => operator.push_str(word),
            None => clauses.push(word.to_owned()),
        }
    }
    VersionReq::parse(&clauses.join(", "))
}

/// What arrives in one commit or pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    /// What tells it from the others, as part of a branch's name.
    pub slug: String,
    /// What it updates, in words.
    pub title: String,
    /// The updates. Empty for one that renews a lockfile.
    pub updates: Vec<Update>,
    /// The kind of dependency whose lockfiles it renews.
    pub refreshes: Option<Ecosystem>,
}

impl Unit {
    /// The unit that renews the lockfiles of one kind of dependency.
    #[must_use]
    pub fn refresh(ecosystem: Ecosystem) -> Self {
        let name = ecosystem.as_str();
        Self {
            slug: format!("{name}-lockfile"),
            title: format!("renew what the {name} lockfile holds"),
            updates: Vec::new(),
            refreshes: Some(ecosystem),
        }
    }

    /// The header of its commit.
    #[must_use]
    pub fn header(&self, settings: &Updates) -> String {
        let mut kinds: Vec<Ecosystem> = self.updates.iter().map(|update| update.ecosystem).chain(self.refreshes).collect();
        kinds.dedup();
        let own = match kinds.as_slice() {
            [only] => settings.rules(*only).and_then(|rules| rules.commit_type.as_deref()),
            _ => None,
        };
        let scope = if settings.commit_scope.is_empty() { String::new() } else { format!("({})", settings.commit_scope) };
        format!("{}{scope}: {}", own.unwrap_or(&settings.commit_type), self.title)
    }
}

/// Letters, digits and single hyphens, for a branch's name.
fn slug(name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') { c } else { '-' }).collect();
    plain.split(['-', '.']).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
}

impl UpdateGroup {
    fn holds(&self, update: &Update) -> Result<bool, GlobError> {
        let names = |patterns: &[String]| filter::names(patterns.iter().map(String::as_str));
        Ok((self.ecosystems.is_empty() || self.ecosystems.contains(&update.ecosystem))
            && (self.names.is_empty() || names(&self.names)?.is_match(&update.name))
            && !names(&self.except)?.is_match(&update.name)
            && (self.bumps.is_empty() || self.bumps.contains(&update.size().unwrap_or(Bump::Patch))))
    }
}

/// Divides updates into what arrives together, each unit once and in the order of its name.
///
/// # Errors
///
/// Fails when a group has a glob that is not valid.
pub fn units(settings: &Updates, mut updates: Vec<Update>) -> Result<Vec<Unit>, UpdateError> {
    updates.sort();
    updates.dedup();
    let mut units: Vec<Unit> = Vec::new();
    for update in updates {
        let mut group = None;
        for (name, candidate) in &settings.groups {
            if group.is_none() && candidate.holds(&update)? {
                group = Some(name);
            }
        }
        let slug = group.map_or_else(|| slug(&format!("{}-{}", update.ecosystem.as_str(), update.name)), |name| slug(name));
        if let Some(unit) = units.iter_mut().find(|unit| unit.slug == slug) {
            unit.updates.push(update);
        } else {
            units.push(Unit { slug, title: String::new(), updates: vec![update], refreshes: None });
        }
    }
    for unit in &mut units {
        unit.title = match unit.updates.as_slice() {
            [only] if only.from == only.to => format!("pin {} to the commit of {}", only.name, only.to),
            [only] => format!("update {} from {} to {}", only.name, only.from, only.to),
            _ => {
                let group = settings.groups.keys().find(|name| slug(name) == unit.slug);
                group.map_or_else(
                    || format!("update {}", unit.updates.first().map(|update| update.name.as_str()).unwrap_or_default()),
                    |name| format!("update the group {name}"),
                )
            }
        };
    }
    units.sort_by(|a, b| a.slug.cmp(&b.slug));
    Ok(units)
}
