//! The rules of Maven Central, pub.dev, CocoaPods, JSR and Go.

use crate::config::Ecosystem;
use crate::manifest::others::{Pom, found, pod_pattern};
use crate::manifest::{Files, ManifestError, Reader, join, parent, parse, table, text};
use crate::packages::Package;
use serde_json::Value;

/// What is wrong with a manifest of one of these kinds, or `None` for one of another kind.
pub fn problems(files: &Files, package: &Package, file: &str, source: &str) -> Result<Option<Vec<String>>, ManifestError> {
    let reader = Reader { files, repository: "" };
    let is_there = |name: &str| join(parent(file), name).is_some_and(|path| files.contains_key(&path));
    Ok(Some(match package.ecosystem {
        Ecosystem::Maven if file.ends_with("pom.xml") => maven(&reader, package, file)?,
        Ecosystem::Maven => gradle(package, source),
        Ecosystem::Dart => dart(&parse(file, source)?, package, &is_there),
        Ecosystem::Cocoapods => cocoapods(package, file, source)?,
        Ecosystem::Jsr => jsr(&parse(file, source)?, package, &is_there),
        Ecosystem::Go => go(source),
        _ => return Ok(None),
    }))
}

fn maven(reader: &Reader<'_>, package: &Package, file: &str) -> Result<Vec<String>, ManifestError> {
    let Some(pom) = reader.pom(file)? else { return Ok(Vec::new()) };
    let mut problems = Vec::new();
    if !package.published_name.contains(':') {
        problems.push("it has no `groupId`".to_owned());
    }
    // https://central.sonatype.org/publish/requirements/ names these, and a parent can give them.
    for keys in [
        &["name"][..],
        &["description"],
        &["url"],
        &["licenses", "license", "name"],
        &["developers", "developer"],
        &["scm", "url"],
        &["scm", "connection"],
    ] {
        let has = |pom: &Pom| pom.has(keys).then_some(());
        if reader.inherited_from_pom(&pom, &has)?.is_none() {
            problems.push(format!("it has no `{}`, which Maven Central requires", keys.join("/")));
        }
    }
    problems.extend(pom.snapshots().map(|name| format!("it depends on a snapshot of `{name}`, and Maven Central has no snapshots")));
    Ok(problems)
}

fn gradle(package: &Package, source: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if !package.published_name.contains(':') {
        problems.push(
            "its group cannot be read without running Gradle; write it as `group = \"...\"` there, or as `group=` in gradle.properties"
                .to_owned(),
        );
    }
    if package.version.is_none() {
        problems.push("its version cannot be read without running Gradle, so a new one cannot be written; write it as `version = \"...\"` there, or as `version=` in gradle.properties".to_owned());
    }
    // The plugin of Vanniktech makes both by itself.
    if !source.contains("vanniktech") {
        for (what, call) in [("sources", "withSourcesJar"), ("documentation", "withJavadocJar")] {
            if !source.contains(call) {
                problems.push(format!("it makes no jar of its {what}, which Maven Central requires; call `{call}()` in `java`"));
            }
        }
    }
    problems
}

fn dart(manifest: &Value, package: &Package, is_there: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut problems = Vec::new();
    let name = &package.published_name;
    let plain = |character: char| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_';
    if !name.chars().all(plain) || name.starts_with(|first: char| first.is_ascii_digit()) {
        problems.push(format!("`{name}` is not a name that pub.dev takes, which has lower case letters, digits and `_`"));
    }
    if package.description.as_deref().unwrap_or_default().is_empty() {
        problems.push("it has no `description`, which pub.dev requires".to_owned());
    }
    if text(manifest, "/environment/sdk").is_none() {
        problems.push("it does not say in `environment.sdk` which versions of Dart it runs on".to_owned());
    }
    if !is_there("LICENSE") {
        problems.push("there is no LICENSE beside it, which pub.dev requires".to_owned());
    }
    for (name, dependency) in table(manifest, "/dependencies") {
        for source in ["path", "git"] {
            if dependency.get(source).is_some() {
                problems.push(format!("the dependency `{name}` has a `{source}`, which pub.dev refuses; use a version, and `dependency_overrides` for development"));
            }
        }
    }
    problems
}

fn cocoapods(package: &Package, file: &str, source: &str) -> Result<Vec<String>, ManifestError> {
    let json: Option<Value> = file.ends_with(".json").then(|| parse(file, source)).transpose()?;
    let has = |field: &str| match &json {
        Some(json) => json.get(field).is_some(),
        None => found(&format!(r"(?m)^[ \t]*\w+\.({field})[ \t]*="), source).is_some(),
    };
    let mut problems = Vec::new();
    for field in ["summary", "homepage", "license", "source"] {
        if !has(field) {
            problems.push(format!("it has no `{field}`, which CocoaPods requires"));
        }
    }
    if !has("authors") && !has("author") {
        problems.push("it has no `authors`, which CocoaPods requires".to_owned());
    }
    // Written out, the tag would stay at the version it has now.
    let tag = r#"(?::tag[ \t]*=>|tag:)[ \t]*["']([^"'#]+)["']"#;
    let version = package.version.as_ref().map(ToString::to_string).unwrap_or_default();
    if json.is_none() && found(tag, source).is_some_and(|tag| tag.contains(&version)) && found(&pod_pattern("version"), source).is_some() {
        problems.push("its `source` names a tag by its text, so the next version would point at this one's code; write the version in it as `#{spec.version}`".to_owned());
    }
    Ok(problems)
}

fn jsr(manifest: &Value, package: &Package, is_there: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut problems = Vec::new();
    let name = &package.published_name;
    let part = |part: &str| {
        !part.is_empty() && part.chars().all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-')
    };
    if !name.strip_prefix('@').and_then(|name| name.split_once('/')).is_some_and(|(scope, name)| part(scope) && part(name)) {
        problems.push(format!("`{name}` is not a name that JSR takes, which looks like `@scope/name`"));
    }
    let exports: Vec<&str> = match manifest.get("exports") {
        Some(Value::String(path)) => vec![path],
        Some(Value::Object(paths)) => paths.values().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    problems.extend(exports.iter().filter(|path| !is_there(path)).map(|path| format!("`exports` names {path}, which does not exist")));
    if manifest.get("license").is_none() && !["LICENSE", "LICENSE.md", "LICENSE.txt", "LICENCE"].iter().any(|name| is_there(name)) {
        problems.push("it has no `license`, and there is no LICENSE beside it".to_owned());
    }
    problems
}

fn go(source: &str) -> Vec<String> {
    let local =
        source.lines().filter_map(|line| line.split("//").next()?.split_once("=>")).filter(|(_, target)| target.trim().starts_with('.'));
    let name = |module: &str| module.trim().trim_start_matches("replace").split_whitespace().next().unwrap_or_default().to_owned();
    local
        .map(|(module, _)| {
            format!("it replaces `{}` with a directory, which nobody who installs the module has, and `go install` refuses", name(module))
        })
        .collect()
}
