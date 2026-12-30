//! Setting versions directly in manifests, lockfiles and changelogs.

use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn git(directory: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn write(directory: &Path, entries: &[(&str, &str)]) {
    for (path, text) in entries {
        let full = directory.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
}

fn init(entries: &[(&str, &str)]) -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    git(directory.path(), &["init", "--quiet", "--initial-branch=main"]);
    write(directory.path(), entries);
    git(directory.path(), &["add", "."]);
    git(directory.path(), &["commit", "--quiet", "--message=feat: initial"]);
    directory
}

fn run(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory).args(arguments).output().unwrap()
}

#[test]
fn set_version_updates_cargo_workspace_lockfile_and_changelog() {
    let repo = init(&[
        ("sendforth.toml", "[changelog]\n"),
        (
            "Cargo.toml",
            "[workspace]\nmembers = ['a', 'b']\n[workspace.package]\nversion = \"1.0.0\"\n[workspace.dependencies]\na = { path = \"a\", version = \"1.0.0\" }\n",
        ),
        (
            "Cargo.lock",
            "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"b\"\nversion = \"1.0.0\"\ndependencies = [\n \"a 1.0.0\",\n]\n",
        ),
        ("a/Cargo.toml", "[package]\nname = \"a\"\nversion.workspace = true\n"),
        ("b/Cargo.toml", "[package]\nname = \"b\"\nversion.workspace = true\n[dependencies]\na.workspace = true\n"),
    ]);
    git(repo.path(), &["tag", "v1.0.0"]);
    write(repo.path(), &[("a/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")]);
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "--quiet", "--message=feat: add answer"]);

    let dry = run(repo.path(), &["set-version", "2.3.0", "--dry-run"]);
    assert!(dry.status.success(), "{}", String::from_utf8_lossy(&dry.stderr));
    let stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(stdout.contains("would write the new versions into Cargo.toml"), "{stdout}");
    assert!(std::fs::read_to_string(repo.path().join("Cargo.toml")).unwrap().contains("1.0.0"));
    assert!(!repo.path().join("CHANGELOG.md").exists());

    let done = run(repo.path(), &["set-version", "2.3.0"]);
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    assert!(std::fs::read_to_string(repo.path().join("Cargo.toml")).unwrap().contains("version = \"2.3.0\""));
    let lock = std::fs::read_to_string(repo.path().join("Cargo.lock")).unwrap();
    assert!(lock.contains("version = \"2.3.0\"") && lock.contains("\"a 2.3.0\""), "{lock}");
    let changelog = std::fs::read_to_string(repo.path().join("CHANGELOG.md")).unwrap();
    assert!(changelog.contains("2.3.0") && changelog.contains("add answer"), "{changelog}");
}

#[test]
fn set_version_updates_npm_package_ranges_lockfile_and_respects_no_changelog() {
    let repo = init(&[
        ("sendforth.toml", "[changelog]\n"),
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#),
        ("packages/lib/package.json", "{\n  \"name\": \"lib\",\n  \"version\": \"1.0.0\"\n}\n"),
        (
            "packages/app/package.json",
            "{\n  \"name\": \"app\",\n  \"version\": \"1.0.0\",\n  \"dependencies\": { \"lib\": \"^1.0.0\" }\n}\n",
        ),
        (
            "package-lock.json",
            "{\n  \"name\": \"root\",\n  \"lockfileVersion\": 3,\n  \"packages\": {\n    \"\": { \"name\": \"root\" },\n    \"packages/lib\": { \"version\": \"1.0.0\" },\n    \"packages/app\": { \"version\": \"1.0.0\", \"dependencies\": { \"lib\": \"^1.0.0\" } }\n  }\n}\n",
        ),
    ]);
    let done = run(repo.path(), &["set-version", "1.4.0", "--package", "lib", "--no-changelog"]);
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    assert!(std::fs::read_to_string(repo.path().join("packages/lib/package.json")).unwrap().contains("\"version\": \"1.4.0\""));
    assert!(std::fs::read_to_string(repo.path().join("packages/app/package.json")).unwrap().contains("\"lib\": \"^1.4.0\""));
    let lock = std::fs::read_to_string(repo.path().join("package-lock.json")).unwrap();
    assert!(lock.contains("\"version\": \"1.4.0\"") && lock.contains("\"lib\": \"^1.4.0\""), "{lock}");
    assert!(!repo.path().join("CHANGELOG.md").exists());
    assert!(!repo.path().join("packages/lib/CHANGELOG.md").exists());
}

#[test]
fn set_version_rejects_bad_version_unknown_package_and_ambiguous_repo() {
    let repo = init(&[
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#),
        ("packages/a/package.json", r#"{"name":"a","version":"1.0.0"}"#),
        ("packages/b/package.json", r#"{"name":"b","version":"1.0.0"}"#),
    ]);
    let bad_version = run(repo.path(), &["set-version", "not-semver", "--package", "a"]);
    assert!(!bad_version.status.success() && String::from_utf8_lossy(&bad_version.stderr).contains("semantic version"));
    let unknown = run(repo.path(), &["set-version", "2.0.0", "--package", "missing"]);
    assert!(!unknown.status.success() && String::from_utf8_lossy(&unknown.stderr).contains("missing"));
    let ambiguous = run(repo.path(), &["set-version", "2.0.0"]);
    assert!(!ambiguous.status.success() && String::from_utf8_lossy(&ambiguous.stderr).contains("--package"));
}
