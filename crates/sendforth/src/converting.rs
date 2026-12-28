//! The operation that gives a repository its configuration, from the one it has for semantic-release where there is one.

use crate::configuration::{evaluate, parse_plain};
use crate::operation::{Context, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail};
use clap::Args;
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::channel::DEFAULT;
use sendforth_core::config::{Config, Ecosystem, SCRIPT_EXTENSIONS, file_names};
use sendforth_core::manifest::{self, Files};
use sendforth_core::tag::TagFormat;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The file that `init` writes.
const FILE: &str = "sendforth.config.toml";

/// Writes a configuration.
#[derive(Debug)]
pub struct Init;

/// What `init` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InitInput {
    /// The semantic-release configuration to convert. Found by itself when it has one of semantic-release's own file names.
    #[arg(long, value_name = "FILE")]
    from: Option<PathBuf>,
}

impl Operation for Init {
    const NAME: &'static str = "init";
    const ABOUT: &'static str = "Write a configuration file, converting the one for semantic-release if there is one";
    const EFFECT: Effect = Effect::Local;
    type Input = InitInput;
    type Output = Report;

    fn run(input: InitInput, context: &Context) -> Result<Report> {
        let git = context.git()?;
        let root = git.directory();
        if let Some(existing) = file_names().into_iter().find(|name| root.join(name).exists()) {
            bail!("the repository has a configuration already, in {existing}");
        }
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        let settings = match input.from.or_else(|| find(root)) {
            Some(path) => {
                let source = read(&path)?.with_context(|| format!("{} holds no semantic-release configuration", path.display()))?;
                let name = path.strip_prefix(root).unwrap_or(&path).display().to_string();
                report
                    .notes
                    .push(format!("{name} is no longer used; remove it, and semantic-release and its plugins, once a release has worked"));
                let mut converted = convert(&source, &mut report.notes);
                if git.commit_of("HEAD").is_some() {
                    one_version(&mut converted, &git.name(git.address().as_deref())?, &git.files("HEAD")?, &git.tag_names()?)?;
                }
                // What the loader would refuse must not be written.
                serde_path_to_error::deserialize::<_, Config>(&converted).with_context(|| format!("{name} cannot be converted"))?;
                converted
            }
            None => json!({}),
        };
        let schema = format!("https://github.com/ExaDev/sendforth/releases/download/v{}/sendforth.schema.json", env!("CARGO_PKG_VERSION"));
        let text = format!("#:schema {schema}\n\n{}", toml::to_string(&settings)?);
        report.act(format!("write {FILE}"), || Ok(std::fs::write(root.join(FILE), text)?))?;
        Ok(report)
    }
}

/// The first file that semantic-release would read.
fn find(root: &Path) -> Option<PathBuf> {
    let extensions = ["json", "yaml", "yml"].iter().chain(SCRIPT_EXTENSIONS);
    let names = [".releaserc".to_owned()].into_iter().chain(extensions.map(|extension| format!(".releaserc.{extension}")));
    let names = names.chain(SCRIPT_EXTENSIONS.iter().map(|extension| format!("release.config.{extension}")));
    let manifest = root.join("package.json");
    if read(&manifest).ok().flatten().is_some() {
        return Some(manifest);
    }
    names.map(|name| root.join(name)).find(|path| path.is_file())
}

fn read(path: &Path) -> Result<Option<Value>> {
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or_default();
    if SCRIPT_EXTENSIONS.contains(&extension) {
        return evaluate(path).map(Some);
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("{} cannot be read", path.display()))?;
    let value = parse_plain(&text).with_context(|| path.display().to_string())?;
    let is_manifest = path.file_name().is_some_and(|name| name == "package.json");
    Ok(if is_manifest { value.get("release").cloned() } else { Some(value) }.filter(Value::is_object))
}

/// Sets a value below tables that are made as needed.
fn set(settings: &mut Value, path: &[&str], value: Value) {
    let Some((name, tables)) = path.split_last() else { return };
    let mut place = settings;
    for table in tables {
        let Some(fields) = place.as_object_mut() else { return };
        place = fields.entry(*table).or_insert_with(|| Value::Object(Map::new()));
    }
    if let Some(fields) = place.as_object_mut() {
        fields.insert((*name).to_owned(), value);
    }
}

fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(values) => {
            values.iter().filter_map(|value| value.as_str().or_else(|| value.get("path")?.as_str())).map(str::to_owned).collect()
        }
        _ => Vec::new(),
    }
}

/// A level as sendforth names it, or `None` for one of semantic-release's prerelease levels, which channels replace.
fn level(value: &Value) -> Option<&str> {
    match value {
        Value::Bool(false) | Value::Null => Some("none"),
        Value::String(level) => Some(level.as_str()).filter(|level| ["patch", "minor", "major"].contains(level)),
        _ => None,
    }
}

/// The configuration that does what this semantic-release configuration does. What has no counterpart goes into `notes`.
#[must_use]
pub fn convert(source: &Value, notes: &mut Vec<String>) -> Value {
    // What semantic-release does without being told: it leaves 0.x on the first breaking change, starts at 1.0.0 and counts every commit.
    let mut settings = json!({
        "versioning": { "first_release": "1.0.0", "initial_development": { "major": "major" } },
        "user_facing": { "enabled": false },
        "release": { "enabled": false },
    });
    if let Some(format) = source["tagFormat"].as_str() {
        set(&mut settings, &["tag"], format.replace("${version}", "{version}").into());
    }
    branches(&mut settings, &source["branches"], notes);
    let defaults = json!([
        "@semantic-release/commit-analyzer",
        "@semantic-release/release-notes-generator",
        "@semantic-release/npm",
        "@semantic-release/github"
    ]);
    let plugins = source.get("plugins").unwrap_or(&defaults);
    for plugin in plugins.as_array().into_iter().flatten() {
        let (name, options) = match plugin {
            Value::Array(parts) => (parts.first(), parts.get(1).cloned().unwrap_or(Value::Null)),
            name => (Some(name), Value::Null),
        };
        let Some(name) = name.and_then(Value::as_str) else {
            notes.push("a plugin written in the configuration itself is not converted; what it did can be a command in `hooks` or a program in `plugins`".to_owned());
            continue;
        };
        match name {
            "@semantic-release/commit-analyzer" => analyzer(&mut settings, &options, notes),
            "@semantic-release/release-notes-generator" => generator(&mut settings, &options),
            "@semantic-release/changelog" => {
                set(&mut settings, &["changelog", "file"], options.get("changelogFile").cloned().unwrap_or_else(|| "CHANGELOG.md".into()));
                if let Some(title) = options.get("changelogTitle") {
                    set(&mut settings, &["changelog", "title"], title.clone());
                }
            }
            "@semantic-release/git" => git(&mut settings, &options),
            "@semantic-release/github" => github(&mut settings, &options),
            "@semantic-release/npm" => npm(&mut settings, &options, notes),
            "@semantic-release/exec" => exec(&mut settings, &options, notes),
            _ if name.contains("user-facing") => {
                set(&mut settings, &["user_facing", "enabled"], true.into());
                for (theirs, ours) in [("include", "include"), ("exclude", "exclude")] {
                    if let Some(globs) = options.get(theirs) {
                        set(&mut settings, &["user_facing", ours], strings(globs).into());
                    }
                }
                analyzer(&mut settings, &options, notes);
            }
            // Finding the packages of a repository and what depends on what is sendforth's own work.
            _ if name.contains("workspace") => {}
            _ => notes
                .push(format!("the plugin `{name}` is not converted; what it did can be a command in `hooks` or a program in `plugins`")),
        }
    }
    settings
}

/// Makes a repository of several packages release as one, as semantic-release does without a tool that runs it for each package. Such a tool is recognised by the last of `tags`, which come newest first: it is a version, but not in the format of the configuration.
///
/// # Errors
///
/// Fails when a manifest among `files` does not parse, or the configured tag format is not valid.
pub fn one_version(settings: &mut Value, repository: &str, files: &Files, tags: &[String]) -> Result<()> {
    let manifests = manifest::read(files, repository, &[], &|ecosystem| !ecosystem.is_asked_for())?;
    let format = TagFormat::try_from(settings["tag"].as_str().unwrap_or("v{version}").to_owned())?;
    let is_version = |tag: &str| {
        tag.match_indices(['v', '@', '-', '/']).any(|(at, _)| tag.get(at + 1..).is_some_and(|rest| Version::parse(rest).is_ok()))
    };
    let whole =
        tags.iter().find_map(|tag| if format.parse(repository, tag).is_some() { Some(true) } else { is_version(tag).then_some(false) });
    if whole == Some(false) || format.as_str().contains("{name}") {
        return Ok(());
    }
    // The default here depends on the kind of package.
    set(settings, &["tag"], format.as_str().into());
    if manifests.len() < 2 {
        return Ok(());
    }
    let npm = manifests.iter().find(|manifest| manifest.ecosystem == Ecosystem::Npm && manifest.directory.is_empty());
    let (name, ecosystem) = npm.map_or((repository, Ecosystem::Generic), |manifest| (manifest.name.as_str(), Ecosystem::Npm));
    set(settings, &["packages", name], json!({ "path": ".", "ecosystem": ecosystem, "sources": ["**"] }));
    Ok(())
}

/// The forms in which semantic-release's documentation writes "every maintenance branch".
const EVERY_RANGE: [&str; 2] = ["+([0-9])?(.{+([0-9]),x}).x", "+([0-9])?(.+([0-9])).x"];

/// The branches that releases are made from, which are these when the configuration names none.
fn branches(settings: &mut Value, given: &Value, notes: &mut Vec<String>) {
    let entries = match given {
        Value::Null => vec![
            json!(EVERY_RANGE[0]),
            json!("master"),
            json!("main"),
            json!("next"),
            json!("next-major"),
            json!({ "name": "beta", "prerelease": true }),
            json!({ "name": "alpha", "prerelease": true }),
        ],
        Value::Array(entries) => entries.clone(),
        one => vec![one.clone()],
    };
    let mut converted = Vec::new();
    for entry in entries {
        let field = |name: &str| entry.get(name).unwrap_or(&Value::Null);
        let name = entry.as_str().or_else(|| field("name").as_str()).unwrap_or_default();
        let name = if EVERY_RANGE.contains(&name) { "[0-9]*.x" } else { name };
        // These start the forms that only a shell's extended globs have.
        if name.is_empty() || ["+(", "?(", "*(", "@(", "!"].iter().any(|form| name.contains(form)) {
            notes.push(format!("the branch {entry} is not converted; write it under `branches`"));
            continue;
        }
        let mut fields = Map::from_iter([("name".to_owned(), Value::from(name))]);
        let mut take = |field: &str, value: Option<&str>| {
            let Some(value) = value.map(|value| value.replace("${name}", "{name}")) else { return };
            if value.contains("${") {
                notes.push(format!("the `{field}` of the branch `{name}` holds more than its name; write it under `branches`"));
                return;
            }
            fields.insert(field.to_owned(), value.into());
        };
        let (prerelease, channel) = (field("prerelease"), field("channel"));
        take("range", field("range").as_str());
        take("prerelease", if *prerelease == true { Some("{name}") } else { prerelease.as_str() });
        // `false` and an empty name both stand for the channel of people who ask for none.
        take("channel", if *channel == false || *channel == "" { Some(DEFAULT) } else { channel.as_str() });
        converted.push(if fields.len() == 1 { name.into() } else { Value::Object(fields) });
    }
    set(settings, &["branches"], converted.into());
}

fn analyzer(settings: &mut Value, options: &Value, notes: &mut Vec<String>) {
    let mut rules: Vec<(usize, Value)> = Vec::new();
    for rule in options["releaseRules"].as_array().into_iter().flatten() {
        let Some(release) = level(&rule["release"]) else {
            notes.push(format!("the release rule {rule} is not converted"));
            continue;
        };
        let known = rule
            .as_object()
            .is_some_and(|fields| fields.keys().all(|key| ["type", "scope", "breaking", "release"].contains(&key.as_str())));
        match (known, rule["type"].as_str(), rule["scope"].as_str(), rule["breaking"].as_bool()) {
            (true, Some(kind), None, None) => set(settings, &["versioning", "types", kind], release.into()),
            (true, None, None, Some(true)) => set(settings, &["versioning", "breaking"], release.into()),
            (true, ..) => {
                let rank = ["major", "minor", "patch"].iter().position(|level| *level == release).unwrap_or(3);
                rules.push((
                    rank,
                    rule.as_object()
                        .map(|fields| {
                            let mut fields = fields.clone();
                            fields.insert("release".to_owned(), release.into());
                            Value::Object(fields)
                        })
                        .unwrap_or_default(),
                ));
            }
            _ => notes.push(format!("the release rule {rule} is not converted")),
        }
    }
    let levels = settings["versioning"].get("types").and_then(Value::as_object).into_iter().flatten();
    let lowered: Vec<&str> = levels.filter(|(_, level)| *level != "major").map(|(kind, _)| kind.as_str()).collect();
    if !lowered.is_empty() && settings["versioning"].get("breaking").is_none() {
        notes.push(format!(
            "semantic-release takes a release rule for a type before the mark of a breaking change, so a breaking change of the type {} was no major release; it is one now",
            lowered.join(", ")
        ));
    }
    // Of the rules that match a commit, semantic-release takes the highest and sendforth the first.
    rules.sort_by_key(|(rank, _)| *rank);
    if !rules.is_empty() {
        set(settings, &["versioning", "rules"], rules.into_iter().map(|(_, rule)| rule).collect());
    }
    let keywords = options.pointer("/parserOpts/noteKeywords").map(strings).unwrap_or_default();
    if !keywords.is_empty() {
        set(settings, &["commits", "breaking_keywords"], keywords.into());
    }
    if options["parserOpts"].get("headerPattern").is_some() {
        notes.push("`parserOpts.headerPattern` is not converted; write it as `commits.header_pattern`, with named groups".to_owned());
    }
}

fn generator(settings: &mut Value, options: &Value) {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    for entry in options.pointer("/presetConfig/types").and_then(Value::as_array).into_iter().flatten() {
        let (Some(kind), Some(title)) = (entry["type"].as_str(), entry["section"].as_str()) else { continue };
        if entry["hidden"] == true {
            continue;
        }
        match sections.iter_mut().find(|(known, _)| known == title) {
            Some((_, kinds)) => kinds.push(kind.to_owned()),
            None => sections.push((title.to_owned(), vec![kind.to_owned()])),
        }
    }
    if !sections.is_empty() {
        let sections = sections.into_iter().map(|(title, types)| json!({ "title": title, "types": types })).collect();
        set(settings, &["notes", "sections"], sections);
    }
}

fn git(settings: &mut Value, options: &Value) {
    set(settings, &["commit", "mode"], "commit".into());
    if let Some(message) = options["message"].as_str() {
        let subject = message.split("\n\n").next().unwrap_or(message);
        set(settings, &["commit", "message"], subject.replace("${nextRelease.version}", "{releases}").into());
    }
    // sendforth commits the manifests, the lockfiles and the changelog by itself.
    let own = [
        "package.json",
        "package-lock.json",
        "pnpm-lock.yaml",
        "bun.lock",
        "Cargo.toml",
        "Cargo.lock",
        "pyproject.toml",
        "uv.lock",
        "CHANGELOG.md",
    ];
    let files: Vec<String> =
        strings(&options["assets"]).into_iter().filter(|file| !own.iter().any(|name| file.rsplit('/').next() == Some(name))).collect();
    if !files.is_empty() {
        set(settings, &["commit", "files"], files.into());
    }
}

fn github(settings: &mut Value, options: &Value) {
    set(settings, &["release", "enabled"], true.into());
    let assets = strings(&options["assets"]);
    if !assets.is_empty() {
        set(settings, &["release", "assets"], assets.into());
    }
    set(settings, &["release", "comment"], (options["successComment"] != false).into());
    let labels = match options.get("releasedLabels") {
        None => vec!["released".to_owned()],
        Some(labels) => strings(labels).into_iter().filter(|label| !label.contains("<%")).collect(),
    };
    if !labels.is_empty() {
        set(settings, &["release", "labels"], labels.into());
    }
    set(settings, &["release", "failure_issue"], (options["failComment"] != false && options["failTitle"] != false).into());
}

fn npm(settings: &mut Value, options: &Value, notes: &mut Vec<String>) {
    if options["npmPublish"] == false {
        return;
    }
    set(settings, &["publish", "npm"], json!({}));
    notes.push("npm packages are published by steps of the workflow: `sendforth pack`, and then `sendforth publish npm`".to_owned());
    for option in ["pkgRoot", "tarballDir"].into_iter().filter(|option| options.get(*option).is_some()) {
        notes.push(format!("`{option}` of `@semantic-release/npm` is not converted"));
    }
}

fn exec(settings: &mut Value, options: &Value, notes: &mut Vec<String>) {
    let mut hooks: Vec<(&str, Vec<String>)> = Vec::new();
    for (command, hook) in [("prepareCmd", "prepared"), ("publishCmd", "released"), ("successCmd", "released"), ("failCmd", "failed")] {
        let Some(line) = options[command].as_str() else { continue };
        let line = line.replace("${nextRelease.version}", "$SENDFORTH_VERSION").replace("${nextRelease.gitTag}", "$SENDFORTH_TAG");
        if line.contains("${") || line.contains("<%") {
            notes.push(format!("`{command}` uses more than the version and the tag; look at `hooks.{hook}`, which gets the rest from the file in SENDFORTH_PLAN"));
        }
        match hooks.iter_mut().find(|(name, _)| *name == hook) {
            Some((_, lines)) => lines.push(line),
            None => hooks.push((hook, vec![line])),
        }
    }
    for (hook, lines) in hooks {
        set(settings, &["hooks", hook], lines.into());
    }
    for (command, _) in options.as_object().into_iter().flatten() {
        if command.ends_with("Cmd") && !["prepareCmd", "publishCmd", "successCmd", "failCmd"].contains(&command.as_str()) {
            notes.push(format!("`{command}` is not converted; run it as a step of the workflow, after `sendforth plan`"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_that_hid_breaking_changes_is_pointed_out() {
        let noted = |rules: Value| {
            let mut notes = Vec::new();
            let source = json!({ "plugins": [["@semantic-release/commit-analyzer", { "releaseRules": rules }]] });
            assert_eq!(convert(&source, &mut notes)["versioning"]["types"]["refactor"], "patch");
            notes.iter().any(|note| note.contains("breaking change of the type refactor"))
        };
        assert!(noted(json!([{ "type": "refactor", "release": "patch" }])));
        assert!(!noted(json!([{ "breaking": true, "release": "major" }, { "type": "refactor", "release": "patch" }])));
    }

    #[test]
    fn a_semantic_release_configuration_keeps_its_meaning() {
        let source = json!({
            "branches": ["main", { "name": "next", "prerelease": true }],
            "tagFormat": "x@${version}",
            "plugins": [
                ["@semantic-release/commit-analyzer", { "releaseRules": [
                    { "type": "docs", "release": "patch" }, { "type": "feat", "release": false }, { "breaking": true, "release": "minor" },
                    { "type": "fix", "scope": "ci", "release": false }, { "scope": "api", "release": "minor" }
                ] }],
                ["@semantic-release/release-notes-generator", { "presetConfig": { "types": [
                    { "type": "docs", "section": "Other" }, { "type": "ci", "section": "Other" }, { "type": "x", "section": "X", "hidden": true }
                ] } }],
                ["@semantic-release/changelog", { "changelogTitle": "# C" }],
                ["@semantic-release/git", { "assets": ["package.json", "dist/x.js"], "message": "chore: ${nextRelease.version} [skip ci]\n\n${nextRelease.notes}" }],
                ["@semantic-release/github", { "assets": [{ "path": "dist/*.zip", "label": "z" }], "successComment": false }],
                ["@semantic-release/exec", { "prepareCmd": "make V=${nextRelease.version}", "publishCmd": "p", "successCmd": "s", "verifyReleaseCmd": "v" }],
                ["@semantic-release/npm", { "pkgRoot": "dist" }],
                "semantic-release-other"
            ]
        });
        let mut notes = Vec::new();
        let config: Config = serde_json::from_value(convert(&source, &mut notes)).unwrap();
        let expected: Config = serde_json::from_value(json!({
            "tag": "x@{version}",
            "branches": ["main", { "name": "next", "prerelease": "{name}" }],
            "versioning": {
                "types": { "docs": "patch", "feat": "none" }, "breaking": "minor", "first_release": "1.0.0", "initial_development": { "major": "major" },
                "rules": [{ "scope": "api", "release": "minor" }, { "type": "fix", "scope": "ci", "release": "none" }]
            },
            "user_facing": { "enabled": false },
            "notes": { "sections": [{ "title": "Other", "types": ["docs", "ci"] }] },
            "changelog": { "title": "# C" },
            "commit": { "mode": "commit", "message": "chore: {releases} [skip ci]", "files": ["dist/x.js"] },
            "release": { "assets": ["dist/*.zip"], "labels": ["released"], "failure_issue": true },
            "hooks": { "prepared": ["make V=$SENDFORTH_VERSION"], "released": ["p", "s"] },
            "publish": { "npm": {} }
        }))
        .unwrap();
        assert_eq!(config, expected);
        let about = |text: &str| notes.iter().any(|note| note.contains(text));
        assert!(about("verifyReleaseCmd") && about("semantic-release-other") && notes.len() == 4, "{notes:?}");
        assert!(about("publish npm") && about("pkgRoot"), "{notes:?}");
    }

    #[test]
    fn semantic_releases_branches_keep_their_ranges_and_channels() {
        let converted = |given: Value| {
            let mut notes = Vec::new();
            let config: Config = serde_json::from_value(convert(&json!({ "branches": given, "plugins": [] }), &mut notes)).unwrap();
            (config.branches, notes)
        };
        let expected = |branches: Value| serde_json::from_value::<Config>(json!({ "branches": branches })).unwrap().branches;
        let (branches, notes) = converted(json!([
            "+([0-9])?(.{+([0-9]),x}).x", "main", { "name": "next", "channel": false }, { "name": "old", "range": "1.x", "channel": "" },
            { "name": "feature/*", "prerelease": "pre-${name}", "channel": "x-${name}" }, { "name": "b", "prerelease": false }
        ]));
        let wanted = json!([
            "[0-9]*.x", "main", { "name": "next", "channel": "latest" }, { "name": "old", "range": "1.x", "channel": "latest" },
            { "name": "feature/*", "prerelease": "pre-{name}", "channel": "x-{name}" }, "b"
        ]);
        assert_eq!((branches, notes), (expected(wanted), Vec::new()));
        let beta = |name: &str| json!({ "name": name, "prerelease": "{name}" });
        let defaults = json!(["[0-9]*.x", "master", "main", "next", "next-major", beta("beta"), beta("alpha")]);
        assert_eq!(converted(Value::Null).0, expected(defaults));
        assert_eq!(converted(json!("trunk")).0, expected(json!(["trunk"])));
        let (branches, notes) = converted(json!(["main", "+(a|b)", { "name": "c", "prerelease": "${name.replace(/x/, 'y')}" }]));
        assert_eq!((branches, notes.len()), (expected(json!(["main", "c"])), 2));
    }
}
