//! Which version comes next, for a repository that releases one thing.

use crate::support::{Fixture, release};
use sendforth_core::plan::{Cause, PlanError, SemverBreaking, plan};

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
    repository.tags.push(sendforth_core::history::Tag { name: "v1.0.1".to_owned(), commit: "f".repeat(40), planned: None, channel: None });
    assert!(matches!(sendforth_core::plan::plan(&repository, &crate::support::configuration("")), Err(PlanError::TagExists { .. })));
}

#[test]
fn a_plan_survives_being_written_and_read() {
    let plan = script().tag(&["v1.0.0"]).touch("feat(x)!: a (#4)", "run.sh").plan("tag = 'v{version}'");
    let text = serde_json::to_string(&plan).unwrap();
    assert_eq!(serde_json::from_str::<sendforth_core::plan::Plan>(&text).unwrap(), plan);
}

#[test]
fn what_a_revert_undoes_is_what_does_not_release() {
    let base = script().tag(&["v1.0.0"]);
    // Undoing a merge undoes what it merged.
    let merged = base.clone().merge("feat: a", "run.sh");
    let repository = merged.repository();
    let undo = format!(
        "Revert \"Merge branch 'x'\"\n\nThis reverts commit {}, reversing\nchanges made to {}.",
        repository.head, repository.commits[0].parents[0]
    );
    assert_eq!(merged.touch(&undo, "run.sh").tags(""), [""; 0]);
    // A forge that squashes the pull request of a revert names the header and no commit.
    let feature = base.clone().touch("feat: a (#4)", "run.sh");
    let squashed = "Revert \"feat: a (#4)\" (#5)\n\nReverts o/r#4";
    assert_eq!(feature.clone().touch(squashed, "run.sh").tags(""), [""; 0]);
    assert_eq!(feature.tag(&["v1.1.0"]).touch(squashed, "run.sh").tags(""), ["v1.1.1"]);
    // A commit that talks about a revert is not one.
    let start = base.repository().head;
    assert_eq!(base.clone().touch(&format!("feat: b\n\nThis reverts commit {start} in part."), "run.sh").tags(""), ["v1.1.0"]);
    // Undoing the undoing brings the feature back.
    let feature = base.touch("feat: a", "run.sh");
    let undone = feature.clone().touch(&format!("Revert \"feat: a\"\n\nThis reverts commit {}.", feature.repository().head), "run.sh");
    let again = format!("Reapply \"feat: a\"\n\nThis reverts commit {}.", undone.repository().head);
    assert_eq!(undone.clone().touch(&again, "run.sh").tags(""), ["v1.1.0"]);
    assert_eq!(undone.tag(&["v1.0.1"]).touch(&again, "run.sh").tags(""), ["v1.1.0"]);
}

#[test]
fn a_package_that_starts_with_a_prerelease_goes_on_from_it() {
    let manifest = |version: &str| format!("[package]\nname='demo'\nversion='{version}'");
    let start = Fixture::new(&[("Cargo.toml", &manifest("1.0.0-beta.1"))]).touch("fix: a", "src/lib.rs");
    assert_eq!(start.tags(""), ["v1.0.0-beta.1"]);
    let later = start.tag(&["v1.0.0-beta.1"]).touch("feat: b", "src/lib.rs");
    let plan = later.plan("");
    assert_eq!((plan.releases[0].tag.as_str(), plan.releases[0].commits.len()), ("v1.0.0-beta.2", 1));
    // The manifest says when the package leaves its channel, or goes on to another version.
    assert_eq!(later.clone().commit("chore: x", &[("Cargo.toml", &manifest("1.0.0"))]).tags(""), ["v1.0.0"]);
    assert_eq!(later.commit("chore: x", &[("Cargo.toml", &manifest("2.0.0-rc.1"))]).tags(""), ["v2.0.0-rc.1"]);
}

#[test]
fn a_release_that_was_only_tagged_can_be_planned_again() {
    let fixture = script().tag(&["v1.0.0"]).touch("feat: a", "run.sh");
    let plan = fixture.plan("");
    let mut repository = fixture.tag(&["v1.1.0"]).repository();
    assert_eq!(repository.before_release("latest"), None, "a person's tag is no unfinished release");
    repository.tags[1].planned = Some(repository.head.clone());
    let again = sendforth_core::plan::plan(&repository.before_release("latest").unwrap(), &crate::support::configuration("")).unwrap();
    assert_eq!(again, plan);
    assert_eq!(repository.before_release("next"), None, "another channel's release is finished on its own branch");
}

#[test]
fn a_release_pull_request_whose_message_skips_ci_is_warned_about() {
    let fixture = script().tag(&["v1.0.0"]).touch("feat: a", "run.sh");
    let warnings = |more: &str| fixture.plan(&format!("[commit]\nmode = 'pull-request'\n{more}")).warnings;
    assert_eq!(warnings(""), [""; 0]);
    assert!(warnings("message = 'release {releases} [skip ci]'")[0].contains("do not run"));
}

#[test]
fn a_python_version_of_two_numbers_is_a_version() {
    let project = |version: &str| {
        Fixture::new(&[("pyproject.toml", &format!("[project]\nname = 'demo'\nversion = '{version}'\n"))]).touch("fix: a", "demo.py")
    };
    assert_eq!(project("2.3").tags(""), ["v2.3.0"]);
    let refused = project("1.2.3.4").try_plan("").unwrap_err().to_string();
    assert!(refused.contains("pyproject.toml") && refused.contains("1.2.3.4"), "{refused}");
}

#[test]
fn api_breaking_changes_raise_the_bump_and_attach_the_report() {
    let with_breaking = |from: &str, config: &str| {
        let mut repository = Fixture::new(&[("Cargo.toml", "[package]\nname='demo'\nversion='0.1.0'"), ("src/lib.rs", "")])
            .tag(&[&format!("v{from}")])
            .touch("fix: tweak internals", "src/lib.rs")
            .repository();
        repository.semver_breaking.push(SemverBreaking { package: "demo".to_owned(), report: "removed `pub fn old()`".to_owned() });
        plan(&repository, &crate::support::configuration(config)).unwrap()
    };

    let stable = with_breaking("1.0.0", "");
    let only = release(&stable, "demo");
    assert_eq!(only.tag, "v2.0.0");
    assert!(only.causes.contains(&Cause::ApiBreaking), "{:?}", only.causes);
    assert_eq!(only.added, ["removed `pub fn old()`"]);

    let zero = with_breaking("0.2.0", "");
    let only = release(&zero, "demo");
    assert_eq!(only.tag, "v0.3.0");
    assert!(only.causes.contains(&Cause::ApiBreaking), "{:?}", only.causes);
    assert_eq!(only.added, ["removed `pub fn old()`"]);

    let leave_zero = with_breaking("0.2.0", "[versioning.initial_development]\nmajor = 'major'");
    assert_eq!(release(&leave_zero, "demo").tag, "v1.0.0");

    // Even without a releasing commit, a breaking API change triggers a release.
    let mut quiet = Fixture::new(&[("Cargo.toml", "[package]\nname='demo'\nversion='1.0.0'"), ("src/lib.rs", "")])
        .tag(&["v1.0.0"])
        .touch("chore: refactor", "src/lib.rs")
        .repository();
    quiet.semver_breaking.push(SemverBreaking { package: "demo".to_owned(), report: "changed signature".to_owned() });
    let planned = plan(&quiet, &crate::support::configuration("")).unwrap();
    let only = release(&planned, "demo");
    assert_eq!((only.tag.as_str(), only.added.as_slice()), ("v2.0.0", &["changed signature".to_owned()][..]));

    // Unlisted branches ignore semver_breaking.
    let mut unlisted = Fixture::new(&[("Cargo.toml", "[package]\nname='demo'\nversion='1.0.0'"), ("src/lib.rs", "")])
        .tag(&["v1.0.0"])
        .touch("fix: tweak", "src/lib.rs")
        .repository();
    unlisted.semver_breaking.push(SemverBreaking { package: "demo".to_owned(), report: "breaking".to_owned() });
    let planned = plan(&unlisted, &crate::support::configuration("branches = ['release']")).unwrap();
    assert!(planned.releases.is_empty());
}
