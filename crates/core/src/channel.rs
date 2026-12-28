//! Release branches, maintenance branches and prerelease channels: which versions a branch may release, and who gets them.

use crate::config::{BranchSettings, Config};
use crate::filter::{self, GlobError};
use crate::history::{History, Released, Tag};
use crate::packages::Package;
use crate::pattern::UnknownPlaceholder;
use crate::plan::Repository;
use crate::version;
use globset::GlobSet;
use schemars::JsonSchema;
use semver::{Prerelease, Version};
use serde::{Deserialize, Serialize};

/// The channel of people who ask for none.
pub const DEFAULT: &str = "latest";

/// The newest commit of a branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Tip {
    /// The branch's name.
    pub name: String,
    /// The full object id of the commit.
    pub head: String,
}

/// What a branch releases.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TrackKind {
    /// The versions that follow the last one.
    Release,
    /// Further versions of an older line.
    Maintenance,
    /// Prereleases.
    Prerelease,
}

/// The part that the branch being released has among the repository's branches.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    /// What the branch releases.
    pub kind: TrackKind,
    /// The channel that its versions go to.
    pub channel: String,
    /// What stands after the hyphen in its versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease: Option<String>,
}

impl Track {
    /// Whether the versions are for people who ask for no channel.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.channel == DEFAULT
    }
}

/// Why the branches cannot be told apart, or why a version does not belong on one.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// Both settings say which branch releases.
    #[error("`commit.branch` and `branches` both say where releases are made from; remove `commit.branch`")]
    TwoSettings,
    /// A name is not a valid glob.
    #[error("branches: {0}")]
    Glob(#[from] GlobError),
    /// A pattern holds an unknown placeholder.
    #[error("branches: {0}")]
    Placeholder(#[from] UnknownPlaceholder),
    /// A range is not one.
    #[error("branches: the range `{range}` of `{branch}` is neither like `1.x` nor like `1.2.x`")]
    Range {
        /// The branch.
        branch: String,
        /// The range.
        range: String,
    },
    /// A branch would be of two kinds.
    #[error("branches: `{0}` has a `range` and a `prerelease`; a branch releases either older versions or prereleases")]
    TwoKinds(String),
    /// The text cannot stand in a version.
    #[error(
        "branches: `{identifier}`, the `prerelease` of `{branch}`, cannot stand in a version; use letters, digits, hyphens and dots, and no number alone"
    )]
    Identifier {
        /// The branch.
        branch: String,
        /// The text.
        identifier: String,
    },
    /// Two branches would release the same versions.
    #[error("branches: `{first}` and `{second}` would release the same versions; give each its own `{setting}`")]
    Same {
        /// One branch.
        first: String,
        /// The other.
        second: String,
        /// The setting that they share.
        setting: &'static str,
    },
    /// The branch already holds a release above its range.
    #[error(
        "the branch `{branch}` releases versions {range}, and it already holds {tag}; undo the merge that brought it, or change the range"
    )]
    Above {
        /// The branch.
        branch: String,
        /// Its range.
        range: String,
        /// The tag.
        tag: String,
    },
    /// The next version is not one that a maintenance branch may release.
    #[error(
        "the commits on `{branch}` call for {package} {version}, and the branch releases versions {range}; make this change on a branch that may release it"
    )]
    Outside {
        /// The branch.
        branch: String,
        /// The package.
        package: String,
        /// The version.
        version: Box<Version>,
        /// The range.
        range: String,
    },
    /// Another branch has gone past the next version.
    #[error(
        "the commits on `{branch}` call for {package} {version}, and {taken} is released from {other} already; merge that into `{branch}`, or make this change there"
    )]
    Taken {
        /// The branch.
        branch: String,
        /// The package.
        package: String,
        /// The version.
        version: Box<Version>,
        /// The version that stands in the way.
        taken: Box<Version>,
        /// Where it was released.
        other: String,
    },
}

/// The versions of one older line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Range {
    /// The lowest version in it.
    from: Version,
    /// The lowest version above it.
    to: Version,
    /// Whether it is a whole major version.
    major: bool,
}

impl Range {
    /// Reads `1.x`, `1.x.x` or `1.2.x`.
    fn read(text: &str) -> Option<Self> {
        let number = |part: &str| part.parse::<u64>().ok();
        let whole = |major: u64| Self { from: Version::new(major, 0, 0), to: Version::new(major + 1, 0, 0), major: true };
        match text.split('.').collect::<Vec<_>>().as_slice() {
            [major, "x"] | [major, "x", "x"] => number(major).map(whole),
            [major, minor, "x"] => {
                let (major, minor) = (number(major)?, number(minor)?);
                Some(Self { from: Version::new(major, minor, 0), to: Version::new(major, minor + 1, 0), major: false })
            }
            _ => None,
        }
    }

    fn holds(&self, version: &Version) -> bool {
        self.from <= *version && *version < self.to
    }

    fn text(&self) -> String {
        format!("from {} and below {}", self.from, self.to)
    }
}

/// A configured branch that exists.
struct Found<'a> {
    name: &'a str,
    track: Track,
    range: Option<Range>,
    packages: Vec<String>,
    /// Whether the configuration names its channel.
    has_channel: bool,
}

impl<'a> Found<'a> {
    fn new(name: &'a str, settings: &BranchSettings) -> Result<Self, ChannelError> {
        let values = [("name", name)];
        let identifier = settings.prerelease.as_ref().map(|pattern| pattern.render(&values)).transpose()?;
        if let Some(identifier) = identifier.as_ref().filter(|text| text.is_empty() || Prerelease::new(&format!("{text}.1")).is_err()) {
            return Err(ChannelError::Identifier { branch: name.to_owned(), identifier: identifier.clone() });
        }
        let range = match &settings.range {
            Some(_) if identifier.is_some() => return Err(ChannelError::TwoKinds(name.to_owned())),
            Some(range) => Some(Range::read(range).ok_or_else(|| ChannelError::Range { branch: name.to_owned(), range: range.clone() })?),
            None => Range::read(name).filter(|_| identifier.is_none()),
        };
        let kind = match (&range, &identifier) {
            (Some(_), _) => TrackKind::Maintenance,
            (None, Some(_)) => TrackKind::Prerelease,
            (None, None) => TrackKind::Release,
        };
        let channel = settings.channel.as_ref().map_or_else(|| Ok(name.to_owned()), |pattern| pattern.render(&values))?;
        Ok(Self {
            name,
            track: Track { kind, channel, prerelease: identifier },
            range,
            packages: settings.packages.clone(),
            has_channel: settings.channel.is_some(),
        })
    }
}

/// Where the branch being released stands among the others.
pub(crate) struct Place<'a> {
    pub track: Track,
    name: &'a str,
    range: Option<Range>,
    /// The packages that the range is for.
    packages: Option<GlobSet>,
    /// The release branches before this one, whose versions come below its own.
    before: Vec<(&'a str, History<'a>)>,
    /// The release branch after this one, whose versions come above its own.
    after: Option<(&'a str, History<'a>)>,
    /// The channels of every release branch after this one.
    later: Vec<String>,
}

/// What the configuration says of the branch being released.
pub(crate) enum Standing<'a> {
    /// Nothing: any branch releases what follows its last version.
    Open,
    /// Releases are made from other branches.
    Unlisted,
    /// It is one of those that release.
    Listed(Box<Place<'a>>),
}

impl<'a> Standing<'a> {
    /// Reads the place of `repository`'s branch from `config`.
    pub fn find(config: &Config, repository: &'a Repository) -> Result<Self, ChannelError> {
        let current = repository.branch.as_deref();
        if config.branches.is_empty() {
            return Ok(Self::Open);
        }
        if config.commit.branch.is_some() {
            return Err(ChannelError::TwoSettings);
        }
        let mut names: Vec<&str> = repository.branches.iter().map(|tip| tip.name.as_str()).collect();
        names.extend(current.filter(|current| !names.contains(current)));
        let mut found: Vec<Found<'a>> = Vec::new();
        for entry in &config.branches {
            let settings = entry.settings();
            let pattern = filter::globs([settings.name.as_str()])?;
            let (taken, rest): (Vec<&str>, Vec<&str>) =
                names.into_iter().partition(|name| *name == settings.name || pattern.is_match(name));
            names = rest;
            for name in taken {
                found.push(Found::new(name, &settings)?);
            }
        }
        if let Some(main) = found.iter_mut().find(|found| found.track.kind == TrackKind::Release).filter(|main| !main.has_channel) {
            main.track.channel = DEFAULT.to_owned();
        }
        distinct(&found)?;
        let Some(position) = found.iter().position(|found| Some(found.name) == current) else { return Ok(Self::Unlisted) };
        let mut range = found.get(position).and_then(|found| found.range.clone());
        if let Some(range) = range.as_mut().filter(|range| range.major) {
            // Where `1.2.x` has a branch of its own, `1.x` goes on above it.
            let narrower = found.iter().filter_map(|other| other.range.as_ref()).filter(|other| !other.major && range.holds(&other.from));
            range.from = narrower.map(|other| other.to.clone()).max().unwrap_or(range.from.clone());
        }
        let history = |name: &'a str| {
            let tip = repository.branches.iter().find(|tip| tip.name == name)?;
            Some((name, History::new(&tip.head, &repository.graph, &repository.tags)))
        };
        let is_release = |found: &&Found<'a>| found.track.kind == TrackKind::Release;
        let (earlier, later) = found.split_at(position);
        let Some((own, later)) = later.split_first() else { return Ok(Self::Unlisted) };
        let releases = own.track.kind == TrackKind::Release;
        let after: Vec<&Found<'a>> = later.iter().filter(is_release).filter(|_| releases).collect();
        Ok(Self::Listed(Box::new(Place {
            track: own.track.clone(),
            name: own.name,
            range,
            packages: if own.packages.is_empty() { None } else { Some(filter::globs(own.packages.iter().map(String::as_str))?) },
            before: earlier.iter().filter(is_release).filter(|_| releases).filter_map(|found| history(found.name)).collect(),
            after: after.first().and_then(|found| history(found.name)),
            later: match own.track.kind {
                TrackKind::Release => after.iter().map(|found| found.track.channel.clone()).collect(),
                // A version that a maintenance branch starts from was released somewhere else.
                TrackKind::Maintenance => found.iter().filter(is_release).map(|found| found.track.channel.clone()).collect(),
                TrackKind::Prerelease => Vec::new(),
            },
        })))
    }

    /// Where the branch stands, when it is one of those that release.
    pub fn place(&self) -> Option<&Place<'a>> {
        if let Self::Listed(place) = self { Some(place) } else { None }
    }

    /// The release that the next one of `package` counts on from.
    pub fn base(&self, history: &History<'_>, package: &Package) -> Option<Released> {
        match self.place() {
            Some(place) => {
                let counts = |version: &Version| {
                    let own = place.track.prerelease.as_deref().and_then(|channel| version::number(version, channel));
                    version.pre.is_empty() || own.is_some()
                };
                let releases = history.releases(&package.tag_name, &package.tag);
                releases.filter(|release| counts(&release.version)).max_by(|a, b| a.version.cmp(&b.version))
            }
            None => history.base(&package.tag_name, &package.tag),
        }
    }
}

/// Fails when two branches would release the same versions.
fn distinct(found: &[Found<'_>]) -> Result<(), ChannelError> {
    for (index, second) in found.iter().enumerate() {
        for first in found.iter().take(index) {
            let setting = if first.track.prerelease.is_some() && first.track.prerelease == second.track.prerelease {
                "prerelease"
            } else if first.range.is_some() && first.range == second.range {
                "range"
            } else {
                continue;
            };
            return Err(ChannelError::Same { first: first.name.to_owned(), second: second.name.to_owned(), setting });
        }
    }
    Ok(())
}

impl Place<'_> {
    /// Whether the branch's range is for this package.
    fn limits(&self, package: &Package) -> Option<&Range> {
        let named = |packages: &GlobSet| packages.is_match(&package.id) || packages.is_match(&package.name);
        self.range.as_ref().filter(|_| self.packages.as_ref().is_none_or(named))
    }

    /// Fails unless this branch may release `version` of `package`, whose last release on it is `last`. `tags` are those of the whole repository, and `history` is the branch's.
    pub fn check(
        &self,
        package: &Package,
        last: Option<&Released>,
        version: &Version,
        history: &History<'_>,
        tags: &[Tag],
    ) -> Result<(), ChannelError> {
        let branch = || self.name.to_owned();
        let taken = |taken: Version, other: String| ChannelError::Taken {
            branch: branch(),
            package: package.id.clone(),
            version: Box::new(version.clone()),
            taken: Box::new(taken),
            other,
        };
        let stable = |history: &History<'_>| -> Vec<Version> {
            let releases = history.releases(&package.tag_name, &package.tag).map(|release| release.version);
            releases.filter(|version| version.pre.is_empty()).collect()
        };
        match self.track.kind {
            TrackKind::Prerelease => Ok(()),
            TrackKind::Maintenance => {
                if let Some(range) = self.limits(package) {
                    if let Some(last) = last.filter(|last| last.version >= range.to) {
                        return Err(ChannelError::Above { branch: branch(), range: range.text(), tag: last.tag.clone() });
                    }
                    if !range.holds(version) {
                        let version = Box::new(version.clone());
                        return Err(ChannelError::Outside { branch: branch(), package: package.id.clone(), version, range: range.text() });
                    }
                }
                let Some(last) = last else { return Ok(()) };
                let here = stable(history);
                let elsewhere = tags.iter().filter_map(|tag| package.tag.parse(&package.tag_name, &tag.name));
                let next = elsewhere.filter(|other| other.pre.is_empty() && *other > last.version && !here.contains(other)).min();
                next.filter(|next| next <= version).map_or(Ok(()), |next| Err(taken(next, "another branch".to_owned())))
            }
            TrackKind::Release => {
                let mut highest = last.map(|last| last.version.clone());
                for (name, history) in &self.before {
                    let Some(theirs) = stable(history).into_iter().max() else { continue };
                    if theirs >= *version {
                        return Err(taken(theirs, format!("`{name}`")));
                    }
                    highest = highest.max(Some(theirs));
                }
                let Some((name, history)) = &self.after else { return Ok(()) };
                let next = stable(history).into_iter().filter(|theirs| highest.as_ref().is_none_or(|highest| theirs > highest)).min();
                next.filter(|next| next <= version).map_or(Ok(()), |next| Err(taken(next, format!("`{name}`"))))
            }
        }
    }

    /// The newest full release on this branch, when it was made for another channel and a merge has brought it to this one.
    pub fn promoted(&self, package: &Package, history: &History<'_>, tags: &[Tag]) -> Option<Released> {
        let last = history.last_release(&package.tag_name, &package.tag, false)?;
        let made_for = tags.iter().find(|tag| tag.name == last.tag)?.channel.as_deref();
        let made_for = if self.track.kind == TrackKind::Maintenance { made_for.or(Some(DEFAULT)) } else { made_for };
        let belongs = self.limits(package).is_none_or(|range| range.holds(&last.version));
        (belongs && made_for? != self.track.channel && self.later.iter().any(|channel| Some(channel.as_str()) == made_for)).then_some(last)
    }
}

/// The channel that the branch of `repository` releases to.
///
/// # Errors
///
/// Fails when the configured branches cannot be told apart.
pub fn channel(repository: &Repository, config: &Config) -> Result<String, ChannelError> {
    Ok(Standing::find(config, repository)?.place().map_or_else(|| DEFAULT.to_owned(), |place| place.track.channel.clone()))
}

/// Whether releases are made from the branch of `repository`.
///
/// # Errors
///
/// Fails when the configured branches cannot be told apart.
pub fn is_listed(repository: &Repository, config: &Config) -> Result<bool, ChannelError> {
    Ok(!matches!(Standing::find(config, repository)?, Standing::Unlisted))
}

#[cfg(test)]
mod tests {
    use super::Range;

    #[test]
    fn a_range_is_one_major_or_one_minor_version() {
        let read = |text: &str| Range::read(text).map(|range| (range.from.to_string(), range.to.to_string()));
        let bounds = |from: &str, to: &str| Some((from.to_owned(), to.to_owned()));
        assert_eq!(read("1.x"), bounds("1.0.0", "2.0.0"));
        assert_eq!(read("1.x.x"), bounds("1.0.0", "2.0.0"));
        assert_eq!(read("0.12.x"), bounds("0.12.0", "0.13.0"));
        for other in ["1", "1.2", "1.2.3", "x", "main", "1.2.3.x", ".x", "-1.x"] {
            assert_eq!(read(other), None, "{other}");
        }
    }
}
