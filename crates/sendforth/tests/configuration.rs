//! Every configuration format, and the order in which files are found.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

use sendforth::configuration::{Loaded, Source, load, schema};
use sendforth_core::config::{Config, file_names};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

/// A configuration that uses each kind of value: a table, a list, a string, a number-like version and an enumeration.
fn sample() -> Value {
    json!({
        "tag": "{name}@{version}",
        "ignore": ["old/**"],
        "versioning": {"types": {"docs": "patch"}, "first_release": "1.0.0", "initial_development": {"major": "major"}},
        "groups": {"all": {"mode": "fixed", "members": ["a", "b"]}}
    })
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn found(root: &Path) -> Loaded {
    load(root, &Source::Search).unwrap_or_else(|error| panic!("{error:#}"))
}

/// `sample` in the format that a file's name calls for.
fn written(name: &str) -> String {
    let json = sample().to_string();
    let toml = |value: &Value| toml::to_string(value).unwrap();
    match name.rsplit('.').next().unwrap() {
        _ if name == "package.json" => json!({"name": "x", "sendforth": sample()}).to_string(),
        _ if name == "pyproject.toml" => toml(&json!({"project": {"name": "x"}, "tool": {"sendforth": sample()}})),
        _ if name == "Cargo.toml" => toml(&json!({"workspace": {"metadata": {"sendforth": sample()}}})),
        "json" | "jsonc" => format!("// comments are allowed\n{json}"),
        "toml" => toml(&sample()),
        "yaml" | "yml" => serde_saphyr::to_string(&sample()).unwrap(),
        "js" | "mjs" => format!("console.log('noise');\nexport default {json};"),
        "ts" | "mts" => format!("const config: object = {json};\nexport default async (): Promise<object> => config;"),
        "cjs" => format!("module.exports = {json};"),
        "cts" => format!("const config: object = {json};\nmodule.exports = config;"),
        _ => serde_saphyr::to_string(&sample()).unwrap(),
    }
}

fn every_name() -> Vec<String> {
    let manifests = ["package.json", "pyproject.toml", "Cargo.toml"].map(str::to_owned);
    manifests.into_iter().chain(file_names()).collect()
}

fn is_script(name: &str) -> bool {
    ["js", "ts"].iter().any(|end| name.ends_with(end))
}

#[test]
fn every_format_loads_the_same_configuration() {
    let expected: Config = serde_json::from_value(sample()).unwrap();
    for name in every_name() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), &name, &written(&name));
        let loaded = found(root.path());
        assert_eq!((loaded.config, loaded.file.as_deref()), (expected.clone(), Some(name.as_str())));
    }
}

#[test]
fn the_search_follows_the_documented_order() {
    let expected = [
        "package.json",
        "pyproject.toml",
        "Cargo.toml",
        ".sendforthrc",
        ".sendforthrc.json",
        ".sendforthrc.jsonc",
        ".sendforthrc.yaml",
        ".sendforthrc.yml",
        ".sendforthrc.toml",
        ".sendforthrc.js",
        ".sendforthrc.ts",
        ".sendforthrc.cjs",
        ".sendforthrc.mjs",
        ".sendforthrc.cts",
        ".sendforthrc.mts",
        ".config/sendforthrc",
    ];
    let names = every_name();
    assert_eq!(names[..16], expected);
    let position = |name: &str| names.iter().position(|other| other == name).unwrap();
    let tail = [
        ".config/sendforthrc.mts",
        ".sendforth.config.json",
        ".sendforth.config.mts",
        "sendforth.config.json",
        "sendforth.config.mts",
        "sendforth.json",
        "sendforth.toml",
    ];
    assert!(tail.map(position).is_sorted());
    assert_eq!(position("sendforth.toml"), names.len() - 1);

    // Each file wins over every one after it, and names those as ignored.
    let root = tempfile::tempdir().unwrap();
    for name in &names {
        write(root.path(), name, &written(name));
    }
    for (index, name) in names.iter().enumerate().filter(|(_, name)| !is_script(name)) {
        let loaded = found(root.path());
        assert_eq!((loaded.file.as_ref(), loaded.ignored.as_slice()), (Some(name), &names[index + 1..]));
        for passed in std::iter::once(name).chain(names[index + 1..].iter().take_while(|next| is_script(next))) {
            std::fs::remove_file(root.path().join(passed)).unwrap();
        }
    }
}

#[test]
fn an_empty_file_or_a_manifest_without_the_table_is_passed_over() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "package.json", r#"{"name":"x"}"#);
    write(root.path(), "Cargo.toml", "[workspace]\nmembers = []");
    write(root.path(), ".sendforthrc", "\n");
    assert_eq!(found(root.path()), Loaded::default());
    write(root.path(), "sendforth.toml", "tag = '{version}'");
    assert_eq!(found(root.path()).file.as_deref(), Some("sendforth.toml"));
}

#[test]
fn an_unknown_key_is_an_error_that_says_where_it_is() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "sendforth.toml", "[versioning.initial_development]\nmajr = 'minor'");
    let error = format!("{:#}", load(root.path(), &Source::Search).unwrap_err());
    assert!(error.contains("sendforth.toml") && error.contains("versioning.initial_development") && error.contains("majr"), "{error}");
}

#[test]
fn text_from_standard_input_is_a_configuration() {
    let root = tempfile::tempdir().unwrap();
    let expected: Config = serde_json::from_value(sample()).unwrap();
    for name in ["x.json", "x.yaml"] {
        assert_eq!(load(root.path(), &Source::Text(written(name))).unwrap().config, expected);
    }
}

#[test]
fn presets_merge_beneath_the_file_that_extends_them() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "sendforth.toml", "extends = ['shared/a.yaml', 'shared/b.json']\n[versioning.types]\nci = 'patch'");
    write(root.path(), "shared/a.yaml", "extends: [c.toml]\nversioning: {types: {ci: minor, docs: minor}}\ntag: a{version}");
    write(root.path(), "shared/b.json", r#"{"tag": "b{version}"}"#);
    write(root.path(), "shared/c.toml", "ignore = ['c']\n[versioning.types]\ndocs = 'none'");
    let loaded = found(root.path()).config;
    let expected: Config =
        serde_json::from_value(json!({"tag": "b{version}", "ignore": ["c"], "versioning": {"types": {"ci": "patch", "docs": "minor"}}}))
            .unwrap();
    assert_eq!(loaded, expected);

    write(root.path(), "shared/c.toml", "extends = ['a.yaml']");
    assert!(format!("{:#}", load(root.path(), &Source::Search).unwrap_err()).contains("extends itself"));
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_preset_in_another_repository_is_read_at_one_commit() {
    let shared = tempfile::tempdir().unwrap();
    git(shared.path(), &["init", "--quiet"]);
    git(shared.path(), &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    write(shared.path(), "presets/rust.toml", "extends = ['../base.toml']\ntag = 'old-{version}'");
    write(shared.path(), "base.toml", "ignore = ['base']");
    git(shared.path(), &["add", "."]);
    git(shared.path(), &["commit", "--quiet", "--message=one"]);
    let commit = git(shared.path(), &["rev-parse", "HEAD"]);
    write(shared.path(), "presets/rust.toml", "tag = 'new-{version}'");
    git(shared.path(), &["commit", "--quiet", "--all", "--message=two"]);

    let root = tempfile::tempdir().unwrap();
    let repository = format!("file://{}", shared.path().display().to_string().replace('\\', "/"));
    let extending = |commit: &str, path: &str| json!({"extends": [{"repository": repository, "commit": commit, "path": path}]}).to_string();
    let loaded =
        load(root.path(), &Source::Text(extending(&commit, "presets/rust.toml"))).unwrap_or_else(|error| panic!("{error:#}")).config;
    assert_eq!((loaded.tag.unwrap().as_str(), loaded.ignore.as_slice()), ("old-{version}", &["base".to_owned()][..]));

    let refused = |commit: &str, path: &str| format!("{:#}", load(root.path(), &Source::Text(extending(commit, path))).unwrap_err());
    assert!(refused("main", "presets/rust.toml").contains("full commit id"));
    assert!(refused(&commit, "a.ts").contains("must be a data file"));
}

#[test]
fn the_schema_accepts_what_the_loader_accepts_and_nothing_else() {
    let schema = schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let cases = [
        json!({}),
        sample(),
        json!({"$schema": "https://example.com/s.json"}),
        json!({"packages": {"a": {"path": ".", "ecosystem": "cargo", "sources": ["b/**"], "release": false}}}),
        json!({"semver_check": {"enabled": true, "features": [[], ["default"], ["std", "serde"]]}, "packages": {"a": {"semver_check": {"enabled": false, "features": [["full"]]}}}}),
        json!({"dependencies": [{"package": "a", "on": "b", "relation": "bundles"}]}),
        json!({"extends": ["a.toml", {"repository": "o/r", "commit": "a".repeat(40), "path": "p"}]}),
        json!({"groups": {"a": {"mode": "follows", "leader": "a", "members": ["b"]}}}),
        json!({"versioning": {"first_release": "baseline"}}),
        json!({"forge": {"kind": "gitlab", "url": "https://git.example.com"}, "change_files": {"with_commits": false}}),
        json!({"uploads": {"a": {"kind": "s3", "bucket": "b"}, "b": {"kind": "ftp", "host": "h", "username": "u"}}}),
        json!({"announce": {"channels": {"a": {"kind": "slack"}, "b": {"kind": "telegram", "chat": "@c", "message": "{tag}"}}}}),
        json!({"issues": {"jira": {"url": "https://example.atlassian.net", "project": "A"}}, "release": {"source": {"format": "zip"}}}),
        json!({"publish": {"cargo": {"features": ["a", "b"], "all_features": true, "no_verify": true}}}),
        json!({"packages": {"a": {"cargo": {"features": [], "all_features": false, "no_verify": true}}}}),
        json!({"notes": {"contributors": true}, "packages": {"a": {"changelog_include": ["b"]}}}),
        json!({"versioning": {"dependencies": {"internal_bump": "minor", "workspace_only": true, "peer_bump": "major"}}}),
        json!({"versioning": {"dependencies": {"internal_bump": "major"}}}),
        json!({"update": {"pins": [{"file": "ci.yml", "pattern": "v(?<version>[\\d.]+)", "ecosystem": "action", "name": "o/r", "url": "https://example.com/{version}", "digest_pattern": "(?<digest>[0-9a-f]{64})"}]}}),
        json!({"update": {"cargo": {"registry": "https://crates.example.com/index", "token_env": "REGISTRY_TOKEN", "username": "bot"}}}),
        json!({"forge": {"kind": "sourcehut"}}),
        json!({"publish": {"cargo": {"unknown": true}}}),
        json!({"packages": {"a": {"cargo": {"features": "a"}}}}),
        json!({"uploads": {"a": {"kind": "s3"}}}),
        json!({"uploads": {"a": {"kind": "ssh", "host": "h", "password": "x"}}}),
        json!({"update": {"pins": [{"file": "ci.yml", "pattern": "v(?<version>[\\d.]+)", "ecosystem": "action", "name": "o/r", "digest": "x"}]}}),
        // The address is a credential, and has no place in the configuration.
        json!({"announce": {"channels": {"a": {"kind": "slack", "url": "https://example.com"}}}}),
        json!({"semver_check": {"typo": true}}),
        json!({"packages": {"a": {"semver_check": {"enabled": "yes"}}}}),
        json!({"unknown": true}),
        json!({"tag": "v"}),
        json!({"tag": "{version}-{other}"}),
        json!({"versioning": {"types": {"feat": "huge"}}}),
        json!({"versioning": {"first_release": "one"}}),
        json!({"groups": {"a": {"mode": "fixed"}}}),
        json!({"groups": {"a": {"mode": "linked", "members": [], "leader": "b"}}}),
        json!({"packages": {"a": {"ecosystem": "cobol"}}}),
        json!({"dependencies": [{"package": "a"}]}),
        json!([]),
    ];
    let mut accepted = 0;
    for case in &cases {
        // What a configuration extends is read when it loads, and these files do not exist.
        let loads = if case.get("extends").is_some() {
            serde_json::from_value::<Config>(case.clone()).is_ok()
        } else {
            load(Path::new("."), &Source::Text(case.to_string())).is_ok()
        };
        assert_eq!(validator.is_valid(case), loads, "{case}");
        accepted += usize::from(loads);
    }
    assert_eq!(accepted, 19);
}
