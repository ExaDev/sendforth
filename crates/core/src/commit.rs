//! Commits and the conventional commit messages they carry.

use crate::config::CommitSettings;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One commit reachable from the head being planned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Commit {
    /// The full object id.
    pub id: String,
    /// The parents' object ids, first parent first.
    pub parents: Vec<String>,
    /// The whole message, subject first.
    pub message: String,
    /// The author's name.
    pub author: String,
    /// The committer date, in seconds since the Unix epoch.
    pub time: i64,
    /// What changed relative to the first parent. A rename is a removal and an addition.
    pub changes: Vec<Change>,
}

/// One path a commit changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    /// The path from the repository's root, `/`-separated.
    pub path: String,
    /// For a manifest whose verdict depends on its content, the text before the commit. Absent when the commit added it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// For a manifest whose verdict depends on its content, the text after the commit. Absent when the commit removed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// A conventional commit message, taken apart.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Message {
    /// The type, lower-cased.
    pub kind: String,
    /// The scope, when the header has one.
    pub scope: Option<String>,
    /// The header's description.
    pub description: String,
    /// What breaks, when the commit is a breaking change. The header's description when only a `!` marks it.
    pub breaking: Option<String>,
}

/// A header pattern that cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum HeaderPatternError {
    /// The pattern is not a regular expression.
    #[error("commits.header_pattern is not a valid regular expression: {0}")]
    Regex(#[from] regex::Error),
    /// The pattern lacks a group every header needs.
    #[error("commits.header_pattern has no `{0}` group; it needs `type` and `description`, and may have `scope` and `breaking`")]
    MissingGroup(&'static str),
}

/// Reads conventional commit messages under one repository's settings.
#[derive(Debug)]
pub struct Parser {
    header: Option<Regex>,
    breaking_keywords: Vec<String>,
}

impl Parser {
    /// Compiles the settings.
    ///
    /// # Errors
    ///
    /// Fails when the custom header pattern does not compile or lacks a `type` or `description` group.
    pub fn new(settings: &CommitSettings) -> Result<Self, HeaderPatternError> {
        let header = settings.header_pattern.as_deref().map(Regex::new).transpose()?;
        if let Some(pattern) = &header {
            for group in ["type", "description"] {
                if !pattern.capture_names().flatten().any(|name| name == group) {
                    return Err(HeaderPatternError::MissingGroup(group));
                }
            }
        }
        Ok(Self { header, breaking_keywords: settings.breaking_keywords.clone() })
    }

    /// Takes `message` apart, or returns `None` when its header is not conventional. The message `git revert` writes is read as type `revert` with the undone header as its description, and the one it writes when it undoes such a commit as the first commit's own.
    #[must_use]
    pub fn parse(&self, message: &str) -> Option<Message> {
        let message = message.trim_start();
        let (header, body) = message.split_once('\n').unwrap_or((message, ""));
        let (kind, scope, bang, description) =
            self.header(header.trim_end()).or_else(|| undone_header(message)).or_else(|| self.reapplied_header(message))?;
        let breaking = self.breaking_note(body).or_else(|| bang.then(|| description.clone()));
        Some(Message { kind: kind.to_lowercase(), scope, description, breaking })
    }

    /// The type, scope, breaking mark and description of a header.
    fn header(&self, header: &str) -> Option<(String, Option<String>, bool, String)> {
        match &self.header {
            Some(pattern) => {
                let captures = pattern.captures(header)?;
                let group = |name| captures.name(name).map(|found| found.as_str().trim().to_owned()).filter(|text| !text.is_empty());
                Some((group("type")?, group("scope"), group("breaking").is_some(), group("description")?))
            }
            None => {
                let commit = git_conventional::Commit::parse(header).ok()?;
                Some((
                    commit.type_().to_string(),
                    commit.scope().map(|scope| scope.to_string()),
                    commit.breaking(),
                    commit.description().to_owned(),
                ))
            }
        }
    }

    /// The header that a message written by reverting a revert brings back.
    fn reapplied_header(&self, message: &str) -> Option<(String, Option<String>, bool, String)> {
        self.header(quoted(message, "Reapply")?)
    }

    /// The text after a breaking change keyword at the start of a line, up to the next blank line. The keyword's case does not matter, and it may follow the `*` that a squashed merge puts before each commit.
    fn breaking_note(&self, body: &str) -> Option<String> {
        let mut lines = body.lines();
        let first = lines.by_ref().find_map(|line| {
            let line = line.strip_prefix('*').map_or(line, str::trim_start);
            self.breaking_keywords.iter().find_map(|keyword| {
                let (start, rest) = line.split_at_checked(keyword.len())?;
                start.eq_ignore_ascii_case(keyword).then(|| rest.strip_prefix(':').map(str::trim))?
            })
        })?;
        let rest = lines.take_while(|line| !line.trim().is_empty()).map(str::trim);
        Some(std::iter::once(first).chain(rest).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" "))
    }
}

/// The header that a message written by `git revert` undoes, as the parts of a `revert` header.
fn undone_header(message: &str) -> Option<(String, Option<String>, bool, String)> {
    Some(("revert".to_owned(), None, false, reverted_header(message)?.to_owned()))
}

/// The header between quotes after `word`, in a message that git or a forge wrote. A person's own `Revert "x"` says neither which commit nor which pull request it undoes, and is not one.
fn quoted<'a>(message: &'a str, word: &str) -> Option<&'a str> {
    let first = message.lines().next()?.trim_end();
    let (header, after) = first.strip_prefix(word)?.strip_prefix(" \"")?.rsplit_once('"')?;
    let squashed = after.trim_start().strip_prefix("(#").is_some_and(|rest| rest.ends_with(')'));
    (squashed || reverted(message).is_some()).then_some(header)
}

/// The header of the commit that `Revert "header" (#5)` undoes. A forge that squashes such a pull request keeps no commit id in the message.
#[must_use]
pub fn reverted_header(message: &str) -> Option<&str> {
    quoted(message, "Revert")
}

/// The object id a commit made by `git revert` undoes. Abbreviated ids are returned as written.
#[must_use]
pub fn reverted(message: &str) -> Option<&str> {
    // Another commit may well talk about a revert in its body.
    let word = message.lines().next()?.split(|character: char| !character.is_ascii_alphabetic()).next()?;
    if !word.eq_ignore_ascii_case("revert") && word != "Reapply" {
        return None;
    }
    let (_, rest) = message.split_once("This reverts commit ")?;
    let end = rest.find(|character: char| !character.is_ascii_hexdigit()).unwrap_or(rest.len());
    rest.get(..end).filter(|id| id.len() >= 7)
}

/// The issue and pull request numbers of this repository that `message` mentions as `#123`, in order and without repeats. A reference to another repository, `owner/repo#123`, is not one of them.
#[must_use]
pub fn references(message: &str) -> Vec<u64> {
    let mut found = Vec::new();
    let mut before = None;
    for (index, character) in message.char_indices() {
        if character == '#'
            && !before.is_some_and(|previous: char| previous.is_alphanumeric() || matches!(previous, '/' | '-' | '_' | '.' | '&'))
        {
            let digits: String = message.get(index + 1..).unwrap_or_default().chars().take_while(char::is_ascii_digit).collect();
            if let Ok(number) = digits.parse::<u64>()
                && number > 0
                && !found.contains(&number)
            {
                found.push(number);
            }
        }
        before = Some(character);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(message: &str) -> Option<Message> {
        Parser::new(&CommitSettings::default()).unwrap().parse(message)
    }

    #[test]
    fn reads_type_scope_and_description() {
        let message = parse("Feat(parser): read arrays\n\nbody").unwrap();
        assert_eq!((message.kind.as_str(), message.scope.as_deref()), ("feat", Some("parser")));
        assert_eq!((message.description.as_str(), message.breaking), ("read arrays", None));
        assert_eq!(parse("Merge branch 'main'"), None);
        assert_eq!(parse("v1.0.0"), None);
    }

    #[test]
    fn finds_a_breaking_change_in_the_header_or_the_body() {
        assert_eq!(parse("feat!: drop v1").unwrap().breaking.as_deref(), Some("drop v1"));
        let footer = parse("fix: a\n\nwhy\n\nBREAKING CHANGE: the flag\nis gone\n\nRefs: #1").unwrap();
        assert_eq!(footer.breaking.as_deref(), Some("the flag is gone"));
        assert!(parse("fix: a\n\nBREAKING-CHANGE: b").unwrap().breaking.is_some());
        assert!(parse("fix: a\n\n* breaking change: b").unwrap().breaking.is_some());
        assert!(parse("fix: a\n\nnot a BREAKING CHANGE: b").unwrap().breaking.is_none());
        assert!(parse("fix: a\n\nBREAKING CHANGE without a colon").unwrap().breaking.is_none());
    }

    #[test]
    fn a_custom_header_pattern_and_keywords_replace_the_defaults() {
        let settings = CommitSettings {
            header_pattern: Some(r"^\[(?<type>\w+)\](?<breaking>!)? (?<description>.+)$".to_owned()),
            breaking_keywords: vec!["INCOMPATIBLE".to_owned()],
            ..CommitSettings::default()
        };
        let parser = Parser::new(&settings).unwrap();
        assert_eq!(parser.parse("[fix] a thing").unwrap().kind, "fix");
        assert!(parser.parse("[fix]! a thing").unwrap().breaking.is_some());
        assert_eq!(parser.parse("[fix] a\n\nINCOMPATIBLE: b").unwrap().breaking.as_deref(), Some("b"));
        assert_eq!(parser.parse("fix: a thing"), None);
        let missing = CommitSettings { header_pattern: Some("^(?<type>.+)$".to_owned()), ..CommitSettings::default() };
        assert!(matches!(Parser::new(&missing), Err(HeaderPatternError::MissingGroup("description"))));
    }

    #[test]
    fn finds_the_commit_a_revert_undoes() {
        assert_eq!(reverted("Revert \"feat: a\"\n\nThis reverts commit 0123456789abcdef."), Some("0123456789abcdef"));
        assert_eq!(reverted("fix: a"), None);
        let revert = parse("Revert \"feat(a): b\"\n\nThis reverts commit 0123456789abcdef.").unwrap();
        assert_eq!((revert.kind.as_str(), revert.description.as_str()), ("revert", "feat(a): b"));
        assert_eq!(parse("Revert \"feat(a): b\""), None);
        assert_eq!(parse("Revert \"feat(a): b (#4)\" (#5)").unwrap().kind, "revert");
        assert_eq!(reverted("feat: a\n\nThis reverts commit 0123456789abcdef in part."), None);
        assert_eq!(reverted("revert: feat a\n\nThis reverts commit 0123456789abcdef."), Some("0123456789abcdef"));
        let again = parse("Reapply \"feat(a): b\"\n\nThis reverts commit 0123456789abcdef.").unwrap();
        assert_eq!((again.kind.as_str(), again.description.as_str()), ("feat", "b"));
    }

    #[test]
    fn finds_references_to_this_repository_only() {
        assert_eq!(references("fix: a (#12)\n\nFixes #7, refs other/repo#9 and #12"), [12, 7]);
        assert!(references("see https://example.com/x#4 &#39; #0").is_empty());
    }
}
