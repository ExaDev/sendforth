//! `check-changes` and `change --empty`, run as a program on real repositories.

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
        repository.git(&["remote", "add", "origin", "https://github.com/o/demo.git"]);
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

    fn json(&self, arguments: &[&str]) -> (Option<i32>, Value) {
        let output = self.run(&[arguments, &["--json"]].concat());
        let parsed = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "invalid JSON ({error}): {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code(), parsed)
    }
}

fn monorepo() -> Repository {
    let repository = Repository::new();
    let manifest = |name: &str, more: &str| format!("{{\"name\": \"{name}\", \"version\": \"1.0.0\"{more}}}");
    let app = manifest("app", ", \"dependencies\": {\"@s/lib\": \"^1.0.0\"}");
    let private = manifest("scratch", ", \"private\": true");
    let config = "[groups.core]\nmode = \"fixed\"\nmembers = [\"@s/lib\", \"app\"]\n";
    repository.commit(
        "feat: start",
        &[
            ("package.json", r#"{"name": "root", "private": true, "workspaces": ["packages/*"]}"#),
            ("packages/lib/package.json", &manifest("@s/lib", "")),
            ("packages/app/package.json", &app),
            ("packages/scratch/package.json", &private),
            ("sendforth.toml", config),
        ],
    );
    repository.git(&["switch", "--quiet", "--create", "pr"]);
    repository
}

#[test]
fn missing_change_file_fails_and_names_uncovered_package() {
    let repository = monorepo();
    repository.commit("fix: change lib", &[("packages/lib/index.js", "export const a = 1;\n")]);
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!(code, Some(1));
    let problems = findings["problems"].as_array().unwrap();
    // `app` depends on `@s/lib` but did not change directly, so only `@s/lib` is required.
    assert_eq!(problems.len(), 1, "{findings}");
    assert_eq!(problems[0]["subject"], "@s/lib");
    assert!(problems[0]["message"].as_str().unwrap().contains("sendforth change"), "{findings}");
}

#[test]
fn package_named_and_group_named_change_files_pass() {
    let package_named = monorepo();
    package_named.commit(
        "fix: change lib",
        &[("packages/lib/index.js", "export const a = 1;\n"), (".changeset/fix-lib.md", "---\n\"@s/lib\": patch\n---\n\nFix lib\n")],
    );
    let (code, findings) = package_named.json(&["check-changes", "--base", "main"]);
    assert_eq!((code, findings["problems"].as_array().unwrap().len()), (Some(0), 0), "{findings}");

    let group_named = monorepo();
    group_named.commit(
        "fix: change lib and app",
        &[
            ("packages/lib/index.js", "export const a = 1;\n"),
            ("packages/app/index.js", "export const b = 1;\n"),
            (".changeset/core.md", "---\ncore: patch\n---\n\nUpdate core\n"),
        ],
    );
    let (code, findings) = group_named.json(&["check-changes", "--base", "main"]);
    assert_eq!((code, findings["problems"].as_array().unwrap().len()), (Some(0), 0), "{findings}");
}

#[test]
fn empty_change_file_from_cli_passes() {
    let repository = monorepo();
    let written = repository.run(&["change", "--empty"]);
    assert!(written.status.success(), "{}", String::from_utf8_lossy(&written.stderr));
    let empty_text = std::fs::read_to_string(repository.path().join(".changeset/empty.md")).unwrap();
    assert_eq!(empty_text, "---\n---\n");
    repository.git(&["add", "--", ".changeset/empty.md"]);
    repository.commit("chore: internal refactor", &[("packages/lib/index.js", "export const a = 2;\n")]);
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!((code, findings["problems"].as_array().unwrap().len()), (Some(0), 0), "{findings}");
    assert!(findings["notes"][0].as_str().unwrap().contains(".changeset/empty.md"), "{findings}");
}

#[test]
fn malformed_change_file_fails_even_with_empty_change_file() {
    let repository = monorepo();
    repository.commit(
        "chore: bad file",
        &[
            ("packages/lib/index.js", "export const a = 1;\n"),
            (".changeset/empty.md", "---\n---\n"),
            (".changeset/broken.md", "no frontmatter here\n"),
        ],
    );
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!(code, Some(1));
    let problems = findings["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{findings}");
    assert_eq!(problems[0]["subject"], ".changeset/broken.md");
}

#[test]
fn docs_only_and_private_package_diffs_pass() {
    let repository = monorepo();
    repository
        .commit("docs: update readme", &[("README.md", "# Demo\n"), ("docs/guide.md", "Guide\n"), ("packages/scratch/index.js", "1\n")]);
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!((code, findings["problems"].as_array().unwrap().len()), (Some(0), 0), "{findings}");
}

#[test]
fn disabled_change_files_passes_with_note() {
    let repository = monorepo();
    repository.commit(
        "chore: disable change files",
        &[("sendforth.toml", "[change_files]\nenabled = false\n"), ("packages/lib/index.js", "export const a = 1;\n")],
    );
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!((code, findings["problems"].as_array().unwrap().len()), (Some(0), 0), "{findings}");
    assert!(findings["notes"][0].as_str().unwrap().contains("change_files.enabled"), "{findings}");
}

#[test]
fn unknown_target_in_change_file_fails() {
    let repository = monorepo();
    repository.commit(
        "fix: typo",
        &[("packages/lib/index.js", "export const a = 1;\n"), (".changeset/typo.md", "---\nlbi: patch\n---\n\nTypo\n")],
    );
    let (code, findings) = repository.json(&["check-changes", "--base", "main"]);
    assert_eq!(code, Some(1));
    let subjects: Vec<&str> = findings["problems"].as_array().unwrap().iter().map(|p| p["subject"].as_str().unwrap()).collect();
    assert!(subjects.contains(&".changeset/typo.md") && subjects.contains(&"@s/lib"), "{findings}");
}
