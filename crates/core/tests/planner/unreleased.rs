//! Builds between releases.

use crate::support::Fixture;
use sendforth_core::unreleased::Purpose;

/// The tag and version of every package in a plan for `purpose`.
fn versions(fixture: &Fixture, config: &str, purpose: Purpose) -> Vec<(String, String)> {
    let plan = fixture.plan(config).between_releases(purpose).unwrap_or_else(|error| panic!("{error}"));
    plan.releases.into_iter().map(|release| (release.tag, release.version.to_string())).collect()
}

#[test]
fn a_snapshot_has_a_version_after_the_last_release_and_before_the_next() {
    let fixture = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"]);
    // Nothing has changed, and there is something to build all the same. The commit's id is all zeros and digits.
    assert_eq!(
        versions(&fixture, "", Purpose::Snapshot),
        [("v1.0.1-snapshot.19700101.g0000000".into(), "1.0.1-snapshot.19700101.g0000000".into())]
    );
    let changed = fixture.touch("feat: more", "run.sh");
    let (_, version) = versions(&changed, "", Purpose::Snapshot).remove(0);
    let version = semver::Version::parse(&version).unwrap();
    assert!(version > semver::Version::new(1, 0, 0) && version < semver::Version::new(1, 1, 0), "{version}");
    let config = "unreleased = {snapshot = '{version}-dev+{commit}'}";
    assert_eq!(versions(&changed, config, Purpose::Snapshot)[0].1, "1.1.0-dev+0000000");
    let wrong = changed.plan("unreleased = {snapshot = 'latest'}").between_releases(Purpose::Snapshot).unwrap_err().to_string();
    assert!(wrong.contains("`unreleased.snapshot` gives `latest`"), "{wrong}");
}

#[test]
fn a_nightly_has_one_tag_for_whatever_is_released_together() {
    let two = Fixture::new(&[("a/package.json", r#"{"name":"a"}"#), ("b/package.json", r#"{"name":"b"}"#)])
        .tag(&["a-v1.0.0", "b-v2.0.0"])
        .touch("fix: a", "a/x.js");
    let tags = |config: &str| versions(&two, config, Purpose::Nightly).into_iter().map(|(tag, _)| tag).collect::<Vec<_>>();
    assert_eq!(tags(""), ["a-nightly", "b-nightly"]);
    assert_eq!(tags("unreleased = {nightly_tag = 'edge/{name}'}"), ["edge/a", "edge/b"]);
    let one = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0", "nightly"]);
    assert_eq!(versions(&one, "", Purpose::Nightly)[0].0, "nightly");
    // The tag is no version, so the next release does not see it.
    assert_eq!(one.touch("fix: x", "run.sh").tags(""), ["v1.0.1"]);
}

#[test]
fn a_build_between_releases_can_be_of_any_branch() {
    let branches = "branches = ['main', 'next']\n";
    let start = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"]);
    let feature = start.clone().switch("feature").touch("feat: x", "run.sh");
    assert_eq!(feature.tags(branches), [""; 0]);
    assert!(versions(&feature, branches, Purpose::Snapshot)[0].1.starts_with("1.0.1-snapshot."));
    // Only a release gives a version to the people of another channel.
    let merged = start.switch("next").touch("feat: x", "run.sh").tag_for("next", "v1.1.0").switch("main").take("next");
    let plan = merged.plan(branches);
    assert_eq!(plan.promotions.len(), 1);
    assert!(plan.between_releases(Purpose::Nightly).unwrap().promotions.is_empty());
}
