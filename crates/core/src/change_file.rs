//! Change files: Markdown files in `.changeset` that say which packages a change releases and what it means to their users.
//!
//! changesets, knope and monochange all read this directory, and this reads what each of them writes: names with a bump, names with a type of the author's own, and names with a table of settings.

use crate::config::{Level, Versioning};
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The directory that holds change files.
pub const DIRECTORY: &str = ".changeset";

/// Documents that live in the directory and describe no change.
const DOCUMENTS: &[&str] = &["README.md", "AGENTS.md", "CLAUDE.md", "GEMINI.md"];

/// Whether `path` is that of a change file. changesets also keeps some in a directory named `pre`.
#[must_use]
pub fn is_change_file(path: &str) -> bool {
    let Some(name) = path.strip_prefix(DIRECTORY).and_then(|rest| rest.strip_prefix('/')) else { return false };
    let name = name.strip_prefix("pre/").unwrap_or(name);
    name.ends_with(".md")
        && !name.starts_with('.')
        && !name.contains('/')
        && !DOCUMENTS.iter().any(|other| name.eq_ignore_ascii_case(other))
}

/// What is wrong with a change file.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{file} is not a change file: {problem}")]
pub struct ChangeFileError {
    file: String,
    problem: String,
}

/// One change, as its author describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeFile {
    /// What it means to each package or group that it names.
    pub targets: BTreeMap<String, Effect>,
    /// The first line of the description, without the marks of a heading.
    pub summary: String,
    /// The rest of the description.
    pub details: Option<String>,
}

/// What a change means to one package.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Effect {
    /// What it releases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bump: Option<Level>,
    /// The version to release, when the author chose one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,
    /// The type, which decides the section of the notes as a commit's does.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The packages whose releases are no reason to release this one, because this file says what they mean to it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caused_by: Vec<String>,
}

impl Effect {
    /// Reads the one word that stands for a whole effect.
    fn word(word: &str) -> Self {
        let bump = match word {
            "none" => Some(Level::None),
            "patch" => Some(Level::Patch),
            "minor" => Some(Level::Minor),
            "major" => Some(Level::Major),
            _ => None,
        };
        Self { kind: bump.is_none().then(|| word.to_owned()), bump, ..Self::default() }
    }

    /// What the change releases. A type that no setting names releases a patch, as in knope, because its author wrote a file about it.
    #[must_use]
    pub fn level(&self, versioning: &Versioning) -> Level {
        self.bump.unwrap_or_else(|| match &self.kind {
            Some(kind) if versioning.names(kind) => versioning.release(kind, None, false),
            _ => Level::Patch,
        })
    }
}

/// Reads a change file.
///
/// # Errors
///
/// Fails when the file does not start with a table between two lines of `---`, or the table holds something else than packages and what the change means to them.
pub fn parse(file: &str, text: &str) -> Result<ChangeFile, ChangeFileError> {
    let failed = |problem: String| ChangeFileError { file: file.to_owned(), problem };
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let head = text.trim_start().strip_prefix("---\n");
    let head =
        head.ok_or_else(|| failed("it does not start with a line of `---`, a line such as `package: minor` and another `---`".to_owned()))?;
    let (table, body) = head
        .split_once("\n---\n")
        .or_else(|| head.strip_suffix("\n---").map(|table| (table, "")))
        .or_else(|| head.strip_prefix("---").map(|body| ("", body)))
        .ok_or_else(|| failed("no line of `---` ends its table".to_owned()))?;
    let targets = match words(table) {
        Some(targets) => targets,
        None => settings(table).map_err(failed)?,
    };
    let mut lines = body.trim().splitn(2, '\n');
    let summary = lines.next().unwrap_or_default().trim_start_matches('#').trim().to_owned();
    let details = lines.next().map(str::trim).filter(|details| !details.is_empty()).map(str::to_owned);
    Ok(ChangeFile { targets, summary, details })
}

/// The table when each line is a name and one word, or `None` when it is anything else. knope writes names that YAML would not take without quotes.
fn words(table: &str) -> Option<BTreeMap<String, Effect>> {
    let unquoted = |text: &str| {
        let text = text.trim();
        let inside = |quote: char| text.strip_prefix(quote)?.strip_suffix(quote).map(str::to_owned);
        inside('"').or_else(|| inside('\'')).unwrap_or_else(|| text.to_owned())
    };
    let mut targets = BTreeMap::new();
    for line in table.lines().filter(|line| !line.trim().is_empty()) {
        let (name, word) = line.rsplit_once(':')?;
        let (name, word) = (unquoted(name), unquoted(word));
        let is_word = !word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
        if line.starts_with(char::is_whitespace) || name.is_empty() || name == "_" || !is_word {
            return None;
        }
        targets.insert(name, Effect::word(&word));
    }
    Some(targets)
}

/// The table when it is any other YAML.
fn settings(table: &str) -> Result<BTreeMap<String, Effect>, String> {
    let table: BTreeMap<String, Value> = serde_saphyr::from_str(table).map_err(|error| format!("its table is not YAML: {error}"))?;
    let mut targets = BTreeMap::new();
    // changesets keeps what is about the file itself, and no package, under this name.
    for (name, value) in table.into_iter().filter(|(name, _)| name != "_") {
        let effect = match value {
            Value::String(word) => Effect::word(&word),
            other => serde_json::from_value(other).map_err(|error| format!("`{name}`: {error}"))?,
        };
        targets.insert(name, effect);
    }
    Ok(targets)
}

/// The text of a change file.
///
/// # Errors
///
/// Fails when a name or setting cannot be written.
pub fn write(change: &ChangeFile) -> Result<String, serde_json::Error> {
    let mut text = "---\n".to_owned();
    for (name, effect) in &change.targets {
        let word = match (effect.bump, &effect.kind) {
            (Some(bump), None) if effect.version.is_none() && effect.caused_by.is_empty() => serde_json::to_string(&bump)?.replace('"', ""),
            (None, Some(kind)) if effect.version.is_none() && effect.caused_by.is_empty() => serde_json::to_string(kind)?,
            // YAML holds JSON, so the settings are on one line.
            _ => serde_json::to_string(effect)?,
        };
        text.push_str(&format!("{}: {word}\n", serde_json::to_string(name)?));
    }
    text.push_str(&format!("---\n\n{}\n", change.summary));
    if let Some(details) = &change.details {
        text.push_str(&format!("\n{details}\n"));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effects(table: &str) -> Vec<(String, Effect)> {
        parse("a.md", &format!("---\n{table}\n---\n\ntext\n")).unwrap_or_else(|error| panic!("{error}")).targets.into_iter().collect()
    }

    #[test]
    fn only_descriptions_of_changes_are_change_files() {
        for path in [".changeset/a.md", ".changeset/pre/a.md"] {
            assert!(is_change_file(path), "{path}");
        }
        for path in [".changeset/README.md", ".changeset/config.json", ".changeset/x/a.md", "a/.changeset/a.md", ".changeset/.a.md"] {
            assert!(!is_change_file(path), "{path}");
        }
    }

    #[test]
    fn each_tools_files_are_read() {
        let bump = |level| Effect { bump: Some(level), ..Effect::default() };
        // changesets
        assert_eq!(
            effects("\"@scope/a\": minor\n'b': none\n_:\n  pr: 4"),
            [("@scope/a".to_owned(), bump(Level::Minor)), ("b".to_owned(), bump(Level::None))]
        );
        // knope
        let poem = Effect { kind: Some("poem".to_owned()), ..Effect::default() };
        assert_eq!(
            effects("@scope/a: poem\ndefault: major"),
            [("@scope/a".to_owned(), poem.clone()), ("default".to_owned(), bump(Level::Major))]
        );
        assert_eq!(poem.level(&Versioning::default()), Level::Patch);
        // monochange
        let table = "core:\n  bump: major\n  version: \"2.0.0\"\n  type: security\n  caused_by: [\"base\"]\n\"npm:x\": docs";
        let all = effects(table);
        assert_eq!(all[0].1.version, Some(Version::new(2, 0, 0)));
        assert_eq!((all[0].1.kind.as_deref(), all[0].1.caused_by.as_slice()), (Some("security"), &["base".to_owned()][..]));
        assert_eq!((all[1].0.as_str(), all[1].1.kind.as_deref()), ("npm:x", Some("docs")));
    }

    #[test]
    fn the_first_line_is_the_summary_and_the_rest_the_details() {
        let change = parse("a.md", "---\r\na: patch\r\n---\r\n\r\n#### Rotate keys\r\n\r\nBefore the window\r\ncloses.\r\n").unwrap();
        assert_eq!((change.summary.as_str(), change.details.as_deref()), ("Rotate keys", Some("Before the window\ncloses.")));
        assert_eq!(parse("a.md", "---\n---\n").unwrap().targets.len(), 0);
        for wrong in ["text", "---\na: patch\n", "---\na: {bum: patch}\n---\n", "---\na: [1]\n---\n"] {
            assert!(parse("a.md", wrong).unwrap_err().to_string().starts_with("a.md is not a change file"), "{wrong}");
        }
    }

    #[test]
    fn what_is_written_is_read_back() {
        let effect = |bump, kind: Option<&str>| Effect { bump, kind: kind.map(str::to_owned), ..Effect::default() };
        let targets = [
            ("@scope/a".to_owned(), effect(Some(Level::Minor), None)),
            ("b".to_owned(), effect(None, Some("docs"))),
            ("c".to_owned(), effect(Some(Level::None), Some("docs"))),
        ];
        let change = ChangeFile { targets: targets.into(), summary: "Say \"more\"".to_owned(), details: Some("- one\n- two".to_owned()) };
        let text = write(&change).unwrap();
        assert!(text.starts_with("---\n\"@scope/a\": minor\n\"b\": \"docs\"\n"), "{text}");
        assert_eq!(parse("a.md", &text).unwrap(), change);
    }
}
