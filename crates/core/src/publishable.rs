//! What a registry would refuse, or nobody could install, found in the manifests before anything is tagged.

mod others;

use crate::config::{Ecosystem, Publish};
use crate::manifest::{self, Files, ManifestError, Reader, join, normalise_python, parent, parse, requirement_name, strings, table, text};
use crate::packages::Package;
use crate::plan::Plan;
use serde_json::Value;
use std::collections::BTreeSet;

/// One reason why a package cannot be published as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Obstacle {
    /// The manifest.
    pub file: String,
    /// What is wrong, and what to do about it.
    pub problem: String,
}

/// Why the packages that go to a registry could not be published or installed.
///
/// # Errors
///
/// Fails when a manifest does not parse.
pub fn obstacles(files: &Files, packages: &[&Package], publish: &Publish) -> Result<Vec<Obstacle>, ManifestError> {
    let published: Vec<&Package> = packages.iter().copied().filter(|package| package.published).collect();
    let mut found = Vec::new();
    for package in &published {
        let Some(file) = package.manifest.clone() else { continue };
        let Some(source) = files.get(&file).and_then(Option::as_deref) else { continue };
        if let Some(problems) = others::problems(files, package, &file, source)? {
            found.extend(problems.into_iter().map(|problem| Obstacle { file: file.clone(), problem }));
            continue;
        }
        let checked = Checked { files, package, published: &published, manifest: parse(&file, source)? };
        let problems = match package.ecosystem {
            Ecosystem::Cargo => checked.cargo()?,
            Ecosystem::Npm => checked.npm(publish)?,
            Ecosystem::Galaxy => checked.collection()?,
            _ => checked.python()?,
        };
        found.extend(problems.into_iter().map(|problem| Obstacle { file: file.clone(), problem }));
    }
    Ok(found)
}

/// Why the version that the plan gives a Go module could not be installed.
#[must_use]
pub fn go_versions(plan: &Plan) -> Vec<Obstacle> {
    let modules = plan.releases.iter().filter(|release| release.package.ecosystem == Ecosystem::Go);
    let wrong = modules.filter_map(|release| {
        let (name, major) = (&release.package.published_name, release.version.major);
        // The address of gopkg.in has the major version after a dot.
        let ending = name.rsplit(['/', '.']).next().and_then(|end| end.strip_prefix('v')).and_then(|major| major.parse::<u64>().ok());
        let problem = match ending {
            Some(ending) if ending == major || (ending == 0 && major == 1) => return None,
            None if major < 2 => return None,
            _ if major < 2 => format!("the module's path is `{name}`, and Go takes {} only for one without `/v2` or higher", release.version),
            _ => {
                let base = if ending.is_some() { name.rsplit_once('/').map_or(name.as_str(), |(base, _)| base) } else { name };
                format!("the next version is {}, and Go refuses it unless the module's path is `{base}/v{major}`; change it in go.mod and in the imports", release.version)
            }
        };
        Some(Obstacle { file: release.package.manifest.clone().unwrap_or_default(), problem })
    });
    wrong.collect()
}

struct Checked<'a> {
    files: &'a Files,
    package: &'a Package,
    published: &'a [&'a Package],
    manifest: Value,
}

impl Checked<'_> {
    /// Whether the package in this directory reaches the same registry.
    fn is_published(&self, directory: &str) -> bool {
        self.published.iter().any(|other| other.ecosystem == self.package.ecosystem && other.directory == directory)
    }

    /// The names of this repository's packages of one kind that never reach a registry.
    fn kept(&self) -> Result<BTreeSet<String>, ManifestError> {
        let manifests = manifest::read(self.files, "", &[], &|ecosystem| ecosystem == self.package.ecosystem)?;
        let kept = manifests.into_iter().filter(|other| other.ecosystem == self.package.ecosystem && !self.is_published(&other.directory));
        Ok(kept.map(|other| other.name).collect())
    }

    /// A file that the manifest names and that does not exist.
    fn missing(&self, field: &str, path: Option<&str>) -> Option<String> {
        let path = path?;
        let exists = join(&self.package.directory, path).is_some_and(|full| self.files.contains_key(&full));
        (!exists).then(|| format!("`{field}` names {path}, which does not exist"))
    }

    fn cargo(&self) -> Result<Vec<String>, ManifestError> {
        let manifest = &self.manifest;
        let mut problems = Vec::new();
        if self.package.description.as_deref().unwrap_or_default().is_empty() {
            problems.push("it has no `description`, which crates.io requires".to_owned());
        }
        if self.package.license.is_none() && manifest.pointer("/package/license-file").is_none() {
            problems.push("it has neither `license` nor `license-file`, and crates.io requires one".to_owned());
        }
        problems.extend(self.missing("license-file", text(manifest, "/package/license-file")));
        problems.extend(self.missing("readme", text(manifest, "/package/readme")));
        for (field, longest) in [("keywords", 20), ("categories", usize::MAX)] {
            let words: Vec<&str> = strings(manifest, &format!("/package/{field}")).collect();
            if words.len() > 5 {
                problems.push(format!("it has more than five `{field}`, which is as many as crates.io takes"));
            }
            problems.extend(
                words
                    .iter()
                    .filter(|word| word.len() > longest)
                    .map(|word| format!("the keyword `{word}` is longer than the {longest} characters that crates.io takes")),
            );
        }
        let reader = Reader { files: self.files, repository: "" };
        let workspace = reader.cargo_workspace(&self.package.directory)?;
        let mut tables = vec![manifest];
        tables.extend(table(manifest, "/target").map(|(_, target)| target));
        // Cargo leaves a development dependency without a version out of what it publishes, so those are not looked at.
        let dependencies =
            tables.into_iter().flat_map(|holder| ["/dependencies", "/build-dependencies"].into_iter().flat_map(|kind| table(holder, kind)));
        for (name, dependency) in dependencies {
            let (base, declared) = match &workspace {
                Some((file, root)) if dependency.get("workspace") == Some(&Value::Bool(true)) => {
                    (parent(file), table(root, "/workspace/dependencies").find(|(key, _)| *key == name).map(|(_, declared)| declared))
                }
                _ => (self.package.directory.as_str(), Some(dependency)),
            };
            let Some(Value::Object(declared)) = declared else { continue };
            let source = ["path", "git"].into_iter().find(|source| declared.contains_key(*source));
            if let Some(source) = source
                && !declared.contains_key("version")
            {
                problems.push(format!("the dependency `{name}` has a `{source}` and no `version`, so nobody could install the crate"));
                continue;
            }
            let directory = declared.get("path").and_then(Value::as_str).and_then(|path| join(base, path));
            if directory.is_some_and(|directory| {
                self.files.contains_key(&join(&directory, "Cargo.toml").unwrap_or_default()) && !self.is_published(&directory)
            }) {
                problems.push(format!("it depends on `{name}`, which is in this repository and is not published"));
            }
        }
        Ok(problems)
    }

    fn npm(&self, publish: &Publish) -> Result<Vec<String>, ManifestError> {
        let manifest = &self.manifest;
        let mut problems = Vec::new();
        let name = &self.package.published_name;
        let allowed = |character: char| character.is_ascii_lowercase() || character.is_ascii_digit() || "-_.@/~".contains(character);
        if name.len() > 214 || !name.chars().all(allowed) || name.starts_with(['.', '_']) {
            problems.push(format!("`{name}` is not a name that npm takes"));
        }
        let kept = self.kept()?;
        let bundled: BTreeSet<&str> =
            ["/bundleDependencies", "/bundledDependencies"].into_iter().flat_map(|kind| strings(manifest, kind)).collect();
        for (name, range) in
            ["/dependencies", "/peerDependencies", "/optionalDependencies"].into_iter().flat_map(|kind| table(manifest, kind))
        {
            let range = range.as_str().unwrap_or_default();
            if bundled.contains(name.as_str()) {
                continue;
            }
            if let Some(scheme) = ["file:", "link:", "portal:"].into_iter().find(|scheme| range.starts_with(scheme)) {
                problems.push(format!("the dependency `{name}` has a `{scheme}` address, so nobody could install the package"));
            } else if range.starts_with("workspace:") && kept.contains(name) {
                problems.push(format!("it depends on `{name}`, which is in this repository and is not published"));
            }
        }
        let vouched = publish.npm.as_ref().is_some_and(|npm| npm.attestations && npm.registry.contains("registry.npmjs.org"));
        if vouched && manifest.get("repository").is_none() {
            problems.push(
                "it has no `repository`, and npm refuses a statement of where a package was built that does not match it; add the field, or turn off `publish.npm.attestations`"
                    .to_owned(),
            );
        }
        Ok(problems)
    }

    /// What Galaxy's importer refuses. See <https://github.com/ansible/galaxy-importer/blob/master/galaxy_importer/schema.py>.
    fn collection(&self) -> Result<Vec<String>, ManifestError> {
        let manifest = &self.manifest;
        let mut problems = Vec::new();
        for field in ["namespace", "name"] {
            let name = text(manifest, &format!("/{field}")).unwrap_or_default();
            let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
            if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.chars().all(allowed) || name.contains("__") {
                problems.push(format!("the {field} `{name}` is not one that Galaxy takes; use lower-case letters, digits and single `_`"));
            }
        }
        if manifest.get("version").is_none() {
            problems.push("it has no `version`, which a release writes".to_owned());
        }
        if strings(manifest, "/authors").next().is_none() {
            problems.push("it has no `authors`, which Galaxy requires".to_owned());
        }
        match text(manifest, "/readme") {
            Some(readme) => problems.extend(self.missing("readme", Some(readme))),
            None => problems.push("it has no `readme`, which Galaxy requires".to_owned()),
        }
        let license_file = text(manifest, "/license_file").filter(|file| !file.is_empty());
        match (strings(manifest, "/license").next(), license_file) {
            (None, None) => problems.push("it has neither `license` nor `license_file`, and Galaxy requires one".to_owned()),
            (Some(_), Some(_)) => problems.push("it has both `license` and `license_file`, and Galaxy takes only one".to_owned()),
            (_, file) => problems.extend(self.missing("license_file", file)),
        }
        let kept = self.kept()?;
        problems.extend(
            table(manifest, "/dependencies")
                .filter(|(name, _)| kept.contains(*name))
                .map(|(name, _)| format!("it depends on `{name}`, which is in this repository and is not published")),
        );
        Ok(problems)
    }

    fn python(&self) -> Result<Vec<String>, ManifestError> {
        let manifest = &self.manifest;
        let mut problems = Vec::new();
        let kept: BTreeSet<String> = self.kept()?.iter().map(|name| normalise_python(name)).collect();
        let optional = table(manifest, "/project/optional-dependencies").flat_map(|(_, group)| group.as_array().into_iter().flatten());
        for requirement in strings(manifest, "/project/dependencies").chain(optional.filter_map(Value::as_str)) {
            let name = requirement_name(requirement);
            // An address may follow the name; an `@` later on belongs to a marker.
            if requirement.split(';').next().is_some_and(|requirement| requirement.contains('@')) {
                problems.push(format!("the dependency `{name}` is an address, which PyPI refuses"));
            } else if kept.contains(&name) {
                problems.push(format!("it depends on `{name}`, which is in this repository and is not published"));
            }
        }
        let readme = text(manifest, "/project/readme").or_else(|| text(manifest, "/project/readme/file"));
        problems.extend(self.missing("readme", readme));
        Ok(problems)
    }
}
