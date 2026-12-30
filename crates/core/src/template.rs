//! Release notes and changelog sections in a form that the repository's own template gives them.

use crate::build::BuildError;
use crate::changelog::date;
use crate::config::{Changelog, Section};
use crate::notes::{self, Document};
use crate::plan::{Entry, Plan};
use crate::unit::Unit;
use minijinja::syntax::SyntaxConfig;
use minijinja::value::{Serde, Value};
use minijinja::{AutoEscape, Environment, UndefinedBehavior};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The templates of a plan, read when the plan is made, so that the later steps write what the plan showed.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Templates {
    /// The template of the release notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Template>,
    /// The template of a section of the changelog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog: Option<Template>,
    /// The template of the release pull request body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<Template>,
}

impl Templates {
    /// Whether there is none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.notes.is_none() && self.changelog.is_none() && self.pull_request.is_none()
    }

    /// Fails unless each template can be used for every release of `plan`, or at least parses when there is none.
    ///
    /// # Errors
    ///
    /// Fails with what is wrong, and where.
    pub fn check(&self, plan: &Plan) -> Result<(), TemplateError> {
        for template in self.notes.iter().chain(&self.changelog).chain(&self.pull_request) {
            Template::environment()?.template_from_named_str(&template.file, &template.text)?;
        }
        let units = plan.units();
        for unit in &units {
            notes(plan, unit)?;
            if let Some(settings) = &plan.config.changelog {
                section(settings, plan, unit)?;
            }
        }
        if !units.is_empty() {
            pull_request(plan, &units, String::new())?;
        }
        Ok(())
    }
}

/// A template and the file it came from.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Template {
    /// The file, from the repository's root.
    pub file: String,
    /// What it holds.
    pub text: String,
}

/// What a template can use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TemplateData {
    /// The repository's name, without its owner.
    pub repository: String,
    /// The web address of the repository on its forge.
    pub url: Option<String>,
    /// The name of the package, or of the group that shares the tag.
    pub name: String,
    /// The version.
    pub version: String,
    /// The tag.
    pub tag: String,
    /// The tag of the release before this one.
    pub previous_tag: Option<String>,
    /// Whether the version is a prerelease.
    pub prerelease: bool,
    /// The channel that the version goes to.
    pub channel: String,
    /// The day of the release in UTC, as `2026-01-31`.
    pub date: String,
    /// What is released under the tag.
    pub packages: Vec<TemplatePackage>,
    /// The notes as sections, groups and lines, from which the default output is written.
    pub notes: Document,
    /// Every commit of the release, newest first.
    pub commits: Vec<Entry>,
    /// Unique contributor usernames (or commit author names when no username is known), in order of appearance.
    #[serde(default)]
    pub contributors: Vec<String>,
    /// The default output, to put something around.
    pub default: String,
}

/// One package under a tag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TemplatePackage {
    /// Its name.
    pub name: String,
    /// The kind of package.
    pub ecosystem: String,
    /// The version before this one.
    pub previous: Option<String>,
    /// One sentence about it, from its manifest.
    pub description: Option<String>,
}

/// What a pull request body template can use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PullRequestTemplateData {
    /// The repository's name, without its owner.
    pub repository: String,
    /// The web address of the repository on its forge.
    pub url: Option<String>,
    /// The branch the pull request merges into.
    pub base: String,
    /// The title of the pull request.
    pub title: String,
    /// The releases proposed in this pull request.
    pub releases: Vec<PullRequestRelease>,
    /// Every package released in this pull request.
    pub packages: Vec<TemplatePackage>,
    /// The default pull request body, to put something around.
    pub default: String,
}

/// One release in a pull request body template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PullRequestRelease {
    /// The name of the package, or of the group that shares the tag.
    pub name: String,
    /// The version.
    pub version: String,
    /// The tag.
    pub tag: String,
    /// The version before this one, when one package releases under the tag.
    pub previous: Option<String>,
    /// The tag of the release before this one.
    pub previous_tag: Option<String>,
    /// Whether the version is a prerelease.
    pub prerelease: bool,
    /// The rendered release notes.
    pub notes: String,
    /// What is released under the tag.
    pub packages: Vec<TemplatePackage>,
}

/// A template that cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    /// It does not parse, or asks for something that does not exist.
    #[error("{0}; `sendforth schema template` shows what a template can use")]
    Failed(#[from] minijinja::Error),
    /// The name of a file in the list of downloads cannot be written.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// A changelog's section would not be found again.
    #[error(
        "{file}: the first line must be a second-level heading that holds the version, such as `## {{{{ version }}}}`, and it is `{line}`"
    )]
    Heading {
        /// The template's file.
        file: String,
        /// The first line it gave.
        line: String,
    },
}

/// The notes of `unit`: what the plan's template makes of them, or else the default.
///
/// # Errors
///
/// Fails when the template cannot be used.
pub fn notes(plan: &Plan, unit: &Unit<'_>) -> Result<String, TemplateError> {
    let document = notes::document(plan, unit)?;
    let default = document.to_string();
    match &plan.templates.notes {
        Some(template) => template.render(&data(plan, unit, document, default)),
        None => Ok(default),
    }
}

/// The section of `unit` in a changelog, as the plan's template writes it. `None` when it has none.
///
/// # Errors
///
/// Fails when the template cannot be used, or does not start the section with a heading by which it is found again.
pub fn section(settings: &Changelog, plan: &Plan, unit: &Unit<'_>) -> Result<Option<String>, TemplateError> {
    let Some(template) = &plan.templates.changelog else { return Ok(None) };
    let sections: &[Section] = settings.sections.as_deref().unwrap_or(&plan.config.notes.sections);
    let document = notes::document_with(plan, unit, sections);
    let default = Document { preamble: None, ..document.clone() }.markdown(3);
    let text = template.render(&data(plan, unit, document, default))?;
    let text = format!("{}\n", text.trim());
    let line = text.lines().next().unwrap_or_default();
    if !crate::changelog::is_heading(line, &unit.version.to_string()) {
        return Err(TemplateError::Heading { file: template.file.clone(), line: line.to_owned() });
    }
    Ok(Some(text))
}

/// The body of a release pull request: what the plan's template makes of it, or else `default`.
///
/// # Errors
///
/// Fails when the template cannot be used.
pub fn pull_request(plan: &Plan, units: &[Unit<'_>], default: String) -> Result<String, TemplateError> {
    let Some(template) = &plan.templates.pull_request else { return Ok(default) };
    let base = plan.config.commit.branch.as_deref().or(plan.branch.as_deref()).unwrap_or_default().to_owned();
    let releases_text = if let [only] = units {
        only.version.to_string()
    } else {
        units.iter().map(|unit| format!("{} {}", unit.name, unit.version)).collect::<Vec<_>>().join(", ")
    };
    let title = plan.config.commit.subject().render(&[("releases", &releases_text)]).unwrap_or_default();
    let mut releases = Vec::with_capacity(units.len());
    let mut packages = Vec::new();
    for unit in units {
        let unit_packages: Vec<TemplatePackage> = unit.releases.iter().map(template_package).collect();
        let previous = unit.releases.first().and_then(|release| release.previous.as_ref()).map(|previous| previous.version.to_string());
        packages.extend(unit_packages.iter().cloned());
        releases.push(PullRequestRelease {
            name: unit.name.to_owned(),
            version: unit.version.to_string(),
            tag: unit.tag.to_owned(),
            previous,
            previous_tag: unit.previous().map(str::to_owned),
            prerelease: !unit.version.pre.is_empty(),
            notes: notes(plan, unit)?,
            packages: unit_packages,
        });
    }
    let data =
        PullRequestTemplateData { repository: plan.repository.clone(), url: plan.url.clone(), base, title, releases, packages, default };
    template.render(&data)
}

fn template_package(release: &&crate::plan::Release) -> TemplatePackage {
    TemplatePackage {
        name: release.package.name.clone(),
        ecosystem: release.package.ecosystem.as_str().to_owned(),
        previous: release.previous.as_ref().map(|previous| previous.version.to_string()),
        description: release.package.description.clone(),
    }
}

fn data(plan: &Plan, unit: &Unit<'_>, notes: Document, default: String) -> TemplateData {
    let commits: Vec<Entry> = unit.commits().into_iter().cloned().collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut contributors = Vec::new();
    for entry in &commits {
        let name = entry.author_username.as_deref().unwrap_or(&entry.author);
        if !name.is_empty() && seen.insert(name.to_owned()) {
            contributors.push(name.to_owned());
        }
    }
    TemplateData {
        repository: plan.repository.clone(),
        url: plan.url.clone(),
        name: unit.name.to_owned(),
        version: unit.version.to_string(),
        tag: unit.tag.to_owned(),
        previous_tag: unit.previous().map(str::to_owned),
        prerelease: !unit.version.pre.is_empty(),
        channel: plan.track.as_ref().map_or_else(|| crate::channel::DEFAULT.to_owned(), |track| track.channel.clone()),
        date: date(plan.time),
        packages: unit.releases.iter().map(template_package).collect(),
        notes,
        commits,
        contributors,
        default,
    }
}

impl Template {
    /// How templates are read. A name that does not exist is an error, and nothing is escaped, because the output is Markdown.
    fn environment<'a>() -> Result<Environment<'a>, TemplateError> {
        let mut environment = Environment::new();
        environment.set_undefined_behavior(UndefinedBehavior::Strict);
        environment.set_auto_escape_callback(|_| AutoEscape::None);
        environment.set_syntax(SyntaxConfig::builder().keep_trailing_newline(true).build()?);
        Ok(environment)
    }

    fn render<T: Serialize>(&self, data: &T) -> Result<String, TemplateError> {
        Ok(Self::environment()?.render_named_str(&self.file, &self.text, Value::from(Serde(data)))?)
    }
}
