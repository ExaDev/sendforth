//! Plans of builds between releases, whose versions are on no line of releases.

use crate::build::{self};
use crate::changelog::date;
use crate::pattern::{Pattern, UnknownPlaceholder};
use crate::plan::{Plan, PlanError, Release};
use crate::version::{self, Bump};
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a plan is for.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    /// A release.
    #[default]
    Release,
    /// A build that goes nowhere.
    Snapshot,
    /// A prerelease that takes the place of the one before it.
    Nightly,
}

/// Why a build between releases has no version.
#[derive(Debug, thiserror::Error)]
pub enum UnreleasedError {
    /// The version's pattern holds an unknown placeholder.
    #[error(transparent)]
    Placeholder(#[from] UnknownPlaceholder),
    /// What the pattern gives is not a version.
    #[error("`unreleased.{setting}` gives `{text}`, which is not a version: {source}")]
    Version {
        /// The setting.
        setting: &'static str,
        /// What it gives.
        text: String,
        /// The reason.
        source: semver::Error,
    },
}

impl Plan {
    /// The plan that builds every package at this plan's commit, whether it changed or not, for `purpose`.
    ///
    /// # Errors
    ///
    /// Fails when a configured pattern gives something that is not a version.
    pub fn between_releases(mut self, purpose: Purpose) -> Result<Self, PlanError> {
        let settings = self.config.unreleased.clone();
        let (setting, pattern) = match purpose {
            Purpose::Release => return Ok(self),
            Purpose::Snapshot => ("snapshot", settings.snapshot),
            Purpose::Nightly => ("nightly", settings.nightly),
        };
        let initial = self.config.versioning.initial_development;
        for unchanged in std::mem::take(&mut self.unchanged) {
            let next = unchanged.last.as_ref().map(|last| version::apply(&last.version, Bump::Patch, &initial));
            let version = next.or_else(|| unchanged.package.version.clone()).unwrap_or(Version::new(0, 1, 0));
            let tag = unchanged.package.tag.render(&unchanged.package.tag_name, &version);
            let (package, previous) = (unchanged.package, unchanged.last);
            self.releases.push(Release {
                package,
                previous,
                version,
                bump: None,
                tag,
                causes: Vec::new(),
                commits: Vec::new(),
                added: Vec::new(),
            });
        }
        // What was tagged before is published, and given to another channel, by a release's plan.
        self.unpublished.clear();
        self.promotions.clear();
        self.change_files.clear();
        let (day, commit) = (date(self.time).replace('-', ""), self.head.chars().take(7).collect::<String>());
        let units: BTreeMap<String, String> = self.units().iter().map(|unit| (unit.tag.to_owned(), unit.name.to_owned())).collect();
        let several = Pattern::known(if units.len() > 1 { "{name}-nightly" } else { "nightly" });
        let moving = settings.nightly_tag.unwrap_or(several);
        for release in &mut self.releases {
            let next = release.version.to_string();
            let text = pattern.render(&[("version", &next), ("date", &day), ("commit", &commit)]).map_err(UnreleasedError::from)?;
            release.version = Version::parse(&text).map_err(|source| UnreleasedError::Version { setting, text, source })?;
            release.tag = match (purpose, units.get(&release.tag)) {
                (Purpose::Nightly, Some(name)) => moving.render(&[("name", name)]).map_err(UnreleasedError::from)?,
                _ => release.package.tag.render(&release.package.tag_name, &release.version),
            };
        }
        self.purpose = purpose;
        let ids: Vec<(String, String)> = self.packages().map(|(id, name)| (id.to_owned(), name.to_owned())).collect();
        let ids: Vec<(&str, &str)> = ids.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
        self.jobs = build::jobs(&self.config, self.forge, &ids, &self.releases, &self.unpublished)?;
        Ok(self)
    }
}
