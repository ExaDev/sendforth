//! Releases from several branches, each for its own channel.

use crate::Demo;
use crate::publishing::publisher;
use serde_json::{Value, json};

const MANIFEST: &str = "{\"name\": \"demo\", \"version\": \"1.0.0\", \"main\": \"index.js\"}\n";

const CASK: &str = "[taps.cask.demo]\nasset = 'demo.zip'\napp = 'Demo.app'\n[taps.cask.demo.listing]\ndescription = 'A demo.'\nhomepage = 'https://example.com'\n";

/// Plans, packs, releases and publishes what the current branch holds, and pushes it first.
fn release(demo: &Demo, branch: &str) -> Value {
    demo.git(&["push", "--quiet", "--set-upstream", "origin", branch]);
    let plan = demo.plan();
    std::fs::create_dir_all(demo.path().join("packages")).unwrap();
    demo.step("pack");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    demo.step("finalise");
    demo.git(&["fetch", "--quiet", "--tags", "origin"]);
    plan
}

fn versions(plan: &Value) -> Vec<&str> {
    plan["releases"].as_array().unwrap().iter().map(|release| release["version"].as_str().unwrap()).collect()
}

#[test]
fn each_channel_gets_its_versions_and_a_merge_moves_one_to_the_next() {
    for mode in ["tag-only", "detached"] {
        let (demo, registries) = publisher(&[("package.json", MANIFEST), ("index.js", "")], &["v1.0.0"]);
        registries.know_npm("demo");
        let configuration = format!(
            "branches = ['[0-9]*.x', 'main', 'next', {{name = 'beta', prerelease = 'beta'}}]\n{}[commit]\nmode = '{mode}'\n",
            registries.configuration()
        );
        demo.commit("chore: name the branches", &[("sendforth.toml", &configuration)]);
        demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
        let tags = || registries.state().npm["demo"]["dist-tags"].clone();
        let flags = |tag: &str| {
            let release = demo.github.release(tag);
            (release["prerelease"].clone(), release["make_latest"].clone())
        };

        demo.commit("fix: one", &[("one.js", "")]);
        assert_eq!(versions(&release(&demo, "main")), ["1.0.1"], "{mode}");
        assert_eq!((tags(), flags("v1.0.1")), (json!({"latest": "1.0.1"}), (json!(false), json!("true"))));

        demo.git(&["switch", "--quiet", "--create", "beta"]);
        demo.commit("feat!: two", &[("two.js", "")]);
        assert_eq!(versions(&release(&demo, "beta")), ["2.0.0-beta.1"]);
        demo.commit("fix: more", &[("two.js", "2")]);
        assert_eq!(versions(&release(&demo, "beta")), ["2.0.0-beta.2"]);
        assert_eq!((tags(), flags("v2.0.0-beta.2")), (json!({"latest": "1.0.1", "beta": "2.0.0-beta.2"}), (json!(true), json!("false"))));

        demo.git(&["switch", "--quiet", "--create", "next"]);
        assert_eq!(versions(&release(&demo, "next")), ["2.0.0"]);
        assert_eq!(
            (&tags()["next"], &tags()["latest"], flags("v2.0.0")),
            (&json!("2.0.0"), &json!("1.0.1"), (json!(true), json!("false")))
        );

        // A higher version on `next` does not keep the one from `main` from being the latest.
        demo.git(&["switch", "--quiet", "main"]);
        demo.commit("fix: three", &[("three.js", "")]);
        assert_eq!(versions(&release(&demo, "main")), ["1.0.2"]);
        assert_eq!((&tags()["latest"], flags("v1.0.2")), (&json!("1.0.2"), (json!(false), json!("true"))));

        demo.git(&["switch", "--quiet", "--create", "1.x"]);
        demo.git(&["switch", "--quiet", "main"]);
        demo.git(&["merge", "--quiet", "--no-ff", "--message=Merge branch 'next'", "next"]);
        let plan = release(&demo, "main");
        // The merge brings 2.0.0, and what `main` had besides is not in it.
        assert_eq!((&plan["promotions"][0]["version"], versions(&plan)), (&json!("2.0.0"), vec!["2.0.1"]), "{mode}");
        assert_eq!((&tags()["latest"], flags("v2.0.0").0, flags("v2.0.1")), (&json!("2.0.1"), json!(false), (json!(false), json!("true"))));
        assert_eq!(demo.plan()["promotions"], Value::Null);

        demo.git(&["switch", "--quiet", "1.x"]);
        demo.commit("fix: four", &[("four.js", "")]);
        assert_eq!(versions(&release(&demo, "1.x")), ["1.0.3"]);
        assert_eq!(
            (&tags()["release-1.x"], &tags()["latest"], flags("v1.0.3")),
            (&json!("1.0.3"), &json!("2.0.1"), (json!(false), json!("false")))
        );
        demo.commit("feat!: five", &[("four.js", "5")]);
        assert!(demo.error(&["plan"]).contains("from 1.0.0 and below 2.0.0"));
    }
}

#[test]
fn a_merge_alone_moves_a_version_to_the_channel_of_its_branch() {
    let (demo, registries) = publisher(&[("package.json", MANIFEST), ("index.js", "")], &["v1.0.0"]);
    registries.know_npm("demo");
    demo.commit(
        "chore: name the branches",
        &[("sendforth.toml", &format!("branches = ['main', 'next']\n{}{CASK}", registries.configuration()))],
    );
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    demo.git(&["switch", "--quiet", "--create", "next"]);
    demo.commit("feat: one", &[("one.js", "")]);
    demo.git(&["push", "--quiet", "origin", "next"]);
    demo.plan();
    demo.step("pack");
    demo.step("release");
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    let archive = demo.directory.path().join("demo.zip");
    std::fs::write(&archive, "zip").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", archive.to_str().unwrap()]);
    demo.step("finalise");
    // People who install from a tap ask for no channel, and get what is for everyone.
    assert!(demo.step("tap").contains("leave Casks/demo.rb at the newest release for everyone"));
    demo.git(&["fetch", "--quiet", "--tags", "origin"]);
    demo.git(&["switch", "--quiet", "main"]);
    demo.git(&["merge", "--quiet", "--ff-only", "next"]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let plan = demo.plan();
    assert_eq!((versions(&plan), &plan["promotions"][0]["tag"]), (Vec::new(), &json!("v1.1.0")));
    assert!(demo.ok(&["plan"]).contains("because a merge brought it to the channel latest"));
    let outputs = demo.directory.path().join("outputs");
    let mut command = demo.command(env!("CARGO_BIN_EXE_sendforth"), &demo.path());
    assert!(command.args(["plan", "--github-output"]).env("GITHUB_OUTPUT", &outputs).output().unwrap().status.success());
    assert!(std::fs::read_to_string(&outputs).unwrap().contains("release=false\nbuild=false\npublish=true\npromote=true\n"));

    let before = (demo.github.release("v1.1.0"), registries.state().npm["demo"].clone());
    assert!(demo.ok(&["publish", "npm", "--plan", "plan.json", "--dry-run"]).contains("would move the tag latest of demo to 1.1.0"));
    assert!(demo.ok(&["finalise", "--plan", "plan.json", "--dry-run"]).contains("would give the release v1.1.0 to the channel latest"));
    assert_eq!(before, (demo.github.release("v1.1.0"), registries.state().npm["demo"].clone()));
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    demo.step("finalise");
    assert_eq!(registries.state().npm["demo"]["dist-tags"], json!({"next": "1.1.0", "latest": "1.1.0"}));
    let release = demo.github.release("v1.1.0");
    assert_eq!((&release["prerelease"], &release["make_latest"], &release["body"]), (&json!(false), &json!("true"), &before.0["body"]));
    assert!(demo.ok(&["publish", "npm", "--plan", "plan.json"]).contains("already done: move the tag latest"));
    // What is left is the tap, which the next plan still has.
    assert_eq!(demo.plan()["promotions"][0]["tag"], "v1.1.0");
    demo.step("tap");
    assert!(demo.there(&["show", "main:Casks/demo.rb"]).contains("version \"1.1.0\""));
    assert_eq!(demo.plan()["promotions"], Value::Null);
}

#[test]
fn a_branch_that_releases_nothing_is_a_note_and_a_pull_request_is_planned_for_its_base() {
    let demo = Demo::released("branches = ['main']\n");
    demo.git(&["switch", "--quiet", "--create", "feature"]);
    assert!(demo.ok(&["plan"]).contains("`feature` is none of them"));
    demo.ok(&["check"]);
    demo.git(&["switch", "--quiet", "--detach"]);
    let mut command = demo.command(env!("CARGO_BIN_EXE_sendforth"), &demo.path());
    let output =
        command.arg("next").envs([("GITHUB_BASE_REF", "main"), ("GITHUB_REF_NAME", "4/merge"), ("GITHUB_REF_TYPE", "branch")]).output();
    assert_eq!(output.unwrap().stdout, b"1.3.0\n");
}
