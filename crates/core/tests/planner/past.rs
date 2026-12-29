//! Releases that were made before.

use crate::support::{Fixture, configuration};
use sendforth_core::changelog::{holds, insert};
use sendforth_core::history::{Commits, Tag};
use sendforth_core::notes::{document, is_bare};
use sendforth_core::plan::Repository;
use sendforth_core::plan::past::{Archive, Since};
use std::collections::BTreeMap;

/// Each release of `repository` in order: its tag, the one before it, and its commits, oldest first, with the packages it names as updated.
fn releases(repository: &Repository, config: &str, since: Option<&Since>) -> Vec<(String, Option<String>, Vec<String>)> {
    let config = configuration(config);
    let times: BTreeMap<String, i64> = repository.tags.iter().zip(1..).map(|(tag, time)| (tag.name.clone(), time)).collect();
    let archive = Archive::new(repository, &config, &times).unwrap();
    let commits = Commits::new(&repository.commits);
    let look = |tag: &&Tag| {
        let tag = repository.tags.iter().find(|other| other.name == tag.name).unwrap();
        let plan = archive.plan(&archive.look(tag, &repository.files).unwrap()?, &commits).unwrap();
        let units = plan.units();
        let mut lines: Vec<String> = units[0].commits().iter().rev().map(|entry| entry.message.description.clone()).collect();
        lines.extend(document(&plan, &units[0]).unwrap().to_string().lines().filter(|line| line.starts_with("- [b ")).map(str::to_owned));
        Some((tag.name.clone(), units[0].previous().map(str::to_owned), lines))
    };
    archive.tags(since).iter().filter_map(look).collect()
}

fn release(tag: &str, previous: Option<&str>, commits: &[&str]) -> (String, Option<String>, Vec<String>) {
    (tag.to_owned(), previous.map(str::to_owned), commits.iter().map(|&commit| commit.to_owned()).collect())
}

#[test]
fn a_release_has_the_commits_since_the_one_before_it() {
    let fixture = Fixture::new(&[("run.sh", "")])
        .touch("feat: one", "run.sh")
        .tag(&["v1.0.0", "v1", "nightly"])
        .touch("feat: two", "run.sh")
        .tag(&["v1.1.0-beta.1"])
        .touch("fix: three", "run.sh")
        .tag(&["v1.1.0-beta.2"])
        .tag(&["v1.1.0"])
        .touch("fix: four", "run.sh");
    let repository = fixture.repository();
    let all = [
        release("v1.0.0", None, &["start", "one"]),
        release("v1.1.0-beta.1", Some("v1.0.0"), &["two"]),
        release("v1.1.0-beta.2", Some("v1.1.0-beta.1"), &["three"]),
        // The full version holds everything since the last full one.
        release("v1.1.0", Some("v1.0.0"), &["two", "three"]),
    ];
    assert_eq!(releases(&repository, "", None), all);
    assert_eq!(releases(&repository, "", Some(&Since::Tag("v1.0.0".to_owned()))), all[1..]);
}

#[test]
fn a_version_of_an_older_line_follows_that_line() {
    let fixture = Fixture::new(&[("run.sh", "")])
        .tag(&["v1.0.0"])
        .switch("1.x")
        .touch("fix: old", "run.sh")
        .switch("main")
        .touch("feat!: new", "run.sh")
        .tag(&["v2.0.0"])
        .switch("1.x")
        .tag(&["v1.0.1"])
        .switch("main");
    let repository = fixture.repository();
    let found = releases(&repository, "", None);
    assert_eq!(found[1..], [release("v2.0.0", Some("v1.0.0"), &["new"]), release("v1.0.1", Some("v1.0.0"), &["old"])]);
    let (config, times) = (configuration(""), BTreeMap::new());
    let archive = Archive::new(&repository, &config, &times).unwrap();
    let on_branch: Vec<bool> = repository.tags.iter().map(|tag| archive.is_on_branch(tag)).collect();
    assert_eq!(on_branch, [true, true, false], "the changelog of this branch is not that of the other");
}

#[test]
fn a_release_commit_belongs_to_no_release() {
    let mut repository = Fixture::new(&[("run.sh", "")])
        .touch("feat: one", "run.sh")
        .commit("feat: the release", &[("run.sh", "x")])
        .tag(&["v1.0.0"])
        .touch("fix: two", "run.sh")
        .tag(&["v1.0.1"])
        .repository();
    let planned = repository.graph.iter().rev().nth(1).unwrap().id.clone();
    repository.tags[0].planned = Some(planned);
    assert_eq!(releases(&repository, "", None), [release("v1.0.0", None, &["start", "one"]), release("v1.0.1", Some("v1.0.0"), &["two"])]);
}

#[test]
fn a_dependency_is_named_once_it_was_released_since() {
    let fixture = Fixture::new(&[("a/package.json", r#"{"name":"a","dependencies":{"b":"1"}}"#), ("b/package.json", r#"{"name":"b"}"#)])
        .tag(&["b-v1.0.0", "a-v1.0.0"])
        .touch("fix: b", "b/index.js")
        .tag(&["b-v1.0.1"])
        // Each package has a release commit of its own.
        .touch("chore: release", "a/notes.md")
        .tag(&["a-v1.0.1"])
        .touch("fix: a", "a/index.js")
        .tag(&["a-v1.0.2"]);
    let found = releases(&fixture.repository(), "", None);
    let named: Vec<(&str, bool)> =
        found.iter().map(|(tag, _, lines)| (tag.as_str(), lines.iter().any(|line| line.starts_with("- [b 1.0.1](")))).collect();
    assert_eq!(named, [("b-v1.0.0", false), ("a-v1.0.0", false), ("b-v1.0.1", false), ("a-v1.0.1", true), ("a-v1.0.2", false)]);
}

#[test]
fn packages_are_those_of_the_time() {
    let repository = Fixture::new(&[("run.sh", "")]).touch("feat: one", "run.sh").tag(&["v1.0.0"]).repository();
    let strict = configuration("[packages.demo]\npath = '.'\ntag = 'v{version}'\n[packages.later]\n");
    let times = BTreeMap::new();
    let archive = Archive::new(&repository, &strict, &times).unwrap();
    // `later` is in neither, so there is nothing to fall back on.
    assert!(archive.look(&repository.tags[0], &repository.files).is_err());
    let mut now = repository.clone();
    now.files.insert("later/package.json".to_owned(), Some(r#"{"name":"later"}"#.to_owned()));
    let archive = Archive::new(&now, &strict, &times).unwrap();
    let past = archive.look(&now.tags[0], &repository.files).unwrap().unwrap();
    assert!(past.misfit.unwrap().to_string().contains("packages.later"));
}

#[test]
fn notes_that_only_compare_say_nothing() {
    for bare in [
        "",
        " \r\n",
        "**Full Changelog**: https://github.com/o/r/compare/v1.0.0...v1.1.0",
        "<!-- Release notes generated using configuration in .github/release.yml at main -->\n\n**Full Changelog**: https://github.com/o/r/compare/a...b",
        "[Full changes](https://gitlab.com/g/r/-/compare/v1...v2)\n",
        "# [1.1.0](https://github.com/o/r/compare/v1.0.0...v1.1.0) (2026-01-31)\n",
    ] {
        assert!(is_bare(bare), "{bare}");
    }
    for text in [
        "Fixes a crash: https://github.com/o/r/compare/v1.0.0...v1.1.0",
        "[Fix the crash](https://github.com/o/r/compare/v1.0.0...v1.1.0)",
        "https://github.com/o/r/pull/3",
        "1.1.0",
        "## What's Changed\n* Add a thing by @x in https://github.com/o/r/pull/3\n\n**Full Changelog**: https://github.com/o/r/compare/a...b",
    ] {
        assert!(!is_bare(text), "{text}");
    }
}

#[test]
fn a_section_goes_above_the_first_older_one() {
    let settings = Default::default();
    let put = |existing: &str, version: &str| insert(&settings, existing, &format!("## {version}\n\nNew.\n"), &version.parse().unwrap());
    // What semantic-release writes has a heading of the first level for all but patches.
    let theirs = "# [2.0.0](https://example.com) (2026-02-01)\n\n## [1.0.1](https://example.com) (2026-01-02)\n\n# 1.0.0 (2026-01-01)\n";
    assert!(["2.0.0", "1.0.1", "1.0.0"].iter().all(|version| holds(theirs, &version.parse().unwrap())));
    assert!(put(theirs, "1.1.0").contains("(2026-02-01)\n\n## 1.1.0\n\nNew.\n\n## [1.0.1]"));
    assert!(put(theirs, "3.0.0").starts_with("## 3.0.0\n\nNew.\n\n# [2.0.0]"));
    assert!(put(theirs, "0.9.0").ends_with("# 1.0.0 (2026-01-01)\n\n## 0.9.0\n\nNew.\n"));
    assert_eq!(put("", "1.0.0"), "# Changelog\n\n## 1.0.0\n\nNew.\n");
    let linked = "## [2.0.0]\n\nText.\n\n[2.0.0]: https://example.com\n";
    assert_eq!(put(linked, "1.0.0"), "## [2.0.0]\n\nText.\n\n## 1.0.0\n\nNew.\n\n[2.0.0]: https://example.com\n");
    let code = "## 2.0.0\n\n```md\n## 1.0.0\n```\n";
    assert!(!holds(code, &"1.0.0".parse().unwrap()) && put(code, "1.5.0").ends_with("```\n\n## 1.5.0\n\nNew.\n"));
    assert!(put("## 2.0.0\r\n\r\n## 1.0.0\r\n", "1.5.0").contains("## 1.5.0\r\n\r\nNew.\r\n\r\n## 1.0.0"));
}
