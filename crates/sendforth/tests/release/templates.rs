//! Release notes and changelogs that a repository's own templates write.

use crate::Demo;

#[test]
fn templates_write_the_notes_and_the_changelog() {
    let demo = Demo::released("");
    let notes = "{{ name }} {{ version }} ({{ channel }})\n{% for section in notes.sections %}{{ section.title }}: {% for group in section.groups %}{% for line in group.lines %}{{ line.text }} <{{ line.commit.text }}>{% endfor %}{% endfor %}\n{% endfor %}";
    let section = "## {{ version }}\n\n{{ commits | length }} changes since {{ previous_tag }}.\n\n{{ default }}";
    demo.commit(
        "chore: add templates",
        &[
            ("notes.md.j2", notes),
            ("section.md.j2", section),
            ("sendforth.toml", "[notes]\ntemplate = 'notes.md.j2'\n[changelog]\ntemplate = 'section.md.j2'\n[commit]\nmode = 'commit'\n"),
        ],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    let plan = demo.plan();
    // The commit that adds the templates is the newer one, and has no section.
    let id = &plan["releases"][0]["commits"][1]["id"].as_str().unwrap()[..7];
    let expected = format!("demo 1.3.0 (latest)\nFeatures: add a thing (#3) <{id}>\n");
    assert_eq!(demo.ok(&["notes"]), expected);
    // The plan holds the templates, so a change to a file afterwards changes nothing.
    std::fs::write(demo.path().join("notes.md.j2"), "other").unwrap();
    demo.step("prepare");
    demo.step("release");
    assert_eq!(demo.github.release("v1.3.0")["body"], expected);
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    assert!(changelog.starts_with("# Changelog\n\n## 1.3.0\n\n2 changes since v1.2.0.\n\n### Features\n\n- add a thing"), "{changelog}");
    assert_eq!(changelog.matches("## 1.3.0").count(), 1);
}

#[test]
fn a_template_that_cannot_be_used_stops_the_plan() {
    let error = |setting: &str, text: &str| {
        let demo = Demo::released("");
        demo.commit("chore: add a template", &[("x.j2", text), ("sendforth.toml", &format!("[{setting}]\ntemplate = 'x.j2'\n"))]);
        demo.error(&["plan"])
    };
    let unknown = error("notes", "fine\n{{ versoin }}");
    assert!(unknown.contains("x.j2:2") && unknown.contains("sendforth schema template"), "{unknown}");
    assert!(error("notes", "{% for %}").contains("x.j2:1"));
    assert!(error("changelog", "# {{ version }}").contains("must be a second-level heading that holds the version"));
    let demo = Demo::released("");
    demo.commit("chore: name a template", &[("sendforth.toml", "[notes]\ntemplate = 'absent.j2'\n")]);
    assert!(demo.error(&["plan"]).contains("notes.template: absent.j2 cannot be read"));
    let broken_pr = Demo::released("");
    broken_pr.commit(
        "chore: add a broken pr template",
        &[("pr.j2", "{% for %}"), ("sendforth.toml", "[commit]\nmode = 'pull-request'\npull_request_template = 'pr.j2'\n")],
    );
    assert!(broken_pr.error(&["plan"]).contains("pr.j2:1"));
}

#[test]
fn a_pull_request_template_writes_the_release_pull_request_body() {
    let demo = Demo::released("");
    let template = "Repo: {{ repository }} -> {{ base }} ({{ title }})\n{% for release in releases %}- {{ release.tag }} from {{ release.previous_tag }}\n{% endfor %}Packages: {{ packages | length }}\n\n{{ default }}";
    demo.commit(
        "chore: add pr template",
        &[("pr.md.j2", template), ("sendforth.toml", "[commit]\nmode = 'pull-request'\npull_request_template = 'pr.md.j2'\n")],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    std::fs::write(demo.path().join("pr.md.j2"), "changed").unwrap();
    demo.step("release");
    let body = demo.github.state().pulls[0]["body"].as_str().unwrap().to_owned();
    assert!(
        body.starts_with("Repo: demo -> main (chore(release): 1.3.0)\n- v1.3.0 from v1.2.0\nPackages: 1\n\nMerging this releases:\n"),
        "{body}"
    );
    assert!(body.contains("add a thing"), "{body}");
}

#[test]
fn contributors_query_the_forge_only_when_enabled() {
    let demo = Demo::released("");
    demo.commit(
        "chore: add contributor template",
        &[
            ("notes.j2", "{{ contributors | join(',') }}|{% for c in commits %}{{ c.author_username or '' }};{% endfor %}"),
            ("sendforth.toml", "[notes]\ntemplate = 'notes.j2'\n"),
        ],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    let disabled = demo.plan();
    assert!(
        demo.github.state().reads.iter().all(|url| !url.contains("/commits/") && !url.contains("/pulls/")),
        "{:?}",
        demo.github.state().reads
    );
    assert_eq!(disabled["releases"][0]["commits"][0]["author_username"], serde_json::Value::Null);

    let sha = disabled["releases"][0]["commits"][0]["id"].as_str().unwrap().to_owned();
    demo.github.state().commit_authors.insert(sha.clone(), "octocat".to_owned());
    demo.commit("chore: enable contributors", &[("sendforth.toml", "[notes]\ncontributors = true\ntemplate = 'notes.j2'\n")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let enabled = demo.plan();
    let entry = enabled["releases"][0]["commits"].as_array().unwrap().iter().find(|commit| commit["id"] == sha).unwrap();
    assert_eq!(entry["author_username"], "octocat");
    let rendered = demo.ok(&["notes"]);
    assert!(rendered.contains("octocat") && rendered.contains("octocat;"), "{rendered}");
}
