//! The actions and reusable workflows of other repositories that workflow files use, and the tags that name their versions.

use crate::document::{Document, DocumentError, Node};
use regex::Regex;
use semver::Version;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::LazyLock;

/// One use of another repository's action or workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    /// The repository, as `owner/name`.
    pub repository: String,
    /// The tag, branch or commit.
    pub reference: String,
    /// The first word of the comment behind it, which names the version of a commit.
    pub comment: Option<String>,
    reference_at: Range<usize>,
    comment_at: Option<Range<usize>>,
}

/// Whether the file at `path` can use actions.
#[must_use]
pub fn is_read(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let is_yaml = path.ends_with(".yml") || path.ends_with(".yaml");
    is_yaml && (path.starts_with(".github/workflows/") || matches!(name, "action.yml" | "action.yaml"))
}

/// Whether `reference` is the id of a commit.
#[must_use]
pub fn is_commit(reference: &str) -> bool {
    matches!(reference.len(), 40 | 64) && reference.chars().all(|c| c.is_ascii_hexdigit())
}

/// Every use in a workflow or action file. One of the repository's own files, or of a container image, has no version to update.
///
/// # Errors
///
/// Fails when the file does not parse.
pub fn uses(path: &str, text: &str) -> Result<Vec<Use>, DocumentError> {
    static LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#"(?m)^[ \t]*(?:-[ \t]+)?uses:[ \t]*["']?(?P<used>[^\s"'#@]+)@(?P<reference>[^\s"'#]+)["']?(?:[ \t]+#[ \t]*(?P<comment>[^\s]+))?"#)
            .ok()
    });
    // The text of a script can hold a line that looks like a use, so only what the parser finds is one.
    let document = Document::read(path, text)?;
    let mut real = BTreeSet::new();
    let mut pending: Vec<&Node> = vec![document.root()];
    while let Some(node) = pending.pop() {
        for (key, child) in node.entries() {
            if key == "uses" {
                real.extend(document.scalar(child));
            }
            pending.push(child);
        }
    }
    let found = LINE.iter().flat_map(|line| line.captures_iter(text)).filter_map(|line| {
        let (used, reference) = (line.name("used")?, line.name("reference")?);
        if !real.contains(format!("{}@{}", used.as_str(), reference.as_str()).as_str()) || used.as_str().starts_with('.') {
            return None;
        }
        let mut parts = used.as_str().split('/');
        let repository = format!("{}/{}", parts.next().filter(|owner| !owner.contains(':'))?, parts.next()?);
        let comment = line.name("comment");
        Some(Use {
            repository,
            reference: reference.as_str().to_owned(),
            comment: comment.map(|comment| comment.as_str().to_owned()),
            reference_at: reference.range(),
            comment_at: comment.map(|comment| comment.range()),
        })
    });
    Ok(found.collect())
}

/// What a use changes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The new reference.
    pub reference: String,
    /// The tag to name behind a commit.
    pub comment: Option<String>,
}

/// The text with each use that `target` gives a new reference moved to it.
#[must_use]
pub fn rewrite(text: &str, uses: &[Use], target: &dyn Fn(&Use) -> Option<Target>) -> String {
    let mut text = text.to_owned();
    for (used, new) in uses.iter().rev().filter_map(|used| Some((used, target(used)?))) {
        // The comment stands behind the reference, so it is changed first.
        match (&used.comment_at, new.comment) {
            (Some(at), Some(tag)) if used.comment.as_deref().is_some_and(|comment| tagged(comment).is_some()) => {
                text.replace_range(at.clone(), &tag);
            }
            (Some(at), Some(tag)) => text.insert_str(at.start, &format!("{tag} ")),
            (None, Some(tag)) => {
                let end = used.reference_at.end;
                let quote = text.get(end..).is_some_and(|rest| rest.starts_with(['"', '\'']));
                text.insert_str(end + usize::from(quote), &format!(" # {tag}"));
            }
            (_, None) => {}
        }
        text.replace_range(used.reference_at.clone(), &new.reference);
    }
    text
}

/// A tag that names a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged {
    /// What stands before the numbers, such as `v`.
    pub prefix: String,
    /// The version, with zeros for the parts that the tag leaves out.
    pub version: Version,
    /// How many of the three numbers the tag has. One with fewer than three usually moves.
    pub parts: usize,
}

/// Reads a tag such as `v4`, `4.1.0` or `name-v4.1.0`.
#[must_use]
pub fn tagged(tag: &str) -> Option<Tagged> {
    let tag = tag.strip_prefix("tag=").unwrap_or(tag);
    // A prerelease holds digits too, so the version starts at the first number that everything after it belongs to.
    let starts = tag.char_indices().filter(|(at, c)| {
        c.is_ascii_digit() && !tag.get(..*at).is_some_and(|before| before.ends_with(|c: char| c.is_ascii_digit() || c == '.'))
    });
    starts.into_iter().find_map(|(at, _)| {
        let (prefix, rest) = tag.split_at(at);
        let end = rest.find(['-', '+']).unwrap_or(rest.len());
        let (numbers, more) = rest.split_at(end);
        let parts = numbers.split('.').count();
        let is_number = numbers.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
        if !is_number || parts > 3 || (parts < 3 && !more.is_empty()) {
            return None;
        }
        let version = Version::parse(&format!("{numbers}{}{more}", ".0".repeat(3 - parts))).ok()?;
        Some(Tagged { prefix: prefix.to_owned(), version, parts })
    })
}

/// The tags of a repository, each with its commit.
pub type Tags = BTreeMap<String, String>;

/// What a reference to a repository means today.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    /// The tag it names or leads to.
    pub tag: String,
    /// The most exact version that has the tag's commit.
    pub version: Version,
    /// Whether the commit is not the one that the version beside it has.
    pub mismatched: bool,
}

/// Which version `reference`, with this comment behind it, stands for. `None` for a branch or a commit that no tag names.
#[must_use]
pub fn standing(tags: &Tags, reference: &str, comment: Option<&str>) -> Option<Standing> {
    let exact = |commit: &str, like: Option<&Tagged>| {
        let same = tags.iter().filter(|(_, other)| *other == commit).filter_map(|(name, _)| Some((name, tagged(name)?)));
        same.filter(|(_, found)| like.is_none_or(|like| like.prefix == found.prefix))
            .max_by_key(|(_, found)| (found.parts, found.version.clone()))
    };
    if !is_commit(reference) {
        let named = tagged(reference)?;
        let commit = tags.get(reference)?;
        let version = exact(commit, Some(&named)).map_or(named.version, |(_, found)| found.version);
        return Some(Standing { tag: reference.to_owned(), version, mismatched: false });
    }
    let comment = comment.map(|comment| comment.strip_prefix("tag=").unwrap_or(comment));
    if let Some((comment, named)) = comment.and_then(|comment| Some((comment, tagged(comment)?))) {
        let mismatched = tags.get(comment).is_some_and(|commit| commit != reference) && named.parts == 3;
        // The comment can name a tag that moves, and then the commit says which version it was.
        let version = exact(reference, Some(&named)).map_or(named.version, |(_, found)| found.version);
        return Some(Standing { tag: comment.to_owned(), version, mismatched });
    }
    exact(reference, None).map(|(name, found)| Standing { tag: name.clone(), version: found.version, mismatched: false })
}

/// The versions that a repository offers in place of `tag`, which are those of tags with the same prefix. Tags with fewer numbers count only when no tag has three.
#[must_use]
pub fn offered(tags: &Tags, tag: &str) -> Vec<Version> {
    let Some(like) = tagged(tag) else { return Vec::new() };
    let same: Vec<Tagged> = tags.keys().filter_map(|name| tagged(name)).filter(|found| found.prefix == like.prefix).collect();
    let most = same.iter().map(|found| found.parts).max().unwrap_or_default();
    same.into_iter().filter(|found| found.parts == most).map(|found| found.version).collect()
}

/// The tag for `version` that is written as `tag` is, with its commit. `exact` asks for the one with the most numbers, for a comment behind a commit, and otherwise it has as many as `tag` when there is one.
#[must_use]
pub fn tag_for(tags: &Tags, tag: &str, version: &Version, exact: bool) -> Option<(String, String)> {
    let like = tagged(tag)?;
    let short = |found: &Tagged| match found.parts {
        1 => found.version.major == version.major,
        2 => (found.version.major, found.version.minor) == (version.major, version.minor),
        _ => found.version == *version,
    };
    let same =
        || tags.iter().filter_map(|(name, commit)| Some((name, commit, tagged(name)?))).filter(|(.., found)| found.prefix == like.prefix);
    let whole = same().filter(|(.., found)| found.version == *version).max_by_key(|(.., found)| found.parts)?;
    // A short tag is a stand-in only while it leads to the version.
    let written = same().find(|(_, commit, found)| !exact && found.parts == like.parts && short(found) && *commit == whole.1);
    let (name, commit, _) = written.unwrap_or(whole);
    Some((name.clone(), commit.clone()))
}
