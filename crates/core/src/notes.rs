//! Release notes: a document built from a plan, and its Markdown.

use crate::build::BuildError;
use crate::config::{Notes, Order, Section};
use crate::downloads::{self, Downloads};
use crate::filter;
use crate::links::Links;
use crate::plan::{Cause, Entry, Plan};
use crate::unit::Unit;
use crate::unreleased::Purpose;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display, Formatter};

/// The notes of one release, before they are written in any format.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Document {
    /// Markdown placed before the first section.
    pub preamble: Option<String>,
    /// The sections that hold something, in order.
    pub sections: Vec<Part>,
    /// Markdown that plugins add below the sections.
    #[serde(default)]
    pub added: Vec<String>,
    /// The page that compares this release with the one before it.
    pub compare: Option<String>,
    /// The files to install from, when the configuration asks for a list of them. A changelog never has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<Downloads>,
}

/// One heading and what is under it.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Part {
    /// The heading.
    pub title: String,
    /// The lines under it, gathered by scope when the configuration asks for that. Otherwise there is one group with no scope.
    pub groups: Vec<ScopeLines>,
}

/// Lines that belong together.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScopeLines {
    /// The scope they share.
    pub scope: Option<String>,
    /// The lines.
    pub lines: Vec<Line>,
}

/// One change.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Line {
    /// The commit's scope, unless the group already shows it.
    pub scope: Option<String>,
    /// What changed.
    pub text: String,
    /// The author's forge username, when `notes.contributors` is enabled and known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The commit's page, or its id when the repository has no web address.
    pub commit: Option<Link>,
    /// The issues and pull requests the commit mentions, other than those its text shows.
    pub references: Vec<Link>,
    /// More about it, in Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

/// A link.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    /// The text.
    pub text: String,
    /// The address. The text stands alone without one.
    pub url: Option<String>,
}

/// Builds the notes of `unit`, which is one of `plan`'s.
///
/// # Errors
///
/// Fails when they list the downloads and the name of one cannot be written.
pub fn document(plan: &Plan, unit: &Unit<'_>) -> Result<Document, BuildError> {
    let downloads = downloads::downloads(plan, unit)?;
    Ok(Document { downloads, ..document_with(plan, unit, &plan.config.notes.sections) })
}

/// Builds the notes of `unit` with these sections in place of the configured ones, and without the downloads.
#[must_use]
pub fn document_with(plan: &Plan, unit: &Unit<'_>, layout: &[Section]) -> Document {
    let settings = &plan.config.notes;
    let links = plan.links();
    let mut commits: Vec<&Entry> = unit.commits();
    match settings.order {
        Order::Newest => {}
        Order::Oldest => commits.reverse(),
        Order::Scope => commits.sort_by(|a, b| (&a.message.scope, &a.message.description).cmp(&(&b.message.scope, &b.message.description))),
    }
    let mut sections = Vec::new();
    let breaking = commits.iter().filter_map(|entry| Some((*entry, entry.message.breaking.clone()?)));
    let breaking = breaking.map(|(entry, text)| (entry, text, entry.details.clone()));
    sections.extend(part(settings, settings.breaking_title.clone(), breaking.collect(), links));
    let mut left = commits;
    for section in layout {
        let (inside, rest) = left.into_iter().partition(|entry| holds(section, entry));
        left = rest;
        let inside: Vec<&Entry> = inside;
        sections.extend(part(
            settings,
            section.title.clone(),
            inside
                .into_iter()
                // The details of a breaking change are above, under what breaks.
                .map(|entry| (entry, entry.message.description.clone(), entry.details.clone().filter(|_| entry.message.breaking.is_none())))
                .collect(),
            links,
        ));
    }
    let dependencies: BTreeSet<&String> = unit
        .releases
        .iter()
        .flat_map(|release| &release.causes)
        .filter_map(|cause| if let Cause::Dependency { package } = cause { Some(package) } else { None })
        .collect();
    // What a build between releases is made from has no page.
    let pages = links.filter(|_| plan.has_release_pages() && plan.purpose == Purpose::Release);
    let page = |tag: &String| pages.filter(|_| !plan.without_page.contains(tag)).map(|links| links.release(tag));
    let updated: Vec<Line> = dependencies
        .into_iter()
        .filter_map(|package| plan.releases.iter().find(|other| other.package.id == *package))
        .filter(|other| other.tag != unit.tag)
        .map(|other| Line {
            scope: None,
            // The name alone does not say what changed in it.
            text: Link { text: format!("{} {}", other.package.name, other.version), url: page(&other.tag) }.to_string(),
            author: None,
            commit: None,
            references: Vec::new(),
            details: None,
        })
        .collect();
    if !updated.is_empty() {
        sections.push(Part { title: "Updated dependencies".to_owned(), groups: vec![ScopeLines { scope: None, lines: updated }] });
    }
    let compare = links.zip(unit.previous()).map(|(links, previous)| links.compare(previous, unit.tag));
    let added = unit.releases.iter().flat_map(|release| release.added.iter().cloned()).collect();
    Document { preamble: settings.preamble.clone(), sections, added, compare, downloads: None }
}

/// The words that say what a link to a comparison is, besides the versions.
const LABELS: [&str; 10] = ["all", "changelog", "changes", "commits", "compare", "comparison", "diff", "full", "log", "version"];

/// Whether notes say nothing about a release: they are empty, or hold only a link to the page that compares it with the one before it.
#[must_use]
pub fn is_bare(text: &str) -> bool {
    let mut shown = String::new();
    let mut rest = text;
    // GitHub starts the notes that it generates with a comment, which nobody sees.
    while let Some((before, after)) = rest.split_once("<!--") {
        shown.push_str(before);
        rest = after.split_once("-->").map_or("", |(_, after)| after);
    }
    shown.push_str(rest);
    let mut compares = false;
    for word in shown.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '*' | '#')) {
        if word.starts_with("https://") || word.starts_with("http://") {
            if !word.contains("/compare/") {
                return false;
            }
            compares = true;
            continue;
        }
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        // A version, a date or a tag holds a digit.
        if !word.is_empty() && !word.contains(|c: char| c.is_ascii_digit()) && !LABELS.contains(&word.to_lowercase().as_str()) {
            return false;
        }
    }
    compares || shown.trim().is_empty()
}

fn holds(section: &Section, entry: &Entry) -> bool {
    let kind = section.types.iter().any(|kind| kind == "*" || kind.eq_ignore_ascii_case(&entry.message.kind));
    let scope = section.scopes.is_empty()
        || entry
            .message
            .scope
            .as_deref()
            .is_some_and(|scope| filter::globs(section.scopes.iter().map(String::as_str)).is_ok_and(|globs| globs.is_match(scope)));
    kind && scope
}

/// A section with these commits, or `None` when there are none.
fn part(settings: &Notes, title: String, entries: Vec<(&Entry, String, Option<String>)>, links: Option<Links<'_>>) -> Option<Part> {
    if entries.is_empty() {
        return None;
    }
    let mut groups: BTreeMap<Option<String>, Vec<Line>> = BTreeMap::new();
    for (entry, text, details) in entries {
        let scope = entry.message.scope.clone();
        let (group, scope) = if settings.group_by_scope { (scope, None) } else { (None, scope) };
        let references = entry.references.iter().filter(|number| !text.contains(&format!("#{number}")));
        let line = Line {
            scope,
            author: settings.contributors.then(|| entry.author_username.clone()).flatten(),
            commit: Some(Link { text: entry.id.chars().take(7).collect(), url: links.map(|links| links.commit(&entry.id)) }),
            references: references
                .map(|number| Link { text: format!("#{number}"), url: links.map(|links| links.issue(*number)) })
                .collect(),
            text,
            details,
        };
        groups.entry(group).or_default().push(line);
    }
    Some(Part { title, groups: groups.into_iter().map(|(scope, lines)| ScopeLines { scope, lines }).collect() })
}

impl Display for Link {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match &self.url {
            Some(url) => write!(formatter, "[{}]({url})", self.text),
            None => formatter.write_str(&self.text),
        }
    }
}

impl Display for Line {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("- ")?;
        if let Some(scope) = &self.scope {
            write!(formatter, "**{scope}:** ")?;
        }
        formatter.write_str(&self.text)?;
        if let Some(author) = &self.author {
            write!(formatter, " by @{author}")?;
        }
        let links: Vec<String> = self.commit.iter().chain(&self.references).map(ToString::to_string).collect();
        if !links.is_empty() {
            write!(formatter, " ({})", links.join(", "))?;
        }
        writeln!(formatter)?;
        let Some(details) = &self.details else { return Ok(()) };
        // Indented, so that it belongs to the entry of the list.
        writeln!(formatter)?;
        details.lines().try_for_each(|line| if line.trim().is_empty() { writeln!(formatter) } else { writeln!(formatter, "  {line}") })?;
        writeln!(formatter)
    }
}

/// Markdown whose headings start at the second level, so that it fits under a release's title.
impl Display for Document {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.write(formatter, 2)
    }
}

impl Document {
    /// Markdown whose headings start at this level.
    #[must_use]
    pub fn markdown(&self, level: usize) -> String {
        struct At<'a>(&'a Document, usize);
        impl Display for At<'_> {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                self.0.write(formatter, self.1)
            }
        }
        At(self, level).to_string()
    }

    fn write(&self, formatter: &mut Formatter<'_>, level: usize) -> fmt::Result {
        let heading = "#".repeat(level);
        let mut first = true;
        let mut gap = |formatter: &mut Formatter<'_>| if std::mem::take(&mut first) { Ok(()) } else { writeln!(formatter) };
        if let Some(preamble) = &self.preamble {
            gap(formatter)?;
            writeln!(formatter, "{}", preamble.trim_end())?;
        }
        for section in &self.sections {
            gap(formatter)?;
            writeln!(formatter, "{heading} {}", section.title)?;
            for group in &section.groups {
                gap(formatter)?;
                if let Some(scope) = &group.scope {
                    writeln!(formatter, "{heading}# {scope}\n")?;
                }
                group.lines.iter().try_for_each(|line| line.fmt(formatter))?;
            }
        }
        for text in &self.added {
            gap(formatter)?;
            writeln!(formatter, "{}", text.trim_end())?;
        }
        if let Some(compare) = &self.compare {
            gap(formatter)?;
            writeln!(formatter, "[Full changes]({compare})")?;
        }
        if let Some(downloads) = &self.downloads {
            gap(formatter)?;
            downloads.write(formatter, level)?;
        }
        Ok(())
    }
}
