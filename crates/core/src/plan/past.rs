//! The releases that a repository has made already, each as the plan that its notes and its section of the changelog are written from.

use super::{Cause, Pending, Plan, PlanError, Release, Repository, analyse, distance, without_reverted};
use crate::channel::{Track, TrackKind};
use crate::commit::Parser;
use crate::config::Config;
use crate::history::{Commits, History, Released, Tag};
use crate::manifest::Files;
use crate::packages::{Package, Packages, PackagesError};
use crate::version;
use semver::Version;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Where to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    /// After the release with this tag, which must exist.
    Tag(String),
    /// At this time, in seconds since the Unix epoch.
    Time(i64),
}

/// Every release of a repository.
pub struct Archive<'a> {
    repository: &'a Repository,
    config: &'a Config,
    times: &'a BTreeMap<String, i64>,
    history: History<'a>,
    parser: Parser,
    /// The commits of the branch that is checked out.
    branch: HashSet<&'a str>,
}

/// One release, with what has to be read for its plan.
pub struct Past<'a> {
    /// Its tag.
    pub tag: &'a Tag,
    /// Why the packages are those of the head: the settings do not fit the files that the release was made from.
    pub misfit: Option<PackagesError>,
    time: i64,
    start: &'a str,
    packages: Packages,
    pending: Pending,
    members: Vec<Member<'a>>,
}

/// One package under the tag.
struct Member<'a> {
    package: Package,
    version: Version,
    previous: Option<Released>,
    /// The commits since the release before, newest first.
    range: Vec<&'a str>,
    /// The newest version of each package it needs, where that one was released since the release before.
    updated: Vec<Release>,
}

/// Whether a set of commits holds the one that a tag leads to, or the one that its release was planned at. A release commit can lie beside the branch.
fn reaches(commits: &HashSet<&str>, tag: &Tag) -> bool {
    commits.contains(tag.commit.as_str()) || tag.planned.as_deref().is_some_and(|planned| commits.contains(planned))
}

impl<'a> Archive<'a> {
    /// Reads `repository`, whose graph must hold the commits of every tag too. `times` says when each tag was made, in seconds since the Unix epoch.
    ///
    /// # Errors
    ///
    /// Fails when the commit settings are not usable.
    pub fn new(repository: &'a Repository, config: &'a Config, times: &'a BTreeMap<String, i64>) -> Result<Self, PlanError> {
        let history = History::new(&repository.head, &repository.graph, &repository.tags);
        let branch = history.ancestors([repository.head.as_str()]);
        Ok(Self { repository, config, times, history, parser: Parser::new(&config.commits)?, branch })
    }

    /// When a tag was made.
    fn time(&self, tag: &str) -> i64 {
        self.times.get(tag).copied().unwrap_or_default()
    }

    /// The tags to look at, oldest first.
    #[must_use]
    pub fn tags(&self, since: Option<&Since>) -> Vec<&'a Tag> {
        let first = if let Some(Since::Tag(name)) = since { self.repository.tags.iter().find(|tag| tag.name == *name) } else { None };
        let before = self.history.ancestors(first.map(|tag| tag.commit.as_str()));
        let from = match since {
            Some(Since::Time(time)) => *time,
            Some(Since::Tag(name)) => self.time(name),
            None => i64::MIN,
        };
        let place: HashMap<&str, usize> = self.repository.graph.iter().enumerate().map(|(at, node)| (node.id.as_str(), at)).collect();
        let mut tags: Vec<&Tag> =
            self.repository.tags.iter().filter(|tag| self.time(&tag.name) >= from && !reaches(&before, tag)).collect();
        tags.sort_by_key(|tag| {
            let name: &'a str = &tag.name;
            (self.time(name), Reverse(place.get(tag.commit.as_str()).copied()), name)
        });
        tags
    }

    /// The commit that a release was made from. A release commit comes after it, and has removed the change files.
    #[must_use]
    pub fn start(&self, tag: &'a Tag) -> &'a str {
        tag.planned.as_deref().filter(|planned| self.history.knows(planned)).unwrap_or(&tag.commit)
    }

    /// Whether the branch that is checked out holds a release.
    #[must_use]
    pub fn is_on_branch(&self, tag: &Tag) -> bool {
        reaches(&self.branch, tag)
    }

    /// The release that `tag` marks, or `None` when it marks none. `files` are those of the commit that [`Archive::start`] gives.
    ///
    /// # Errors
    ///
    /// Fails when the packages cannot be determined, or a change file cannot be read.
    pub fn look(&self, tag: &'a Tag, files: &Files) -> Result<Option<Past<'a>>, PlanError> {
        let version = |package: &Package| package.tag.parse(&package.tag_name, &tag.name);
        let find = |files: &Files| Packages::find(self.config, &self.repository.name, files);
        let (packages, misfit) = match find(files) {
            Ok(packages) if packages.ordered.iter().any(|package| version(package).is_some()) => (packages, None),
            other => (find(&self.repository.files)?, other.err()),
        };
        let start = self.start(tag);
        let seen = self.history.ancestors([start]);
        let mut members = Vec::new();
        for package in &packages.ordered {
            let Some(version) = version(package) else { continue };
            let previous = self.previous(package, &version, &seen);
            let before = self.history.ancestors(previous.as_ref().and_then(|release| self.known(&release.commit)));
            let ids = self.repository.graph.iter().map(|node| node.id.as_str());
            members.push(Member {
                range: ids.filter(|id| seen.contains(id) && !before.contains(id)).collect(),
                updated: self.updated(&packages, package, tag, &seen, previous.is_some().then_some(&before)),
                package: package.clone(),
                version,
                previous,
            });
        }
        if members.is_empty() {
            return Ok(None);
        }
        let mut relevant: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for member in &members {
            for id in &member.range {
                relevant.entry(*id).or_default().insert(member.package.id.as_str());
            }
        }
        let order: Vec<&str> = self.repository.graph.iter().map(|node| node.id.as_str()).filter(|id| relevant.contains_key(id)).collect();
        let pending = Pending::read(files, &self.repository.commits, &order, &relevant, self.config, &packages)?;
        Ok(Some(Past { tag, misfit, time: self.time(&tag.name), start, packages, pending, members }))
    }

    /// The graph's own copy of an id.
    fn known(&self, id: &str) -> Option<&'a str> {
        self.repository.tags.iter().map(|tag| tag.commit.as_str()).find(|commit| *commit == id)
    }

    /// The release of a package before `version`: the highest full version below it, or for a prerelease also one of the same channel.
    fn previous(&self, package: &Package, version: &Version, seen: &HashSet<&str>) -> Option<Released> {
        let channel = version.pre.as_str().split('.').next().unwrap_or_default();
        let counts = |other: &Version| other < version && (other.pre.is_empty() || version::number(other, channel).is_some());
        let releases = self.repository.tags.iter().filter(|tag| reaches(seen, tag)).filter_map(|tag| {
            let version = package.tag.parse(&package.tag_name, &tag.name)?;
            Some(Released { version, tag: tag.name.clone(), commit: tag.commit.clone() })
        });
        releases.filter(|release| counts(&release.version)).max_by(|a, b| a.version.cmp(&b.version))
    }

    /// The newest version of each package that `package` needs, where it was released since the release before, whose commits are `before`. For a first release only what was released together with it counts.
    fn updated(
        &self,
        packages: &Packages,
        package: &Package,
        tag: &'a Tag,
        seen: &HashSet<&str>,
        before: Option<&HashSet<&str>>,
    ) -> Vec<Release> {
        let is_new = |other: &&'a Tag| {
            reaches(seen, other) && before.map_or_else(|| self.start(other) == self.start(tag), |before| !reaches(before, other))
        };
        let needed = package.dependencies.keys().filter_map(|id| packages.get(id));
        let newest = |needed: &Package| {
            let releases = self.repository.tags.iter().filter(is_new).filter_map(|tag| {
                let version = needed.tag.parse(&needed.tag_name, &tag.name)?;
                Some(Released { version, tag: tag.name.clone(), commit: tag.commit.clone() })
            });
            Some(Release::before(needed.clone(), releases.max_by(|a, b| a.version.cmp(&b.version))?))
        };
        needed.filter_map(newest).filter(|release| release.tag != tag.name).collect()
    }

    /// The plan that `past` would have been released from, with the time at which it was. The first of its units is the release, and the others are those that its notes mention.
    ///
    /// # Errors
    ///
    /// Fails when a commit's details are missing.
    pub fn plan(&self, past: &Past<'_>, commits: &Commits<'_>) -> Result<Plan, PlanError> {
        let mut releases = Vec::new();
        for member in &past.members {
            let range = member.range.iter().map(|id| commits.get(id)).collect::<Result<Vec<_>, _>>()?;
            let range = without_reverted(range);
            let found = analyse(&past.packages, &member.package, self.config, &self.parser, &past.pending, &range);
            let updated = member.updated.iter().map(|release| &release.package.id).filter(|id| !found.settled.contains(*id));
            let causes = found.commits.map(|bump| Cause::Commits { bump }).into_iter();
            let causes = causes.chain(found.files.map(|bump| Cause::ChangeFiles { bump }));
            releases.push(Release {
                bump: member.previous.as_ref().map(|previous| distance(&previous.version, &member.version)),
                causes: causes.chain(updated.map(|id| Cause::Dependency { package: id.clone() })).collect(),
                package: member.package.clone(),
                previous: member.previous.clone(),
                version: member.version.clone(),
                tag: past.tag.name.clone(),
                commits: found.entries,
                added: Vec::new(),
            });
        }
        for release in past.members.iter().flat_map(|member| &member.updated) {
            if !releases.iter().any(|other| other.package.id == release.package.id) {
                releases.push(release.clone());
            }
        }
        let is_full = past.members.iter().all(|member| member.version.pre.is_empty());
        Ok(Plan {
            track: past.tag.channel.clone().map(|channel| Track {
                kind: if is_full { TrackKind::Release } else { TrackKind::Prerelease },
                channel,
                prerelease: None,
            }),
            head: past.start.to_owned(),
            time: past.time,
            releases,
            ..Plan::empty(self.repository, self.config)
        })
    }
}

impl Past<'_> {
    /// Whether it is a release of the package or group with this name.
    #[must_use]
    pub fn is_of(&self, name: &str) -> bool {
        let mut packages = self.members.iter().map(|member| &member.package);
        packages.any(|package| package.id == name || package.name == name || package.group.as_deref() == Some(name))
    }

    /// The ids of the commits whose details its plan needs.
    pub fn commits(&self) -> impl Iterator<Item = &str> {
        self.members.iter().flat_map(|member| member.range.iter().copied())
    }

    /// The directory of its changelog among the packages of `now`: that of the package it released, or the root for several under one tag. `None` when none of them is a package any more.
    #[must_use]
    pub fn directory<'b>(&self, now: &'b Packages) -> Option<&'b str> {
        let mut own: Vec<&Package> =
            now.ordered.iter().filter(|package| package.tag.parse(&package.tag_name, &self.tag.name).is_some()).collect();
        if own.is_empty() {
            let released = |package: &&Package| self.members.iter().any(|member| member.package.name == package.name);
            own = now.ordered.iter().filter(released).collect();
        }
        match own.as_slice() {
            [] => None,
            [package] => Some(&package.directory),
            _ => Some(""),
        }
    }
}
