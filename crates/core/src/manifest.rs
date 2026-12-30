//! What each package manager's manifest says about a package: its name, its version, whether it may be published, and what it is built from.

use crate::config::Ecosystem;
use crate::filter;
use crate::version;
use regex::Regex;
use semver::Version;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

pub(crate) mod others;

/// The tracked files at the planned commit: every path, with the text of those that [`is_read`] names.
pub type Files = BTreeMap<String, Option<String>>;

/// A manifest that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {problem}")]
pub struct ManifestError {
    path: String,
    problem: String,
}

/// Something a package is built from, as its manifest names it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reference {
    /// The directory of another package in the repository.
    Path(String),
    /// A crate that a package of another ecosystem compiles, by its directory.
    Crate(String),
    /// A package of an ecosystem, which is in this repository or not.
    Name(Ecosystem, String),
    /// A peer dependency of an ecosystem, which is in this repository or not.
    Peer(Ecosystem, String),
    /// A package needed only to develop this one, unless it is never published: then its code can reach a user only inside this package.
    Development(Ecosystem, String),
    /// A package whose code ships inside this one.
    Bundled(Ecosystem, String),
}

/// Part of a file outside the package that its manifest takes values from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Inherited {
    /// The file.
    pub file: String,
    /// The JSON pointer of the value, with the file read as JSON, TOML or YAML.
    pub pointer: String,
}

/// One package as its manifest declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// The kind of package.
    pub ecosystem: Ecosystem,
    /// The package's name.
    pub name: String,
    /// The package's directory from the repository's root; empty for the root.
    pub directory: String,
    /// The declared version.
    pub version: Option<Version>,
    /// The manifest the version is inherited from. Packages that share one always have one version.
    pub version_from: Option<String>,
    /// The manifest, from the repository's root, for a kind of package whose manifest can have several names.
    pub path: Option<String>,
    /// The name its registry knows it by, when that is another one, such as `com.example:demo`.
    pub coordinates: Option<String>,
    /// One sentence about it.
    pub description: Option<String>,
    /// Its licence, as an SPDX expression.
    pub license: Option<String>,
    /// Whether the manifest keeps the package off its registry.
    pub private: bool,
    /// What the package is built from.
    pub references: BTreeSet<Reference>,
    /// What it is tested or developed with, where a release has no use for it.
    pub development: BTreeSet<Reference>,
    /// The values it takes from files outside its directory.
    pub inherited: BTreeSet<Inherited>,
}

impl Manifest {
    /// The manifest file, for a kind of package that has one.
    #[must_use]
    pub fn file(&self) -> Option<String> {
        let name = match self.ecosystem {
            Ecosystem::Cargo => "Cargo.toml",
            Ecosystem::Npm => "package.json",
            Ecosystem::Python => "pyproject.toml",
            Ecosystem::Go => "go.mod",
            Ecosystem::ClaudePlugin => ".claude-plugin/plugin.json",
            Ecosystem::ClaudeMarketplace => ".claude-plugin/marketplace.json",
            Ecosystem::Galaxy => "galaxy.yml",
            Ecosystem::Maven | Ecosystem::Dart | Ecosystem::Cocoapods | Ecosystem::Jsr => return self.path.clone(),
            // The file that describes a role holds no version.
            Ecosystem::GalaxyRole | Ecosystem::Action | Ecosystem::Generic => return None,
        };
        join(&self.directory, name)
    }

    /// The name its registry knows it by.
    #[must_use]
    pub fn published_name(&self) -> &str {
        self.coordinates.as_deref().unwrap_or(&self.name)
    }

    /// The file that declares the version.
    #[must_use]
    pub fn version_file(&self) -> Option<String> {
        self.version_from.clone().or_else(|| self.file())
    }
}

/// The directories that hold code nobody installs, in which a manifest is not a package.
pub const NOT_PACKAGES: &[&str] = &[
    "**/{test,tests,__tests__,testdata,test-data,fixtures,__fixtures__,example,examples,benches,benchmarks,node_modules,vendor,third_party,target,dist}/**",
    ".github/actions/**",
];

/// The files that describe a role. Galaxy takes a role only from a repository of its own, so each is at the root's `meta`.
pub(crate) const ROLES: [&str; 2] = ["meta/main.yml", "meta/main.yaml"];

/// Whether a plan needs this file's text.
#[must_use]
pub fn is_read(path: &str) -> bool {
    if crate::change_file::is_change_file(path) {
        return true;
    }
    let name = file_name(path);
    matches!(name, "Cargo.toml" | "package.json" | "pyproject.toml" | "setup.py" | "go.mod" | "pnpm-workspace.yaml" | "galaxy.yml")
        || ROLES.contains(&path)
        || others::is_read(name)
        || (path.contains(".claude-plugin/") && matches!(name, "plugin.json" | "marketplace.json"))
        || (path.starts_with(".github/workflows/") && (name.ends_with(".yml") || name.ends_with(".yaml")))
}

/// Reads every manifest outside the ignored directories, of those kinds that `wanted` names.
///
/// # Errors
///
/// Fails when a manifest does not parse, or when a pattern in `ignore` is not a valid glob.
pub fn read(
    files: &Files,
    repository: &str,
    ignore: &[String],
    wanted: &dyn Fn(Ecosystem) -> bool,
) -> Result<Vec<Manifest>, ManifestError> {
    let ignored = filter::globs(NOT_PACKAGES.iter().copied().chain(ignore.iter().map(String::as_str)))
        .map_err(|error| ManifestError { path: "ignore".to_owned(), problem: error.to_string() })?;
    let reader = Reader { files, repository };
    let mut found = Vec::new();
    for path in files.keys().filter(|path| !ignored.is_match(path)) {
        let manifest = match file_name(path) {
            name if others::kind(name).is_some_and(|kind| !wanted(kind)) => None,
            name if others::kind(name).is_some() => reader.other(path)?,
            "Cargo.toml" => reader.cargo(path)?,
            "package.json" => reader.npm(path)?,
            "pyproject.toml" => reader.python(path)?,
            "go.mod" => reader.go(path)?,
            "plugin.json" if parent(path).ends_with(".claude-plugin") => reader.plugin(path)?,
            "marketplace.json" if parent(path).ends_with(".claude-plugin") => reader.marketplace(path)?,
            "action.yml" | "action.yaml" => Some(reader.bare(Ecosystem::Action, parent(path))),
            "galaxy.yml" => reader.collection(path)?,
            _ if ROLES.contains(&path.as_str()) && !files.contains_key("galaxy.yml") => reader.role(path)?,
            _ => None,
        };
        found.extend(manifest);
    }
    // Beside a package, a reusable workflow is that package's own automation. It is the product only where there is nothing else to release.
    if found.iter().all(|manifest| manifest.private) && reader.has_reusable_workflow() {
        found.push(reader.bare(Ecosystem::Action, ""));
    }
    Ok(found)
}

/// The final segment of a path.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The directory of a path; empty for the root.
#[must_use]
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// Resolves `relative` against `directory`, or returns `None` when it leaves the repository.
#[must_use]
pub fn join(directory: &str, relative: &str) -> Option<String> {
    let mut segments: Vec<&str> = directory.split('/').filter(|segment| !segment.is_empty()).collect();
    for segment in relative.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            name => segments.push(name),
        }
    }
    Some(segments.join("/"))
}

/// A Python distribution name in its normal form, in which `-`, `_` and `.` are equal and case does not matter.
#[must_use]
pub fn normalise_python(name: &str) -> String {
    name.split(['-', '_', '.']).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-").to_lowercase()
}

/// The name at the start of a Python requirement such as `httpx[http2]>=0.27`.
pub(crate) fn requirement_name(requirement: &str) -> String {
    let end = requirement
        .find(|character: char| !(character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')))
        .unwrap_or(requirement.len());
    normalise_python(requirement.get(..end).unwrap_or_default())
}

pub(crate) fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer)?.as_str()
}

pub(crate) fn table<'a>(value: &'a Value, pointer: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    value.pointer(pointer).and_then(Value::as_object).into_iter().flatten()
}

pub(crate) fn strings<'a>(value: &'a Value, pointer: &str) -> impl Iterator<Item = &'a str> {
    value.pointer(pointer).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

/// A key as one segment of a JSON pointer.
fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn version_of(text: Option<&str>) -> Option<Version> {
    Version::parse(text?).ok()
}

/// Reads a file as JSON, TOML or YAML, by the extension of its path.
///
/// # Errors
///
/// Fails when the text is not of that format.
pub fn parse(path: &str, text: &str) -> Result<Value, ManifestError> {
    let failed = |problem: String| ManifestError { path: path.to_owned(), problem };
    match path.rsplit('.').next() {
        // Deno and JSR allow comments in theirs.
        Some("jsonc") | Some("json") if others::kind(file_name(path)) == Some(Ecosystem::Jsr) => {
            jsonc_parser::parse_to_serde_value(text, &jsonc_parser::ParseOptions::default()).map_err(|error| failed(error.to_string()))
        }
        Some("json") => serde_json::from_str(text).map_err(|error| failed(error.to_string())),
        Some("toml") => toml::from_str(text).map_err(|error| failed(error.to_string())),
        _ => serde_saphyr::from_str(text).map_err(|error| failed(error.to_string())),
    }
}

pub(crate) struct Reader<'a> {
    pub files: &'a Files,
    pub repository: &'a str,
}

impl Reader<'_> {
    fn load(&self, path: &str) -> Result<Option<Value>, ManifestError> {
        self.files.get(path).and_then(Option::as_deref).map(|text| parse(path, text)).transpose()
    }

    /// A package with no name or version of its own, named after its directory.
    fn bare(&self, ecosystem: Ecosystem, directory: &str) -> Manifest {
        let name = if directory.is_empty() { self.repository } else { file_name(directory) };
        Manifest {
            ecosystem,
            name: name.to_owned(),
            directory: directory.to_owned(),
            version: None,
            version_from: None,
            path: None,
            coordinates: None,
            description: None,
            license: None,
            private: false,
            references: BTreeSet::new(),
            development: BTreeSet::new(),
            inherited: BTreeSet::new(),
        }
    }

    fn has_reusable_workflow(&self) -> bool {
        for path in self.files.keys().filter(|path| path.starts_with(".github/workflows/")) {
            // GitHub cannot run a workflow that does not parse, so nobody calls it.
            let Ok(Some(workflow)) = self.load(path) else { continue };
            let called = match workflow.get("on") {
                Some(Value::String(event)) => event == "workflow_call",
                Some(Value::Array(events)) => events.iter().any(|event| event == "workflow_call"),
                Some(Value::Object(events)) => events.contains_key("workflow_call"),
                _ => false,
            };
            if called {
                return true;
            }
        }
        false
    }

    /// The path and content of the workspace manifest that governs the crate in `directory`.
    pub fn cargo_workspace(&self, directory: &str) -> Result<Option<(String, Value)>, ManifestError> {
        let mut at = Some(directory);
        while let Some(directory) = at {
            let path = join(directory, "Cargo.toml").unwrap_or_default();
            if let Some(manifest) = self.load(&path)?
                && manifest.get("workspace").is_some()
            {
                return Ok(Some((path, manifest)));
            }
            at = (!directory.is_empty()).then(|| parent(directory));
        }
        Ok(None)
    }

    fn cargo(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let Some(name) = text(&manifest, "/package/name") else { return Ok(None) };
        let directory = parent(path);
        let workspace = self.cargo_workspace(directory)?;
        let mut package = Manifest { name: name.to_owned(), ..self.bare(Ecosystem::Cargo, directory) };
        for (key, value) in table(&manifest, "/package") {
            if value.get("workspace") == Some(&Value::Bool(true))
                && let Some((file, root)) = &workspace
            {
                if key == "version" {
                    package.version = version_of(text(root, "/workspace/package/version"));
                    package.version_from = Some(file.clone());
                } else {
                    package.inherited.insert(Inherited { file: file.clone(), pointer: format!("/workspace/package/{key}") });
                }
            }
        }
        if package.version_from.is_none() {
            package.version = version_of(text(&manifest, "/package/version"));
        }
        let inherited = |key: &str| match manifest.pointer(&format!("/package/{key}")) {
            Some(Value::Object(_)) => text(&workspace.as_ref()?.1, &format!("/workspace/package/{key}")),
            value => value?.as_str(),
        };
        package.description = inherited("description").map(str::to_owned);
        package.license = inherited("license").map(str::to_owned);
        let publish = match manifest.pointer("/package/publish") {
            Some(Value::Object(_)) => workspace.as_ref().and_then(|(_, root)| root.pointer("/workspace/package/publish")),
            other => other,
        };
        package.private = match publish {
            Some(Value::Bool(publish)) => !publish,
            Some(Value::Array(registries)) => registries.is_empty(),
            _ => package.version.is_none(),
        };
        let mut tables = vec![&manifest];
        tables.extend(table(&manifest, "/target").map(|(_, target)| target));
        package.development = tables
            .iter()
            .flat_map(|holder| table(holder, "/dev-dependencies"))
            .filter_map(|(key, dependency)| match &workspace {
                Some((file, root)) if dependency.get("workspace") == Some(&Value::Bool(true)) => {
                    join(parent(file), text(root, &format!("/workspace/dependencies/{}/path", escape(key)))?)
                }
                _ => join(directory, text(dependency, "/path")?),
            })
            .map(Reference::Path)
            .collect();
        for (key, dependency) in
            tables.into_iter().flat_map(|holder| ["/dependencies", "/build-dependencies"].into_iter().flat_map(|kind| table(holder, kind)))
        {
            let (base, declared) = match &workspace {
                Some((file, root)) if dependency.get("workspace") == Some(&Value::Bool(true)) => {
                    package.inherited.insert(Inherited { file: file.clone(), pointer: format!("/workspace/dependencies/{}", escape(key)) });
                    (parent(file), root.pointer(&format!("/workspace/dependencies/{}", escape(key))))
                }
                _ => (directory, Some(dependency)),
            };
            package
                .references
                .extend(declared.and_then(|declared| text(declared, "/path")).and_then(|path| join(base, path)).map(Reference::Path));
        }
        Ok(Some(package))
    }

    fn npm(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let directory = parent(path);
        let mut package = self.bare(Ecosystem::Npm, directory);
        if let Some(name) = text(&manifest, "/name") {
            package.name = name.to_owned();
        }
        package.private = manifest.get("private") == Some(&Value::Bool(true)) || manifest.get("name").is_none();
        package.version = version_of(text(&manifest, "/version"));
        package.description = text(&manifest, "/description").map(str::to_owned);
        package.license = text(&manifest, "/license").map(str::to_owned);
        for kind in ["/dependencies", "/peerDependencies", "/optionalDependencies"] {
            for (name, range) in table(&manifest, kind) {
                let range = range.as_str().unwrap_or_default();
                package.references.insert(
                    match ["file:", "link:", "portal:"]
                        .iter()
                        .find_map(|scheme| range.strip_prefix(scheme))
                        .and_then(|path| join(directory, path))
                    {
                        Some(path) => self.crate_of_output(&path).map_or(Reference::Path(path), Reference::Crate),
                        None if kind == "/peerDependencies" => Reference::Peer(Ecosystem::Npm, name.clone()),
                        None => Reference::Name(Ecosystem::Npm, name.clone()),
                    },
                );
                if let Some(catalog) = range.strip_prefix("catalog:") {
                    let pointer = if catalog.is_empty() || catalog == "default" {
                        format!("/catalog/{}", escape(name))
                    } else {
                        format!("/catalogs/{}/{}", escape(catalog), escape(name))
                    };
                    package.inherited.extend(self.nearest(directory, "pnpm-workspace.yaml").map(|file| Inherited { file, pointer }));
                }
            }
        }
        package
            .references
            .extend(table(&manifest, "/devDependencies").map(|(name, _)| Reference::Development(Ecosystem::Npm, name.clone())));
        for kind in ["/bundleDependencies", "/bundledDependencies"] {
            package.references.extend(strings(&manifest, kind).map(|name| Reference::Bundled(Ecosystem::Npm, name.to_owned())));
        }
        if manifest.get("napi").is_some() {
            package.references.insert(Reference::Crate(directory.to_owned()));
        }
        package
            .references
            .extend(strings(&manifest, "/files").filter_map(|file| self.crate_of_output(&join(directory, file)?)).map(Reference::Crate));
        self.scripts(&manifest, directory, &mut package.references);
        Ok(Some(package))
    }

    /// The crate whose `wasm-pack` output directory holds the file or directory `full`.
    fn crate_of_output(&self, full: &str) -> Option<String> {
        let segments: Vec<&str> = full.split('/').collect();
        let output = segments.iter().position(|segment| *segment == "pkg")?;
        let owner = segments.get(..output)?.join("/");
        self.files.contains_key(&join(&owner, "Cargo.toml")?).then_some(owner)
    }

    /// Adds the crates that the scripts behind a build or a publish compile.
    fn scripts(&self, manifest: &Value, directory: &str, references: &mut BTreeSet<Reference>) {
        let scripts: BTreeMap<&str, &str> =
            table(manifest, "/scripts").filter_map(|(name, command)| Some((name.as_str(), command.as_str()?))).collect();
        let mut pending: Vec<&str> = scripts
            .keys()
            .copied()
            .filter(|name| {
                matches!(*name, "prepare" | "prepack" | "prepublishOnly" | "prebuild" | "build" | "postbuild")
                    || name.starts_with("build:")
                    || name.starts_with("build-")
            })
            .collect();
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            let Some(command) = scripts.get(name).filter(|_| seen.insert(name)) else { continue };
            let mut at = directory.to_owned();
            for step in command.split(['&', '|', ';']) {
                let words: Vec<&str> = step.split([' ', '\t', '"', '\'', '=']).filter(|word| !word.is_empty()).collect();
                if let ["cd", target] = words.as_slice() {
                    at = join(&at, target).unwrap_or(at);
                    continue;
                }
                pending.extend(words.iter().filter_map(|word| scripts.get_key_value(*word)).map(|(script, _)| *script));
                let builds_here =
                    words.first().is_some_and(|tool| matches!(*tool, "wasm-pack" | "napi" | "cargo" | "cargo-cp-artifact" | "neon"));
                let mut named = false;
                for (index, word) in words.iter().enumerate() {
                    let target = join(&at, word.strip_suffix("Cargo.toml").unwrap_or(word));
                    if let Some(crate_directory) = target.filter(|target| {
                        word.contains(['/', '.']) && self.files.contains_key(&join(target, "Cargo.toml").unwrap_or_default())
                    }) {
                        references.insert(Reference::Crate(crate_directory));
                        named = true;
                    }
                    if matches!(*word, "-p" | "--package")
                        && builds_here
                        && let Some(name) = words.get(index + 1)
                    {
                        references.insert(Reference::Name(Ecosystem::Cargo, (*name).to_owned()));
                        named = true;
                    }
                }
                if builds_here && !named && self.files.contains_key(&join(&at, "Cargo.toml").unwrap_or_default()) {
                    references.insert(Reference::Crate(at.clone()));
                }
            }
        }
    }

    /// The nearest file of this name in `directory` or above it.
    fn nearest(&self, directory: &str, name: &str) -> Option<String> {
        let mut at = directory;
        loop {
            let path = join(at, name)?;
            if self.files.contains_key(&path) {
                return Some(path);
            }
            if at.is_empty() {
                return None;
            }
            at = parent(at);
        }
    }

    fn python(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        static SETUP_CRATE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"path\s*=\s*["']([^"']*Cargo\.toml)["']"#).ok());
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let Some(name) = text(&manifest, "/project/name").or_else(|| text(&manifest, "/tool/poetry/name")) else { return Ok(None) };
        let directory = parent(path);
        let mut package = Manifest { name: name.to_owned(), ..self.bare(Ecosystem::Python, directory) };
        if let Some(version) = text(&manifest, "/project/version").or_else(|| text(&manifest, "/tool/poetry/version")) {
            // Taken for no version, it would start the package's versions afresh.
            let problem = || format!("the version `{version}` has no counterpart in semantic versioning; write it as three numbers");
            package.version =
                Some(version::from_python(version).ok_or_else(|| ManifestError { path: path.to_owned(), problem: problem() })?);
        }
        package.description = text(&manifest, "/project/description").map(str::to_owned);
        package.license = text(&manifest, "/project/license").or_else(|| text(&manifest, "/project/license/text")).map(str::to_owned);
        package.private = strings(&manifest, "/project/classifiers").any(|classifier| classifier.starts_with("Private ::"))
            || manifest.pointer("/tool/uv/package") == Some(&Value::Bool(false))
            || manifest.pointer("/tool/poetry/package-mode") == Some(&Value::Bool(false));
        let requirements = strings(&manifest, "/project/dependencies")
            .chain(
                table(&manifest, "/project/optional-dependencies")
                    .flat_map(|(_, group)| group.as_array().into_iter().flatten().filter_map(Value::as_str)),
            )
            .chain(strings(&manifest, "/build-system/requires"))
            .map(requirement_name)
            .chain(table(&manifest, "/tool/poetry/dependencies").map(|(name, _)| normalise_python(name)));
        package.references.extend(requirements.map(|name| Reference::Name(Ecosystem::Python, name)));
        let groups = table(&manifest, "/dependency-groups").flat_map(|(_, group)| group.as_array().into_iter().flatten());
        let poetry = table(&manifest, "/tool/poetry/group").flat_map(|(_, group)| table(group, "/dependencies"));
        let developed = groups.filter_map(Value::as_str).map(requirement_name).chain(poetry.map(|(name, _)| normalise_python(name)));
        package.development = developed.map(|name| Reference::Name(Ecosystem::Python, name)).collect();
        let sources = table(&manifest, "/tool/uv/sources").chain(table(&manifest, "/tool/poetry/dependencies"));
        package.references.extend(sources.filter_map(|(_, source)| join(directory, text(source, "/path")?)).map(Reference::Path));

        let backend = text(&manifest, "/build-system/build-backend").unwrap_or_default();
        let mut crates: Vec<&str> = Vec::new();
        if backend.starts_with("maturin") {
            crates.push(text(&manifest, "/tool/maturin/manifest-path").unwrap_or("Cargo.toml"));
        }
        if strings(&manifest, "/build-system/requires").any(|requirement| requirement_name(requirement) == "setuptools-rust") {
            for kind in ["/tool/setuptools-rust/ext-modules", "/tool/setuptools-rust/bins"] {
                let modules = manifest.pointer(kind).and_then(Value::as_array).into_iter().flatten();
                crates.extend(modules.map(|module| text(module, "/path").unwrap_or("Cargo.toml")));
            }
            let setup = self.files.get(&join(directory, "setup.py").unwrap_or_default()).and_then(Option::as_deref);
            let paths = setup.into_iter().zip(SETUP_CRATE.as_ref()).flat_map(|(setup, pattern)| pattern.captures_iter(setup));
            crates.extend(paths.filter_map(|found| found.get(1)).map(|found| found.as_str()));
        }
        package
            .references
            .extend(crates.into_iter().filter_map(|path| join(directory, path)).map(|path| Reference::Crate(parent(&path).to_owned())));
        if package.version.is_none()
            && let Some(Reference::Crate(built)) = package.references.iter().find(|reference| matches!(reference, Reference::Crate(_)))
            && let Some(built) = self.cargo(&join(built, "Cargo.toml").unwrap_or_default())?
        {
            package.version = built.version;
            package.version_from = built.version_from.or_else(|| join(&built.directory, "Cargo.toml"));
        }
        Ok(Some(package))
    }

    fn go(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(source) = self.files.get(path).and_then(Option::as_deref) else { return Ok(None) };
        let directory = parent(path);
        let mut package = self.bare(Ecosystem::Go, directory);
        for line in source.lines() {
            let line = line.split("//").next().unwrap_or_default().trim();
            let words: Vec<&str> = line.split_whitespace().filter(|word| !matches!(*word, "require" | "replace" | "(" | ")")).collect();
            match words.as_slice() {
                ["module", module] => package.name = module.trim_matches('"').to_owned(),
                [_, .., "=>", target] | [_, .., "=>", target, _] if target.starts_with('.') => {
                    package.references.extend(join(directory, target).map(Reference::Path))
                }
                [module, version] if version.starts_with('v') => {
                    package.references.insert(Reference::Name(Ecosystem::Go, (*module).to_owned()));
                }
                _ => {}
            }
        }
        Ok(Some(package))
    }

    fn collection(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let (Some(namespace), Some(name)) = (text(&manifest, "/namespace"), text(&manifest, "/name")) else { return Ok(None) };
        let mut package = Manifest { name: format!("{namespace}.{name}"), ..self.bare(Ecosystem::Galaxy, parent(path)) };
        package.version = version_of(text(&manifest, "/version"));
        package.description = text(&manifest, "/description").map(str::to_owned);
        // Several licences are a list without a word on how they combine.
        package.license = Some(strings(&manifest, "/license").collect::<Vec<_>>())
            .filter(|licenses| licenses.len() == 1)
            .and_then(|licenses| licenses.first().map(|license| (*license).to_owned()));
        package.references.extend(table(&manifest, "/dependencies").map(|(name, _)| Reference::Name(Ecosystem::Galaxy, name.clone())));
        Ok(Some(package))
    }

    /// A role that Galaxy can import. A role without `galaxy_info` is only for the playbooks beside it.
    fn role(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        if !manifest.get("galaxy_info").is_some_and(Value::is_object) {
            return Ok(None);
        }
        // Galaxy takes the name from the repository in the same way.
        let name = text(&manifest, "/galaxy_info/role_name").map_or_else(|| self.repository.replace("ansible-role-", ""), str::to_owned);
        let name = text(&manifest, "/galaxy_info/namespace").map_or(name.clone(), |namespace| format!("{namespace}.{name}"));
        Ok(Some(Manifest {
            name,
            description: text(&manifest, "/galaxy_info/description").map(str::to_owned),
            license: text(&manifest, "/galaxy_info/license").map(str::to_owned),
            ..self.bare(Ecosystem::GalaxyRole, "")
        }))
    }

    fn plugin(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let mut package = self.bare(Ecosystem::ClaudePlugin, parent(parent(path)));
        if let Some(name) = text(&manifest, "/name") {
            package.name = name.to_owned();
        }
        package.version = version_of(text(&manifest, "/version"));
        let dependencies = manifest.get("dependencies").and_then(Value::as_array).into_iter().flatten();
        let names = dependencies.filter_map(|dependency| dependency.as_str().or_else(|| text(dependency, "/name")));
        package
            .references
            .extend(names.map(|name| Reference::Name(Ecosystem::ClaudePlugin, name.split('@').next().unwrap_or(name).to_owned())));
        Ok(Some(package))
    }

    /// A marketplace is a package only when it has a version of its own.
    fn marketplace(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let Some(version) = version_of(text(&manifest, "/metadata/version").or_else(|| text(&manifest, "/version"))) else {
            return Ok(None);
        };
        let mut package = Manifest { version: Some(version), ..self.bare(Ecosystem::ClaudeMarketplace, parent(parent(path))) };
        if let Some(name) = text(&manifest, "/name") {
            package.name = name.to_owned();
        }
        Ok(Some(package))
    }
}
