//! The operation that writes a chosen version directly into manifests, lockfiles and changelogs.

use crate::operation::{Context, Effect, Operation};
use crate::planning::templates;
use crate::releasing;
use crate::steps::Report;
use anyhow::{Context as _, Result, bail};
use clap::Args;
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::config::Group;
use sendforth_core::packages::Packages;
use sendforth_core::plan::{self, Release};
use sendforth_core::rewrite;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Sets versions directly without planning from commits.
#[derive(Debug)]
pub struct SetVersion;

/// What `set-version` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetVersionInput {
    /// The semantic version to write.
    version: String,
    /// A package or a group to update. Needed when the repository releases several independent packages.
    #[arg(long = "package", id = "packages", value_name = "NAME")]
    #[serde(default)]
    packages: Vec<String>,
    /// Leave changelog files unchanged.
    #[arg(long)]
    #[serde(default)]
    no_changelog: bool,
}

fn known_names(packages: &Packages) -> Vec<&str> {
    packages.ordered.iter().map(|package| package.id.as_str()).chain(packages.groups.keys().map(String::as_str)).collect()
}

fn group_members(group: &Group) -> Vec<String> {
    match group {
        Group::Follows { leader, members } => std::iter::once(leader).chain(members).cloned().collect(),
        Group::Fixed { members, .. } | Group::Linked { members } => members.clone(),
    }
}

fn resolve_targets(packages: &Packages, requested: &[String]) -> Result<BTreeSet<String>> {
    let mut selected = BTreeSet::new();
    if requested.is_empty() {
        let single_group = packages.groups.values().any(|group| match group {
            Group::Fixed { .. } | Group::Follows { .. } => {
                let members: BTreeSet<String> = group_members(group).into_iter().collect();
                packages.ordered.iter().all(|package| members.contains(&package.id))
            }
            Group::Linked { .. } => false,
        });
        if packages.ordered.len() == 1 || single_group {
            selected.extend(packages.ordered.iter().map(|package| package.id.clone()));
            return Ok(selected);
        }
        bail!("say with `--package` what to update: {}", known_names(packages).join(", "));
    }
    for name in requested {
        let direct: Vec<String> = packages
            .ordered
            .iter()
            .filter(|package| package.id == *name || package.name == *name || package.published_name == *name)
            .map(|package| package.id.clone())
            .collect();
        if !direct.is_empty() {
            selected.extend(direct);
            continue;
        }
        if let Some(group) = packages.groups.get(name) {
            selected.extend(group_members(group));
            continue;
        }
        bail!("`{name}` is neither a package nor a group of this repository; those are {}", known_names(packages).join(", "));
    }
    // Shared version files stay in step when any member or leader of a fixed or following group is selected.
    for group in packages.groups.values() {
        if matches!(group, Group::Fixed { .. } | Group::Follows { .. }) {
            let members = group_members(group);
            if members.iter().any(|member| selected.contains(member)) {
                selected.extend(members);
            }
        }
    }
    Ok(selected)
}

impl Operation for SetVersion {
    const NAME: &'static str = "set-version";
    const ABOUT: &'static str = "Set the version in manifests, lockfiles and changelogs directly";
    const EFFECT: Effect = Effect::Local;
    type Input = SetVersionInput;
    type Output = Report;

    fn run(input: SetVersionInput, context: &Context) -> Result<Report> {
        let version = Version::parse(&input.version).with_context(|| format!("`{}` is not a valid semantic version", input.version))?;
        let (repository, loaded) = context.read("HEAD")?;
        let git = context.git()?;
        let packages = Packages::find(&loaded.config, &repository.name, &repository.files)?;
        let targets = resolve_targets(&packages, &input.packages)?;
        let mut plan = plan::set_version(&repository, &loaded.config, &targets, &version)?;
        plan.config_file = loaded.file;
        plan.templates = templates(git.directory(), &loaded.config)?;
        plan.templates.check(&plan)?;

        let releases: Vec<&Release> = plan.releases.iter().collect();
        let mut files = releasing::working_files(&git, &plan)?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        for path in rewrite::rewrite(&plan, &releases, &mut files)? {
            let text = files.get(&path).cloned().flatten().unwrap_or_default();
            report.act(format!("write the new versions into {path}"), || Ok(std::fs::write(git.directory().join(&path), text)?))?;
        }
        if !input.no_changelog {
            for (path, text) in releasing::changelogs(&git, &plan, &plan.units())? {
                if std::fs::read_to_string(git.directory().join(&path)).is_ok_and(|existing| existing == text) {
                    continue;
                }
                report.act(format!("add the new section to {path}"), || releasing::write(&git, &path, &text))?;
            }
        }
        Ok(report)
    }
}
