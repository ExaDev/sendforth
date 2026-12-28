//! Change files, from the first to the release.

use crate::Demo;
use serde_json::json;

#[test]
fn a_release_commit_takes_its_change_files_along() {
    let demo = Demo::released("[commit]\nmode = 'commit'\n[changelog]\n");
    assert!(
        demo.ok(&["change", "Read empty input", "--bump", "major", "--details", "It was refused."])
            .contains(".changeset/read-empty-input.md")
    );
    // A second file about the same thing has its own name.
    demo.ok(&["change", "Read empty input", "--package", "demo"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    assert!(demo.error(&["change", "x", "--package", "other"]).contains("neither a package nor a group"));

    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.0");
    demo.step("release");
    assert_eq!(
        demo.there(&["diff", "--name-status", "main~1", "main"]),
        "D\t.changeset/read-empty-input-2.md\nD\t.changeset/read-empty-input.md\nA\tCHANGELOG.md\nM\tCargo.lock\nM\tCargo.toml"
    );
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    assert!(changelog.contains("- Read empty input (") && changelog.contains("\n  It was refused.\n"), "{changelog}");
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn a_proposed_release_is_the_same_one_after_the_merge() {
    let demo = Demo::released("[commit]\nmode = 'pull-request'\n");
    demo.ok(&["change", "Drop it", "--bump", "major"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let merge = || {
        demo.step("release");
        demo.there(&["update-ref", "refs/heads/main", "refs/heads/sendforth/release"]);
        demo.sync();
    };
    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.0");
    merge();
    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.0");
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.there(&["rev-parse", "v2.0.0^{commit}"]), demo.git(&["rev-parse", "HEAD"]));
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));

    // The next release takes the file away.
    demo.commit("fix: more", &[("src/more.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    merge();
    assert!(!demo.path().join(".changeset/drop-it.md").exists());
    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.1");
    demo.step("release");
    demo.there(&["rev-parse", "v2.0.1"]);
}

#[test]
fn a_change_file_that_stays_releases_once() {
    let demo = Demo::released("");
    demo.ok(&["change", "Something small"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    demo.sync();
    assert!(demo.path().join(".changeset/something-small.md").exists());
    assert_eq!(demo.plan()["releases"], json!([]));
    demo.commit("docs: spell", &[(".changeset/something-small.md", "---\ndemo: major\n---\n\nSomething large\n")]);
    assert_eq!(demo.plan()["releases"], json!([]));
}
