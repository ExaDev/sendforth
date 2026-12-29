//! Notes and changelogs of versions that were released before.

use crate::Demo;
use crate::gitlab::GitLab;
use serde_json::{Value, json};

/// What every later commit and tag says of when it was made.
fn at(demo: &mut Demo, day: &str) {
    demo.environment.push(("GIT_COMMITTER_DATE", format!("{day}T12:00:00Z")));
}

/// Tags the last commit and pushes both.
fn tag(demo: &Demo, tags: &[&str]) {
    for tag in tags {
        demo.git(&["tag", tag]);
    }
    demo.git(&[&["push", "--quiet", "origin", "main"], tags].concat());
}

/// A crate with four releases, the last one a prerelease, that sendforth did not make.
fn history(mut demo: Demo, configuration: &str) -> Demo {
    at(&mut demo, "2026-01-10");
    demo.commit("feat: start", &[("Cargo.toml", crate::MANIFEST), ("sendforth.toml", configuration)]);
    tag(&demo, &["v1.0.0"]);
    for (day, message, file, name) in [
        ("2026-02-10", "feat: read empty input", "src/read.rs", "v1.1.0"),
        ("2026-03-10", "fix: close the file", "src/close.rs", "v1.1.1"),
        ("2026-04-10", "feat: try a thing", "src/try.rs", "v1.2.0-beta.1"),
    ] {
        at(&mut demo, day);
        demo.commit(message, &[(file, "")]);
        tag(&demo, &[name]);
    }
    demo
}

/// A page on the stand-in for GitHub, with a title of its own.
fn page(demo: &Demo, id: u64, tag: &str, body: &str) {
    demo.github.state().releases.push(json!({
        "id": id, "tag_name": tag, "name": format!("Title of {tag}"), "draft": false, "prerelease": false, "body": body,
        "html_url": format!("https://github.com/o/demo/releases/tag/{tag}"), "upload_url": "https://uploads.example.com/", "assets": [],
    }));
}

/// What a release says besides its notes. The stand-in for GitHub keeps every field of a request, `make_latest` too.
fn rest(mut release: Value) -> Value {
    release.as_object_mut().unwrap().remove("body");
    release.as_object_mut().unwrap().remove("description");
    release.as_object_mut().unwrap().remove("make_latest");
    release
}

const GENERATED: &str = "<!-- Release notes generated using configuration in .github/release.yml -->\r\n\r\n**Full Changelog**: https://github.com/o/demo/compare/v1.0.0...v1.1.0";

/// Three pages, of which only the last one says anything, and it is the latest.
fn described() -> Demo {
    let demo = history(Demo::new(), "");
    page(&demo, 1, "v1.0.0", "");
    page(&demo, 2, "v1.1.0", GENERATED);
    page(&demo, 3, "v1.1.1", "Written by hand.");
    demo.github.state().latest = Some(3);
    demo
}

#[test]
fn notes_are_written_only_where_they_say_nothing() {
    let demo = described();
    let shown = demo.ok(&["backfill", "--dry-run"]);
    assert!(shown.contains("would write the notes of v1.0.0") && shown.contains("- read empty input"), "{shown}");
    assert_eq!(demo.github.state().changes, Vec::<String>::new());

    let done = demo.ok(&["backfill"]);
    assert!(done.contains("done: write the notes of v1.1.0") && done.contains("looked at 4 releases"), "{done}");
    assert!(done.contains("`--replace` writes over: v1.1.1\n") && done.contains("`--create` makes: v1.2.0-beta.1\n"), "{done}");
    let body = |tag: &str| demo.github.release(tag)["body"].as_str().unwrap().to_owned();
    assert!(body("v1.0.0").starts_with("## Features\n\n- start ("), "{}", body("v1.0.0"));
    let notes = body("v1.1.0");
    assert!(notes.contains("- read empty input (") && !notes.contains("start") && !notes.contains("close"), "{notes}");
    assert!(notes.ends_with("[Full changes](https://github.com/o/demo/compare/v1.0.0...v1.1.0)\n"), "{notes}");
    assert_eq!(body("v1.1.1"), "Written by hand.");

    demo.github.state().changes.clear();
    assert!(demo.ok(&["backfill"]).starts_with("Nothing to do."));
    assert_eq!(demo.github.state().changes, Vec::<String>::new());
}

#[test]
fn other_notes_are_replaced_only_when_asked() {
    let demo = described();
    let shown = demo.ok(&["backfill", "--replace", "--dry-run", "--since", "v1.1.0"]);
    assert!(shown.contains("in place of:\n\n    Written by hand.\n") && shown.contains("- close the file"), "{shown}");
    demo.ok(&["backfill", "--replace", "--since", "v1.1.0"]);
    assert!(demo.github.release("v1.1.1")["body"].as_str().unwrap().contains("- close the file"));
    assert_eq!(demo.github.release("v1.0.0")["body"], "");
    demo.github.state().changes.clear();
    demo.ok(&["backfill", "--replace", "--since", "v1.1.0"]);
    assert_eq!(demo.github.state().changes, Vec::<String>::new());
}

#[test]
fn a_list_of_downloads_is_neither_other_text_nor_removed() {
    let demo = history(Demo::new(), "");
    let list = "## Downloads\n\n### Linux\n\n| | Archive |\n|---|---|\n| x86-64 | [`demo.tar.gz`](https://example.com/demo.tar.gz) |";
    page(&demo, 1, "v1.1.0", &format!("{GENERATED}\r\n\r\n{list}"));
    page(&demo, 2, "v1.1.1", &format!("Written by hand.\n\n{list}\n"));
    page(&demo, 3, "v1.0.0", list);
    let body = |tag: &str| demo.github.release(tag)["body"].as_str().unwrap().to_owned();
    let done = demo.ok(&["backfill"]);
    assert!(done.contains("`--replace` writes over: v1.1.1\n"), "{done}");
    for (tag, change) in [("v1.1.0", "- read empty input ("), ("v1.0.0", "- start (")] {
        assert!(body(tag).contains(change) && body(tag).ends_with(&format!("\n\n{list}\n")), "{}", body(tag));
        assert_eq!(body(tag).matches("## Downloads").count(), 1);
    }
    demo.ok(&["backfill", "--replace"]);
    let notes = body("v1.1.1");
    assert!(notes.contains("- close the file (") && !notes.contains("by hand") && notes.ends_with(&format!("{list}\n")), "{notes}");
    demo.github.state().changes.clear();
    demo.ok(&["backfill", "--replace"]);
    assert_eq!(demo.github.state().changes, Vec::<String>::new());
}

#[test]
fn a_release_on_github_changes_in_nothing_but_its_notes() {
    let demo = described();
    {
        let mut state = demo.github.state();
        state.releases[0]["prerelease"] = json!(true);
        state.releases[1]["draft"] = json!(true);
    }
    let all = |demo: &Demo| (demo.github.state().releases.iter().cloned().map(rest).collect::<Vec<_>>(), demo.there(&["for-each-ref"]));
    let before = all(&demo);
    demo.ok(&["backfill", "--replace"]);
    assert_eq!(demo.github.state().changes.len(), 3);
    assert_eq!((all(&demo), demo.github.state().latest), (before, Some(3)));
}

#[test]
fn a_range_starts_after_a_tag_or_on_a_day() {
    let demo = history(Demo::new(), "");
    let looked = |since: &str| {
        let text = demo.ok(&["backfill", "--dry-run", "--since", since]);
        let line = text.lines().last().unwrap().to_owned();
        (line, text.contains("v1.1.1"))
    };
    assert_eq!(looked("v1.0.0"), ("note: looked at 3 releases".to_owned(), true));
    assert_eq!(looked("2026-03-10"), ("note: looked at 2 releases".to_owned(), true));
    assert_eq!(looked("2026-03-10T12:00:01Z"), ("note: looked at 1 release".to_owned(), false));
    assert!(demo.error(&["backfill", "--since", "v9"]).contains("`v9` is neither a tag of this clone nor a day"));
}

#[test]
fn a_page_is_made_for_a_tag_only_when_asked() {
    let demo = described();
    demo.commit("fix: more", &[("src/more.rs", "")]);
    demo.git(&["tag", "v1.1.2"]);
    let shown = demo.ok(&["backfill", "--create", "--dry-run"]);
    assert!(shown.contains("would make the page of v1.2.0-beta.1") && shown.contains("- try a thing"), "{shown}");
    let done = demo.ok(&["backfill", "--create"]);
    let made = demo.github.release("v1.2.0-beta.1");
    assert_eq!((&made["draft"], &made["prerelease"], &made["name"]), (&json!(false), &json!(true), &json!("v1.2.0-beta.1")));
    assert!(made["body"].as_str().unwrap().contains("compare/v1.1.1...v1.2.0-beta.1"), "{made}");
    assert_eq!(demo.github.state().latest, Some(3));
    // GitHub would make the tag.
    assert!(done.contains("the remote has no such tag: v1.1.2\n"), "{done}");
    assert_eq!(demo.github.state().releases.len(), 4);

    demo.git(&["tag", "v1.0.1", "v1.0.0"]);
    demo.git(&["push", "--quiet", "origin", "v1.0.1"]);
    demo.ok(&["backfill", "--create"]);
    // An older version that gets its page last is not the latest one.
    assert_eq!((demo.github.release("v1.0.1")["prerelease"].clone(), demo.github.state().latest), (json!(false), Some(3)));
}

/// A project on the stand-in for GitLab with the same history, where 1.1.1 is the latest release and 1.1.0 is about to be public.
fn on_gitlab() -> (Demo, GitLab) {
    let gitlab = GitLab::start();
    let mut demo = Demo::on(&gitlab.url, "g/s/demo");
    demo.environment.push(("GITLAB_TOKEN", "person".to_owned()));
    let demo = history(demo, &format!("forge = {{kind = 'gitlab', url = '{}'}}\n", gitlab.url));
    let release = json!({
        "tag_name": "v1.1.1", "name": "A title", "description": "", "released_at": "2026-03-10T12:00:00Z", "milestones": ["M"],
        "assets": {"links": []},
    });
    gitlab.state().releases.push(release);
    gitlab.state().files.push((
        900,
        "v1.1.0".to_owned(),
        "sendforth-draft.json".to_owned(),
        b"{\"title\":\"v1.1.0\",\"body\":\"\"}".to_vec(),
    ));
    (demo, gitlab)
}

#[test]
fn releases_on_gitlab_get_their_notes_and_pages() {
    let (demo, gitlab) = on_gitlab();
    let before = rest(gitlab.state().releases[0].clone());
    let done = demo.ok(&["backfill", "--create"]);
    assert!(done.contains("v1.1.0 has a draft"), "{done}");
    {
        let state = gitlab.state();
        assert!(state.releases[0]["description"].as_str().unwrap().contains("- close the file ("), "{}", state.releases[0]);
        assert_eq!(rest(state.releases[0].clone()), before);
        let dates: Vec<(&str, &str)> = state.releases[1..]
            .iter()
            .map(|release| (release["tag_name"].as_str().unwrap(), release["released_at"].as_str().unwrap()))
            .collect();
        // GitLab calls the one with the latest date the latest, so an old one must not have the date of today.
        assert_eq!(dates, [("v1.0.0", "2026-01-10T12:00:00Z"), ("v1.2.0-beta.1", "2026-04-10T12:00:00Z")]);
    }
    gitlab.state().changes.clear();
    demo.ok(&["backfill", "--create"]);
    assert_eq!(gitlab.state().changes, Vec::<String>::new());
}

const CHANGELOG: &str = "# Changelog\n\n## Unreleased\n\n- soon\n\n## [1.1.1](https://example.com) (2026-03-11)\n\n- By hand.\n\n# [1.0.0](https://example.com) (2026-01-10)\n\nFirst.\n";

#[test]
fn the_changelog_gets_the_sections_that_it_lacks_in_order() {
    let demo = history(Demo::new(), "[changelog]\n");
    page(&demo, 1, "v1.1.0", "");
    let file = demo.path().join("CHANGELOG.md");
    std::fs::write(&file, CHANGELOG).unwrap();
    let head = demo.git(&["rev-parse", "HEAD"]);
    let shown = demo.ok(&["backfill", "--changelog", "--dry-run"]);
    assert!(shown.contains("would add v1.1.0, v1.2.0-beta.1 to CHANGELOG.md") && shown.contains("- read empty input"), "{shown}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CHANGELOG);

    demo.ok(&["backfill", "--changelog"]);
    let text = std::fs::read_to_string(&file).unwrap();
    let headings: Vec<&str> = text.lines().filter(|line| line.starts_with("# ") || line.starts_with("## ")).collect();
    let compare = "https://github.com/o/demo/compare";
    assert_eq!(
        headings,
        [
            "# Changelog",
            "## Unreleased",
            &format!("## [1.2.0-beta.1]({compare}/v1.1.1...v1.2.0-beta.1) (2026-04-10)"),
            "## [1.1.1](https://example.com) (2026-03-11)",
            &format!("## [1.1.0]({compare}/v1.0.0...v1.1.0) (2026-02-10)"),
            "# [1.0.0](https://example.com) (2026-01-10)",
        ]
    );
    assert!(text.contains("- soon") && text.contains("- By hand.") && text.ends_with("First.\n"), "{text}");
    assert_eq!(demo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(demo.github.release("v1.1.0")["body"], "");

    assert!(demo.ok(&["backfill", "--changelog"]).starts_with("Nothing to do."));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let none = history(Demo::new(), "");
    assert!(none.error(&["backfill", "--changelog"]).contains("has no `changelog`"));
}

#[test]
fn a_release_that_a_dependency_caused_links_to_that_of_the_dependency() {
    let mut demo = Demo::new();
    at(&mut demo, "2026-01-10");
    demo.commit(
        "feat: start",
        &[
            ("a/package.json", r#"{"name":"a","version":"1.0.0","dependencies":{"b":"1"}}"#),
            ("b/package.json", r#"{"name":"b","version":"1.0.0"}"#),
        ],
    );
    tag(&demo, &["a-v1.0.0", "b-v1.0.0"]);
    for (day, versions) in [("2026-02-10", ["a-v1.0.1", "b-v1.0.1"]), ("2026-03-10", ["a-v1.0.2", "b-v1.0.2"])] {
        at(&mut demo, day);
        demo.commit("fix: b", &[("b/index.js", day)]);
        tag(&demo, &versions);
    }
    for (id, tag) in [(1, "a-v1.0.1"), (2, "b-v1.0.1"), (3, "a-v1.0.2")] {
        page(&demo, id, tag, "");
    }
    let done = demo.ok(&["backfill", "a"]);
    assert!(done.contains("looked at 3 releases"), "{done}");
    let body = |tag: &str| demo.github.release(tag)["body"].as_str().unwrap().to_owned();
    let linked = "## Updated dependencies\n\n- [b 1.0.1](https://github.com/o/demo/releases/tag/b-v1.0.1)\n";
    assert!(body("a-v1.0.1").starts_with(linked), "{}", body("a-v1.0.1"));
    // That one has no page to link to.
    assert!(body("a-v1.0.2").starts_with("## Updated dependencies\n\n- b 1.0.2\n"), "{}", body("a-v1.0.2"));
    assert_eq!(body("b-v1.0.1"), "");
    assert!(demo.error(&["backfill", "c"]).contains("`c` is not a package of this repository; the packages are b, a"));
}

#[test]
fn a_template_writes_the_notes_of_an_earlier_release() {
    let demo = history(Demo::new(), "[notes]\ntemplate = 'notes.j2'\n[changelog]\ntemplate = 'section.j2'\n");
    page(&demo, 1, "v1.1.0", "");
    std::fs::write(demo.path().join("notes.j2"), "{{ name }} {{ version }} of {{ date }}, after {{ previous_tag }}").unwrap();
    std::fs::write(demo.path().join("section.j2"), "## {{ version }}\n\n{{ commits | length }} change").unwrap();
    demo.ok(&["backfill"]);
    assert_eq!(demo.github.release("v1.1.0")["body"], "demo 1.1.0 of 2026-02-10, after v1.0.0");
    let changelog = std::fs::read_to_string(demo.path().join("CHANGELOG.md")).unwrap();
    assert!(changelog.starts_with("# Changelog\n\n## 1.2.0-beta.1\n\n1 change\n\n## 1.1.1\n"), "{changelog}");
}
