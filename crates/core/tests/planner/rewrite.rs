//! Versions written into files.

use crate::support::Fixture;
use sendforth_core::rewrite::rewrite;
use std::collections::BTreeMap;

/// The files that the release of `fixture` changes, with their new text.
fn rewritten(fixture: &Fixture, config: &str) -> BTreeMap<String, String> {
    let plan = fixture.plan(config);
    let mut files = fixture.repository().files;
    let changed = rewrite(&plan, &plan.releases.iter().collect::<Vec<_>>(), &mut files).unwrap_or_else(|error| panic!("{error}"));
    changed.into_iter().map(|path| (path.clone(), files.get(&path).cloned().flatten().unwrap())).collect()
}

#[test]
fn a_cargo_workspace_moves_its_version_ranges_and_lockfile() {
    let root = "[workspace]\nmembers = ['a', 'b']\n[workspace.package]\nversion = \"1.0.0\" # shared\n[workspace.dependencies]\na = { path = \"a\", version = \"1.0.0\" }\nserde = \"1.0.0\"\n";
    let lock = "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"a\"\nversion = \"1.0.0\"\nsource = \"registry\"\n\n[[package]]\nname = \"b\"\nversion = \"1.0.0\"\ndependencies = [\n \"a 1.0.0\",\n \"serde\",\n]\n";
    let fixture = Fixture::new(&[
        ("Cargo.toml", root),
        ("Cargo.lock", lock),
        ("a/Cargo.toml", "[package]\nname = \"a\"\nversion.workspace = true\n"),
        ("b/Cargo.toml", "[package]\nname = \"b\"\nversion.workspace = true\n[dependencies]\na.workspace = true\n"),
    ]);
    let files = rewritten(&fixture.tag(&["v1.0.0"]).touch("feat: x", "a/src/lib.rs"), "");
    assert_eq!(files["Cargo.toml"], root.replace("\"1.0.0\" #", "\"1.1.0\" #").replace("version = \"1.0.0\" }", "version = \"1.1.0\" }"));
    let own = lock.replace("version = \"1.0.0\"", "version = \"1.1.0\"").replace("a 1.0.0", "a 1.1.0");
    assert_eq!(files["Cargo.lock"], own.replace("version = \"1.1.0\"\nsource", "version = \"1.0.0\"\nsource"));
    assert_eq!(files.len(), 2);
}

#[test]
fn npm_dependents_move_their_ranges_and_lockfiles() {
    let lock = "---\nlockfileVersion: '9.0'\nimporters:\n  .:\n    packageManagerDependencies:\n      pnpm:\n        specifier: 12.0.0\n        version: 12.0.0\n---\nlockfileVersion: '9.0'\nimporters:\n  packages/b:\n    dependencies:\n      a:\n        specifier: ^1.0.0\n        version: link:../a\n";
    let fixture = Fixture::new(&[
        ("packages/a/package.json", "{\n  \"name\": \"a\",\n  \"version\": \"1.0.0\"\n}\n"),
        (
            "packages/b/package.json",
            "{\n  \"name\": \"b\",\n  \"version\": \"3.0.0\",\n  \"dependencies\": { \"a\": \"^1.0.0\", \"c\": \"^1.0.0\" }\n}\n",
        ),
        ("site/package.json", "{\"private\": true, \"devDependencies\": {\"a\": \"workspace:~1.0.0\"}}"),
        ("pnpm-lock.yaml", lock),
    ]);
    let files = rewritten(&fixture.tag(&["a-v1.0.0", "b-v3.0.0"]).touch("feat: x", "packages/a/index.js"), "");
    assert!(files["packages/a/package.json"].contains("\"version\": \"1.1.0\""));
    assert!(
        files["packages/b/package.json"].contains("\"version\": \"3.0.1\"")
            && files["packages/b/package.json"].contains("{ \"a\": \"^1.1.0\", \"c\": \"^1.0.0\" }")
    );
    assert!(files["site/package.json"].contains("workspace:~1.1.0"));
    assert_eq!(files["pnpm-lock.yaml"], lock.replace("^1.0.0", "^1.1.0"));
}

#[test]
fn a_range_that_cannot_move_stops_the_release() {
    let fixture = Fixture::new(&[
        ("a/package.json", r#"{"name":"a","version":"1.0.0"}"#),
        ("b/package.json", r#"{"name":"b","version":"1.0.0","dependencies":{"a":">=1.0.0 <1.1.0"}}"#),
    ]);
    let plan = fixture.tag(&["a-v1.0.0", "b-v1.0.0"]).touch("feat: x", "a/index.js").plan("");
    let mut files =
        BTreeMap::from([("b/package.json".to_owned(), Some(r#"{"name":"b","dependencies":{"a":">=1.0.0 <1.1.0"}}"#.to_owned()))]);
    let error = rewrite(&plan, &plan.releases.iter().collect::<Vec<_>>(), &mut files).unwrap_err();
    assert!(error.to_string().contains("which 1.1.0 does not satisfy"), "{error}");
}

#[test]
fn a_wheel_that_takes_its_version_from_a_crate_moves_the_crate() {
    let fixture = Fixture::new(&[
        ("engine/Cargo.toml", "[package]\nname='engine'\nversion='1.0.0'\n"),
        (
            "engine/pyproject.toml",
            "[project]\nname='engine-py'\ndynamic=['version']\n[build-system]\nrequires=['maturin>=1']\nbuild-backend='maturin'\n",
        ),
        ("Cargo.lock", "[[package]]\nname = 'engine'\nversion = '1.0.0'\n"),
    ]);
    let fixture = fixture.tag(&["v1.0.0"]).touch("feat: x", "engine/src/lib.rs");
    assert_eq!(fixture.tags(""), ["v1.1.0"; 2]);
    let files = rewritten(&fixture, "");
    assert_eq!(files["engine/Cargo.toml"], "[package]\nname='engine'\nversion='1.1.0'\n");
    assert_eq!(files["Cargo.lock"], "[[package]]\nname = 'engine'\nversion = '1.1.0'\n");
}

#[test]
fn a_plugin_and_its_marketplace_entry_get_the_version_and_nothing_else_changes() {
    let plugin = "{\n  \"name\": \"p\",\n  \"description\": \"d\"\n}\n";
    let marketplace = "{\n  \"name\": \"m\",\n  \"plugins\": [\n    {\n      \"name\": \"p\",\n      \"version\": \"1.0.0\",\n      \"source\": \"./p\"\n    },\n    { \"name\": \"q\", \"version\": \"1.0.0\", \"source\": \"./q\" }\n  ]\n}\n";
    let fixture = Fixture::new(&[
        (".claude-plugin/marketplace.json", marketplace),
        ("p/.claude-plugin/plugin.json", plugin),
        ("q/.claude-plugin/plugin.json", "{\"name\": \"q\", \"version\": \"1.0.0\"}"),
    ]);
    let fixture = fixture.tag(&["p--v1.0.0", "q--v1.0.0", "m-v1.0.0"]).touch("feat: x", "p/skills/s/SKILL.md");
    let files = rewritten(&fixture, "[packages.p]\n[packages.q]");
    assert_eq!(files["p/.claude-plugin/plugin.json"], plugin.replace("\"p\",", "\"p\",\n  \"version\": \"1.1.0\","));
    assert_eq!(files[".claude-plugin/marketplace.json"], marketplace.replacen("1.0.0", "1.1.0", 1));
}

#[test]
fn an_actions_own_uses_move_to_the_new_tag() {
    let fixture = Fixture::new(&[
        ("action.yml", "name: x"),
        ("README.md", "uses: demo/demo@v1.0.0\nuses: demo/demo@v1\nuses: demo/demo@main\nuses: other/demo@v1\n"),
    ]);
    let fixture = fixture.tag(&["v1.0.0"]).commit("feat!: x", &[("action.yml", "name: y")]);
    let mut plan = fixture.plan("");
    plan.url = Some("https://example.com/demo/demo".to_owned());
    let mut files = fixture.repository().files;
    rewrite(&plan, &plan.releases.iter().collect::<Vec<_>>(), &mut files).unwrap();
    assert_eq!(
        files["README.md"].as_deref(),
        Some("uses: demo/demo@v2.0.0\nuses: demo/demo@v2\nuses: demo/demo@main\nuses: other/demo@v1\n")
    );
}

#[test]
fn configured_version_files_hold_the_version_by_key_or_pattern() {
    let config = |file: &str| format!("[packages.demo]\npath = '.'\nversion_files = [{file}]");
    let fixture = Fixture::new(&[("app.yaml", "app: {version: 1.0.0}\n"), ("version.h", "#define V \"1.0.0\"\n#define W \"9\"\n")]);
    let fixture = fixture.tag(&["v1.0.0"]).touch("fix: x", "main.c");
    let files =
        rewritten(&fixture, &config("{file='app.yaml', key='app.version'}, {file='version.h', pattern='V \"(?<version>[^\"]+)\"'}"));
    assert_eq!(
        (files["app.yaml"].as_str(), files["version.h"].as_str()),
        ("app: {version: 1.0.1}\n", "#define V \"1.0.1\"\n#define W \"9\"\n")
    );
    for wrong in ["{file='absent', key='a'}", "{file='app.yaml', key='b'}", "{file='version.h', pattern='X'}", "{file='app.yaml'}"] {
        let plan = fixture.plan(&config(wrong));
        assert!(rewrite(&plan, &plan.releases.iter().collect::<Vec<_>>(), &mut fixture.repository().files).is_err(), "{wrong}");
    }
}

#[test]
fn every_crate_that_shares_the_version_moves_with_it() {
    let root = "[workspace]\nmembers = ['app', 'inner', 'tests/harness']\n[workspace.package]\nversion = \"1.0.0\"\n[workspace.dependencies]\ninner = { path = \"inner\", version = \"1.0.0\" }\n";
    let member = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nversion.workspace = true\n{more}");
    let lock = "[[package]]\nname = \"app\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"inner\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"harness\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n";
    // Whether the program goes to a registry or everything is private, what is built from this holds one version.
    for app in ["", "publish = false\n"] {
        let fixture = Fixture::new(&[
            ("Cargo.toml", root),
            ("Cargo.lock", lock),
            ("app/Cargo.toml", &member("app", app)),
            ("inner/Cargo.toml", &member("inner", "publish = false\n")),
            // Cargo refuses a stale lockfile whatever the directory of the crate is.
            ("tests/harness/Cargo.toml", &member("harness", "publish = false\n")),
            ("tests/sample/Cargo.toml", "[package]\nname = 'sample'\nversion = '0.1.0'\n"),
        ]);
        let fixture = fixture.tag(&["v1.0.0"]).touch("feat: x", "app/src/main.rs");
        assert_eq!(fixture.tags(""), ["v1.1.0"]);
        let files = rewritten(&fixture, "");
        assert_eq!((&files["Cargo.toml"], &files["Cargo.lock"]), (&root.replace("1.0.0", "1.1.0"), &lock.replace("1.0.0", "1.1.0")));
    }
}

#[test]
fn private_crates_with_versions_of_their_own_need_a_choice() {
    let member = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\npublish = false\n");
    let fixture =
        Fixture::new(&[("a/Cargo.toml", &member("a")), ("b/Cargo.toml", &member("b"))]).tag(&["v1.0.0"]).touch("fix: x", "a/x.rs");
    let refused = fixture.try_plan("").unwrap_err().to_string();
    assert!(refused.contains("a/Cargo.toml, b/Cargo.toml"), "{refused}");
    assert_eq!(rewritten(&fixture, "[packages.a]")["a/Cargo.toml"], member("a").replace("1.0.0", "1.0.1"));
}

#[test]
fn a_python_requirement_keeps_the_quotes_of_its_marker() {
    let fixture = Fixture::new(&[
        ("a/pyproject.toml", "[project]\nname = 'a'\nversion = '1.0.0'\n"),
        ("b/pyproject.toml", "[project]\nname = 'b'\nversion = '1.0.0'\ndependencies = [\"a==1.0.0; python_version > '3'\"]\n"),
    ]);
    let files = rewritten(&fixture.tag(&["a-v1.0.0", "b-v1.0.0"]).touch("feat: x", "a/a.py"), "");
    assert!(files["b/pyproject.toml"].contains("[\"a==1.1.0; python_version > '3'\"]"), "{}", files["b/pyproject.toml"]);
}

#[test]
fn a_broken_manifest_among_test_data_does_not_stop_a_release() {
    let fixture = Fixture::new(&[
        ("package.json", "{\"name\": \"a\", \"version\": \"1.0.0\"}"),
        ("tests/fixtures/package.json", "{ not json"),
        ("tests/fixtures/Cargo.toml", "= no toml"),
    ]);
    let files = rewritten(&fixture.tag(&["v1.0.0"]).touch("fix: x", "index.js"), "");
    assert_eq!(files.keys().collect::<Vec<_>>(), ["package.json"]);
}

#[test]
fn an_ansible_collection_moves_its_version_and_the_ones_that_need_it() {
    let own = "namespace: demo\nname: a # short\nversion: 1.0.0  # written by a release\n";
    let other = "namespace: demo\nname: b\nversion: \"1.0.0\"\ndependencies:\n  demo.a: \"==1.0.0\"\n  other.c: '>=2.0.0'\n";
    let fixture = Fixture::new(&[("a/galaxy.yml", own), ("b/galaxy.yml", other)]);
    let files = rewritten(&fixture.tag(&["demo.a-v1.0.0", "demo.b-v1.0.0"]).touch("feat: x", "a/plugins/x.py"), "");
    assert_eq!(files["a/galaxy.yml"], own.replace("1.0.0", "1.1.0"));
    assert_eq!(files["b/galaxy.yml"], other.replace("version: \"1.0.0\"", "version: \"1.0.1\"").replace("==1.0.0", "==1.1.0"));
}

#[test]
fn workspace_only_rewrites_only_workspace_protocol_npm_ranges() {
    let fixture = Fixture::new(&[
        ("packages/a/package.json", "{\n  \"name\": \"a\",\n  \"version\": \"1.0.0\"\n}\n"),
        (
            "packages/b/package.json",
            "{\n  \"name\": \"b\",\n  \"version\": \"1.0.0\",\n  \"dependencies\": { \"a\": \"workspace:^1.0.0\" }\n}\n",
        ),
        (
            "packages/c/package.json",
            "{\n  \"name\": \"c\",\n  \"version\": \"1.0.0\",\n  \"peerDependencies\": { \"a\": \"^1.0.0\" }\n}\n",
        ),
    ])
    .tag(&["a-v1.0.0", "b-v1.0.0", "c-v1.0.0"])
    .touch("feat: x", "packages/a/index.js");

    let default_files = rewritten(&fixture, "");
    assert!(default_files["packages/b/package.json"].contains("workspace:^1.1.0"));
    assert!(default_files["packages/c/package.json"].contains("\"a\": \"^1.1.0\""));

    let workspace_files = rewritten(&fixture, "[versioning.dependencies]\nworkspace_only = true\n");
    assert!(workspace_files["packages/b/package.json"].contains("workspace:^1.1.0"));
    assert!(workspace_files["packages/c/package.json"].contains("\"a\": \"^1.0.0\""));
}
