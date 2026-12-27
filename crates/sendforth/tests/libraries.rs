//! The packages for other languages, built and then called from those languages.
//!
//! These tests need BoltFFI's command, Python and a JDK, so they run only when asked for: `cargo test --test libraries -- --ignored`.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

use std::path::{Path, PathBuf};
use std::process::Command;

/// Plans, plans again with the configuration that came back, and expects the same releases and a readable error.
const PYTHON: &str = r#"
import sys, sendforth
plan = sendforth.plan(sys.argv[1])
release = plan.releases[0]
assert (release.package.id, str(release.version), release.tag) == ("demo", "1.3.0", "v1.3.0"), release
assert release.commits[0].message.description == "add café", release.commits
assert plan.config.commits.breaking_keywords[0] == "BREAKING CHANGE", plan.config
again = sendforth.plan_with(sys.argv[1], plan.config)
assert again.releases == plan.releases, again
try:
    sendforth.plan(sys.argv[1] + "/absent")
except Exception as error:
    assert "absent" in repr(error), repr(error)
else:
    raise SystemExit("no error for a directory that does not exist")
"#;

/// The same calls from Java.
const JAVA: &str = r#"
import dev.exa.sendforth.*;
public class Call {
    public static void main(String[] arguments) throws Exception {
        var plan = Sendforth.plan(arguments[0]);
        var release = plan.releases().get(0);
        if (!release.tag().equals("v1.3.0") || !release.commits().get(0).message().description().equals("add café")) throw new Error(release.toString());
        var again = Sendforth.planWith(arguments[0], plan.config());
        if (!again.releases().equals(plan.releases())) throw new Error(again.toString());
        try { Sendforth.plan(arguments[0] + "/absent"); } catch (Exception error) { return; }
        throw new Error("no error for a directory that does not exist");
    }
}
"#;

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(status.success(), "{command:?}: {status}");
}

/// A repository whose next version is 1.3.0.
fn repository() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let git = |arguments: &[&str]| {
        run(Command::new("git")
            .arg("-C")
            .arg(directory.path())
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"])
            .args(arguments))
    };
    git(&["init", "--quiet"]);
    std::fs::write(directory.path().join("Cargo.toml"), "[package]\nname='demo'\nversion='1.2.0'").unwrap();
    git(&["add", "Cargo.toml"]);
    git(&["commit", "--quiet", "--message=feat: start"]);
    git(&["tag", "v1.2.0"]);
    git(&["commit", "--quiet", "--allow-empty", "--message=feat: add café"]);
    directory
}

/// Every file under `directory` with this extension.
fn files(directory: &Path, extension: &str) -> Vec<PathBuf> {
    let entries =
        std::fs::read_dir(directory).unwrap_or_else(|error| panic!("{}: {error}", directory.display())).map(|entry| entry.unwrap().path());
    entries
        .flat_map(|path| {
            if path.is_dir() {
                files(&path, extension)
            } else if path.extension().is_some_and(|found| found == extension) {
                vec![path]
            } else {
                Vec::new()
            }
        })
        .collect()
}

fn pack(language: &str) -> PathBuf {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    run(Command::new("boltffi").args(["pack", language]).current_dir(package));
    package.join("dist")
}

#[test]
#[ignore = "needs BoltFFI and Python"]
fn python_calls_plan() {
    let wheel = files(&pack("python"), "whl").pop().unwrap();
    let environment = tempfile::tempdir().unwrap();
    run(Command::new("python3").args(["-m", "venv"]).arg(environment.path()));
    let python = environment.path().join("bin/python");
    run(Command::new(&python).args(["-m", "pip", "install", "--quiet", "--no-index"]).arg(wheel));
    run(Command::new(&python).args(["-c", PYTHON]).arg(repository().path()));
}

#[test]
#[ignore = "needs BoltFFI and a JDK"]
fn java_calls_plan() {
    let sources = pack("java").join("java");
    let classes = tempfile::tempdir().unwrap();
    std::fs::write(classes.path().join("Call.java"), JAVA).unwrap();
    run(Command::new("javac")
        .args(["-encoding", "UTF-8", "-d"])
        .arg(classes.path())
        .args(files(&sources, "java"))
        .arg(classes.path().join("Call.java")));
    for library in ["so", "dylib"].iter().flat_map(|extension| files(&sources, extension)) {
        std::fs::copy(&library, classes.path().join(library.file_name().unwrap())).unwrap();
    }
    let class_path = std::env::join_paths([classes.path(), &sources]).unwrap();
    let library_path = format!("-Djava.library.path={}", classes.path().display());
    run(Command::new("java").arg("-cp").arg(class_path).arg(library_path).arg("Call").arg(repository().path()));
}
