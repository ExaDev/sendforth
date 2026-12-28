//! The manifests of Maven, Gradle, Dart, CocoaPods and JSR. Those that are programs are read only as far as their values are written out in them.

use super::{Manifest, ManifestError, Reader, Reference, file_name, join, parent, table, text};
use crate::config::Ecosystem;
use crate::document::{Document, Node};
use regex::Regex;
use semver::Version;
use serde_json::Value;
use std::collections::BTreeSet;

/// The files that can hold the group and the version of a Gradle module, nearest first.
const GRADLE: [&str; 3] = ["build.gradle.kts", "build.gradle", "gradle.properties"];

/// Whether discovery reads files with this name.
pub fn is_read(name: &str) -> bool {
    kind(name).is_some() || matches!(name, "gradle.properties" | "settings.gradle" | "settings.gradle.kts")
}

/// The kind of package that a manifest with this name describes.
pub fn kind(name: &str) -> Option<Ecosystem> {
    match name {
        "pom.xml" | "build.gradle" | "build.gradle.kts" => Some(Ecosystem::Maven),
        "pubspec.yaml" => Some(Ecosystem::Dart),
        "jsr.json" | "jsr.jsonc" | "deno.json" | "deno.jsonc" => Some(Ecosystem::Jsr),
        name if name.ends_with(".podspec") || name.ends_with(".podspec.json") => Some(Ecosystem::Cocoapods),
        _ => None,
    }
}

/// A version of one, two or three numbers, and without the `-SNAPSHOT` that Maven has between releases.
pub fn lenient(text: &str) -> Option<Version> {
    let text = text.strip_suffix("-SNAPSHOT").unwrap_or(text);
    let (numbers, rest) = text.find(['-', '+']).map_or((text, ""), |at| text.split_at(at));
    let missing = 3_usize.checked_sub(numbers.split('.').count())?;
    Version::parse(&format!("{numbers}{}{rest}", ".0".repeat(missing))).ok()
}

/// The first group of the first match of `pattern`, which this file writes and which is therefore valid.
pub fn found<'a>(pattern: &str, text: &'a str) -> Option<&'a str> {
    Some(Regex::new(pattern).ok()?.captures(text)?.get(1)?.as_str())
}

/// A Gradle file's assignment of a text to `name`: `name = "value"`, `name 'value'` or, in a properties file, `name=value`.
pub fn gradle_pattern(file: &str, name: &str) -> String {
    if file_name(file) == "gradle.properties" {
        format!(r"(?m)^[ \t]*{name}[ \t]*[=:][ \t]*(\S+)[ \t]*$")
    } else {
        format!(r#"(?m)^[ \t]*(?:project\.)?{name}(?:[ \t]*=[ \t]*|[ \t]+)["']([^"'$]+)["']"#)
    }
}

/// The names under which a Gradle file of this name can hold the version.
pub fn gradle_versions(file: &str) -> &'static [&'static str] {
    if file_name(file) == "gradle.properties" { &["version", "VERSION_NAME"] } else { &["version"] }
}

/// The pattern of a podspec's assignment to `field`.
pub fn pod_pattern(field: &str) -> String {
    format!(r#"(?m)^[ \t]*\w+\.{field}[ \t]*=[ \t]*["']([^"'#]+)["']"#)
}

/// A Maven project in the repository.
pub struct Pom {
    path: String,
    document: Document,
}

impl Pom {
    fn project(&self) -> Option<&Node> {
        self.document.root().get("project")
    }

    /// The text of an element, as it is written.
    pub fn raw(&self, keys: &[&str]) -> Option<&str> {
        self.document.scalar(self.project()?.at(keys)?)
    }

    /// Whether there is such an element, whatever is in it.
    pub fn has(&self, keys: &[&str]) -> bool {
        self.project().and_then(|project| project.at(keys)).is_some()
    }

    /// The names of the snapshots it depends on.
    pub fn snapshots(&self) -> impl Iterator<Item = String> {
        let field = |node: &Node, name: &str| node.get(name).and_then(|node| self.document.scalar(node)).map(str::to_owned);
        self.all(&["dependencies"], "dependency")
            .filter(move |node| field(node, "version").is_some_and(|version| version.ends_with("-SNAPSHOT")))
            .filter_map(move |node| field(node, "artifactId"))
    }

    fn all<'a>(&'a self, keys: &[&str], name: &'a str) -> impl Iterator<Item = &'a Node> {
        let holder = self.project().and_then(|project| project.at(keys));
        holder.into_iter().flat_map(Node::entries).filter(move |(key, _)| *key == name).map(|(_, node)| node)
    }
}

impl Reader<'_> {
    /// The manifest at `path`, if it is one of a package.
    pub fn other(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        match kind(file_name(path)) {
            Some(Ecosystem::Maven) if file_name(path) == "pom.xml" => self.maven(path),
            Some(Ecosystem::Maven) => Ok(self.gradle(path)),
            Some(Ecosystem::Dart) => self.dart(path),
            Some(Ecosystem::Cocoapods) => self.pod(path),
            Some(Ecosystem::Jsr) => self.jsr(path),
            _ => Ok(None),
        }
    }

    fn source(&self, path: &str) -> Option<&str> {
        self.files.get(path)?.as_deref()
    }

    /// The Maven project at `path`.
    pub fn pom(&self, path: &str) -> Result<Option<Pom>, ManifestError> {
        let Some(source) = self.source(path) else { return Ok(None) };
        let failed = |error: crate::document::DocumentError| ManifestError { path: path.to_owned(), problem: error.to_string() };
        Ok(Some(Pom { path: path.to_owned(), document: Document::read(path, source).map_err(failed)? }))
    }

    /// The parent of a Maven project, when it is in the repository.
    pub fn parent_pom(&self, pom: &Pom) -> Result<Option<Pom>, ManifestError> {
        let Some(artifact) = pom.raw(&["parent", "artifactId"]) else { return Ok(None) };
        let relative = pom.raw(&["parent", "relativePath"]).unwrap_or("../pom.xml");
        let Some(mut path) = join(parent(&pom.path), relative) else { return Ok(None) };
        if !path.ends_with(".xml") {
            path = join(&path, "pom.xml").unwrap_or(path);
        }
        Ok(self.pom(&path)?.filter(|found| found.path != pom.path && found.raw(&["artifactId"]) == Some(artifact)))
    }

    /// The first value that `find` has for a Maven project or one it inherits from, with the file that holds it.
    pub fn inherited_from_pom<T>(&self, pom: &Pom, find: &dyn Fn(&Pom) -> Option<T>) -> Result<Option<(String, T)>, ManifestError> {
        if let Some(value) = find(pom) {
            return Ok(Some((pom.path.clone(), value)));
        }
        match self.parent_pom(pom)? {
            Some(parent) => self.inherited_from_pom(&parent, find),
            None => Ok(None),
        }
    }

    /// The value of an element whose text can name a property, and the file that holds the value.
    fn resolved(&self, pom: &Pom, value: &str) -> Result<Option<(String, String)>, ManifestError> {
        let Some(name) = value.strip_prefix("${").and_then(|rest| rest.strip_suffix('}')) else {
            return Ok(Some((pom.path.clone(), value.to_owned())));
        };
        match name {
            "project.version" | "version" => self.pom_version(pom),
            "project.groupId" => self.pom_group(pom).map(|group| group.map(|group| (pom.path.clone(), group))),
            name => self.inherited_from_pom(pom, &|pom| pom.raw(&["properties", name]).map(str::to_owned)),
        }
    }

    fn pom_group(&self, pom: &Pom) -> Result<Option<String>, ManifestError> {
        let group = pom.raw(&["groupId"]).or_else(|| pom.raw(&["parent", "groupId"]));
        // A project that names itself has no group of its own.
        let group = group.filter(|group| !group.starts_with("${project."));
        Ok(group.map(|group| self.resolved(pom, group)).transpose()?.flatten().map(|(_, group)| group))
    }

    /// The version of a Maven project, and the file whose text holds it.
    fn pom_version(&self, pom: &Pom) -> Result<Option<(String, String)>, ManifestError> {
        match pom.raw(&["version"]) {
            Some(version) if version.starts_with("${project.") => Ok(None),
            Some(version) => self.resolved(pom, version),
            None => match self.parent_pom(pom)? {
                Some(parent) => self.pom_version(&parent),
                None => Ok(None),
            },
        }
    }

    fn maven(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(pom) = self.pom(path)? else { return Ok(None) };
        let Some(name) = pom.raw(&["artifactId"]) else { return Ok(None) };
        let mut package = self.described(Ecosystem::Maven, path, name);
        let group = self.pom_group(&pom)?;
        package.coordinates = group.as_ref().map(|group| format!("{group}:{name}"));
        if let Some((file, version)) = self.pom_version(&pom)? {
            package.version = lenient(&version);
            package.version_from = (file != path).then_some(file);
        }
        package.description = self.inherited_from_pom(&pom, &|pom| pom.raw(&["description"]).map(str::to_owned))?.map(|(_, text)| text);
        let license = |pom: &Pom| pom.raw(&["licenses", "license", "name"]).map(str::to_owned);
        package.license = self.inherited_from_pom(&pom, &license)?.map(|(_, text)| text);
        let skipped = |pom: &Pom| pom.raw(&["properties", "maven.deploy.skip"]).map(|skip| skip == "true");
        package.private = self.inherited_from_pom(&pom, &skipped)?.is_some_and(|(_, skip)| skip) || package.version.is_none();
        if let Some(parent) = self.parent_pom(&pom)?
            && let (Some(group), Some(artifact)) = (self.pom_group(&parent)?, parent.raw(&["artifactId"]))
        {
            package.references.insert(Reference::Name(Ecosystem::Maven, format!("{group}:{artifact}")));
        }
        for dependency in pom.all(&["dependencies"], "dependency") {
            let field = |name: &str| dependency.get(name).and_then(|node| pom.document.scalar(node));
            let (Some(their_group), Some(artifact)) = (field("groupId"), field("artifactId")) else { continue };
            let Some((_, their_group)) = self.resolved(&pom, their_group)? else { continue };
            let name = format!("{their_group}:{artifact}");
            let for_tests = field("scope") == Some("test");
            package.references.insert(if for_tests {
                Reference::Development(Ecosystem::Maven, name)
            } else {
                Reference::Name(Ecosystem::Maven, name)
            });
        }
        Ok(Some(package))
    }

    fn described(&self, ecosystem: Ecosystem, path: &str, name: &str) -> Manifest {
        Manifest { name: name.to_owned(), path: Some(path.to_owned()), ..self.bare(ecosystem, parent(path)) }
    }

    /// The nearest Gradle file at `directory` or above it that writes one of these names out, and the value.
    fn gradle_value(&self, directory: &str, names: &dyn Fn(&str) -> &'static [&'static str]) -> Option<(String, String)> {
        let mut at = Some(directory);
        while let Some(directory) = at {
            for file in GRADLE.iter().filter_map(|file| join(directory, file)) {
                let Some(source) = self.source(&file) else { continue };
                let value = names(&file).iter().find_map(|name| found(&gradle_pattern(&file, name), source));
                if let Some(value) = value {
                    return Some((file, value.to_owned()));
                }
            }
            at = (!directory.is_empty()).then(|| parent(directory));
        }
        None
    }

    /// A module of a Gradle build that has a plugin for publishing. An application or the `android` directory of a Flutter plugin has none.
    fn gradle(&self, path: &str) -> Option<Manifest> {
        let source = self.source(path)?;
        if !["maven-publish", "com.vanniktech.maven.publish"].iter().any(|plugin| source.contains(plugin)) {
            return None;
        }
        // A plugin that is only made available to the modules is not applied here.
        let applied = source.lines().filter(|line| line.contains("maven-publish") || line.contains("maven.publish"));
        if !applied.clone().any(|line| !line.contains("apply false") && !line.trim_start().starts_with("//")) {
            return None;
        }
        let directory = parent(path);
        let settings = ["settings.gradle.kts", "settings.gradle"].iter().find_map(|file| self.source(&join(directory, file)?));
        let named = found(&gradle_pattern(path, "artifactId"), source)
            .or_else(|| {
                found(&gradle_pattern("gradle.properties", "POM_ARTIFACT_ID"), self.source(&join(directory, "gradle.properties")?)?)
            })
            .or_else(|| found(&gradle_pattern(path, r"rootProject\.name"), settings?));
        let mut package = self.bare(Ecosystem::Maven, directory);
        if let Some(name) = named {
            package.name = name.to_owned();
        }
        package.path = Some(path.to_owned());
        let groups = |file: &str| -> &'static [&'static str] {
            if file_name(file) == "gradle.properties" { &["group", "GROUP"] } else { &["group"] }
        };
        let group = self.gradle_value(directory, &groups).map(|(_, group)| group);
        package.coordinates = group.map(|group| format!("{group}:{}", package.name));
        if let Some((file, version)) = self.gradle_value(directory, &gradle_versions) {
            package.version = lenient(&version);
            package.version_from = (file != path).then_some(file);
        }
        package.description = found(&gradle_pattern(path, "description"), source).map(str::to_owned);
        // `project(":core")` is the module in that directory, unless the settings move it.
        let modules = Regex::new(r#"project\(\s*(?:path\s*[:=]\s*)?["']:([^"']+)["']"#).ok();
        let root = self.nearest(directory, "settings.gradle.kts").or_else(|| self.nearest(directory, "settings.gradle"));
        let base = root.as_deref().map(parent).unwrap_or_default();
        let modules = modules.iter().flat_map(|pattern| pattern.captures_iter(source)).filter_map(|found| found.get(1));
        package.references.extend(modules.filter_map(|module| join(base, &module.as_str().replace(':', "/"))).map(Reference::Path));
        Some(package)
    }

    fn dart(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let Some(name) = text(&manifest, "/name") else { return Ok(None) };
        let mut package = self.described(Ecosystem::Dart, path, name);
        package.version = text(&manifest, "/version").and_then(|version| Version::parse(version).ok());
        package.description = text(&manifest, "/description").map(|text| text.trim().to_owned());
        package.private = package.version.is_none() || text(&manifest, "/publish_to") == Some("none");
        for (name, dependency) in table(&manifest, "/dependencies") {
            package.references.insert(match text(dependency, "/path").and_then(|path| join(&package.directory, path)) {
                Some(directory) => Reference::Path(directory),
                None => Reference::Name(Ecosystem::Dart, name.clone()),
            });
        }
        package
            .references
            .extend(table(&manifest, "/dev_dependencies").map(|(name, _)| Reference::Development(Ecosystem::Dart, name.clone())));
        Ok(Some(package))
    }

    /// A podspec that takes its version from elsewhere belongs to the package it stands in, such as one of React Native. So does that of a Flutter plugin.
    fn pod(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        if self.nearest(parent(path), "pubspec.yaml").is_some() {
            return Ok(None);
        }
        let Some(source) = self.source(path) else { return Ok(None) };
        if path.ends_with(".json") {
            let manifest: Value = super::parse(path, source)?;
            let (Some(name), Some(version)) = (text(&manifest, "/name"), text(&manifest, "/version")) else { return Ok(None) };
            let mut package = self.described(Ecosystem::Cocoapods, path, name);
            package.version = lenient(version);
            package.description = text(&manifest, "/summary").map(str::to_owned);
            package.license = text(&manifest, "/license/type").or_else(|| text(&manifest, "/license")).map(str::to_owned);
            package
                .references
                .extend(table(&manifest, "/dependencies").map(|(name, _)| Reference::Name(Ecosystem::Cocoapods, root_pod(name))));
            return Ok(Some(package));
        }
        let field = |name: &str| found(&pod_pattern(name), source);
        let (Some(name), Some(version)) = (field("name"), field("version")) else { return Ok(None) };
        let mut package = self.described(Ecosystem::Cocoapods, path, name);
        package.version = lenient(version);
        package.description = field("summary").map(str::to_owned);
        let kind = r#"(?m)^[ \t]*\w+\.license[ \t]*=.*?(?::type[ \t]*=>|type:)[ \t]*["']([^"']+)["']"#;
        package.license = found(kind, source).or_else(|| field("license")).map(str::to_owned);
        let needed = Regex::new(r#"(?m)^[ \t]*\w+\.dependency[ \t(]+["']([^"']+)["']"#).ok();
        let needed: BTreeSet<Reference> = needed
            .iter()
            .flat_map(|pattern| pattern.captures_iter(source))
            .filter_map(|found| Some(Reference::Name(Ecosystem::Cocoapods, root_pod(found.get(1)?.as_str()))))
            .collect();
        package.references.extend(needed);
        Ok(Some(package))
    }

    /// A `deno.json` without `exports` configures Deno and describes no package. Where both files are, JSR reads `jsr.json`.
    fn jsr(&self, path: &str) -> Result<Option<Manifest>, ManifestError> {
        let has = |name: &str| join(parent(path), name).is_some_and(|other| self.files.contains_key(&other));
        if file_name(path).starts_with("deno.") && (has("jsr.json") || has("jsr.jsonc")) {
            return Ok(None);
        }
        let Some(manifest) = self.load(path)? else { return Ok(None) };
        let Some(name) = text(&manifest, "/name").filter(|_| manifest.get("exports").is_some()) else { return Ok(None) };
        let mut package = self.described(Ecosystem::Jsr, path, name);
        package.version = text(&manifest, "/version").and_then(|version| Version::parse(version).ok());
        package.license = text(&manifest, "/license").map(str::to_owned);
        package.private = manifest.get("publish") == Some(&Value::Bool(false));
        let needed = table(&manifest, "/imports").filter_map(|(_, target)| jsr_import(target.as_str()?));
        package.references.extend(needed.map(|(name, _)| Reference::Name(Ecosystem::Jsr, name.to_owned())));
        Ok(Some(package))
    }
}

/// The pod that a subspec such as `Demo/Core` belongs to.
fn root_pod(name: &str) -> String {
    name.split('/').next().unwrap_or(name).to_owned()
}

/// The package and the range of an import such as `jsr:@demo/text@^1.0.0/part`.
pub fn jsr_import(target: &str) -> Option<(&str, &str)> {
    let rest = target.strip_prefix("jsr:")?.trim_start_matches('/');
    let end = rest.match_indices('/').nth(1).map_or(rest.len(), |(at, _)| at);
    let whole = rest.get(..end)?;
    let at = whole.rfind('@').filter(|at| *at > 0).unwrap_or(whole.len());
    Some((whole.get(..at)?, whole.get(at..)?.trim_start_matches('@')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_can_have_fewer_numbers() {
        for (text, version) in
            [("1.0-SNAPSHOT", Some("1.0.0")), ("2", Some("2.0.0")), ("1.2.3-rc.1", Some("1.2.3-rc.1")), ("1.2.3.4", None)]
        {
            assert_eq!(lenient(text).map(|version| version.to_string()).as_deref(), version, "{text}");
        }
    }

    #[test]
    fn an_import_names_a_package_and_a_range() {
        assert_eq!(jsr_import("jsr:@demo/text@^1.0.0"), Some(("@demo/text", "^1.0.0")));
        assert_eq!(jsr_import("jsr:/@demo/text@1/part/of"), Some(("@demo/text", "1")));
        assert_eq!(jsr_import("jsr:@demo/text"), Some(("@demo/text", "")));
        assert_eq!(jsr_import("npm:chalk@5"), None);
    }
}
