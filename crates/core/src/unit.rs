//! What one tag releases: one package, or a group that shares its tag.

use crate::plan::{Entry, Plan, Release};
use semver::Version;
use std::collections::HashSet;

/// The releases that share one tag.
#[derive(Clone, Debug)]
pub struct Unit<'a> {
    /// The tag.
    pub tag: &'a str,
    /// The name of the package, or of the group.
    pub name: &'a str,
    /// The version.
    pub version: &'a Version,
    /// The releases, in release order.
    pub releases: Vec<&'a Release>,
}

impl Plan {
    /// The tags to create, each with what it releases, in release order.
    #[must_use]
    pub fn units(&self) -> Vec<Unit<'_>> {
        let mut units: Vec<Unit<'_>> = Vec::new();
        for release in &self.releases {
            if let Some(unit) = units.iter_mut().find(|unit| unit.tag == release.tag) {
                unit.releases.push(release);
                unit.name = &release.package.tag_name;
            } else {
                units.push(Unit { tag: &release.tag, name: &release.package.name, version: &release.version, releases: vec![release] });
            }
        }
        units
    }

    /// What still has to reach a registry: versions that were tagged before, and then the new ones unless they are only proposed, each after those it depends on.
    pub fn pending(&self) -> impl Iterator<Item = &Release> {
        let new: &[Release] = if self.proposed { &[] } else { &self.releases };
        self.unpublished.iter().map(|entry| &entry.release).chain(new)
    }

    /// Every version in the plan: those that were tagged before and never published, and the new ones.
    pub fn versions(&self) -> impl Iterator<Item = &Release> {
        self.unpublished.iter().map(|entry| &entry.release).chain(&self.releases)
    }

    /// The id and name of every package, releasing or not.
    pub fn packages(&self) -> impl Iterator<Item = (&str, &str)> {
        let releasing = self.versions().map(|release| (release.package.id.as_str(), release.package.name.as_str()));
        releasing.chain(self.unchanged.iter().map(|unchanged| (unchanged.package.id.as_str(), unchanged.package.name.as_str())))
    }
}

impl<'a> Unit<'a> {
    /// The tag of the newest release before this one.
    #[must_use]
    pub fn previous(&self) -> Option<&'a str> {
        let previous = self.releases.iter().filter_map(|release| release.previous.as_ref());
        previous.max_by_key(|previous| &previous.version).map(|previous| previous.tag.as_str())
    }

    /// The commits of every release in it, each once, newest first.
    #[must_use]
    pub fn commits(&self) -> Vec<&'a Entry> {
        let mut lists: Vec<&[Entry]> = self.releases.iter().map(|release| release.commits.as_slice()).collect();
        let mut merged = Vec::new();
        loop {
            // Every list has the history's order, so a commit comes next once no list holds it below another.
            let later: HashSet<(&str, Option<&str>)> = lists.iter().flat_map(|list| list.iter().skip(1)).map(Entry::key).collect();
            let Some(next) = lists.iter().filter_map(|list| list.first()).find(|entry| !later.contains(&entry.key())) else {
                return merged;
            };
            merged.push(next);
            for list in &mut lists {
                if let Some((first, rest)) = list.split_first()
                    && first.key() == next.key()
                {
                    *list = rest;
                }
            }
        }
    }
}
