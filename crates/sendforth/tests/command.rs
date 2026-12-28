//! The command line, run as a program on real repositories.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Repository(TempDir);

impl Repository {
    fn new() -> Self {
        let repository = Self(tempfile::tempdir().unwrap());
        repository.git(&["init", "--quiet", "--initial-branch=main"]);
        repository.git(&["remote", "add", "origin", "https://user:secret@example.com/o/demo.git"]);
        repository
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn git(&self, arguments: &[&str]) -> String {
        let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"];
        let output = Command::new("git").arg("-C").arg(self.path()).args(identity).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, message: &str, files: &[(&str, &str)]) -> &Self {
        for (name, text) in files {
            let path = self.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            self.git(&["add", "--", name]);
        }
        self.git(&["commit", "--quiet", "--allow-empty", "--message", message]);
        self
    }

    fn run(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sendforth"))
            .args(arguments)
            .current_dir(self.path())
            .env_remove("GITHUB_REF_NAME")
            .output()
            .unwrap()
    }

    fn text(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, arguments: &[&str]) -> Value {
        serde_json::from_str(&self.text(&[arguments, &["--json"]].concat())).unwrap()
    }

    fn error(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    }
}

/// A crate at 1.2.0 with one feature since.
fn released() -> Repository {
    let repository = Repository::new();
    repository.commit("feat: start", &[("Cargo.toml", "[package]\nname='demo'\nversion='1.2.0'\n"), ("src/lib.rs", "")]);
    repository.git(&["tag", "--annotate", "v1.2.0", "--message=v1.2.0"]);
    repository.commit("feat(api): add a thing (#3)\n\nWith more to say.", &[("src/lib.rs", "// one"), ("a file.rs", "")]);
    repository
}

#[test]
fn a_plan_is_the_same_as_data_text_and_file() {
    let repository = released();
    let plan = repository.json(&["plan", "--output", "plan.json"]);
    assert_eq!(
        (&plan["releases"][0]["tag"], &plan["url"], &plan["branch"]),
        (&"v1.3.0".into(), &"https://example.com/o/demo".into(), &"main".into())
    );
    assert_eq!(plan["head"], repository.git(&["rev-parse", "HEAD"]).as_str());
    let written: Value = serde_json::from_str(&std::fs::read_to_string(repository.path().join("plan.json")).unwrap()).unwrap();
    assert_eq!(written["releases"], plan["releases"]);
    let text = repository.text(&["plan"]);
    assert!(text.contains("demo  1.2.0 -> 1.3.0  (tag v1.3.0)") && text.contains("feat: add a thing (#3)"), "{text}");
}

#[test]
fn next_and_identity_print_one_value_for_a_script_to_read() {
    let repository = released();
    assert_eq!(repository.text(&["next"]), "1.3.0\n");
    assert_eq!(repository.text(&["identity"]), format!("{}\n", repository.git(&["rev-parse", "--short=7", "HEAD"])));
    assert_eq!(repository.json(&["identity"])["packages"][0]["next"], "1.3.0");
    repository.git(&["tag", "v1.3.0"]);
    assert_eq!(repository.text(&["identity"]), "1.3.0\n");
    assert_eq!(repository.text(&["next"]), "");
    assert_eq!(repository.text(&["plan"]), "Configuration: none found, so the defaults apply\nNothing to release.\n");
}

#[test]
fn notes_are_markdown_with_links() {
    let text = released().text(&["notes"]);
    assert!(text.starts_with("## Features\n\n- **api:** add a thing (#3) (["), "{text}");
    assert!(text.ends_with("[Full changes](https://example.com/o/demo/compare/v1.2.0...v1.3.0)\n"), "{text}");
}

#[test]
fn a_shallow_clone_is_refused() {
    let repository = released();
    let clone = tempfile::tempdir().unwrap();
    let source = format!("file://{}", repository.path().display().to_string().replace('\\', "/"));
    repository.git(&["clone", "--quiet", "--depth=1", &source, clone.path().join("c").to_str().unwrap()]);
    let output = Command::new(env!("CARGO_BIN_EXE_sendforth")).args(["plan", "--directory"]).arg(clone.path().join("c")).output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("fetch-depth: 0"));
}

#[test]
fn affected_lists_the_packages_of_a_pull_request_as_a_matrix() {
    let repository = Repository::new();
    let manifest = |name: &str, more: &str| format!("{{\"name\": \"{name}\", \"version\": \"1.0.0\"{more}}}");
    let app = manifest("app", ", \"dependencies\": {\"lib\": \"^1.0.0\"}");
    repository.commit(
        "feat: start",
        &[("lib/package.json", &manifest("lib", "")), ("app/package.json", &app), ("solo/package.json", &manifest("solo", ""))],
    );
    repository.git(&["switch", "--quiet", "--create", "side"]);
    repository.commit("fix: a", &[("lib/a.js", "")]);
    repository.git(&["switch", "--quiet", "main"]);
    // What happened on the branch meanwhile is not the pull request's.
    repository.commit("fix: b", &[("solo/b.js", "")]);
    let outputs = repository.path().join("outputs");
    let matrix = || {
        std::fs::write(&outputs, "").unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_sendforth"));
        command.args(["affected", "--base", "main", "--github-output"]).current_dir(repository.path()).env("GITHUB_OUTPUT", &outputs);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        std::fs::read_to_string(&outputs).unwrap()
    };
    let expected = "affected=true\nmatrix={\"include\":[{\"directory\":\"app\",\"ecosystem\":\"npm\",\"package\":\"app\"},{\"directory\":\"lib\",\"ecosystem\":\"npm\",\"package\":\"lib\"}]}\n";
    repository.git(&["switch", "--quiet", "side"]);
    assert_eq!(matrix(), expected);
    assert_eq!(repository.text(&["affected", "--base", "main"]), "app  (app), because it needs lib\nlib  (lib)\n");
    // A pull request's workflow checks out a merge of the two, and gets the same answer.
    repository.git(&["merge", "--quiet", "--message=Merge", "main"]);
    assert_eq!(matrix(), expected);
    repository.git(&["switch", "--quiet", "main"]);
    assert_eq!(matrix(), "affected=false\nmatrix={\"include\":[]}\n");
    assert!(repository.error(&["affected", "--base", "nowhere"]).contains("`nowhere` is no commit here"));
}

#[test]
fn a_manifest_is_compared_with_its_text_before_each_commit() {
    let repository = released();
    repository.git(&["tag", "v1.3.0"]);
    repository.commit("fix: bump a test tool", &[("Cargo.toml", "[package]\nname='demo'\nversion='1.2.0'\n[dev-dependencies]\nx='1'\n")]);
    assert_eq!(repository.text(&["next"]), "");
    repository.commit("fix: need a library", &[("Cargo.toml", "[package]\nname='demo'\nversion='1.2.0'\n[dependencies]\ny='1'\n")]);
    assert_eq!(repository.text(&["next"]), "1.3.1\n");
}

#[test]
fn a_merge_counts_what_it_brought_in() {
    let repository = released();
    repository.git(&["tag", "v1.3.0"]);
    repository.git(&["switch", "--quiet", "--create", "side"]);
    repository.commit("feat: from the side", &[("src/side.rs", "")]);
    repository.git(&["switch", "--quiet", "main"]);
    repository.commit("docs: meanwhile", &[("README.md", "x")]);
    repository.git(&["merge", "--quiet", "--no-ff", "--message=Merge branch 'side'", "side"]);
    let plan = repository.json(&["plan"]);
    assert_eq!((&plan["releases"][0]["version"], plan["releases"][0]["commits"].as_array().unwrap().len()), (&"1.4.0".into(), 1));
}

#[test]
fn check_message_judges_a_file_a_text_and_a_range() {
    let repository = released();
    std::fs::write(repository.path().join("message"), "fix: a\n\n# Please enter the commit message\n").unwrap();
    assert!(repository.text(&["check-message", "message"]).starts_with("No problems"));
    assert!(!repository.run(&["check-message", "--message", "fixed it"]).status.success());
    assert!(repository.text(&["check-message", "--message", "fix: it"]).starts_with("No problems"));
    repository.commit("oops", &[]);
    let output = repository.run(&["check-message", "--range", "v1.2.0..HEAD", "--json"]);
    let findings: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((output.status.code(), findings["problems"].as_array().unwrap().len()), (Some(1), 1));

    repository.commit("chore: configure", &[("sendforth.toml", "[commits]\ntypes = ['fix', 'chore']\nscopes = ['a*']")]);
    let refused = |message: &str| String::from_utf8(repository.run(&["check-message", "--message", message]).stdout).unwrap();
    assert!(refused("feat: x").contains("the type `feat` is not one of fix, chore"));
    assert!(refused("fix(b): x").contains("the scope `b` is not one of a*"));
    assert!(refused("fix(ab): x").starts_with("No problems"));
}

#[test]
fn check_fails_when_the_configuration_or_a_manifest_is_wrong() {
    let repository = released();
    assert!(repository.run(&["check"]).status.success());
    repository.commit("chore: break", &[("sendforth.toml", "nonsense = 1")]);
    let output = repository.run(&["check"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("nonsense"));
}

#[test]
fn check_finds_a_file_that_a_release_could_not_write_its_versions_into() {
    let repository = released();
    repository.commit("chore: lock", &[("pnpm-lock.yaml", "---\nimporters: {}\n---\nimporters: {}\n")]);
    assert!(repository.run(&["check"]).status.success());
    repository.commit("chore: break", &[("pnpm-lock.yaml", "importers: {")]);
    let output = repository.run(&["check"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("the new versions: pnpm-lock.yaml"));
}

#[test]
fn a_configuration_can_come_from_a_file_or_standard_input() {
    let repository = released();
    std::fs::write(repository.path().join("other.yaml"), "versioning: {types: {feat: patch}}").unwrap();
    assert_eq!(repository.text(&["next", "--config", "other.yaml"]), "1.2.1\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_sendforth"))
        .args(["next", "--config", "-"])
        .current_dir(repository.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), br#"{"versioning": {"types": {"feat": "patch"}}}"#).unwrap();
    assert_eq!(child.wait_with_output().unwrap().stdout, b"1.2.1\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_sendforth"))
        .args(["config", "--config", "-"])
        .current_dir(repository.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"{}").unwrap();
    let shown = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(shown.contains("standard input") && !shown.contains("no configuration found"), "{shown}");
    assert!(repository.error(&["next", "--config", "absent.toml"]).contains("absent.toml cannot be read"));
}

#[test]
fn a_caller_in_the_same_process_gets_what_the_command_would_print() {
    let run = |arguments: &[&str]| sendforth::cli::capture(&arguments.iter().map(|&argument| argument.to_owned()).collect::<Vec<_>>());
    assert!(run(&["--version"]).unwrap().starts_with("sendforth "));
    assert!(run(&["plan", "--help"]).unwrap().contains("--output"));
    assert!(run(&["check-message", "--message", "feat: add this"]).unwrap().contains("No problems"));
    for (arguments, reason) in [(&["plna"][..], "plna"), (&["check-message", "--message", "no type"][..], "no type"), (&[][..], "--help")] {
        assert!(run(arguments).unwrap_err().to_string().contains(reason), "{arguments:?}");
    }
}
