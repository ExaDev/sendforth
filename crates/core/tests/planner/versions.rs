//! Which version comes next, for a repository that releases one thing.

use crate::support::{Fixture, release};
use sendforth_core::plan::PlanError;

fn script() -> Fixture {
    Fixture::new(&[("run.sh", "")])
}

/// The tag released after `v<from>` by one commit with this message.
fn after(from: &str, message: &str, config: &str) -> Vec<String> {
    script().tag(&[&format!("v{from}")]).touch(message, "run.sh").tags(config)
}

#[test]
fn the_commit_types_that_release_are_configurable() {
    assert_eq!(after("1.2.3", "feat: a", ""), ["v1.3.0"]);
    assert_eq!(after("1.2.3", "fix: a", ""), ["v1.2.4"]);
    assert_eq!(after("1.2.3", "feat!: a", ""), ["v2.0.0"]);
    assert_eq!(after("1.2.3", "chore: a", ""), [""; 0]);
    let every = "[versioning.types]\n'*' = 'patch'\nperf = 'none'";
    assert_eq!(after("1.2.3", "chore: a", every), ["v1.2.4"]);
    assert_eq!(after("1.2.3", "perf: a", every), [""; 0]);
    assert_eq!(after("1.2.3", "fix(no-release): a", "[[versioning.rules]]\nscope = 'no-release'\nrelease = 'none'"), [""; 0]);
}

#[test]
fn below_one_a_feature_is_a_patch_or_a_minor() {
    assert_eq!(after("0.2.3", "feat: a", ""), ["v0.3.0"]);
    assert_eq!(after("0.2.3", "feat: a", "[versioning.initial_development]\nminor = 'patch'"), ["v0.2.4"]);
    assert_eq!(after("0.2.3", "feat!: a", ""), ["v0.3.0"]);
    assert_eq!(after("0.2.3", "feat!: a", "[versioning.initial_development]\nmajor = 'major'"), ["v1.0.0"]);
}

#[test]
fn a_first_release_takes_the_manifests_version_a_fixed_one_or_needs_a_baseline() {
    let manifest = |version: &str| {
        Fixture::new(&[("Cargo.toml", &format!("[package]\nname='demo'\nversion='{version}'"))]).touch("fix: a", "src/lib.rs")
    };
    assert_eq!(manifest("0.4.0").tags(""), ["v0.4.0"]);
    assert_eq!(manifest("0.0.0").tags(""), ["v0.1.0"]);
    assert_eq!(script().touch("feat: a", "run.sh").tags(""), ["v0.1.0"]);
    assert_eq!(manifest("0.4.0").tags("[versioning]\nfirst_release = '1.0.0'"), ["v1.0.0"]);
    let missing = manifest("0.4.0").try_plan("[versioning]\nfirst_release = 'baseline'").unwrap_err();
    assert!(missing.to_string().contains("tag its last released commit as `v0.1.0`"), "{missing}");
}

#[test]
fn a_repository_with_no_manifest_is_released_as_a_whole() {
    let plan = script().tag(&["v1.0.0"]).touch("feat: a", "templates/a/main.sh").plan("");
    let only = release(&plan, "demo");
    assert_eq!((only.tag.as_str(), only.package.directory.as_str()), ("v1.1.0", ""));
}

#[test]
fn a_private_root_manifest_is_versioned_and_not_published() {
    let files = [("package.json", r#"{"name":"site","private":true}"#), ("packages/a/package.json", r#"{"name":"a","private":true}"#)];
    let plan = Fixture::new(&files).tag(&["v1.0.0"]).touch("fix: a", "packages/a/index.js").plan("");
    let only = release(&plan, "site");
    assert_eq!((only.tag.as_str(), only.package.private), ("v1.0.1", true));
}

#[test]
fn only_commits_that_change_something_user_facing_release() {
    assert_eq!(script().tag(&["v1.0.0"]).touch("fix: a", "tests/a.sh").tags(""), [""; 0]);
    assert_eq!(script().tag(&["v1.0.0"]).touch("fix: a", "tests/a.sh").tags("[user_facing]\ninclude = ['tests/**']"), ["v1.0.1"]);
    assert_eq!(script().tag(&["v1.0.0"]).touch("fix: a", "tests/a.sh").tags("[user_facing]\nenabled = false"), ["v1.0.1"]);
    assert_eq!(script().tag(&["v1.0.0"]).touch("fix: a", "gen/a.sh").tags("[user_facing]\nexclude = ['gen/**']"), [""; 0]);
    assert_eq!(script().tag(&["v1.0.0"]).commit("fix: release again", &[]).tags(""), ["v1.0.1"]);
}

#[test]
fn package_json_is_judged_by_what_changed_inside_it() {
    let start = Fixture::new(&[("package.json", r#"{"name":"a","version":"1.0.0"}"#)]).tag(&["v1.0.0"]);
    assert_eq!(
        start.clone().commit("fix: a", &[("package.json", r#"{"name":"a","version":"1.0.0","scripts":{"b":"c"}}"#)]).tags(""),
        [""; 0]
    );
    assert_eq!(start.commit("fix: a", &[("package.json", r#"{"name":"a","version":"1.0.0","bin":"b.js"}"#)]).tags(""), ["v1.0.1"]);
}

#[test]
fn the_notes_can_take_commits_that_do_not_release() {
    let repository = script().tag(&["v1.0.0"]).touch("docs: a", "README.md").touch("fix: b", "run.sh");
    let entries = |config| repository.plan(config).releases[0].commits.len();
    assert_eq!(entries(""), 1);
    assert_eq!(entries("[notes.user_facing]\ninclude = ['**/*.md']"), 2);
}

#[test]
fn a_commit_and_its_revert_cancel_out() {
    let feature = script().tag(&["v1.0.0"]).touch("feat: a", "run.sh");
    let undo = format!("Revert \"feat: a\"\n\nThis reverts commit {}.", feature.repository().head);
    assert_eq!(feature.clone().touch(&undo, "run.sh").tags(""), [""; 0]);
    assert_eq!(feature.tag(&["v1.1.0"]).touch(&undo, "run.sh").tags(""), ["v1.1.1"]);
}

#[test]
fn a_version_tagged_outside_this_history_is_refused() {
    let mut repository = script().tag(&["v1.0.0"]).touch("fix: a", "run.sh").repository();
    repository.tags.push(sendforth_core::history::Tag { name: "v1.0.1".to_owned(), commit: "f".repeat(40) });
    assert!(matches!(sendforth_core::plan::plan(&repository, &crate::support::configuration("")), Err(PlanError::TagExists { .. })));
}

#[test]
fn a_plan_survives_being_written_and_read() {
    let plan = script().tag(&["v1.0.0"]).touch("feat(x)!: a (#4)", "run.sh").plan("tag = 'v{version}'");
    let text = serde_json::to_string(&plan).unwrap();
    assert_eq!(serde_json::from_str::<sendforth_core::plan::Plan>(&text).unwrap(), plan);
}
