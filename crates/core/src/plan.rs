//! The release plan: which packages release, at which versions, and why.

use crate::build::{self, BuildError, Job};
use crate::channel::{ChannelError, DEFAULT, Place, Standing, Tip, Track, TrackKind};
use crate::commit::{self, Commit, HeaderPatternError, Message, Parser};
use crate::config::{CommitMode, Config, FirstRelease, ForgeKind, Group, Relation};
use crate::history::{Commits, History, MissingCommit, Node, Released, Tag};
use crate::packages::{Package, Packages, PackagesError};
use crate::plugin::{AddedNotes, BumpRequest, Participant};
use crate::tag::TagFormat;
use crate::template::Templates;
use crate::version::{self, Bump};
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// What a commit message says to keep GitHub from running workflows for it.
const SKIPS_CI: &[&str] = &["[skip ci]", "[ci skip]", "[no ci]", "[skip actions]", "[actions skip]"];

/// The version of the plan file's format. A plan of another version is refused.
pub const FORMAT: u32 = 1;

/// A repository at the commit to release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Repository {
    /// The repository's name, without its owner.
    pub name: String,
    /// The web address of the repository on its forge, without a trailing slash.
    pub url: Option<String>,
    /// The kind of service at that address.
    #[serde(default)]
    pub forge: ForgeKind,
    /// The branch being released.
    pub branch: Option<String>,
    /// The full object id of the commit being released.
    pub head: String,
    /// When the plan is made, in seconds since the Unix epoch.
    pub time: i64,
    /// Every commit reachable from the head, newest first.
    pub graph: Vec<Node>,
    /// Every tag.
    pub tags: Vec<Tag>,
    /// The newest commit of each branch that the configuration may name, whose history the graph must hold too. Needed only when it names some.
    #[serde(default)]
    pub branches: Vec<Tip>,
    /// The details of at least the commits that [`unreleased`] names.
    pub commits: Vec<Commit>,
    /// The files at the head.
    pub files: BTreeMap<String, Option<String>>,
    /// The ids of the packages whose last release their registry does not have.
    #[serde(default)]
    pub absent: Vec<String>,
    /// What plugins want to release, each with the plugin's name.
    #[serde(default)]
    pub requests: Vec<(String, BumpRequest)>,
    /// What plugins add to the notes.
    #[serde(default)]
    pub added: Vec<AddedNotes>,
}

impl Repository {
    /// The repository as it was before the releases planned at its head for this channel were tagged, or `None` when none were. A plan of it is the plan that made those tags, which finishes them if a step failed after the tags were pushed.
    #[must_use]
    pub fn before_release(&self, channel: &str) -> Option<Self> {
        let mut before = self.clone();
        before.tags.retain(|tag| tag.planned.as_ref() != Some(&self.head) || tag.channel.as_deref().unwrap_or(DEFAULT) != channel);
        (before.tags.len() < self.tags.len()).then_some(before)
    }
}

/// What to release.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Plan {
    /// The version of this format.
    pub format: u32,
    /// The repository's name, without its owner.
    pub repository: String,
    /// The web address of the repository on its forge.
    pub url: Option<String>,
    /// The kind of service at that address.
    #[serde(default)]
    pub forge: ForgeKind,
    /// The branch being released.
    pub branch: Option<String>,
    /// What that branch releases, and for whom. Absent when the configuration names no branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
    /// The commit being released. Every later step refuses to run if the branch has moved from it.
    pub head: String,
    /// When the plan was made, in seconds since the Unix epoch.
    pub time: i64,
    /// The releases, each after those it depends on.
    pub releases: Vec<Release>,
    /// Whether the releases are only proposed: `release` opens a pull request for them, and nothing is tagged, uploaded or published until a run after it has merged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub proposed: bool,
    /// Versions that were tagged before and never reached their registry, each after those it depends on. They are published from their tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpublished: Vec<Unpublished>,
    /// Versions that were released for another channel and that a merge has brought to this one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promotions: Vec<Release>,
    /// The packages that do not release.
    pub unchanged: Vec<Unchanged>,
    /// What to compile, one entry for each CI job.
    pub jobs: Vec<Job>,
    /// What a person should know before going ahead.
    pub warnings: Vec<String>,
    /// The plugins, in the order of the configuration's `plugins`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<Participant>,
    /// The templates of the notes and the changelog.
    #[serde(default, skip_serializing_if = "Templates::is_empty")]
    pub templates: Templates,
    /// The file the configuration was found in, from the repository's root. Absent when there is none.
    pub config_file: Option<String>,
    /// The configuration the plan was made with. Later steps read this one, never the file.
    pub config: Config,
}

/// One package's release.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Release {
    /// The package.
    pub package: Package,
    /// The release before this one.
    pub previous: Option<Released>,
    /// The version to release.
    pub version: Version,
    /// The largest bump that led to the version. Absent for a first release.
    pub bump: Option<Bump>,
    /// The tag to create.
    pub tag: String,
    /// Why the package releases.
    pub causes: Vec<Cause>,
    /// The commits the notes are made from, newest first.
    pub commits: Vec<Entry>,
    /// Markdown that plugins add to the notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
}

impl Release {
    /// A release that was made before, without its reasons and commits.
    fn before(package: Package, released: Released) -> Self {
        let Released { version, tag, .. } = released;
        Self { package, previous: None, version, bump: None, tag, causes: Vec::new(), commits: Vec::new(), added: Vec::new() }
    }
}

impl Plan {
    /// The last release of each package that does not release now. Where the manifests in the repository do not hold the versions, a package that needs one of these takes its version from here.
    #[must_use]
    pub fn standing(&self) -> Vec<Release> {
        let unchanged =
            self.unchanged.iter().filter_map(|unchanged| Some(Release::before(unchanged.package.clone(), unchanged.last.clone()?)));
        self.unpublished.iter().map(|entry| entry.release.clone()).chain(unchanged).collect()
    }

    /// Says that the releases are only proposed. What a merge has brought waits too, for the run after the proposal's own merge.
    pub fn propose(&mut self) {
        self.proposed = true;
        self.promotions.clear();
    }

    /// The plan with the versions that a merge has brought to this branch as its releases, except where the package has a newer one now.
    #[must_use]
    pub fn brought(&self) -> Self {
        let mut plan = self.clone();
        plan.releases = std::mem::take(&mut plan.promotions);
        plan.releases.retain(|brought| !self.releases.iter().any(|release| release.package.id == brought.package.id));
        plan.unchanged.retain(|unchanged| !plan.releases.iter().any(|release| release.package.id == unchanged.package.id));
        plan.unchanged
            .extend(self.releases.iter().map(|release| Unchanged { package: release.package.clone(), last: release.previous.clone() }));
        plan
    }

    /// The plan that releases again what was tagged at `commit` and never published, from that commit.
    #[must_use]
    pub fn resumed(&self, commit: &str) -> Self {
        let mut plan = self.clone();
        let (resumed, others): (Vec<_>, Vec<_>) =
            std::mem::take(&mut plan.unpublished).into_iter().partition(|entry| entry.commit == commit);
        plan.unpublished = others;
        plan.unchanged.extend(plan.releases.into_iter().map(|release| Unchanged { package: release.package, last: release.previous }));
        plan.releases = resumed.into_iter().map(|entry| entry.release).collect();
        plan.jobs.retain(|job| job.commit.as_deref() == Some(commit));
        plan.head = commit.to_owned();
        plan
    }
}

/// A tagged version that its registry does not have.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unpublished {
    /// The version, without the reasons and the commits, which its release on the forge has.
    pub release: Release,
    /// The commit its tag leads to.
    pub commit: String,
}

/// Why a package releases.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Cause {
    /// Commits to the package call for it.
    Commits {
        /// The bump they call for.
        bump: Bump,
    },
    /// A package it is built from or needs releases.
    Dependency {
        /// That package.
        package: String,
    },
    /// Its group releases together.
    // C# has no type with a member of its own name, so only the JSON calls these fields `group` and `plugin`.
    Group {
        /// The group's name.
        #[serde(rename = "group")]
        name: String,
        /// The member whose release caused it.
        member: String,
    },
    /// A plugin asks for it.
    Plugin {
        /// The plugin's name.
        #[serde(rename = "plugin")]
        name: String,
        /// Its reason.
        reason: String,
    },
}

/// A package that does not release.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Unchanged {
    /// The package.
    pub package: Package,
    /// Its last release.
    pub last: Option<Released>,
}

/// One commit in the notes.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Entry {
    /// The full object id.
    pub id: String,
    /// The author's name.
    pub author: String,
    /// The message, taken apart.
    pub message: Message,
    /// The issues and pull requests it mentions.
    pub references: Vec<u64>,
}

/// Why no plan can be made.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    /// The packages cannot be determined.
    #[error(transparent)]
    Packages(#[from] PackagesError),
    /// The commit settings are not usable.
    #[error(transparent)]
    Header(#[from] HeaderPatternError),
    /// The builds cannot be planned.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// A commit was not supplied.
    #[error(transparent)]
    Missing(#[from] MissingCommit),
    /// A package has no baseline tag and the configuration asks for one.
    #[error(
        "`{package}` has never been released, and `versioning.first_release` is `baseline`; tag its last released commit as `{example}` first"
    )]
    NoBaseline {
        /// The package.
        package: String,
        /// What such a tag looks like.
        example: String,
    },
    /// A package has no release under its tag format while the repository has releases under a plain one.
    #[error(
        "`{package}` has no tag like `{example}`, but this repository has releases tagged like `{found}` that belong to no package; set `tag` to the format they use, or list `{package}` under `packages` with its own `tag` if this is its first release"
    )]
    UnclaimedTags {
        /// The package.
        package: String,
        /// What its tags look like.
        example: String,
        /// The newest unclaimed tag.
        found: String,
    },
    /// A package has a higher version than the leader it follows.
    #[error(
        "`{package}` was released at {last}, and `{leader}`, which it follows in the group `{group}`, comes to {version}; a version cannot go back, so tag a release of `{leader}` above {last} first, or take `{package}` out of the group"
    )]
    AheadOfLeader {
        /// The package.
        package: String,
        /// Its last version.
        last: Box<Version>,
        /// The package it follows.
        leader: String,
        /// The group.
        group: String,
        /// The version the leader comes to.
        version: Box<Version>,
    },
    /// The channel of a prerelease is not usable.
    #[error(transparent)]
    Channel(#[from] semver::Error),
    /// The branches are not usable, or the next version does not belong on this one.
    #[error(transparent)]
    Branch(#[from] ChannelError),
    /// A plugin named a package that does not exist.
    #[error("the plugin `{plugin}` asks for a release of `{package}`, which is not a package of this repository; the packages are {known}")]
    UnknownPackage {
        /// The plugin.
        plugin: String,
        /// The name.
        package: String,
        /// The ids that exist.
        known: String,
    },
    /// The next version already has a tag that is not part of this history.
    #[error("`{package}` would be released as {tag}, but that tag already exists at {commit}, which is not in the history of {head}")]
    TagExists {
        /// The package.
        package: String,
        /// The tag.
        tag: String,
        /// The commit it leads to.
        commit: String,
        /// The commit being released.
        head: String,
    },
}

/// The ids of the commits whose details a plan of `repository` needs, newest first. The details that it holds already are not looked at.
///
/// # Errors
///
/// Fails when the packages or the branches cannot be determined.
pub fn unreleased(repository: &Repository, config: &Config) -> Result<Vec<String>, PlanError> {
    let packages = Packages::find(config, &repository.name, &repository.files)?;
    let history = History::new(&repository.head, &repository.graph, &repository.tags);
    let standing = Standing::find(config, repository)?;
    let mut needed: HashSet<&str> = HashSet::new();
    let ranges: BTreeSet<Option<String>> =
        packages.ordered.iter().map(|package| standing.base(&history, package).map(|release| release.commit)).collect();
    for range in &ranges {
        needed.extend(history.since(range.as_deref()));
    }
    Ok(history.since(None).into_iter().filter(|id| needed.contains(id)).map(str::to_owned).collect())
}

/// What is known about one package while the plan is made.
struct State<'a> {
    package: &'a Package,
    last: Option<Released>,
    bump: Option<Bump>,
    causes: BTreeSet<Cause>,
    commits: Vec<Entry>,
    /// Every version of the package that has a tag, on any branch.
    tagged: Vec<Version>,
    /// The highest prerelease that the branch holds.
    leading: Option<Version>,
}

impl State<'_> {
    /// Raises the bump to at least `bump`, and says whether anything changed.
    fn raise(&mut self, bump: Bump, cause: Cause) -> bool {
        let raised = self.bump < Some(bump);
        self.bump = self.bump.max(Some(bump));
        self.causes.insert(cause) || raised
    }
}

/// Every package, with the release that its next one counts on from.
///
/// # Errors
///
/// Fails when the packages or the branches cannot be determined.
pub fn last_releases(repository: &Repository, config: &Config) -> Result<Vec<(Package, Option<Released>)>, PlanError> {
    let packages = Packages::find(config, &repository.name, &repository.files)?;
    let history = History::new(&repository.head, &repository.graph, &repository.tags);
    let standing = Standing::find(config, repository)?;
    Ok(packages
        .ordered
        .into_iter()
        .map(|package| {
            let last = standing.base(&history, &package);
            (package, last)
        })
        .collect())
}

/// Every package, with the version whose tag is on the head itself.
///
/// # Errors
///
/// Fails when the packages cannot be determined.
pub fn tagged_at_head(repository: &Repository, config: &Config) -> Result<Vec<(Package, Option<Version>)>, PlanError> {
    let packages = Packages::find(config, &repository.name, &repository.files)?;
    let history = History::new(&repository.head, &repository.graph, &repository.tags);
    Ok(packages
        .ordered
        .into_iter()
        .map(|package| {
            let here = history.releases(&package.tag_name, &package.tag).filter(|release| release.commit == repository.head);
            let version = here.map(|release| release.version).max();
            (package, version)
        })
        .collect())
}

/// Plans the release of `repository`.
///
/// # Errors
///
/// Fails when the packages cannot be determined, a commit's details are missing, a required baseline tag does not exist, or a version has been used elsewhere.
pub fn plan(repository: &Repository, config: &Config) -> Result<Plan, PlanError> {
    let packages = Packages::find(config, &repository.name, &repository.files)?;
    let history = History::new(&repository.head, &repository.graph, &repository.tags);
    let commits = Commits::new(&repository.commits);
    let parser = Parser::new(&config.commits)?;
    let standing = Standing::find(config, repository)?;
    let place = standing.place();
    let listed = !matches!(standing, Standing::Unlisted);

    let mut states: BTreeMap<&str, State<'_>> = BTreeMap::new();
    for package in &packages.ordered {
        let last = standing.base(&history, package);
        let range = history.since(last.as_ref().map(|release| release.commit.as_str()));
        let range = range.into_iter().map(|id| commits.get(id)).collect::<Result<Vec<_>, _>>()?;
        let (bump, entries) = analyse(&packages, package, config, &parser, &without_reverted(range));
        let bump = bump.filter(|_| listed);
        let causes = bump.map(|bump| Cause::Commits { bump }).into_iter().collect();
        let tagged = repository.tags.iter().filter_map(|tag| package.tag.parse(&package.tag_name, &tag.name)).collect();
        let held = history.releases(&package.tag_name, &package.tag).map(|release| release.version);
        let leading = held.filter(|version| !version.pre.is_empty()).max();
        states.insert(&package.id, State { package, last, bump, causes, commits: entries, tagged, leading });
    }
    for (plugin, request) in repository.requests.iter().filter(|_| listed) {
        let Some(state) = states.get_mut(request.package.as_str()) else {
            return Err(PlanError::UnknownPackage {
                plugin: plugin.clone(),
                package: request.package.clone(),
                known: packages.ordered.iter().map(|package| package.id.as_str()).collect::<Vec<_>>().join(", "),
            });
        };
        if state.bump < Some(request.bump) {
            state.raise(request.bump, Cause::Plugin { name: plugin.clone(), reason: request.reason.clone() });
        }
    }
    spread(&packages, &mut states);
    check_unclaimed(config, &history, &states)?;

    let mut warnings = Vec::new();
    let subject = config.commit.subject();
    if config.commit.mode == CommitMode::PullRequest
        && let Some(marker) = SKIPS_CI.iter().find(|marker| subject.as_str().contains(**marker))
    {
        warnings.push(format!(
            "`commit.message` holds `{marker}`, so the checks of the release's pull request do not run, nor the run that tags it once it has merged"
        ));
    }
    let versions = versions(config, place, &packages.groups, &states, &mut warnings)?;
    let mut plan = Plan {
        format: FORMAT,
        repository: repository.name.clone(),
        url: repository.url.clone(),
        forge: repository.forge,
        branch: repository.branch.clone(),
        track: place.map(|place| place.track.clone()),
        head: repository.head.clone(),
        time: repository.time,
        releases: Vec::new(),
        proposed: false,
        unpublished: Vec::new(),
        promotions: Vec::new(),
        unchanged: Vec::new(),
        jobs: Vec::new(),
        warnings,
        plugins: Vec::new(),
        templates: Templates::default(),
        config_file: None,
        config: config.clone(),
    };
    for package in &packages.ordered {
        let Some(state) = states.remove(package.id.as_str()) else { continue };
        let promoted = place.and_then(|place| {
            // On a maintenance branch the next version takes the channel over by itself.
            let superseded = place.track.kind == TrackKind::Maintenance && versions.contains_key(package.id.as_str());
            place.promoted(package, &history, &repository.tags).filter(|_| !superseded)
        });
        plan.promotions.extend(promoted.map(|released| Release::before(package.clone(), released)));
        let Some(version) = versions.get(package.id.as_str()) else {
            match state.last {
                Some(last) if listed && repository.absent.contains(&package.id) => {
                    plan.unpublished.push(Unpublished { commit: last.commit.clone(), release: Release::before(package.clone(), last) })
                }
                last => plan.unchanged.push(Unchanged { package: package.clone(), last }),
            }
            continue;
        };
        if let Some(place) = place {
            place.check(package, state.last.as_ref(), version, &history, &repository.tags)?;
        }
        let tag = package.tag.render(&package.tag_name, version);
        if let Some(existing) = repository.tags.iter().find(|existing| existing.name == tag) {
            return Err(PlanError::TagExists {
                package: package.id.clone(),
                tag,
                commit: existing.commit.clone(),
                head: repository.head.clone(),
            });
        }
        plan.releases.push(Release {
            package: package.clone(),
            bump: state.last.is_some().then_some(state.bump).flatten(),
            previous: state.last,
            version: version.clone(),
            tag,
            causes: state.causes.into_iter().collect(),
            commits: state.commits,
            added: repository.added.iter().filter(|notes| notes.package == package.id).map(|notes| notes.markdown.clone()).collect(),
        });
    }
    let ids: Vec<(&str, &str)> = packages.ordered.iter().map(|package| (package.id.as_str(), package.name.as_str())).collect();
    plan.jobs = build::jobs(config, repository.forge, &ids, &plan.releases, &plan.unpublished)?;
    Ok(plan)
}

/// Refuses to start a package's versions afresh when the repository's plain version tags belong to nobody. That happens when a repository that released one thing gains a second package, which changes the default tag format.
fn check_unclaimed(config: &Config, history: &History<'_>, states: &BTreeMap<&str, State<'_>>) -> Result<(), PlanError> {
    let plain = TagFormat::known("v{version}");
    if states.values().any(|state| state.package.tag == plain) {
        return Ok(());
    }
    let Some(found) = history.last_release("", &plain, true) else { return Ok(()) };
    let configured = |package: &Package| {
        config.tag.is_some()
            || config.packages.iter().any(|(key, settings)| settings.tag.is_some() && (*key == package.id || *key == package.name))
    };
    match states.values().find(|state| state.last.is_none() && state.bump.is_some() && !configured(state.package)) {
        Some(state) => Err(PlanError::UnclaimedTags {
            package: state.package.id.clone(),
            example: state.package.tag.render(&state.package.tag_name, &Version::new(1, 0, 0)),
            found: found.tag,
        }),
        None => Ok(()),
    }
}

/// Leaves out every commit that a later one in the range undoes, together with the one that undoes it.
fn without_reverted(range: Vec<&Commit>) -> Vec<&Commit> {
    let mut dropped: HashSet<&str> = HashSet::new();
    for (index, commit) in range.iter().enumerate() {
        if dropped.contains(commit.id.as_str()) {
            continue;
        }
        let undone = match commit::reverted(&commit.message) {
            Some(id) => range.iter().find(|other| other.id.starts_with(id)).map(|undone| brought(&range, undone, &commit.message)),
            None => commit::reverted_header(&commit.message).and_then(|header| {
                let mut older = range.iter().skip(index + 1);
                older.find(|other| other.message.lines().next() == Some(header)).map(|undone| HashSet::from([undone.id.as_str()]))
            }),
        };
        if let Some(undone) = undone {
            dropped.insert(&commit.id);
            dropped.extend(undone);
        }
    }
    range.into_iter().filter(|commit| !dropped.contains(commit.id.as_str())).collect()
}

/// The commits that `undone` brought in: itself, and for a merge everything it merged. `revert` is the message that undoes it, which names the side that stays.
fn brought<'a>(range: &[&'a Commit], undone: &'a Commit, revert: &str) -> HashSet<&'a str> {
    let reach = |from: &'a str| {
        let mut pending = vec![from];
        let mut seen: HashSet<&'a str> = HashSet::new();
        while let Some(id) = pending.pop() {
            if let Some(commit) = range.iter().find(|commit| commit.id == id)
                && seen.insert(&commit.id)
            {
                pending.extend(commit.parents.iter().map(String::as_str));
            }
        }
        seen
    };
    let stays = undone.parents.iter().find(|parent| revert.contains(parent.as_str())).or(undone.parents.first());
    match stays {
        Some(stays) if undone.parents.len() > 1 => reach(&undone.id).difference(&reach(stays)).copied().collect(),
        _ => HashSet::from([undone.id.as_str()]),
    }
}

/// The bump that the commits in `range` call for in one package, and those that belong in its notes.
fn analyse(packages: &Packages, package: &Package, config: &Config, parser: &Parser, range: &[&Commit]) -> (Option<Bump>, Vec<Entry>) {
    let alone = packages.ordered.len() == 1;
    let mut bump = None;
    let mut entries = Vec::new();
    for commit in range {
        let Some(message) = parser.parse(&commit.message) else { continue };
        // A commit with no changes says what it is about only through its scope.
        let (releases, noted) = if commit.changes.is_empty() {
            let meant = alone || message.scope.as_deref().is_some_and(|scope| scope == package.name || scope == package.id);
            (meant, meant)
        } else {
            let touch = packages.touch(&package.id, &commit.changes);
            (touch.releases, touch.noted)
        };
        if releases {
            bump = bump.max(config.versioning.release(&message.kind, message.scope.as_deref(), message.breaking.is_some()).bump());
        }
        if noted {
            entries.push(Entry {
                id: commit.id.clone(),
                author: commit.author.clone(),
                references: commit::references(&commit.message),
                message,
            });
        }
    }
    (bump, entries)
}

/// Carries releases along dependencies and through groups until nothing changes. Bumps only grow, so this ends.
fn spread(packages: &Packages, states: &mut BTreeMap<&str, State<'_>>) {
    loop {
        let mut changed = false;
        for package in &packages.ordered {
            for (dependency, relation) in &package.dependencies {
                let Some(theirs) = states.get(dependency.as_str()).and_then(|state| state.bump) else { continue };
                let bump = if *relation == Relation::Bundles { theirs } else { Bump::Patch };
                if let Some(state) = states.get_mut(package.id.as_str()) {
                    changed |= state.raise(bump, Cause::Dependency { package: dependency.clone() });
                }
            }
        }
        for (name, group) in &packages.groups {
            let (sources, targets): (Vec<&String>, Vec<&String>) = match group {
                Group::Fixed { members, .. } => (members.iter().collect(), members.iter().collect()),
                Group::Linked { members } => {
                    let releasing: Vec<&String> =
                        members.iter().filter(|member| states.get(member.as_str()).is_some_and(|state| state.bump.is_some())).collect();
                    (releasing.clone(), releasing)
                }
                Group::Follows { leader, members } => {
                    let everyone: Vec<&String> = std::iter::once(leader).chain(members).collect();
                    (everyone.clone(), everyone)
                }
            };
            let largest = sources
                .into_iter()
                .filter_map(|member| Some((states.get(member.as_str())?.bump?, member)))
                .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(a.1)));
            let Some((bump, member)) = largest else { continue };
            for target in targets.into_iter().filter(|target| *target != member) {
                if let Some(state) = states.get_mut(target.as_str()).filter(|state| state.bump < Some(bump)) {
                    changed |= state.raise(bump, Cause::Group { name: name.clone(), member: member.clone() });
                }
            }
        }
        if !changed {
            return;
        }
    }
}

/// The next version of each releasing package, by id.
fn versions<'a>(
    config: &Config,
    place: Option<&Place<'_>>,
    groups: &BTreeMap<String, Group>,
    states: &BTreeMap<&'a str, State<'_>>,
    warnings: &mut Vec<String>,
) -> Result<BTreeMap<&'a str, Version>, PlanError> {
    let mut next = BTreeMap::new();
    let mut shared: BTreeMap<&str, Version> = BTreeMap::new();
    for (name, group) in groups {
        // The version of a group that follows a leader counts on from the leader alone.
        let counted: Vec<&State<'_>> = match group {
            Group::Follows { leader, .. } => states.get(leader.as_str()).into_iter().collect(),
            Group::Fixed { members, .. } | Group::Linked { members } => {
                members.iter().filter_map(|member| states.get(member.as_str())).collect()
            }
        };
        let Some(bump) = counted.iter().filter_map(|state| state.bump).max() else { continue };
        let last = counted.iter().filter_map(|state| state.last.as_ref()).map(|release| &release.version);
        let different: BTreeSet<&Version> = last.clone().collect();
        let version = match last.max() {
            Some(highest) => {
                let declared = counted.iter().filter_map(|state| state.package.version.as_ref()).max();
                following(config, place, highest, bump, declared, counted.iter().flat_map(|state| &state.tagged))?
            }
            None => counted
                .iter()
                .map(|state| first(config, place, state))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .max()
                .unwrap_or(Version::new(0, 1, 0)),
        };
        if let Group::Follows { leader, members } = group {
            let ahead = members.iter().find_map(|member| {
                let last = &states.get(member.as_str())?.last.as_ref()?.version;
                (*last >= version).then(|| (member.clone(), last.clone()))
            });
            if let Some((package, last)) = ahead {
                return Err(PlanError::AheadOfLeader {
                    package,
                    last: Box::new(last),
                    leader: leader.clone(),
                    group: name.clone(),
                    version: Box::new(version),
                });
            }
        }
        if different.len() > 1 && !matches!(group, Group::Linked { .. }) {
            let from = different.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
            warnings.push(format!(
                "the members of group `{name}` were last released at different versions ({from}); they all move to {version}"
            ));
        }
        shared.insert(name, version);
    }
    for (id, state) in states {
        let Some(bump) = state.bump else { continue };
        let version = match (state.package.group.as_deref().and_then(|group| shared.get(group)), &state.last) {
            (Some(version), _) => version.clone(),
            (None, Some(last)) => following(config, place, &last.version, bump, state.package.version.as_ref(), &state.tagged)?,
            (None, None) => first(config, place, state)?,
        };
        next.insert(*id, version);
    }
    Ok(next)
}

/// The version after `last`, where `tagged` are the versions that exist. Where no branch has a channel, a package that has only had prereleases stays on its channel for as long as its manifest, which declares `declared`, does.
fn following<'a>(
    config: &Config,
    place: Option<&Place<'_>>,
    last: &Version,
    bump: Bump,
    declared: Option<&Version>,
    tagged: impl IntoIterator<Item = &'a Version>,
) -> Result<Version, PlanError> {
    let next = version::apply(last, bump, &config.versioning.initial_development);
    if let Some(place) = place {
        return Ok(match &place.track.prerelease {
            Some(channel) => version::prerelease(&next, channel, tagged)?,
            None => next,
        });
    }
    match declared.filter(|_| !last.pre.is_empty()) {
        Some(declared) if declared > last => Ok(declared.clone()),
        Some(declared) if !declared.pre.is_empty() => {
            let channel = declared.pre.as_str().split('.').next().unwrap_or_default();
            Ok(version::prerelease(&next, channel, [last])?)
        }
        _ => Ok(next),
    }
}

/// The version of a package that has never been released, or that has had prereleases only and leaves them behind on this branch.
fn first(config: &Config, place: Option<&Place<'_>>, state: &State<'_>) -> Result<Version, PlanError> {
    let Some(place) = place else { return initial(config, state) };
    let version = version::finished(&state.leading.clone().map_or_else(|| initial(config, state), Ok)?);
    Ok(match &place.track.prerelease {
        Some(channel) => version::prerelease(&version, channel, &state.tagged)?,
        None => version,
    })
}

/// The version that the configuration gives a package to start with.
fn initial(config: &Config, state: &State<'_>) -> Result<Version, PlanError> {
    let unset = Version::new(0, 0, 0);
    match &config.versioning.first_release {
        FirstRelease::Version(version) => Ok(version.clone()),
        FirstRelease::Manifest => Ok(state.package.version.clone().filter(|version| *version != unset).unwrap_or(Version::new(0, 1, 0))),
        FirstRelease::Baseline => Err(PlanError::NoBaseline {
            package: state.package.id.clone(),
            example: state.package.tag.render(&state.package.tag_name, &Version::new(0, 1, 0)),
        }),
    }
}
