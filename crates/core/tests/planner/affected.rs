//! Which packages a change affects.

use crate::support::configuration;
use sendforth_core::packages::{Affected, affected};
use std::collections::BTreeMap;

const FILES: &[(&str, &str)] = &[
    ("package.json", r#"{"name":"root","private":true,"workspaces":["npm/*"]}"#),
    ("npm/lib/package.json", r#"{"name":"lib","version":"1.0.0"}"#),
    ("npm/app/package.json", r#"{"name":"app","private":true,"dependencies":{"lib":"workspace:*","native":"workspace:*"}}"#),
    ("npm/solo/package.json", r#"{"name":"solo","version":"1.0.0","devDependencies":{"lib":"workspace:*"}}"#),
    ("npm/native/package.json", r#"{"name":"native","version":"1.0.0","files":["../../rust/engine/pkg"]}"#),
    ("rust/Cargo.toml", "[workspace]\nmembers=['*']"),
    ("rust/engine/Cargo.toml", "[package]\nname='engine'\nversion='1.0.0'\n[dev-dependencies]\nharness={path='../harness'}"),
    ("rust/harness/Cargo.toml", "[package]\nname='harness'\nversion='0.0.0'\npublish=false\n[dev-dependencies]\nengine={path='../engine'}"),
    (
        "python/pyproject.toml",
        "[build-system]\nrequires=['maturin']\nbuild-backend='maturin'\n[project]\nname='wheel'\nversion='1.0.0'\n[tool.maturin]\nmanifest-path='../rust/engine/Cargo.toml'",
    ),
];

fn found(config: &str, changed: &[&str]) -> Vec<Affected> {
    let files: BTreeMap<String, Option<String>> = FILES.iter().map(|(path, text)| ((*path).to_owned(), Some((*text).to_owned()))).collect();
    let changed = changed.iter().map(|path| (*path).to_owned()).collect();
    affected(&configuration(config), "demo", &files, &changed).unwrap_or_else(|error| panic!("{error}"))
}

fn names(config: &str, changed: &[&str]) -> Vec<String> {
    found(config, changed).into_iter().map(|affected| affected.package).collect()
}

const ALL: [&str; 8] = ["app", "engine", "harness", "lib", "native", "root", "solo", "wheel"];

#[test]
fn a_change_affects_its_package_and_every_package_that_needs_it_in_any_language() {
    // The crate's two dependents of other ecosystems, what needs those, and the private crate that tests with it.
    assert_eq!(names("", &["rust/engine/src/lib.rs"]), ["app", "engine", "harness", "native", "wheel"]);
    // A test is no reason to release, and is one to run the tests.
    assert_eq!(names("", &["npm/solo/x.test.js"]), ["solo"]);
    assert_eq!(names("", &["npm/lib/x.js"]), ["app", "lib", "solo"]);
    let app = found("", &["npm/lib/x.js"]).remove(0);
    assert_eq!((app.changed, app.needs.as_slice(), app.directory.as_str()), (false, ["lib".to_owned()].as_slice(), "npm/app"));
}

#[test]
fn a_shared_file_affects_every_package_it_decides_about() {
    assert_eq!(names("", &["rust/Cargo.lock"]), ["app", "engine", "harness", "native", "wheel"]);
    assert_eq!(names("", &["rust/.cargo/config.toml"]), names("", &["rust/Cargo.toml"]));
    for path in ["package.json", "pnpm-lock.yaml", ".github/workflows/ci.yml", "tools/build.sh"] {
        assert_eq!(names("", &[path]), ALL, "{path}");
    }
    assert_eq!(names("", &["README.md", "docs/a.png", ".github/ISSUE_TEMPLATE/bug.md"]), [""; 0]);
    assert_eq!(names("", &["npm/solo/README.md"]), ["solo"]);
}

#[test]
fn the_configuration_corrects_what_a_change_affects() {
    let config = "affected = {ignore = ['tools/**', '**/*.md'], everything = ['npm/solo/shared/**']}\n[packages.lib]\nsources = ['schema/**']\n[packages.solo]\n[packages.app]\n[[dependencies]]\npackage = 'app'\non = 'lib'\nrelation = 'none'";
    let config = format!("discover = true\n{config}");
    assert_eq!(names(&config, &["tools/a.sh", "npm/solo/README.md"]), [""; 0]);
    assert_eq!(names(&config, &["npm/solo/shared/a.js"]), ALL);
    assert_eq!(names(&config, &["npm/lib/a.js"]), ["lib", "solo"]);
}

#[test]
fn a_repository_of_one_package_is_affected_by_every_file() {
    let files = BTreeMap::from([("Cargo.toml".to_owned(), Some("[package]\nname='one'\nversion='1.0.0'".to_owned()))]);
    let changed = ["README.md".to_owned()].into();
    let found = affected(&configuration(""), "demo", &files, &changed).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!((found.len(), found[0].directory.as_str()), (1, "."));
    let nothing = affected(&configuration(""), "demo", &BTreeMap::new(), &changed).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(nothing[0].package, "demo");
}
