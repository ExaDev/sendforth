//! Release notes: a document built from a plan, and its Markdown.

use crate::config::{Notes, Order, Section};
use crate::filter;
use crate::plan::{Cause, Entry, Plan, Release};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};

/// The notes of one release, before they are written in any format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Document {
    /// Markdown placed before the first section.
    pub preamble: Option<String>,
    /// The sections that hold something, in order.
    pub sections: Vec<Part>,
    /// The page that compares this release with the one before it.
    pub compare: Option<String>,
}

/// One heading and what is under it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Part {
    /// The heading.
    pub title: String,
    /// The lines under it, gathered by scope when the configuration asks for that. Otherwise there is one group with no scope.
    pub groups: Vec<Lines>,
}

/// Lines that belong together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Lines {
    /// The scope they share.
    pub scope: Option<String>,
    /// The lines.
    pub lines: Vec<Line>,
}

/// One change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Line {
    /// The commit's scope, unless the group already shows it.
    pub scope: Option<String>,
    /// What changed.
    pub text: String,
    /// The commit's page, or its id when the repository has no web address.
    pub commit: Option<Link>,
    /// The issues and pull requests the commit mentions, other than those its text shows.
    pub references: Vec<Link>,
}

/// A link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    /// The text.
    pub text: String,
    /// The address. The text stands alone without one.
    pub url: Option<String>,
}

/// Builds the notes of `release`, which is one of `plan`'s.
#[must_use]
pub fn document(plan: &Plan, release: &Release) -> Document {
    let settings = &plan.config.notes;
    let url = plan.url.as_deref();
    let mut commits: Vec<&Entry> = release.commits.iter().collect();
    match settings.order {
        Order::Newest => {}
        Order::Oldest => commits.reverse(),
        Order::Scope => commits.sort_by(|a, b| (&a.message.scope, &a.message.description).cmp(&(&b.message.scope, &b.message.description))),
    }
    let mut sections = Vec::new();
    let breaking = commits.iter().filter_map(|entry| Some((*entry, entry.message.breaking.clone()?)));
    sections.extend(part(settings, settings.breaking_title.clone(), breaking.map(|(entry, text)| (entry, text)).collect(), url));
    let mut left = commits;
    for section in &settings.sections {
        let (inside, rest) = left.into_iter().partition(|entry| holds(section, entry));
        left = rest;
        let inside: Vec<&Entry> = inside;
        sections.extend(part(
            settings,
            section.title.clone(),
            inside.into_iter().map(|entry| (entry, entry.message.description.clone())).collect(),
            url,
        ));
    }
    let updated: Vec<Line> = release
        .causes
        .iter()
        .filter_map(|cause| {
            if let Cause::Dependency { package } = cause { plan.releases.iter().find(|other| other.package.id == *package) } else { None }
        })
        .map(|other| Line { scope: None, text: format!("{} {}", other.package.name, other.version), commit: None, references: Vec::new() })
        .collect();
    if !updated.is_empty() {
        sections.push(Part { title: "Updated dependencies".to_owned(), groups: vec![Lines { scope: None, lines: updated }] });
    }
    let compare = url.zip(release.previous.as_ref()).map(|(url, previous)| format!("{url}/compare/{}...{}", previous.tag, release.tag));
    Document { preamble: settings.preamble.clone(), sections, compare }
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
fn part(settings: &Notes, title: String, entries: Vec<(&Entry, String)>, url: Option<&str>) -> Option<Part> {
    if entries.is_empty() {
        return None;
    }
    let mut groups: BTreeMap<Option<String>, Vec<Line>> = BTreeMap::new();
    for (entry, text) in entries {
        let scope = entry.message.scope.clone();
        let (group, scope) = if settings.group_by_scope { (scope, None) } else { (None, scope) };
        let references = entry.references.iter().filter(|number| !text.contains(&format!("#{number}")));
        let line = Line {
            scope,
            commit: Some(Link { text: entry.id.chars().take(7).collect(), url: url.map(|url| format!("{url}/commit/{}", entry.id)) }),
            references: references
                .map(|number| Link { text: format!("#{number}"), url: url.map(|url| format!("{url}/issues/{number}")) })
                .collect(),
            text,
        };
        groups.entry(group).or_default().push(line);
    }
    Some(Part { title, groups: groups.into_iter().map(|(scope, lines)| Lines { scope, lines }).collect() })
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
        let links: Vec<String> = self.commit.iter().chain(&self.references).map(ToString::to_string).collect();
        if !links.is_empty() {
            write!(formatter, " ({})", links.join(", "))?;
        }
        writeln!(formatter)
    }
}

/// Markdown whose headings start at the second level, so that it fits under a release's title.
impl Display for Document {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut first = true;
        let mut gap = |formatter: &mut Formatter<'_>| if std::mem::take(&mut first) { Ok(()) } else { writeln!(formatter) };
        if let Some(preamble) = &self.preamble {
            gap(formatter)?;
            writeln!(formatter, "{}", preamble.trim_end())?;
        }
        for section in &self.sections {
            gap(formatter)?;
            writeln!(formatter, "## {}", section.title)?;
            for group in &section.groups {
                gap(formatter)?;
                if let Some(scope) = &group.scope {
                    writeln!(formatter, "### {scope}\n")?;
                }
                group.lines.iter().try_for_each(|line| line.fmt(formatter))?;
            }
        }
        if let Some(compare) = &self.compare {
            gap(formatter)?;
            writeln!(formatter, "[Full changes]({compare})")?;
        }
        Ok(())
    }
}
