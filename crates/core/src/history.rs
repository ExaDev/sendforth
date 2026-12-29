//! The commit graph: which commits a release has not yet covered, and which release came last.

use crate::commit::Commit;
use crate::tag::TagFormat;
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A commit's place in the graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    /// The full object id.
    pub id: String,
    /// The parents' object ids.
    pub parents: Vec<String>,
}

/// A tag and the commit it leads to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Tag {
    /// The tag's name, without `refs/tags/`.
    pub name: String,
    /// The full object id of the commit, with an annotated tag resolved.
    pub commit: String,
    /// The commit that the release was planned at, where sendforth made the tag. It differs from the other one when a release commit is in between.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned: Option<String>,
    /// The channel that the release was made for, where sendforth made the tag on a branch that has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
}

/// The last release of one package.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Released {
    /// The version.
    pub version: Version,
    /// The tag that marks it.
    pub tag: String,
    /// The commit the tag leads to.
    pub commit: String,
}

/// A commit whose details were needed and not supplied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("commit {0} is part of the history to release, but its message and changes were not supplied; the clone may be shallow")]
pub struct MissingCommit(pub String);

/// The commits reachable from one head.
#[derive(Debug)]
pub struct History<'a> {
    head: &'a str,
    /// Every reachable commit, newest first, as the graph lists them.
    nodes: Vec<&'a Node>,
    parents: HashMap<&'a str, &'a [String]>,
    tags: Vec<&'a Tag>,
}

impl<'a> History<'a> {
    /// Reads `graph`, which must hold every commit reachable from `head`, newest first, and may hold others.
    #[must_use]
    pub fn new(head: &'a str, graph: &'a [Node], tags: &'a [Tag]) -> Self {
        let mut history = Self {
            head,
            nodes: Vec::new(),
            parents: graph.iter().map(|node| (node.id.as_str(), node.parents.as_slice())).collect(),
            tags: Vec::new(),
        };
        let reachable = history.ancestors([head]);
        history.nodes = graph.iter().filter(|node| reachable.contains(node.id.as_str())).collect();
        history.tags = tags.iter().filter(|tag| reachable.contains(tag.commit.as_str())).collect();
        history
    }

    /// The commits reachable from `from`, themselves included.
    pub(crate) fn ancestors<'b>(&self, from: impl IntoIterator<Item = &'b str>) -> HashSet<&'b str>
    where
        'a: 'b,
    {
        let mut pending: Vec<&'b str> = from.into_iter().collect();
        let mut seen: HashSet<&'b str> = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                pending.extend(self.parents.get(id).into_iter().flat_map(|parents| parents.iter()).map(String::as_str));
            }
        }
        seen
    }

    /// Whether the graph holds this commit, reachable from the head or not.
    pub(crate) fn knows(&self, id: &str) -> bool {
        self.parents.contains_key(id)
    }

    /// The head the history is read from.
    #[must_use]
    pub const fn head(&self) -> &'a str {
        self.head
    }

    /// The highest version of `name` among the reachable tags in `format`. A prerelease counts only when `prereleases` holds.
    #[must_use]
    pub fn last_release(&self, name: &str, format: &TagFormat, prereleases: bool) -> Option<Released> {
        self.releases(name, format).filter(|release| prereleases || release.version.pre.is_empty()).max_by(|a, b| a.version.cmp(&b.version))
    }

    /// The release that the next one counts on from: the highest full version, or the highest prerelease of a package that has nothing else.
    #[must_use]
    pub fn base(&self, name: &str, format: &TagFormat) -> Option<Released> {
        self.last_release(name, format, false).or_else(|| self.last_release(name, format, true))
    }

    /// Every reachable release of `name` in `format`.
    pub fn releases<'b>(&'b self, name: &'b str, format: &'b TagFormat) -> impl Iterator<Item = Released> + 'b {
        self.tags.iter().filter_map(move |tag| {
            Some(Released { version: format.parse(name, &tag.name)?, tag: tag.name.clone(), commit: tag.commit.clone() })
        })
    }

    /// The ids of the commits reachable from the head and not from `release`, newest first. Every reachable commit when there is no release.
    #[must_use]
    pub fn since(&self, release: Option<&str>) -> Vec<&'a str> {
        let released = self.ancestors(release);
        self.nodes.iter().map(|node| node.id.as_str()).filter(|id| !released.contains(id)).collect()
    }
}

/// Commits by id.
#[derive(Debug)]
pub struct Commits<'a>(HashMap<&'a str, &'a Commit>);

impl<'a> Commits<'a> {
    /// Indexes `commits`.
    #[must_use]
    pub fn new(commits: &'a [Commit]) -> Self {
        Self(commits.iter().map(|commit| (commit.id.as_str(), commit)).collect())
    }

    /// The commit with this id.
    ///
    /// # Errors
    ///
    /// Fails when its details were not supplied.
    pub fn get(&self, id: &str) -> Result<&'a Commit, MissingCommit> {
        self.0.get(id).copied().ok_or_else(|| MissingCommit(id.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, parents: &[&str]) -> Node {
        Node { id: id.to_owned(), parents: parents.iter().map(|&parent| parent.to_owned()).collect() }
    }

    fn tag(name: &str, commit: &str) -> Tag {
        Tag { name: name.to_owned(), commit: commit.to_owned(), planned: None, channel: None }
    }

    fn format(text: &str) -> TagFormat {
        TagFormat::try_from(text.to_owned()).unwrap()
    }

    /// a - b - d - e(head), with c merged at d, and f on another branch.
    fn graph() -> Vec<Node> {
        vec![node("e", &["d"]), node("f", &["b"]), node("d", &["b", "c"]), node("c", &["a"]), node("b", &["a"]), node("a", &[])]
    }

    #[test]
    fn a_release_covers_what_its_tag_reaches() {
        let graph = graph();
        let history = History::new("e", &graph, &[]);
        assert_eq!(history.since(Some("b")), ["e", "d", "c"]);
        assert_eq!(history.since(Some("e")), [""; 0]);
        assert_eq!(history.since(None), ["e", "d", "c", "b", "a"]);
    }

    #[test]
    fn the_last_release_is_the_highest_reachable_version() {
        let graph = graph();
        let tags = [tag("v1.9.0", "a"), tag("v1.10.0", "b"), tag("v2.0.0", "f"), tag("v1.11.0-beta.1", "d"), tag("core-v5.0.0", "d")];
        let history = History::new("e", &graph, &tags);
        assert_eq!(history.last_release("x", &format("v{version}"), false).unwrap().tag, "v1.10.0");
        assert_eq!(history.last_release("x", &format("v{version}"), true).unwrap().tag, "v1.11.0-beta.1");
        assert_eq!(history.last_release("core", &format("{name}-v{version}"), false).unwrap().version, Version::new(5, 0, 0));
        assert_eq!(history.last_release("other", &format("{name}-v{version}"), false), None);
    }
}
