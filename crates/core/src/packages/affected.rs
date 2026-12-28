//! Which packages a change to some files affects, so that CI runs jobs only for those.

use super::{Names, PackagesError, Scope, Selection};
use crate::config::{Config, Ecosystem, Relation};
use crate::filter;
use crate::manifest::{self, Files, Manifest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Files that decide how every package in or below their directory is built and tested.
const SHARED: &[&str] = &[
    "**/{Cargo,uv,poetry,pdm,deno}.lock",
    "**/{package-lock,npm-shrinkwrap}.json",
    "**/{pnpm-lock,pnpm-workspace}.yaml",
    "**/{yarn.lock,bun.lock,bun.lockb,go.work,go.work.sum}",
    "**/{rust-toolchain,rust-toolchain.toml,.nvmrc,.node-version,.python-version,.tool-versions,mise.toml,.mise.toml}",
    "**/{.npmrc,.yarnrc.yml,.pnpmfile.cjs}",
    "**/.cargo/config{,.toml}",
];

/// Files that no job reads when no package holds them.
const DOCUMENTS: &[&str] = &["**/*.md", "**/{LICENSE,LICENCE,NOTICE,CODEOWNERS}*", "docs/**", "**/.gitignore", ".github/ISSUE_TEMPLATE/**"];

/// A package that a change affects.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Affected {
    /// The package's name, or `<ecosystem>:<name>` when packages of several ecosystems share the name, with `@<directory>` when several of one do.
    pub package: String,
    /// The kind of package.
    pub ecosystem: Ecosystem,
    /// Its directory from the repository's root; `.` for the root, so that it can be a job's working directory.
    pub directory: String,
    /// Whether the change is to the package itself, and not only to something it needs.
    pub changed: bool,
    /// The affected packages that it needs directly.
    pub needs: Vec<String>,
}

/// Whether the manifest at `path` governs the packages beneath it.
fn is_workspace(path: &str, files: &Files) -> bool {
    let holds = |pointer: &str| {
        let text = files.get(path).and_then(Option::as_deref);
        text.and_then(|text| manifest::parse(path, text).ok()).is_some_and(|manifest: Value| manifest.pointer(pointer).is_some())
    };
    match path.rsplit('/').next() {
        Some("Cargo.toml") => holds("/workspace"),
        Some("package.json") => holds("/workspaces"),
        Some("pyproject.toml") => holds("/tool/uv/workspace"),
        _ => false,
    }
}

/// The packages of the repository called `repository` that a change to the files `changed` affects, those that are never released among them, in the order of their names. `files` are the files after the change.
///
/// # Errors
///
/// Fails when a manifest does not parse, or the configuration names something that does not exist.
pub fn affected(config: &Config, repository: &str, files: &Files, changed: &BTreeSet<String>) -> Result<Vec<Affected>, PackagesError> {
    let manifests = manifest::read(files, repository, &config.ignore, &|ecosystem| config.looks_for(ecosystem))?;
    let selection = Selection::new(config, repository, manifests, Scope::Every)?;
    let needs = needs(config, &selection)?;
    let touched = touched(config, &selection, files, changed)?;
    let mut reached = touched.clone();
    let mut pending: Vec<usize> = touched.iter().copied().collect();
    while let Some(dependency) = pending.pop() {
        for (dependent, _) in needs.iter().filter(|(_, needed)| needed.contains(&dependency)) {
            if reached.insert(*dependent) {
                pending.push(*dependent);
            }
        }
    }
    let name = |index: &usize| {
        let ((id, ..), manifest) = (selection.released.get(index)?, selection.manifests.get(*index)?);
        let is_shared = selection.released.values().filter(|(other, ..)| other == id).count() > 1;
        Some((if is_shared { format!("{id}@{}", directory(manifest)) } else { id.clone() }, manifest))
    };
    let mut found: Vec<Affected> = reached
        .iter()
        .filter_map(|index| {
            let (package, manifest) = name(index)?;
            let needed = needs.get(index).into_iter().flatten().filter(|needed| reached.contains(needed));
            Some(Affected {
                package,
                ecosystem: manifest.ecosystem,
                directory: directory(manifest).to_owned(),
                changed: touched.contains(index),
                needs: needed.filter_map(|needed| Some(name(needed)?.0)).collect(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.package.cmp(&b.package));
    Ok(found)
}

fn directory(manifest: &Manifest) -> &str {
    if manifest.directory.is_empty() { "." } else { &manifest.directory }
}

/// What each package needs directly, to be built or to be tested, by position.
fn needs(config: &Config, selection: &Selection) -> Result<BTreeMap<usize, BTreeSet<usize>>, PackagesError> {
    let direct = |index: usize| {
        let manifest = selection.manifests.get(index).into_iter();
        let references = manifest.flat_map(|manifest| manifest.references.iter().chain(&manifest.development));
        references.filter_map(|reference| selection.resolve(index, reference)).map(|(needed, _)| needed).collect()
    };
    let mut needs: BTreeMap<usize, BTreeSet<usize>> = selection.released.keys().map(|index| (*index, direct(*index))).collect();
    let names = Names::new(&selection.packages(&config.publish));
    for rule in &config.dependencies {
        let package = selection.position(&names.resolve("dependencies.package", &rule.package)?);
        let on = selection.position(&names.resolve("dependencies.on", &rule.on)?);
        if let (Some(needed), Some(on)) = (package.and_then(|package| needs.get_mut(&package)), on) {
            if rule.relation == Relation::None {
                needed.remove(&on);
            } else {
                needed.insert(on);
            }
        }
    }
    Ok(needs)
}

/// The packages that the changed files are part of, or that a file they share decides about.
fn touched(config: &Config, selection: &Selection, files: &Files, changed: &BTreeSet<String>) -> Result<BTreeSet<usize>, PackagesError> {
    let globs = |patterns: &[String]| filter::globs(patterns.iter().map(String::as_str));
    let (ignored, everything) = (globs(&config.affected.ignore)?, globs(&config.affected.everything)?);
    let (shared, documents) = (filter::globs(SHARED.iter().copied())?, filter::globs(DOCUMENTS.iter().copied())?);
    let directories: BTreeSet<&str> = selection.manifests.iter().map(|manifest| manifest.directory.as_str()).collect();
    let packages = || selection.released.keys().filter_map(|index| Some((*index, selection.manifests.get(*index)?)));
    // What stands at the root of a repository of several packages and is not published is only what holds them together.
    let rooted = packages().any(|(_, manifest)| manifest.directory.is_empty() && !manifest.private);
    let mut touched = BTreeSet::new();
    for path in changed.iter().filter(|path| !ignored.is_match(path)) {
        let nearest = std::iter::successors(Some(manifest::parent(path)), |at| (!at.is_empty()).then(|| manifest::parent(at)))
            .find(|at| directories.contains(at));
        let held = nearest.filter(|at| !at.is_empty() || rooted || selection.released.len() == 1);
        let beneath = if everything.is_match(path) || (path.starts_with(".github/") && !documents.is_match(path)) {
            Some("")
        } else if shared.is_match(path) || is_workspace(path, files) {
            let at = manifest::parent(path);
            Some(at.strip_suffix(".cargo").map_or(at, |at| at.trim_end_matches('/')))
        } else {
            (held.is_none() && !documents.is_match(path)).then_some("")
        };
        for (index, manifest) in packages() {
            let own = held == Some(manifest.directory.as_str());
            let governed = beneath.is_some_and(|at| {
                at.is_empty() || manifest.directory == at || manifest.directory.strip_prefix(at).is_some_and(|rest| rest.starts_with('/'))
            });
            if own || governed {
                touched.insert(index);
            }
        }
    }
    for (index, (.., settings)) in &selection.released {
        let sources = globs(&settings.sources)?;
        if changed.iter().any(|path| sources.is_match(path) && !ignored.is_match(path)) {
            touched.insert(*index);
        }
    }
    Ok(touched)
}
