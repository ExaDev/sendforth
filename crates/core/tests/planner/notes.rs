//! Release notes.

use crate::support::Fixture;
use sendforth_core::notes::document;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;

fn notes(config: &str) -> String {
    let plan = Fixture::new(&[("run.sh", "")])
        .tag(&["v1.0.0"])
        .touch("feat(web): second (#2)\n\nFixes #7", "run.sh")
        .touch("fix: first", "run.sh")
        .touch("feat(api)!: third\n\nBREAKING CHANGE: the old call is gone", "run.sh")
        .touch("chore: hidden", "run.sh")
        .plan(config);
    document(&plan, &plan.units()[0]).unwrap().to_string()
}

fn id(number: u8) -> String {
    let id = format!("{number:040x}");
    format!("[{}](https://example.com/demo/commit/{id})", &id[..7])
}

#[test]
fn the_default_notes_group_commits_by_type() {
    let expected = format!(
        "## Breaking changes\n\n- **api:** the old call is gone ({})\n\n## Features\n\n- **web:** second (#2) ({}, [#7](https://example.com/demo/issues/7))\n- **api:** third ({})\n\n## Bug fixes\n\n- first ({})\n\n[Full changes](https://example.com/demo/compare/v1.0.0...v2.0.0)\n",
        id(4),
        id(2),
        id(4),
        id(3)
    );
    assert_eq!(notes(""), expected);
}

#[test]
fn preamble_sections_grouping_and_order_are_configurable() {
    let config = "[notes]\npreamble = 'Read this first.'\ngroup_by_scope = true\norder = 'newest'\nsections = [{title='Web', types=['*'], scopes=['w*']}, {title='Rest', types=['*']}]";
    let text = notes(config);
    let headings: Vec<&str> = text.lines().filter(|line| line.starts_with('#')).collect();
    assert_eq!(headings, ["## Breaking changes", "### api", "## Web", "### web", "## Rest", "### api"]);
    assert!(text.starts_with("Read this first.\n\n## "));
    let rest = text.split("## Rest").nth(1).unwrap();
    assert!(rest.find("hidden").unwrap() < rest.find("first").unwrap());
}

#[test]
fn a_dependency_release_names_what_was_updated() {
    let plan = Fixture::new(&[("a/package.json", r#"{"name":"a","dependencies":{"b":"1"}}"#), ("b/package.json", r#"{"name":"b"}"#)])
        .tag(&["a-v1.0.0", "b-v1.0.0"])
        .touch("fix: b", "b/index.js")
        .plan("");
    let notes = |plan: &Plan| document(plan, &plan.units()[1]).unwrap().to_string();
    let linked = "## Updated dependencies\n\n- [b 1.0.1](https://example.com/demo/releases/tag/b-v1.0.1)\n";
    assert!(notes(&plan).starts_with(linked), "{}", notes(&plan));
    let mut without = plan.clone();
    without.config.release.enabled = false;
    assert!(notes(&without).starts_with("## Updated dependencies\n\n- b 1.0.1\n"));
    // What a snapshot is made from is never released.
    assert!(!notes(&plan.between_releases(Purpose::Snapshot).unwrap()).contains("releases/tag"));
}

#[test]
fn changelog_include_folds_entries_without_a_dependency_bump() {
    let fixture = Fixture::new(&[
        ("packages/app/package.json", r#"{"name":"app","version":"1.0.0"}"#),
        ("packages/extra/package.json", r#"{"name":"extra","version":"1.0.0"}"#),
    ])
    .tag(&["app-v1.0.0", "extra-v1.0.0"])
    .touch("fix: polish extra", "packages/extra/index.js")
    .touch("feat: ship app", "packages/app/index.js");
    let config = "[packages.app]\nchangelog_include = ['extra']\n[packages.extra]\n";
    let plan = fixture.plan(config);
    let app = plan.releases.iter().find(|release| release.package.id == "app").unwrap();
    assert!(app.causes.iter().all(|cause| !matches!(cause, sendforth_core::plan::Cause::Dependency { .. })));
    assert_eq!(app.bump, Some(sendforth_core::version::Bump::Minor));
    let app_unit = plan.units().into_iter().find(|unit| unit.name == "app").unwrap();
    let rendered = document(&plan, &app_unit).unwrap().to_string();
    assert!(rendered.contains("ship app") && rendered.contains("polish extra"), "{rendered}");
    assert_eq!(rendered.matches("polish extra").count(), 1);
}

#[test]
fn contributors_appear_when_enabled_and_in_template_data() {
    let mut plan = Fixture::new(&[("run.sh", "")])
        .tag(&["v1.0.0"])
        .touch("feat: add thing", "run.sh")
        .plan("[notes]\ncontributors = true\ntemplate = 'notes.j2'\n");
    plan.releases[0].commits[0].author_username = Some("alice".to_owned());
    let default_notes = document(&plan, &plan.units()[0]).unwrap().to_string();
    assert!(default_notes.contains("add thing by @alice ("), "{default_notes}");
    plan.templates.notes = Some(sendforth_core::template::Template {
        file: "notes.j2".to_owned(),
        text: "{{ contributors | join(', ') }}".to_owned(),
    });
    let templated = sendforth_core::template::notes(&plan, &plan.units()[0]).unwrap();
    assert_eq!(templated, "alice");
    plan.config.notes.contributors = false;
    let hidden = document(&plan, &plan.units()[0]).unwrap().to_string();
    assert!(!hidden.contains("by @alice"), "{hidden}");
}
