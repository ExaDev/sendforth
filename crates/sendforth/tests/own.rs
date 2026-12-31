//! What this repository's own configuration releases, and what its workflows need to make it.

#![allow(clippy::unwrap_used, reason = "a configuration that does not load is a failed test")]

use sendforth::configuration::{Source, load};
use sendforth_core::build::Prepared;
use sendforth_core::config::Config;
use sendforth_core::install::InstallScript;
use sendforth_core::plan::{Plan, Repository, plan};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A plan of the first release of a crate called `sendforth` with this repository's builds.
fn planned() -> Plan {
    let own = load(&root(), &Source::Search).unwrap().config;
    let mut config = Config { notes: own.notes, release: own.release, ..Config::default() };
    config.build.extend(own.build.into_iter().filter(|(name, _)| name == "sendforth"));
    config.build.values_mut().for_each(|build| build.package = None);
    config.user_facing.enabled = false;
    let head = "a".repeat(40);
    let commit = serde_json::json!({"id": head, "parents": [], "message": "feat: start", "author": "T", "time": 0, "changes": []});
    let files = BTreeMap::from([("Cargo.toml".to_owned(), "[package]\nname = 'sendforth'\nversion = '1.0.0'\n")]);
    let repository: Repository = serde_json::from_value(serde_json::json!({
        "name": "sendforth", "url": "https://github.com/ExaDev/sendforth", "branch": "main", "head": head, "time": 0,
        "graph": [{"id": head, "parents": []}], "tags": [], "commits": [commit], "files": files,
    }))
    .unwrap();
    plan(&repository, &config).unwrap()
}

#[test]
fn every_platform_has_an_installer_and_a_script() {
    let plan = planned();
    for job in &plan.jobs {
        let files = Prepared::new(&plan, &job.build, &job.target).unwrap().assets();
        let wanted: &[&str] = if job.target.contains("darwin") {
            &[".pkg"]
        } else if job.target.contains("windows") {
            &[".msi"]
        } else {
            &[".deb", ".rpm", ".apk"]
        };
        for end in wanted {
            assert!(files.iter().any(|name| name.ends_with(end)), "{} has no {end}: {files:?}", job.target);
        }
    }
    let scripts = InstallScript::all(&plan).unwrap();
    let archives: usize = scripts.iter().map(|script| script.archives().count()).sum();
    assert_eq!((scripts.len(), archives), (2, plan.jobs.len()));
    assert!(plan.config.notes.downloads);
}

/// The steps of every job in a workflow, as text.
fn steps(name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root().join(".github/workflows").join(name)).unwrap();
    let workflow: Value = serde_saphyr::from_str(&text).unwrap();
    let jobs = workflow.get("jobs").and_then(Value::as_object).unwrap();
    jobs.values().filter_map(|job| job.get("steps")?.as_array()).flatten().map(ToString::to_string).collect()
}

#[test]
fn the_workflows_make_the_installers_and_install_them() {
    let made = steps("packages.yml").join("\n");
    assert!(made.contains("dotnet tool install --global wix"), "the Windows jobs need WiX for the installer");
    let installed = steps("release.yml").join("\n");
    for part in ["installer -pkg", "msiexec", "/releases/latest/download/install.sh", "/releases/latest/download/install.ps1"] {
        assert!(installed.contains(part), "nothing in the release workflow runs {part}");
    }
}

#[test]
fn the_macos_programs_are_signed_without_a_certificate() {
    let macos = load(&root(), &Source::Search).unwrap().config.build["sendforth"].macos.clone().unwrap();
    assert_eq!((macos.signature, macos.notarise), (sendforth_core::config::MacSignature::AdHoc, false));
}
