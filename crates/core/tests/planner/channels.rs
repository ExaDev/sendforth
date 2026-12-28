//! Release branches, maintenance branches and prerelease channels.

use crate::support::Fixture;
use sendforth_core::channel::TrackKind;

const BRANCHES: &str =
    "branches = ['[0-9]*.x', 'main', 'next', {name = 'beta', prerelease = 'beta'}, {name = 'alpha', prerelease = '{name}'}]\n";

/// A repository released at 1.0.0 from `main`.
fn start() -> Fixture {
    Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"])
}

fn refused(fixture: &Fixture, config: &str) -> String {
    fixture.try_plan(config).unwrap_err().to_string()
}

#[test]
fn a_prerelease_branch_counts_on_its_own_channel() {
    let beta = start().switch("beta").touch("feat: a", "run.sh");
    let plan = beta.plan(BRANCHES);
    let track = plan.track.clone().unwrap();
    assert_eq!((track.kind, track.channel.as_str(), plan.releases[0].tag.as_str()), (TrackKind::Prerelease, "beta", "v1.1.0-beta.1"));
    let second = beta.tag(&["v1.1.0-beta.1"]).touch("fix: b", "run.sh");
    let plan = second.plan(BRANCHES);
    assert_eq!((plan.releases[0].tag.as_str(), plan.releases[0].commits.len()), ("v1.1.0-beta.2", 1));
    // A larger change than the ones before it moves the version that the prereleases lead to.
    assert_eq!(second.clone().touch("feat!: c", "run.sh").tags(BRANCHES), ["v2.0.0-beta.1"]);
    // Another channel starts its own count, from the last full version.
    let alpha = second.tag(&["v1.1.0-beta.2"]).switch("alpha").touch("fix: d", "run.sh").plan(BRANCHES);
    assert_eq!((alpha.releases[0].tag.as_str(), alpha.releases[0].commits.len()), ("v1.1.0-alpha.1", 3));
}

#[test]
fn a_number_that_was_used_elsewhere_is_not_used_again() {
    let beta = start().switch("beta").touch("feat: a", "run.sh").tag(&["v1.1.0-beta.1"]);
    // The branch was made afresh, so its history does not hold the first prerelease.
    let again = beta.switch("main").touch("feat: b", "run.sh").switch("tmp").switch("main");
    let config = BRANCHES.replace("'beta', prerelease", "'tmp', prerelease");
    assert_eq!(again.switch("tmp").tags(&config), ["v1.1.0-beta.2"]);
}

#[test]
fn a_merged_prerelease_becomes_a_full_release_with_all_its_changes() {
    let beta = start().switch("beta").touch("feat: a", "run.sh").tag(&["v1.1.0-beta.1"]).touch("fix: b", "run.sh").tag(&["v1.1.0-beta.2"]);
    let main = beta.switch("main").take("beta").plan(BRANCHES);
    assert_eq!((main.releases[0].tag.as_str(), main.releases[0].commits.len()), ("v1.1.0", 2));
    assert!(main.track.unwrap().is_default());
}

#[test]
fn a_package_that_only_had_prereleases_leaves_them_on_a_release_branch() {
    let manifest = "[package]\nname='demo'\nversion='1.0.0-beta.1'";
    let beta = Fixture::new(&[("Cargo.toml", manifest)]).switch("beta").touch("feat: a", "src/lib.rs");
    assert_eq!(beta.tags(BRANCHES), ["v1.0.0-beta.1"]);
    // The branches are at one commit, which has the tag already.
    let main = beta.tag(&["v1.0.0-beta.1"]).switch("stable");
    let config = BRANCHES.replace("'main'", "'stable'");
    assert_eq!(main.tags(&config), ["v1.0.0"]);
    let baseline = format!("{config}[versioning]\nfirst_release = 'baseline'\n");
    assert_eq!(main.tags(&baseline), ["v1.0.0"]);
}

#[test]
fn a_maintenance_branch_refuses_a_version_outside_its_range() {
    let released = start().touch("feat: a", "run.sh").tag(&["v1.1.0"]).touch("feat!: b", "run.sh").tag(&["v2.0.0"]);
    let old = start().switch("1.0.x").touch("fix: c", "run.sh");
    let plan = old.plan(BRANCHES);
    let track = plan.track.clone().unwrap();
    assert_eq!((track.kind, track.channel.as_str(), plan.releases[0].tag.as_str()), (TrackKind::Maintenance, "1.0.x", "v1.0.1"));
    let error = refused(&old.touch("feat: d", "run.sh"), BRANCHES);
    assert!(error.contains("call for demo 1.1.0") && error.contains("from 1.0.0 and below 1.1.0"), "{error}");
    // Without `branches` the name of a branch says nothing.
    assert_eq!(start().switch("1.0.x").touch("feat: d", "run.sh").plan("").track, None);
    let one = released.clone().switch("1.x");
    let error = refused(&one.touch("fix: c", "run.sh"), BRANCHES);
    assert!(error.contains("already holds v2.0.0"), "{error}");
}

#[test]
fn a_maintenance_branch_stops_below_what_is_released_elsewhere() {
    let fixture = start().switch("1.x").switch("main").touch("feat: a", "run.sh").tag(&["v1.1.0"]).switch("1.x");
    assert_eq!(fixture.clone().touch("fix: b", "run.sh").tags(BRANCHES), ["v1.0.1"]);
    let error = refused(&fixture.clone().touch("feat: b", "run.sh"), BRANCHES);
    assert!(error.contains("1.1.0 is released from another branch already"), "{error}");
    // With a branch for 1.0 beside it, this one goes on above that.
    let beside = fixture.switch("1.0.x").switch("1.x").touch("fix: b", "run.sh");
    assert!(refused(&beside, BRANCHES).contains("from 1.1.0 and below 2.0.0"));
}

#[test]
fn a_range_can_be_for_some_packages_only() {
    let files = [("core/package.json", r#"{"name":"core"}"#), ("web/package.json", r#"{"name":"web"}"#)];
    let fixture = Fixture::new(&files).tag(&["core-v1.0.0", "web-v3.0.0"]).switch("old");
    let fixture = fixture.touch("fix: a", "core/a.js").touch("fix: b", "web/b.js");
    let config = |more: &str| format!("branches = ['main', {{name = 'old', range = '1.0.x'{more}}}]");
    assert!(refused(&fixture, &config("")).contains("web"));
    assert_eq!(fixture.tags(&config(", packages = ['core']")), ["core-v1.0.1", "web-v3.0.1"]);
}

#[test]
fn a_release_branch_stays_below_the_next_one() {
    let fixture = start().switch("next").touch("feat: a", "run.sh");
    let plan = fixture.plan(BRANCHES);
    let track = plan.track.clone().unwrap();
    assert_eq!((track.kind, track.channel.as_str(), plan.releases[0].tag.as_str()), (TrackKind::Release, "next", "v1.1.0"));
    let main = fixture.tag_for("next", "v1.1.0").switch("main");
    assert_eq!(main.clone().touch("fix: b", "run.sh").tags(BRANCHES), ["v1.0.1"]);
    let error = refused(&main.clone().touch("feat: b", "run.sh"), BRANCHES);
    assert!(error.contains("1.1.0 is released from `next` already"), "{error}");
    // What `main` has released, `next` cannot release too.
    let behind = start().switch("next").switch("main").touch("fix: b", "run.sh").tag(&["v1.0.1"]).switch("next");
    assert!(refused(&behind.clone().touch("fix: c", "run.sh"), BRANCHES).contains("1.0.1 is released from `main` already"));
    assert_eq!(behind.touch("feat: c", "run.sh").tags(BRANCHES), ["v1.1.0"]);
}

#[test]
fn a_version_that_a_merge_brings_changes_its_channel() {
    let next = start().switch("next").touch("feat: a", "run.sh").tag_for("next", "v1.1.0");
    let promoted = |fixture: &Fixture| fixture.plan(BRANCHES).promotions.into_iter().map(|release| release.tag).collect::<Vec<_>>();
    assert_eq!(promoted(&next), [""; 0]);
    let main = next.clone().switch("main").take("next");
    assert_eq!((promoted(&main), main.tags(BRANCHES)), (vec!["v1.1.0".to_owned()], Vec::new()));
    // Nothing changes for anybody while the next release is only proposed.
    let mut plan = main.clone().touch("feat: b", "run.sh").plan(BRANCHES);
    assert_eq!((plan.promotions.len(), plan.pending().count()), (1, 1));
    plan.propose();
    assert_eq!((plan.promotions.len(), plan.pending().count(), plan.versions().count()), (0, 0, 1));
    // A version that `main` made itself is where it belongs.
    assert_eq!(promoted(&start()), [""; 0]);
    // A maintenance branch takes the version that it starts from.
    let old = start().switch("1.x");
    assert_eq!(promoted(&old), ["v1.0.0"]);
    assert_eq!(promoted(&old.touch("fix: b", "run.sh")), [""; 0]);
}

#[test]
fn a_branch_that_is_not_listed_releases_nothing() {
    let feature = start().switch("feature/x").touch("feat: a", "run.sh");
    assert_eq!(feature.tags(BRANCHES), [""; 0]);
    assert_eq!(feature.tags(""), ["v1.1.0"]);
    assert_eq!(feature.tags("branches = ['main', {name = 'feature/*', prerelease = 'pre'}]"), ["v1.1.0-pre.1"]);
}

#[test]
fn branches_that_contradict_each_other_are_refused() {
    let fixture = start().switch("a").switch("b");
    let error = |branches: &str| refused(&fixture, &format!("branches = [{branches}]"));
    assert!(error("{name = 'b', range = '1'}").contains("neither like `1.x`"));
    assert!(error("{name = 'b', range = '1.x', prerelease = 'b'}").contains("either older versions or prereleases"));
    assert!(error("{name = 'b', prerelease = 'a_b'}").contains("cannot stand in a version"));
    assert!(error("{name = 'a', prerelease = 'x'}, {name = 'b', prerelease = 'x'}").contains("its own `prerelease`"));
    assert!(error("{name = 'a', range = '1.x'}, {name = 'b', range = '1.x.x'}").contains("its own `range`"));
    assert!(refused(&fixture, "branches = ['b']\n[commit]\nbranch = 'b'\n").contains("remove `commit.branch`"));
}
