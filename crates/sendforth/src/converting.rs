//! The operation that gives a repository its configuration, from one it has for semantic-release, release-plz or changesets where there is one.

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
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file that `init` writes.
const FILE: &str = "sendforth.config.toml";

/// The configuration formats that `init` converts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    SemanticRelease,
    ReleasePlz,
    Changesets,
}

impl Format {
    fn removal_note(self, name: &str) -> String {
        match self {
            Self::SemanticRelease => {
                format!("{name} is no longer used; remove it, and semantic-release and its plugins, once a release has worked")
            }
            Self::ReleasePlz => format!("{name} is no longer used; remove it, and release-plz, once a release has worked"),
            Self::Changesets => format!(
                "{name} is no longer used; remove it, and changesets, once a release has worked (keep `.changeset/*.md` change files while they are unreleased)"
            ),
        }
    }
}

/// Writes a configuration.
#[derive(Debug)]
pub struct Init;

/// What `init` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InitInput {
    /// The semantic-release, release-plz or changesets configuration to convert. Found by itself when it has one of their own file names.
    #[arg(long, value_name = "FILE")]
    from: Option<PathBuf>,
}

impl Operation for Init {
    const NAME: &'static str = "init";
    const ABOUT: &'static str = "Write a config from semantic-release, release-plz or changesets, or defaults";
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
        let candidate = input.from.or_else(|| find(root).map(|(_, path)| path));
        let settings = match candidate {
            Some(path) => {
                let (format, source) = read_source(&path)?;
                let name = path.strip_prefix(root).unwrap_or(&path).display().to_string();
                report.notes.push(format.removal_note(&name));
                let mut converted = match format {
                    Format::SemanticRelease => convert(&source, &mut report.notes),
                    Format::ReleasePlz => convert_release_plz(&source, &mut report.notes),
                    Format::Changesets => convert_changesets(&source, &mut report.notes),
                };
                if format == Format::SemanticRelease && git.commit_of("HEAD").is_some() {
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

/// The first configuration file that semantic-release, release-plz or changesets would read.
fn find(root: &Path) -> Option<(Format, PathBuf)> {
    let extensions = ["json", "yaml", "yml"].iter().chain(SCRIPT_EXTENSIONS);
    let names = [".releaserc".to_owned()].into_iter().chain(extensions.map(|extension| format!(".releaserc.{extension}")));
    let names = names.chain(SCRIPT_EXTENSIONS.iter().map(|extension| format!("release.config.{extension}")));
    let manifest = root.join("package.json");
    if read_manifest(&manifest).ok().flatten().is_some() {
        return Some((Format::SemanticRelease, manifest));
    }
    if let Some(path) = names.map(|name| root.join(name)).find(|path| path.is_file()) {
        return Some((Format::SemanticRelease, path));
    }
    for name in ["release-plz.toml", ".release-plz.toml", ".config/release-plz.toml"] {
        let path = root.join(name);
        if path.is_file() {
            return Some((Format::ReleasePlz, path));
        }
    }
    let changesets = root.join(".changeset/config.json");
    if changesets.is_file() {
        return Some((Format::Changesets, changesets));
    }
    None
}

fn format_from_path(path: &Path) -> Option<Format> {
    let file_name = path.file_name().and_then(|name| name.to_str())?;
    let parent_name = path.parent().and_then(Path::file_name).and_then(|name| name.to_str());
    match file_name {
        "release-plz.toml" | ".release-plz.toml" => Some(Format::ReleasePlz),
        "config.json" if parent_name == Some(".changeset") => Some(Format::Changesets),
        "package.json" | ".releaserc" => Some(Format::SemanticRelease),
        name if name.starts_with(".releaserc.") || name.starts_with("release.config.") => Some(Format::SemanticRelease),
        _ => None,
    }
}

const CHANGESETS_KEYS: &[&str] = &[
    "changelog",
    "commit",
    "fixed",
    "linked",
    "access",
    "baseBranch",
    "updateInternalDependencies",
    "ignore",
    "privatePackages",
    "changedFilePatterns",
    "bumpVersionsWithWorkspaceProtocolOnly",
    "stagedPublishing",
    "format",
    "snapshot",
    "___experimentalUnsafeOptions_WILL_CHANGE_IN_PATCH",
];

const SEMANTIC_RELEASE_KEYS: &[&str] = &[
    "branches",
    "plugins",
    "tagFormat",
    "extends",
    "repositoryUrl",
    "dryRun",
    "ci",
    "preset",
    "verifyConditions",
    "analyzeCommits",
    "verifyRelease",
    "generateNotes",
    "prepare",
    "publish",
    "addChannel",
    "success",
    "fail",
];

fn format_from_content(value: &Value, is_toml: bool) -> Option<Format> {
    let fields = value.as_object()?;
    if fields.get("workspace").is_some_and(Value::is_object) || fields.get("package").is_some_and(Value::is_array) {
        return Some(Format::ReleasePlz);
    }
    if is_toml {
        return None;
    }
    if fields.get("$schema").and_then(Value::as_str).is_some_and(|schema| schema.contains("changesets")) {
        return Some(Format::Changesets);
    }
    let has_semantic_release = SEMANTIC_RELEASE_KEYS.iter().any(|key| fields.contains_key(*key));
    let has_changesets = CHANGESETS_KEYS.iter().any(|key| fields.contains_key(*key));
    match (has_semantic_release, has_changesets) {
        (true, false) => Some(Format::SemanticRelease),
        (false, true) => Some(Format::Changesets),
        _ => None,
    }
}

fn read_manifest(path: &Path) -> Result<Option<Value>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} cannot be read", path.display()))?;
    let value = parse_plain(&text).with_context(|| path.display().to_string())?;
    Ok(value.get("release").cloned().filter(Value::is_object))
}

fn read_source(path: &Path) -> Result<(Format, Value)> {
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or_default();
    let path_format = format_from_path(path);
    if SCRIPT_EXTENSIONS.contains(&extension) {
        let value = evaluate(path)?;
        return Ok((path_format.unwrap_or(Format::SemanticRelease), value));
    }
    if path.file_name().is_some_and(|name| name == "package.json") {
        let value = read_manifest(path)?.with_context(|| format!("{} holds no semantic-release configuration", path.display()))?;
        return Ok((Format::SemanticRelease, value));
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("{} cannot be read", path.display()))?;
    let is_toml = extension == "toml";
    let value: Value = if is_toml {
        toml::from_str(&text).with_context(|| path.display().to_string())?
    } else {
        parse_plain(&text).with_context(|| path.display().to_string())?
    };
    if !value.is_object() {
        bail!("{} must hold a configuration table", path.display());
    }
    let format = path_format
        .or_else(|| format_from_content(&value, is_toml))
        .with_context(|| format!("{} is not recognised as a semantic-release, release-plz or changesets configuration", path.display()))?;
    if format == Format::ReleasePlz {
        if let Some(workspace) = value.get("workspace")
            && !workspace.is_object()
        {
            bail!("{} has a `workspace` field that is not a table", path.display());
        }
        if let Some(packages) = value.get("package")
            && !packages.is_array()
        {
            bail!("{} has a `package` field that is not an array of tables", path.display());
        }
    }
    Ok((format, value))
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

/// The configuration that does what this release-plz configuration does. What has no counterpart goes into `notes`.
#[must_use]
pub fn convert_release_plz(source: &Value, notes: &mut Vec<String>) -> Value {
    // release-plz leaves features at patch below 1.0.0 unless features_always_increment_minor is true.
    let mut settings = json!({
        "versioning": { "initial_development": { "minor": "patch" } },
    });
    let mut cargo_publish = true;
    for key in source.as_object().into_iter().flatten().map(|(key, _)| key.as_str()) {
        if !matches!(key, "workspace" | "package" | "$schema") {
            notes.push(format!("`{key}` in release-plz configuration is not converted"));
        }
    }
    if let Some(workspace) = source.get("workspace").and_then(Value::as_object) {
        cargo_publish = release_plz_workspace(&mut settings, workspace, notes);
    } else {
        set(&mut settings, &["publish", "cargo"], json!({}));
        notes.push("Cargo crates are published by steps of the workflow: `sendforth pack`, and then `sendforth publish cargo`".to_owned());
    }
    if let Some(packages) = source.get("package").and_then(Value::as_array) {
        release_plz_packages(&mut settings, packages, cargo_publish, notes);
    }
    settings
}

fn release_plz_workspace(settings: &mut Value, workspace: &Map<String, Value>, notes: &mut Vec<String>) -> bool {
    let pr_keys = ["pr_branch_prefix", "pr_labels", "pr_draft", "pr_body", "pr_name"];
    let has_pr_fields = pr_keys.iter().any(|key| workspace.contains_key(*key));
    let release_always = workspace.get("release_always").and_then(Value::as_bool);
    let git_only = workspace.get("git_only").and_then(Value::as_bool);
    let publish = workspace.get("publish").and_then(Value::as_bool);
    let mut handled: Vec<&str> = Vec::new();

    if let Some(prefix) = workspace.get("pr_branch_prefix").and_then(Value::as_str) {
        let trimmed = prefix.strip_suffix('-').unwrap_or(prefix);
        if trimmed.is_empty() {
            notes.push(format!("`workspace.pr_branch_prefix` (`{prefix}`) is empty after trimming `-` and was not converted"));
        } else {
            set(settings, &["commit", "pull_request_branch"], trimmed.into());
            if trimmed != prefix {
                notes.push(format!(
                    "`workspace.pr_branch_prefix` `{prefix}` became `commit.pull_request_branch = \"{trimmed}\"`, because sendforth appends `-<branch>` only for release branches after the first"
                ));
            }
        }
        handled.push("pr_branch_prefix");
    }
    if let Some(items) = workspace.get("pr_labels").and_then(Value::as_array) {
        let labels = string_items(items, "workspace.pr_labels", notes);
        if !labels.is_empty() {
            set(settings, &["commit", "labels"], labels.into());
        }
        handled.push("pr_labels");
    }
    if has_pr_fields {
        set(settings, &["commit", "mode"], "pull-request".into());
        match release_always {
            Some(true) => {
                notes.push("`workspace.release_always` is `true` while PR fields are set; converted to `commit.mode = \"pull-request\"`. Change it to `\"commit\"` or `\"tag-only\"` to release directly without a release pull request".to_owned());
                handled.push("release_always");
            }
            Some(false) => {
                notes.push("`workspace.release_always` is `false`, which matches `commit.mode = \"pull-request\"`".to_owned());
                handled.push("release_always");
            }
            None => {}
        }
    } else if let Some(always) = release_always {
        if always {
            set(settings, &["commit", "mode"], "commit".into());
            notes.push("`workspace.release_always` is `true`, so `commit.mode` is set to `\"commit\"` to release directly without a release pull request (use `\"tag-only\"` if you prefer not to commit rewritten manifests)".to_owned());
        } else {
            set(settings, &["commit", "mode"], "pull-request".into());
        }
        handled.push("release_always");
    }

    let changelog_update = workspace.get("changelog_update").and_then(Value::as_bool);
    let changelog_path = workspace.get("changelog_path").and_then(Value::as_str);
    if changelog_update.is_some() {
        handled.push("changelog_update");
    }
    if changelog_path.is_some() {
        handled.push("changelog_path");
    }
    match (changelog_update, changelog_path) {
        (Some(false), Some(_)) => {
            notes.push("`workspace.changelog_path` was ignored because `workspace.changelog_update` is `false`".to_owned());
        }
        (Some(false), None) => {}
        (_, Some(path)) => {
            set(settings, &["changelog", "file"], path.into());
            if path.contains('/') {
                notes.push(format!("`changelog.file` (`{path}`) is resolved relative to each package directory in sendforth"));
            }
        }
        (Some(true), None) => {
            set(settings, &["changelog"], json!({}));
        }
        (None, None) => {}
    }

    if let Some(enabled) = workspace.get("git_release_enable").and_then(Value::as_bool) {
        set(settings, &["release", "enabled"], enabled.into());
        handled.push("git_release_enable");
    }
    if let Some(draft) = workspace.get("git_release_draft").and_then(Value::as_bool) {
        set(settings, &["release", "draft"], draft.into());
        handled.push("git_release_draft");
    }
    if let Some(name) = workspace.get("git_release_name").and_then(Value::as_str) {
        if !name.trim().is_empty()
            && let Some(title) = convert_tera(name, &["name", "version"], "workspace.git_release_name", notes)
        {
            set(settings, &["release", "title"], title.into());
        }
        handled.push("git_release_name");
    }
    if let Some(name) = workspace.get("git_tag_name").and_then(Value::as_str) {
        if let Some(tag) = convert_tera_tag(name, "workspace.git_tag_name", notes) {
            set(settings, &["tag"], tag.into());
        }
        handled.push("git_tag_name");
    }
    if let Some(always) = workspace.get("features_always_increment_minor").and_then(Value::as_bool) {
        set(settings, &["versioning", "initial_development", "minor"], if always { "minor" } else { "patch" }.into());
        handled.push("features_always_increment_minor");
    }
    if git_only.is_some() {
        handled.push("git_only");
    }
    if publish.is_some() {
        handled.push("publish");
    }
    let cargo_publish = git_only != Some(true) && publish != Some(false);
    if git_only == Some(true) && publish == Some(true) {
        notes.push("`workspace.git_only` is `true`, so `publish.cargo` is omitted despite `workspace.publish = true`".to_owned());
    }
    if cargo_publish {
        set(settings, &["publish", "cargo"], json!({}));
        notes.push("Cargo crates are published by steps of the workflow: `sendforth pack`, and then `sendforth publish cargo`".to_owned());
    }

    for key in workspace.keys() {
        if !handled.contains(&key.as_str()) {
            notes.push(release_plz_unmapped_note("workspace", key));
        }
    }
    cargo_publish
}

fn release_plz_packages(settings: &mut Value, packages: &[Value], cargo_publish: bool, notes: &mut Vec<String>) {
    let mut version_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in packages {
        let Some(fields) = entry.as_object() else {
            notes.push("an entry in `[[package]]` is not a table and was skipped".to_owned());
            continue;
        };
        let Some(name) = fields.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()) else {
            notes.push("an entry in `[[package]]` has no `name` and was skipped".to_owned());
            continue;
        };
        let scope = format!("package `{name}`");
        let mut handled: Vec<&str> = vec!["name"];
        let pkg_git_only = fields.get("git_only").and_then(Value::as_bool);
        let pkg_publish = fields.get("publish").and_then(Value::as_bool);

        if let Some(release) = fields.get("release").and_then(Value::as_bool) {
            set(settings, &["packages", name, "release"], release.into());
            handled.push("release");
        }
        if pkg_git_only.is_some() {
            handled.push("git_only");
        }
        if pkg_publish.is_some() {
            handled.push("publish");
        }
        match (pkg_git_only, pkg_publish) {
            (Some(true), Some(true)) => {
                set(settings, &["packages", name, "publish"], false.into());
                notes.push(format!("`{scope}` sets both `git_only = true` and `publish = true`; `publish` is set to `false`"));
            }
            (Some(true), _) => {
                set(settings, &["packages", name, "publish"], false.into());
            }
            (Some(false), None) => {
                if cargo_publish {
                    set(settings, &["packages", name, "publish"], true.into());
                } else {
                    notes.push(format!(
                        "`{scope}` sets `git_only = false`, but `publish.cargo` is omitted at workspace level; enable `[publish.cargo]` if this crate should be published"
                    ));
                }
            }
            (_, Some(publish)) => {
                set(settings, &["packages", name, "publish"], publish.into());
                if publish && !cargo_publish {
                    notes.push(format!(
                        "`{scope}` sets `publish = true`, but `publish.cargo` is omitted at workspace level; enable `[publish.cargo]` if this crate should be published"
                    ));
                }
            }
            (None, None) => {}
        }
        if let Some(tag) = fields.get("git_tag_name").and_then(Value::as_str) {
            if let Some(converted) = convert_tera_tag(tag, &format!("{scope}.git_tag_name"), notes) {
                set(settings, &["packages", name, "tag"], converted.into());
            }
            handled.push("git_tag_name");
        }
        if let Some(group) = fields.get("version_group").and_then(Value::as_str).filter(|group| !group.is_empty()) {
            let members = version_groups.entry(group.to_owned()).or_default();
            if !members.iter().any(|member| member == name) {
                members.push(name.to_owned());
            }
            handled.push("version_group");
        }
        for key in fields.keys() {
            if !handled.contains(&key.as_str()) {
                notes.push(release_plz_unmapped_note(&scope, key));
            }
        }
    }
    for (group, members) in version_groups {
        if members.len() > 1 {
            notes.push(format!(
                "version group `{group}` became a `fixed` group ({}); sendforth releases all members at one shared version, so confirm they share a starting version",
                members.join(", ")
            ));
        }
        set(settings, &["groups", &group], json!({ "mode": "fixed", "members": members }));
    }
}

fn release_plz_unmapped_note(scope: &str, key: &str) -> String {
    let reason = match key {
        "semver_check" => "not converted; run `cargo-semver-checks` as a workflow step or hook",
        "changelog_config" | "commit_parsers" => {
            "not converted; configure `notes.sections`, `notes.template`, `changelog.sections` or `changelog.template` instead"
        }
        "custom_major_increment_regex" | "custom_minor_increment_regex" | "release_commits" => {
            "not converted; configure `commits.header_pattern`, `versioning.types` or `versioning.rules` instead"
        }
        "git_release_generate_notes" | "git_release_body" => "not converted; sendforth always generates notes from `notes`",
        "pr_draft" | "pr_body" | "pr_name" => "not converted; sendforth manages the release pull request's title, body and draft state",
        "dependencies_update" => "not converted; configure `update` for dependency updates",
        "publish_features" | "publish_all_features" | "publish_no_verify" | "publish_allow_dirty" | "publish_timeout" => {
            "not converted; pass cargo packaging or publishing options in your workflow step"
        }
        "git_tag_enable" => "not converted; sendforth always creates a tag for every released package",
        "git_release_enable" | "git_release_draft" | "git_release_name" => {
            "not converted per package; sendforth configures `release` at repository level"
        }
        "changelog_update" | "changelog_path" => "not converted per package; sendforth configures `changelog` at repository level",
        "features_always_increment_minor" => {
            "not converted per package; sendforth configures `versioning.initial_development` at repository level"
        }
        _ => "not converted",
    };
    format!("`{scope}.{key}` in release-plz configuration is {reason}")
}

fn convert_tera(template: &str, allowed: &[&str], field: &str, notes: &mut Vec<String>) -> Option<String> {
    if template.contains("{%") || template.contains("{#") {
        notes.push(format!("`{field}` uses Tera control syntax (`{template}`) and is not converted"));
        return None;
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("{{") {
        if before.contains(['{', '}']) {
            notes.push(format!("`{field}` holds braces outside Tera placeholders (`{template}`) and is not converted"));
            return None;
        }
        out.push_str(before);
        let Some((expr, following)) = after.split_once("}}") else {
            notes.push(format!("`{field}` has an unclosed Tera placeholder (`{template}`) and is not converted"));
            return None;
        };
        let mapped = match expr.trim() {
            "package" if allowed.contains(&"name") => "{name}",
            "version" if allowed.contains(&"version") => "{version}",
            other => {
                notes.push(format!("`{field}` uses unsupported Tera expression `{{{{ {other} }}}}` and is not converted"));
                return None;
            }
        };
        out.push_str(mapped);
        rest = following;
    }
    if rest.contains(['{', '}']) {
        notes.push(format!("`{field}` holds braces outside Tera placeholders (`{template}`) and is not converted"));
        return None;
    }
    out.push_str(rest);
    Some(out)
}

fn convert_tera_tag(template: &str, field: &str, notes: &mut Vec<String>) -> Option<String> {
    let converted = convert_tera(template, &["name", "version"], field, notes)?;
    if TagFormat::try_from(converted.clone()).is_ok() {
        Some(converted)
    } else {
        notes.push(format!(
            "`{field}` (`{template}`) does not convert to a valid tag format (needs `{{version}}` once and only `{{name}}` besides)"
        ));
        None
    }
}

/// The configuration that does what this changesets configuration does. What has no counterpart goes into `notes`.
#[must_use]
pub fn convert_changesets(source: &Value, notes: &mut Vec<String>) -> Value {
    let mut settings = json!({
        "change_files": { "enabled": true, "with_commits": false },
        "commit": { "mode": "pull-request" },
    });
    let Some(fields) = source.as_object() else { return settings };
    let mut handled: Vec<&str> = vec!["$schema"];

    for mode in ["fixed", "linked"] {
        if let Some(groups) = fields.get(mode).and_then(Value::as_array) {
            changeset_groups(&mut settings, groups, mode, notes);
            handled.push(mode);
        }
    }
    if let Some(access) = fields.get("access").and_then(Value::as_str).filter(|access| matches!(*access, "public" | "restricted")) {
        set(&mut settings, &["publish", "npm", "access"], access.into());
        notes.push("npm packages are published by steps of the workflow: `sendforth pack`, and then `sendforth publish npm`".to_owned());
        handled.push("access");
    }
    if let Some(branch) = fields.get("baseBranch").and_then(Value::as_str) {
        if !branch.trim().is_empty() {
            set(&mut settings, &["branches"], json!([branch]));
        }
        handled.push("baseBranch");
    }
    if let Some(items) = fields.get("changedFilePatterns").and_then(Value::as_array) {
        let patterns: Vec<String> =
            string_items(items, "changedFilePatterns", notes).into_iter().filter(|pattern| !pattern.is_empty()).collect();
        if !patterns.is_empty() {
            set(&mut settings, &["user_facing", "include"], patterns.into());
            notes.push(
                "`changedFilePatterns` became `user_facing.include`, which matches paths from the repository root and adds to sendforth's defaults rather than replacing patterns relative to each package directory"
                    .to_owned(),
            );
        }
        handled.push("changedFilePatterns");
    }
    if let Some(items) = fields.get("ignore").and_then(Value::as_array) {
        let mut mapped_exact = false;
        for entry in string_items(items, "ignore", notes) {
            if entry.is_empty() {
                continue;
            }
            if entry.contains(['*', '?', '[', ']', '{', '}']) {
                notes.push(format!(
                    "`ignore` pattern `{entry}` is not converted because sendforth's `ignore` holds directory globs; add matching directory globs to `ignore` or set `packages.<name>.release = false` per package"
                ));
            } else {
                set(&mut settings, &["packages", &entry, "release"], false.into());
                mapped_exact = true;
            }
        }
        if mapped_exact {
            notes.push("exact package names in `ignore` became `packages.<name>.release = false`, because sendforth's `ignore` holds directory globs".to_owned());
        }
        handled.push("ignore");
    }
    if let Some(value) = fields.get("privatePackages") {
        match value {
            Value::Bool(false) => {
                notes.push("`privatePackages` is `false`, which matches sendforth's default of skipping private packages".to_owned());
                handled.push("privatePackages");
            }
            Value::Bool(true) => {
                notes.push("`privatePackages` is `true`; sendforth skips private packages unless listed with `packages.<name>.release = true` (which versions and tags them without publishing)".to_owned());
                handled.push("privatePackages");
            }
            Value::Object(options) => {
                let version = options.get("version").and_then(Value::as_bool).unwrap_or(false);
                let tag = options.get("tag").and_then(Value::as_bool).unwrap_or(false);
                let note = match (version, tag) {
                    (false, false) => {
                        "`privatePackages` disables both versioning and tagging, matching sendforth's default of skipping private packages"
                    }
                    (true, true) => {
                        "`privatePackages` versions and tags private packages; sendforth skips private packages unless listed with `packages.<name>.release = true` (which versions and tags them without publishing)"
                    }
                    (true, false) => {
                        "`privatePackages` versions private packages without tagging; sendforth skips private packages unless listed with `packages.<name>.release = true`, and always tags every package it releases"
                    }
                    (false, true) => {
                        "`privatePackages` tags private packages without versioning; sendforth only tags packages it releases, so this has no direct equivalent"
                    }
                };
                notes.push(note.to_owned());
                handled.push("privatePackages");
            }
            _ => {}
        }
    }
    for key in fields.keys() {
        if !handled.contains(&key.as_str()) {
            notes.push(changesets_unmapped_note(key));
        }
    }
    settings
}

fn changeset_groups(settings: &mut Value, groups: &[Value], mode: &str, notes: &mut Vec<String>) {
    let mut count: usize = 0;
    for group in groups {
        let Some(items) = group.as_array() else {
            notes.push(format!("an entry in `{mode}` is not an array and was skipped"));
            continue;
        };
        let members: Vec<String> = string_items(items, mode, notes).into_iter().filter(|member| !member.is_empty()).collect();
        if members.is_empty() {
            notes.push(format!("an empty `{mode}` group was skipped"));
            continue;
        }
        count += 1;
        set(settings, &["groups", &format!("{mode}-{count}")], json!({ "mode": mode, "members": members }));
    }
}

fn changesets_unmapped_note(key: &str) -> String {
    let reason = match key {
        "changelog" => "not converted; configure `changelog` and `notes` (custom changesets changelog formatters are not supported)",
        "commit" => "not converted; sendforth controls release commits via `commit.mode` (set to `pull-request`)",
        "updateInternalDependencies" => "not converted; sendforth updates internal dependency ranges when rewriting manifests",
        "bumpVersionsWithWorkspaceProtocolOnly" => "not converted; sendforth has no setting to restrict bumps to `workspace:` dependencies",
        "stagedPublishing" => "not converted; see `release.draft` and workflow steps",
        "format" => "not converted; run a formatter via `hooks.before_commit`",
        "snapshot" => "not converted; sendforth uses prerelease branches and `unreleased` builds instead",
        "___experimentalUnsafeOptions_WILL_CHANGE_IN_PATCH" => "not converted",
        _ => "not converted",
    };
    format!("`{key}` in changesets configuration is {reason}")
}

fn string_items(items: &[Value], field: &str, notes: &mut Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        if let Some(text) = item.as_str() {
            out.push(text.to_owned());
        } else {
            notes.push(format!("a non-string entry in `{field}` ({item}) was skipped"));
        }
    }
    out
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

    #[test]
    fn a_release_plz_configuration_keeps_its_meaning_and_notes_unmapped_fields() {
        let raw = r#"
[workspace]
pr_branch_prefix = "release-plz-"
pr_labels = ["release", "bot"]
pr_draft = true
pr_body = "Custom body"
changelog_update = true
changelog_path = "docs/CHANGELOG.md"
changelog_config = "cliff.toml"
git_release_enable = true
git_release_draft = false
git_release_name = "{{ package }} v{{ version }}"
git_release_generate_notes = true
git_tag_name = "{{ package }}-v{{ version }}"
features_always_increment_minor = false
publish = true
semver_check = true
dependencies_update = true
publish_features = ["serde"]
publish_all_features = false
publish_no_verify = true
release_commits = "^feat:"
custom_major_increment_regex = "BREAKING"
custom_minor_increment_regex = "MINOR"
commit_parsers = [{ message = "^feat", group = "Features" }]

[[package]]
name = "alpha"
version_group = "core"
release = true
publish = true

[[package]]
name = "beta"
version_group = "core"
git_only = true

[[package]]
name = "gamma"
git_tag_name = "{{ package }}-{{ version | trim }}"
features_always_increment_minor = true
"#;
        let source: Value = toml::from_str(raw).unwrap();
        let mut notes = Vec::new();
        let converted = convert_release_plz(&source, &mut notes);
        let config: Config = serde_path_to_error::deserialize(&converted).unwrap();
        let encoded = toml::to_string(&converted).unwrap();
        assert_eq!(toml::from_str::<Config>(&encoded).unwrap(), config);
        let expected: Config = serde_json::from_value(json!({
            "tag": "{name}-v{version}",
            "versioning": { "initial_development": { "minor": "patch" } },
            "changelog": { "file": "docs/CHANGELOG.md" },
            "commit": { "mode": "pull-request", "pull_request_branch": "release-plz", "labels": ["release", "bot"] },
            "release": { "enabled": true, "draft": false, "title": "{name} v{version}" },
            "publish": { "cargo": {} },
            "packages": {
                "alpha": { "release": true, "publish": true },
                "beta": { "publish": false }
            },
            "groups": {
                "core": { "mode": "fixed", "members": ["alpha", "beta"] }
            }
        }))
        .unwrap();
        assert_eq!(config, expected);
        let about = |text: &str| notes.iter().any(|note| note.contains(text));
        for key in [
            "pr_branch_prefix",
            "docs/CHANGELOG.md",
            "pr_draft",
            "pr_body",
            "changelog_config",
            "git_release_generate_notes",
            "semver_check",
            "dependencies_update",
            "publish_features",
            "publish_all_features",
            "publish_no_verify",
            "release_commits",
            "custom_major_increment_regex",
            "custom_minor_increment_regex",
            "commit_parsers",
            "version group `core`",
            "unsupported Tera expression",
            "features_always_increment_minor",
        ] {
            assert!(about(key), "missing note for {key}: {notes:?}");
        }
    }

    #[test]
    fn release_plz_handles_git_only_changelog_off_minor_bump_and_release_always() {
        let raw = r#"
[workspace]
git_only = true
publish = true
changelog_update = false
changelog_path = "CHANGELOG.md"
features_always_increment_minor = true
release_always = true
git_release_name = "{% if true %}v{% endif %}{{ version }}"
git_tag_name = "v{{ version }}"
"#;
        let source: Value = toml::from_str(raw).unwrap();
        let mut notes = Vec::new();
        let converted = convert_release_plz(&source, &mut notes);
        let config: Config = serde_path_to_error::deserialize(&converted).unwrap();
        let expected: Config = serde_json::from_value(json!({
            "tag": "v{version}",
            "versioning": { "initial_development": { "minor": "minor" } },
            "commit": { "mode": "commit" }
        }))
        .unwrap();
        assert_eq!(config, expected);
        assert!(notes.iter().any(|note| note.contains("changelog_update")));
        assert!(notes.iter().any(|note| note.contains("git_only")));
        assert!(notes.iter().any(|note| note.contains("release_always")));
        assert!(notes.iter().any(|note| note.contains("Tera control syntax")));
    }

    #[test]
    fn a_changesets_configuration_keeps_its_meaning_and_notes_unmapped_fields() {
        let source = json!({
            "$schema": "https://unpkg.com/@changesets/config@3.1.1/schema.json",
            "changelog": ["@changesets/changelog-github", { "repo": "owner/repo" }],
            "commit": false,
            "fixed": [["pkg-a", "pkg-b"]],
            "linked": [["pkg-c", "pkg-d"]],
            "access": "public",
            "baseBranch": "main",
            "updateInternalDependencies": "patch",
            "bumpVersionsWithWorkspaceProtocolOnly": true,
            "changedFilePatterns": ["src/**", "package.json"],
            "ignore": ["docs-site", "@scope/*"],
            "privatePackages": { "version": true, "tag": false },
            "stagedPublishing": true,
            "format": "prettier",
            "snapshot": { "prereleaseTemplate": "{tag}-{commit}" }
        });
        let mut notes = Vec::new();
        let converted = convert_changesets(&source, &mut notes);
        let config: Config = serde_path_to_error::deserialize(&converted).unwrap();
        let encoded = toml::to_string(&converted).unwrap();
        assert_eq!(toml::from_str::<Config>(&encoded).unwrap(), config);
        let expected: Config = serde_json::from_value(json!({
            "branches": ["main"],
            "change_files": { "enabled": true, "with_commits": false },
            "user_facing": { "include": ["src/**", "package.json"] },
            "commit": { "mode": "pull-request" },
            "publish": { "npm": { "access": "public" } },
            "packages": { "docs-site": { "release": false } },
            "groups": {
                "fixed-1": { "mode": "fixed", "members": ["pkg-a", "pkg-b"] },
                "linked-1": { "mode": "linked", "members": ["pkg-c", "pkg-d"] }
            }
        }))
        .unwrap();
        assert_eq!(config, expected);
        let about = |text: &str| notes.iter().any(|note| note.contains(text));
        for key in [
            "changelog",
            "commit",
            "updateInternalDependencies",
            "bumpVersionsWithWorkspaceProtocolOnly",
            "changedFilePatterns",
            "@scope/*",
            "privatePackages",
            "stagedPublishing",
            "format",
            "snapshot",
            "publish npm",
        ] {
            assert!(about(key), "missing note for {key}: {notes:?}");
        }
    }

    #[test]
    fn find_and_read_source_detect_all_three_formats_and_reject_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(find(root).is_none());

        std::fs::create_dir_all(root.join(".changeset")).unwrap();
        std::fs::write(root.join(".changeset/config.json"), r#"{ "access": "restricted" }"#).unwrap();
        assert_eq!(find(root), Some((Format::Changesets, root.join(".changeset/config.json"))));

        for rel in [".config/release-plz.toml", ".release-plz.toml", "release-plz.toml"] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "[workspace]\nchangelog_update = false\n").unwrap();
            assert_eq!(find(root), Some((Format::ReleasePlz, path)));
        }

        std::fs::write(root.join(".releaserc"), "tagFormat: v${version}\n").unwrap();
        assert_eq!(find(root), Some((Format::SemanticRelease, root.join(".releaserc"))));

        let custom_plz = root.join("custom-plz.toml");
        std::fs::write(&custom_plz, "[workspace]\nfeatures_always_increment_minor = true\n").unwrap();
        assert_eq!(read_source(&custom_plz).unwrap().0, Format::ReleasePlz);

        let custom_cs = root.join("custom-cs.json");
        std::fs::write(&custom_cs, r#"{ "baseBranch": "trunk", "fixed": [["a", "b"]] }"#).unwrap();
        assert_eq!(read_source(&custom_cs).unwrap().0, Format::Changesets);

        let custom_sr = root.join("custom-sr.json");
        std::fs::write(&custom_sr, r#"{ "branches": ["main"], "plugins": [] }"#).unwrap();
        assert_eq!(read_source(&custom_sr).unwrap().0, Format::SemanticRelease);

        let unknown_json = root.join("unknown.json");
        std::fs::write(&unknown_json, r#"{ "something": 1 }"#).unwrap();
        assert!(read_source(&unknown_json).unwrap_err().to_string().contains("not recognised"));

        let unknown_toml = root.join("unknown.toml");
        std::fs::write(&unknown_toml, "[other]\nkey = true\n").unwrap();
        assert!(read_source(&unknown_toml).unwrap_err().to_string().contains("not recognised"));

        let bad_plz = root.join("release-plz.toml");
        std::fs::write(&bad_plz, "workspace = \"invalid\"\n").unwrap();
        assert!(read_source(&bad_plz).unwrap_err().to_string().contains("not a table"));
    }
}
