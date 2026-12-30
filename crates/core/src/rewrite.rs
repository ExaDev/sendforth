//! Writes the versions of a plan into the files that hold them: manifests, the ranges by which packages of the repository need one another, lockfiles, and the files the configuration names.

use crate::config::{Config, Ecosystem, VersionFile};
use crate::document::{Document, DocumentError, Node};
use crate::filter::{self, GlobError};
use crate::manifest::{self, Files, others};
use crate::plan::{Plan, Release};
use crate::tag::TagFormat;
use crate::version;
use regex::Regex;
use semver::{Version, VersionReq};
use std::collections::BTreeSet;
use std::ops::Range;

/// Why a version cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum RewriteError {
    /// A file does not parse.
    #[error(transparent)]
    Document(#[from] DocumentError),
    /// A configured glob is not valid.
    #[error(transparent)]
    Glob(#[from] GlobError),
    /// A package needs a version of another that the release does not satisfy, in a form with no single version to move.
    #[error("{file} needs `{name}` at `{range}`, which {version} does not satisfy; write a range with one version, such as `^{version}`")]
    Range {
        /// The manifest.
        file: String,
        /// The package it needs.
        name: String,
        /// The range it asks for.
        range: String,
        /// The version being released.
        version: Version,
    },
    /// A configured version file is missing or does not hold what the setting says.
    #[error("version file {file}: {problem}")]
    VersionFile {
        /// The file.
        file: String,
        /// What is wrong.
        problem: String,
    },
}

/// Whether the text of `path` is needed to write versions into it. `files` may lack the text of any other file.
#[must_use]
pub fn reads(config: &Config, path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    manifest::is_read(path)
        || LOCKFILES.contains(&name)
        || name.ends_with(".md")
        || config.packages.values().flat_map(|settings| &settings.version_files).any(|entry| entry.file == path)
}

/// The lockfiles whose entries for the repository's own packages are kept in step. Others are updated by their package manager, from a hook.
const LOCKFILES: &[&str] = &["Cargo.lock", "uv.lock", "package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "bun.lock"];

/// Writes the versions of `releases` into `files` and returns the paths that changed.
///
/// # Errors
///
/// Fails when a file does not parse, a dependency's range cannot be moved to the new version, or a configured version file does not hold a version.
pub fn rewrite(plan: &Plan, releases: &[&Release], files: &mut Files) -> Result<BTreeSet<String>, RewriteError> {
    let ignored = filter::globs(plan.config.ignore.iter().map(String::as_str).chain(["**/node_modules/**", "target/**", "vendor/**"]))?;
    // What lies here is no package, so a file that does not parse is a test's business.
    let elsewhere = filter::globs(manifest::NOT_PACKAGES.iter().copied())?;
    let crates = crates(plan, releases, files, &|path| ignored.is_match(path));
    let mut changed = BTreeSet::new();
    let paths: Vec<String> =
        files.iter().filter(|(path, text)| text.is_some() && !ignored.is_match(path)).map(|(path, _)| path.clone()).collect();
    for path in paths {
        let Some(before) = files.get(&path).cloned().flatten() else { continue };
        let mut text = before.clone();
        let rewriter = Rewriter { path: &path, releases, crates: &crates, plan };
        text = match rewriter.manifest(&text) {
            Err(RewriteError::Document(_)) if elsewhere.is_match(&path) => None,
            result => result?,
        }
        .unwrap_or(text);
        text = rewriter.references(&text).unwrap_or(text);
        if text != before {
            files.insert(path.clone(), Some(text));
            changed.insert(path);
        }
    }
    for release in releases {
        let settings = plan.config.packages.iter().find(|(key, _)| **key == release.package.id || **key == release.package.name);
        for entry in settings.map(|(_, settings)| settings.version_files.as_slice()).unwrap_or_default() {
            let failed = |problem: &str| RewriteError::VersionFile { file: entry.file.clone(), problem: problem.to_owned() };
            let before = files.get(&entry.file).cloned().flatten().ok_or_else(|| failed("it does not exist"))?;
            let after = version_file(entry, &before, &release.version).map_err(|problem| failed(&problem))?;
            if after != before {
                files.insert(entry.file.clone(), Some(after));
                changed.insert(entry.file.clone());
            }
        }
    }
    Ok(changed)
}

/// The new version of each crate whose version a release writes, by the crate's name. Private crates that share a version file with a released one are among them, in whatever directory they are, because Cargo refuses a lockfile that has an old version of one.
fn crates(plan: &Plan, releases: &[&Release], files: &Files, skipped: &dyn Fn(&str) -> bool) -> Vec<(String, Version)> {
    let reader = manifest::Reader { files, repository: &plan.repository };
    let manifests = files.iter().filter(|(path, _)| path.rsplit('/').next() == Some("Cargo.toml") && !skipped(path));
    let new_version = |(path, text): (&String, &Option<String>)| {
        let manifest = manifest::parse(path, text.as_deref()?).ok()?;
        let name = manifest::text(&manifest, "/package/name")?.to_owned();
        let file = if manifest.pointer("/package/version")?.is_string() {
            path.clone()
        } else {
            reader.cargo_workspace(manifest::parent(path)).ok()??.0
        };
        let release = releases.iter().find(|release| release.package.version_file.as_ref() == Some(&file))?;
        Some((name, release.version.clone()))
    };
    manifests.filter_map(new_version).collect()
}

/// The text of a configured version file with `version` in place.
fn version_file(entry: &VersionFile, text: &str, version: &Version) -> Result<String, String> {
    match (&entry.key, &entry.pattern) {
        (Some(key), None) => {
            let mut document = Document::read(&entry.file, text).map_err(|error| error.to_string())?;
            let keys: Vec<&str> = key.split('.').collect();
            let node = document.root().at(&keys).filter(|node| document.scalar(node).is_some()).cloned();
            document.replace(&node.ok_or_else(|| format!("it has no value at `{key}`"))?, &version.to_string());
            Ok(document.finish())
        }
        (None, Some(pattern)) => {
            let pattern = Regex::new(pattern).map_err(|error| error.to_string())?;
            let places: Vec<Range<usize>> =
                pattern.captures_iter(text).filter_map(|found| found.name("version")).map(|found| found.range()).collect();
            if places.is_empty() {
                return Err(format!("nothing in it matches `{pattern}` with a group named `version`"));
            }
            let mut text = text.to_owned();
            places.into_iter().rev().for_each(|place| text.replace_range(place, &version.to_string()));
            Ok(text)
        }
        _ => Err("set one of `key` and `pattern`".to_owned()),
    }
}

struct Rewriter<'a> {
    path: &'a str,
    releases: &'a [&'a Release],
    /// The new version of each crate that gets one, by its name.
    crates: &'a [(String, Version)],
    plan: &'a Plan,
}

impl Rewriter<'_> {
    fn of(&self, ecosystem: Ecosystem) -> impl Iterator<Item = &Release> {
        self.releases.iter().copied().filter(move |release| release.package.ecosystem == ecosystem)
    }

    /// The release that takes its version from this file.
    fn owner(&self) -> Option<&Release> {
        self.releases.iter().copied().find(|release| release.package.version_file.as_deref() == Some(self.path))
    }

    /// The text of a manifest or lockfile with the versions in place, or `None` for any other file.
    fn manifest(&self, text: &str) -> Result<Option<String>, RewriteError> {
        let name = self.path.rsplit('/').next().unwrap_or(self.path);
        if name == "go.mod" {
            return Ok(Some(self.go(text)));
        }
        // These files are read only where the configuration asks for their kind of package, and are nobody's business elsewhere.
        let theirs = others::kind(name).or_else(|| (name == "gradle.properties").then_some(Ecosystem::Maven));
        if theirs.is_some_and(|kind| self.of(kind).next().is_none()) {
            return Ok(None);
        }
        match theirs {
            Some(Ecosystem::Maven) if name != "pom.xml" => return Ok(self.gradle(text)),
            Some(Ecosystem::Cocoapods) if !name.ends_with(".json") => return Ok(self.pod(text)),
            _ => {}
        }
        let apply: fn(&Self, &mut Document) -> Result<(), RewriteError> = match name {
            "Cargo.toml" => Self::cargo,
            "Cargo.lock" => Self::cargo_lock,
            "package.json" => Self::npm,
            "package-lock.json" | "npm-shrinkwrap.json" => |rewriter, document| rewriter.npm_lock(document, "packages"),
            "bun.lock" => |rewriter, document| rewriter.npm_lock(document, "workspaces"),
            "pnpm-lock.yaml" => Self::pnpm_lock,
            "pnpm-workspace.yaml" => Self::pnpm_workspace,
            "pyproject.toml" => Self::python,
            "uv.lock" => Self::uv_lock,
            "galaxy.yml" => Self::collection,
            "plugin.json" if self.path.contains(".claude-plugin/") => Self::plugin,
            "marketplace.json" if self.path.contains(".claude-plugin/") => Self::marketplace,
            "pom.xml" => Self::maven,
            "pubspec.yaml" => Self::dart,
            _ if theirs == Some(Ecosystem::Jsr) => Self::jsr,
            _ if theirs == Some(Ecosystem::Cocoapods) => Self::plugin,
            _ => return Ok(None),
        };
        let mut document = Document::read(self.path, text)?;
        apply(self, &mut document)?;
        Ok(Some(document.finish()))
    }

    /// Moves the range `node` to `release`.
    fn range(&self, document: &mut Document, node: &Node, release: &Release) -> Result<(), RewriteError> {
        self.range_of(document, node, &release.package.published_name, &release.version)
    }

    /// Moves the range `node` to this version of the package `name`.
    fn range_of(&self, document: &mut Document, node: &Node, name: &str, version: &Version) -> Result<(), RewriteError> {
        let Some(range) = document.scalar(node).map(str::to_owned) else { return Ok(()) };
        match retarget(&range, version) {
            Some(new) => document.replace(node, &new),
            None => {
                return Err(RewriteError::Range { file: self.path.to_owned(), name: name.to_owned(), range, version: version.clone() });
            }
        }
        Ok(())
    }

    fn cargo(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner() {
            let declared = [&["package", "version"][..], &["workspace", "package", "version"]];
            let node = declared.iter().filter_map(|keys| root.at(keys)).find(|node| document.scalar(node).is_some());
            if let Some(node) = node {
                document.replace(node, &release.version.to_string());
            }
        }
        const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
        let platforms = root.get("target").into_iter().flat_map(Node::entries).map(|(_, target)| target);
        let tables = std::iter::once(&root).chain(platforms).flat_map(|holder| KINDS.iter().filter_map(|kind| holder.get(kind)));
        let tables = tables.chain(root.at(&["workspace", "dependencies"]));
        for (key, dependency) in tables.flat_map(Node::entries) {
            // Without a path the range is of the crate on the registry, which this release does not change.
            let (Some(_), Some(range)) = (dependency.get("path"), dependency.get("version")) else { continue };
            let name = dependency.get("package").and_then(|name| document.scalar(name)).unwrap_or(key).to_owned();
            if let Some((name, version)) = self.crates.iter().find(|(known, _)| *known == name) {
                self.range_of(document, range, name, version)?;
            }
        }
        Ok(())
    }

    fn cargo_lock(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        let packages = || root.get("package").into_iter().flat_map(Node::entries).map(|(_, package)| package);
        let mut moved = Vec::new();
        for package in packages().filter(|package| package.get("source").is_none()) {
            let (Some(name), Some(version)) = (package.get("name").and_then(|name| document.scalar(name)), package.get("version")) else {
                continue;
            };
            if let Some((name, new)) = self.crates.iter().find(|(known, _)| known == name) {
                let old = document.scalar(version).unwrap_or_default();
                moved.push((format!("{name} {old}"), format!("{name} {new}")));
                document.replace(version, &new.to_string());
            }
        }
        // A dependency carries its version only where several versions of the crate are in the file.
        for (_, dependency) in packages().filter_map(|package| package.get("dependencies")).flat_map(Node::entries) {
            let new = moved.iter().find(|(old, _)| document.scalar(dependency) == Some(old)).map(|(_, new)| new.clone());
            if let Some(new) = new {
                document.replace(dependency, &new);
            }
        }
        Ok(())
    }

    fn npm(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner() {
            document.set(&root, "version", "name", &release.version.to_string());
        }
        self.npm_ranges(document, &root)
    }

    fn npm_ranges(&self, document: &mut Document, holder: &Node) -> Result<(), RewriteError> {
        let workspace_only = self.plan.config.versioning.dependencies.workspace_only;
        for kind in ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"] {
            for (name, range) in holder.get(kind).into_iter().flat_map(Node::entries) {
                if workspace_only && !document.scalar(range).is_some_and(|text| text.starts_with("workspace:")) {
                    continue;
                }
                if let Some(release) = self.of(Ecosystem::Npm).find(|release| release.package.published_name == name) {
                    self.range(document, range, release)?;
                }
            }
        }
        Ok(())
    }

    fn npm_lock(&self, document: &mut Document, key: &str) -> Result<(), RewriteError> {
        let root = document.root().clone();
        let directory = manifest::parent(self.path);
        for (place, package) in root.get(key).into_iter().flat_map(Node::entries) {
            let at = manifest::join(directory, place).unwrap_or_default();
            if let Some(release) = self.of(Ecosystem::Npm).find(|release| release.package.directory == at) {
                if let Some(version) = package.get("version") {
                    document.replace(version, &release.version.to_string());
                }
                if let Some(version) = root.get("version").filter(|_| place.is_empty()) {
                    document.replace(version, &release.version.to_string());
                }
            }
            if !place.contains("node_modules/") {
                self.npm_ranges(document, package)?;
            }
        }
        Ok(())
    }

    fn pnpm_lock(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        // pnpm 11 and later write a document about pnpm itself before the one about the packages, and both have importers.
        let importers = root.each("importers").flat_map(|(_, importer)| importer.entries());
        let catalogs = root.each("catalogs");
        for (name, entry) in importers.chain(catalogs).flat_map(|(_, kind)| kind.entries()) {
            if let Some(release) = self.of(Ecosystem::Npm).find(|release| release.package.published_name == name)
                && let Some(range) = entry.get("specifier")
            {
                self.range(document, range, release)?;
            }
        }
        Ok(())
    }

    fn pnpm_workspace(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        let named = root.get("catalogs").into_iter().flat_map(Node::entries).map(|(_, catalog)| catalog);
        for (name, range) in root.get("catalog").into_iter().chain(named).flat_map(Node::entries) {
            if let Some(release) = self.of(Ecosystem::Npm).find(|release| release.package.published_name == name) {
                self.range(document, range, release)?;
            }
        }
        Ok(())
    }

    fn python(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner()
            && let Some(node) = root.at(&["project", "version"]).or_else(|| root.at(&["tool", "poetry", "version"]))
        {
            document.replace(node, &version::python(&release.version));
        }
        let lists = root.at(&["project", "optional-dependencies"]).into_iter().chain(root.get("dependency-groups"));
        let lists = lists.flat_map(Node::entries).map(|(_, list)| list);
        let lists = lists.chain(root.at(&["project", "dependencies"])).chain(root.at(&["build-system", "requires"]));
        for (_, requirement) in lists.flat_map(Node::entries) {
            let Some(text) = document.scalar(requirement).map(str::to_owned) else { continue };
            let name = manifest::requirement_name(&text);
            let mut releases = self.of(Ecosystem::Python);
            let Some(release) = releases.find(|release| manifest::normalise_python(&release.package.published_name) == name) else {
                continue;
            };
            match retarget_requirement(&text, &release.version) {
                Some(new) => document.replace(requirement, &new),
                None => {
                    return Err(RewriteError::Range { file: self.path.to_owned(), name, range: text, version: release.version.clone() });
                }
            }
        }
        Ok(())
    }

    fn uv_lock(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        for (_, package) in root.get("package").into_iter().flat_map(Node::entries) {
            let own = package
                .get("source")
                .is_some_and(|source| ["editable", "virtual", "directory"].iter().any(|kind| source.get(kind).is_some()));
            let name = package.get("name").and_then(|name| document.scalar(name)).map(manifest::normalise_python);
            let release =
                self.of(Ecosystem::Python).find(|release| Some(manifest::normalise_python(&release.package.published_name)) == name);
            if let (true, Some(release), Some(version)) = (own, release, package.get("version")) {
                document.replace(version, &version::python(&release.version));
            }
        }
        Ok(())
    }

    fn collection(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner() {
            let failed = || RewriteError::VersionFile { file: self.path.to_owned(), problem: "it has no `version` to write to".to_owned() };
            document.replace(root.get("version").ok_or_else(failed)?, &release.version.to_string());
        }
        for (name, range) in root.get("dependencies").into_iter().flat_map(Node::entries) {
            let Some(release) = self.of(Ecosystem::Galaxy).find(|release| release.package.published_name == name) else { continue };
            // Ansible writes an exact version with two signs, which no other of these formats does.
            if document.scalar(range).is_some_and(|range| range.starts_with("==")) {
                document.replace(range, &format!("=={}", release.version));
            } else {
                self.range(document, range, release)?;
            }
        }
        Ok(())
    }

    fn plugin(&self, document: &mut Document) -> Result<(), RewriteError> {
        if let Some(release) = self.owner() {
            let root = document.root().clone();
            document.set(&root, "version", "name", &release.version.to_string());
        }
        Ok(())
    }

    fn marketplace(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        for (_, entry) in root.get("plugins").into_iter().flat_map(Node::entries) {
            let name = entry.get("name").and_then(|name| document.scalar(name)).map(str::to_owned);
            if let Some(release) = self.of(Ecosystem::ClaudePlugin).find(|release| Some(&release.package.published_name) == name.as_ref()) {
                document.set(entry, "version", "name", &release.version.to_string());
            }
        }
        if let Some(release) = self.owner()
            && let Some(version) = root.at(&["metadata", "version"]).or_else(|| root.get("version"))
        {
            document.replace(version, &release.version.to_string());
        }
        Ok(())
    }

    /// Writes the version of a Maven project, of the parent it names, and of the projects of this repository that it needs.
    fn maven(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        let Some(project) = root.get("project") else { return Ok(()) };
        if let Some(release) = self.owner()
            && let Some(version) = project.get("version")
        {
            // A version that names a property is written where the property is.
            let property = document.scalar(version).and_then(|text| text.strip_prefix("${")?.strip_suffix('}')).map(str::to_owned);
            let property = property.and_then(|name| project.at(&["properties", &name]));
            document.replace(property.unwrap_or(version), &release.version.to_string());
        } else if let Some(release) = self.owner()
            && let Some(node) = project.at(&["properties", "revision"])
        {
            document.replace(node, &release.version.to_string());
        }
        let lists = [&["dependencies"][..], &["dependencyManagement", "dependencies"]];
        let needed = lists.iter().filter_map(|keys| project.at(keys)).flat_map(Node::entries).map(|(_, dependency)| dependency);
        for node in project.get("parent").into_iter().chain(needed) {
            let field = |name: &str| node.get(name).and_then(|node| document.scalar(node));
            let own_group = project.get("groupId").or_else(|| project.at(&["parent", "groupId"])).and_then(|node| document.scalar(node));
            let group = field("groupId").and_then(|group| if group == "${project.groupId}" { own_group } else { Some(group) });
            let (Some(group), Some(artifact)) = (group, field("artifactId")) else { continue };
            let name = format!("{group}:{artifact}");
            let release = self.of(Ecosystem::Maven).find(|release| release.package.published_name == name);
            if let (Some(release), Some(version)) = (release, node.get("version"))
                && !document.scalar(version).is_some_and(|version| version.starts_with("${"))
            {
                self.range(document, version, release)?;
            }
        }
        Ok(())
    }

    fn dart(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner()
            && let Some(version) = root.get("version")
        {
            document.replace(version, &release.version.to_string());
        }
        for (name, dependency) in ["dependencies", "dev_dependencies"].iter().filter_map(|kind| root.get(kind)).flat_map(Node::entries) {
            if let Some(release) = self.of(Ecosystem::Dart).find(|release| release.package.published_name == name) {
                self.range(document, dependency.get("version").unwrap_or(dependency), release)?;
            }
        }
        Ok(())
    }

    fn jsr(&self, document: &mut Document) -> Result<(), RewriteError> {
        let root = document.root().clone();
        if let Some(release) = self.owner() {
            document.set(&root, "version", "name", &release.version.to_string());
        }
        for (_, target) in root.get("imports").into_iter().flat_map(Node::entries) {
            let Some(text) = document.scalar(target).map(str::to_owned) else { continue };
            let Some((name, range)) = others::jsr_import(&text).filter(|(_, range)| !range.is_empty()) else { continue };
            let Some(release) = self.of(Ecosystem::Jsr).find(|release| release.package.published_name == name) else { continue };
            let new = retarget(range, &release.version).ok_or_else(|| RewriteError::Range {
                file: self.path.to_owned(),
                name: name.to_owned(),
                range: range.to_owned(),
                version: release.version.clone(),
            })?;
            document.replace(target, &text.replacen(&format!("{name}@{range}"), &format!("{name}@{new}"), 1));
        }
        Ok(())
    }

    /// Writes the version of a Gradle module where it is written out.
    fn gradle(&self, text: &str) -> Option<String> {
        let version = self.owner()?.version.to_string();
        others::gradle_versions(self.path).iter().find_map(|name| put(text, &others::gradle_pattern(self.path, name), &version))
    }

    fn pod(&self, text: &str) -> Option<String> {
        put(text, &others::pod_pattern("version"), &self.owner()?.version.to_string())
    }

    fn go(&self, text: &str) -> String {
        let line = |line: &str| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let needed = words.iter().zip(words.iter().skip(1)).find_map(|(module, version)| {
                let release = self.of(Ecosystem::Go).find(|release| release.package.published_name == *module)?;
                version.starts_with('v').then(|| (format!("{module} {version}"), format!("{module} v{}", release.version)))
            });
            needed.map_or_else(|| line.to_owned(), |(old, new)| line.replacen(&old, &new, 1))
        };
        text.split('\n').map(line).collect::<Vec<_>>().join("\n")
    }

    /// The text of a document or workflow with the uses of this repository's own actions moved to their new tags.
    fn references(&self, text: &str) -> Option<String> {
        if !(self.path.ends_with(".md") || self.path.starts_with(".github/")) || self.path.ends_with("CHANGELOG.md") {
            return None;
        }
        let (_, address) = self.plan.url.as_deref()?.split_once("://")?;
        let (_, repository) = address.split_once('/')?;
        let mut text = text.to_owned();
        for release in self.of(Ecosystem::Action) {
            let package = &release.package;
            let directory = if package.directory.is_empty() { String::new() } else { format!("/{}", package.directory) };
            let used = format!("{repository}{directory}@");
            let mut places = Vec::new();
            for (start, _) in text.match_indices(&used) {
                let from = start + used.len();
                let rest = text.get(from..).unwrap_or_default();
                let end =
                    rest.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | '+'))).unwrap_or(rest.len());
                let tag = rest.get(..end).unwrap_or_default().trim_end_matches('.');
                places.extend(moved_tag(&package.tag, &package.tag_name, tag, &release.version).map(|new| (from..from + tag.len(), new)));
            }
            places.into_iter().rev().for_each(|(place, new)| text.replace_range(place, &new));
        }
        Some(text)
    }
}

/// The text with `value` in place of the first group of the first match of `pattern`, or `None` when nothing matches.
fn put(text: &str, pattern: &str, value: &str) -> Option<String> {
    let place = Regex::new(pattern).ok()?.captures(text)?.get(1)?.range();
    let mut text = text.to_owned();
    text.replace_range(place, value);
    Some(text)
}

/// The tag to use in place of `tag`, with as many parts of the version as it had. `None` for a branch, a commit or another package's tag.
fn moved_tag(format: &TagFormat, name: &str, tag: &str, version: &Version) -> Option<String> {
    if format.parse(name, tag).is_some() {
        return Some(format.render(name, version));
    }
    [format!("{}.{}", version.major, version.minor), version.major.to_string()].into_iter().enumerate().find_map(|(dropped, short)| {
        let written = format.shape(name, tag)?;
        let parts: Vec<&str> = written.split('.').collect();
        (parts.len() == 2 - dropped && parts.iter().all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())))
            .then(|| format.fill(name, &short))
    })
}

/// The range that asks for `version` the way `range` asked for an earlier one: `^1.2.0` becomes `^1.3.0`. A range with no single version stays as it is when `version` satisfies it, and is `None` otherwise.
#[must_use]
pub fn retarget(range: &str, version: &Version) -> Option<String> {
    let (protocol, range) = range.strip_prefix("workspace:").map_or(("", range), |rest| ("workspace:", rest));
    let same = || Some(format!("{protocol}{range}"));
    let bare = range.trim_start_matches(['^', '~', '=', '>', '<', '!', ' ']);
    // `*`, `latest`, `workspace:^` and other protocols follow the release by themselves.
    if bare.is_empty() || bare == "*" || bare.starts_with(|first: char| first.is_ascii_alphabetic() || first == '.' || first == '/') {
        return same();
    }
    let operator = range.get(..range.len() - bare.len()).unwrap_or_default();
    let one = bare.chars().next().is_some_and(|first| first.is_ascii_digit())
        && bare
            .split(['-', '+'])
            .next()
            .is_some_and(|numbers| numbers.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit())))
        && !bare.contains([' ', ',', '|']);
    if one && matches!(operator.trim_end(), "" | "^" | "~" | "=" | ">=") {
        return Some(format!("{protocol}{operator}{version}"));
    }
    let satisfied = range.split("||").any(|part| {
        let clauses = part.replace(',', " ");
        let clauses = clauses.split_whitespace().collect::<Vec<_>>().join(", ");
        VersionReq::parse(&clauses).is_ok_and(|requirement| requirement.matches(version))
    });
    satisfied.then(same).flatten()
}

/// Does what [`retarget`] does for a Python requirement such as `demo[http]>=1.2; python_version > "3"`.
pub(crate) fn retarget_requirement(requirement: &str, version: &Version) -> Option<String> {
    let (specification, marker) = requirement.split_once(';').map_or((requirement, None), |(before, after)| (before, Some(after)));
    let Some(start) = specification.find(['=', '>', '<', '~', '!']) else { return Some(requirement.to_owned()) };
    let (name, clauses) = specification.split_at(start);
    let new = version::python(version);
    let clause = |clause: &str| {
        let clause = clause.trim();
        let end = clause.find(|c: char| !matches!(c, '=' | '>' | '<' | '~' | '!')).unwrap_or(clause.len());
        let (operator, asked) = clause.split_at(end);
        (operator.to_owned(), asked.trim().to_owned())
    };
    let parsed: Vec<(String, String)> = clauses.trim_end_matches([')', ' ']).split(',').map(clause).collect();
    if let [(operator, _)] = parsed.as_slice()
        && matches!(operator.as_str(), "==" | ">=" | "~=" | "===")
    {
        let marker = marker.map(|marker| format!("; {}", marker.trim_start())).unwrap_or_default();
        return Some(format!("{name}{operator}{new}{marker}"));
    }
    let numbers = |text: &str| {
        let mut parts = text.split('.').map(|part| part.parse::<u64>().ok());
        let mut next = || parts.next().unwrap_or(Some(0));
        Some((next()?, next()?, next()?))
    };
    let own = (version.major, version.minor, version.patch);
    let satisfied = parsed.iter().all(|(operator, asked)| {
        numbers(asked).is_some_and(|asked| match operator.as_str() {
            ">=" => own >= asked,
            "<=" => own <= asked,
            ">" => own > asked,
            "<" => own < asked,
            "!=" => own != asked,
            _ => false,
        })
    });
    satisfied.then(|| requirement.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_moves_and_keeps_its_form() {
        let new = |range: &str| retarget(range, &Version::new(1, 3, 0));
        for (range, moved) in [
            ("^1.2.0", "^1.3.0"),
            ("~1.2.0", "~1.3.0"),
            (">=1.2.0", ">=1.3.0"),
            ("=1.2.0", "=1.3.0"),
            ("1.2", "1.3.0"),
            ("1.2.0-beta.1", "1.3.0"),
            ("workspace:^1.2.0", "workspace:^1.3.0"),
        ] {
            assert_eq!(new(range).as_deref(), Some(moved), "{range}");
        }
        for kept in ["*", "workspace:*", "workspace:^", "latest", "file:../b", "catalog:", ">=1.2.0 <2", "^0.9 || ^1.0", ">=1, <2"] {
            assert_eq!(new(kept).as_deref(), Some(kept), "{kept}");
        }
        for refused in [">=1.2.0 <1.3.0", "^0.8 || ^0.9", "<1"] {
            assert_eq!(new(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_python_requirement_moves_and_keeps_its_form() {
        let new = |text: &str| retarget_requirement(text, &Version::new(1, 3, 0));
        assert_eq!(new("a==1.2.0").as_deref(), Some("a==1.3.0"));
        assert_eq!(new("a[b] ~=1.2 ; python_version > '3'").as_deref(), Some("a[b] ~=1.3.0; python_version > '3'"));
        assert_eq!(new("a").as_deref(), Some("a"));
        assert_eq!(new("a>=1,<2").as_deref(), Some("a>=1,<2"));
        assert_eq!(new("a>=1,<1.3"), None);
    }

    #[test]
    fn a_used_tag_moves_with_as_many_parts_as_it_had() {
        let format = TagFormat::known("{name}-v{version}");
        let new = |tag: &str| moved_tag(&format, "a", tag, &Version::new(2, 1, 0));
        assert_eq!(new("a-v1.0.0").as_deref(), Some("a-v2.1.0"));
        assert_eq!(new("a-v1.0").as_deref(), Some("a-v2.1"));
        assert_eq!(new("a-v1").as_deref(), Some("a-v2"));
        for other in ["main", "b-v1", "a-vx", "0123456789012345678901234567890123456789"] {
            assert_eq!(new(other), None, "{other}");
        }
    }
}
