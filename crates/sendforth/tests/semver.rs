//! Rust public-API checking through `cargo-semver-checks`, using a stub executable on `PATH`.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Fixture {
    directory: TempDir,
    tools: TempDir,
}

impl Fixture {
    fn new(files: &[(&str, &str)], tag: &str) -> Self {
        let fixture = Self { directory: tempfile::tempdir().unwrap(), tools: tempfile::tempdir().unwrap() };
        fixture.git(&["init", "--quiet", "--initial-branch=main"]);
        fixture.git(&["remote", "add", "origin", "https://github.com/o/demo.git"]);
        fixture.commit("feat: start", files);
        fixture.git(&["tag", "--annotate", tag, &format!("--message={tag}")]);
        fixture
    }

    fn path(&self) -> &Path {
        self.directory.path()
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

    /// Writes a stub `cargo-semver-checks` executable into `self.tools`.
    fn install_stub(&self, exit_code: i32, stdout: &str, stderr: &str, log: Option<&Path>) {
        let script = stub_path(self.tools.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let record = log.map_or_else(String::new, |path| {
                let escaped = path.display().to_string().replace('\'', "'\\''");
                format!("printf '%s\\n' \"$*\" >> '{escaped}'\n")
            });
            let out = stdout.replace('\'', "'\\''");
            let err = stderr.replace('\'', "'\\''");
            let body = format!("#!/bin/sh\n{record}printf '%s' '{out}'\nprintf '%s' '{err}' >&2\nexit {exit_code}\n");
            std::fs::write(&script, body).unwrap();
            let mut permissions = std::fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&script, permissions).unwrap();
        }
        #[cfg(windows)]
        {
            let py = self.tools.path().join("stub.py");
            let log_literal = log.map_or_else(|| "None".to_owned(), |path| format!("{:?}", path.display().to_string()));
            let body = format!(
                "import sys\nlog = {log_literal}\nif log:\n    with open(log, 'a') as f:\n        f.write(' '.join(sys.argv[1:]) + '\\n')\nsys.stdout.write({stdout:?})\nsys.stderr.write({stderr:?})\nsys.exit({exit_code})\n"
            );
            std::fs::write(&py, body).unwrap();
            std::fs::write(&script, format!("@echo off\r\npython \"{}\" %*\r\n", py.display())).unwrap();
        }
    }

    /// Runs `sendforth` with `self.tools` prepended to `PATH`.
    fn run(&self, arguments: &[&str]) -> Output {
        let existing = std::env::var_os("PATH").unwrap_or_default();
        let mut entries = vec![self.tools.path().to_path_buf()];
        entries.extend(std::env::split_paths(&existing));
        self.run_with_path(arguments, std::env::join_paths(entries).unwrap())
    }

    /// Returns a `PATH` containing `git` (and nothing named `cargo-semver-checks`).
    fn path_without_semver_checks(&self) -> OsString {
        let existing = std::env::var_os("PATH").unwrap_or_default();
        let git_name = if cfg!(windows) { "git.exe" } else { "git" };
        let git = std::env::split_paths(&existing)
            .map(|dir| dir.join(git_name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("{git_name} not found on PATH"));
        if cfg!(windows) {
            let parent = git.parent().unwrap();
            assert!(
                ["cargo-semver-checks", "cargo-semver-checks.exe", "cargo-semver-checks.cmd", "cargo-semver-checks.bat"]
                    .iter()
                    .all(|name| !parent.join(name).exists()),
                "{} also holds cargo-semver-checks",
                parent.display()
            );
            return std::env::join_paths([parent]).unwrap();
        }
        let bin = self.tools.path().join("only-git");
        std::fs::create_dir_all(&bin).unwrap();
        let link = bin.join(git_name);
        if !link.exists() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&git, &link).unwrap();
        }
        std::env::join_paths([bin]).unwrap()
    }

    fn run_with_path(&self, arguments: &[&str], path_value: OsString) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sendforth"))
            .args(arguments)
            .current_dir(self.path())
            .env_remove("GITHUB_REF_NAME")
            .env("PATH", path_value)
            .output()
            .unwrap()
    }
}

fn stub_path(directory: &Path) -> PathBuf {
    if cfg!(windows) { directory.join("cargo-semver-checks.cmd") } else { directory.join("cargo-semver-checks") }
}

fn lib_fixture(version: &str, config: &str) -> Fixture {
    let manifest = format!("[package]\nname = 'demo'\nversion = '{version}'\n");
    let fixture =
        Fixture::new(&[("Cargo.toml", &manifest), ("src/lib.rs", "pub fn old() {}\n"), ("sendforth.toml", config)], &format!("v{version}"));
    fixture.commit("fix: change api", &[("src/lib.rs", "pub fn new() {}\n")]);
    fixture
}

#[test]
fn compatible_api_keeps_the_commit_bump() {
    let fixture = lib_fixture("1.0.0", "[semver_check]\nenabled = true\n");
    fixture.install_stub(0, "", "", None);
    let output = fixture.run(&["plan", "--json"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "1.0.1");
    assert_eq!(plan["releases"][0]["causes"], serde_json::json!([{"kind": "commits", "bump": "patch"}]));
    assert!(plan["releases"][0]["added"].is_null());
}

#[test]
fn breaking_api_raises_stable_and_zero_x_versions_and_appears_in_notes() {
    let stable = lib_fixture("1.0.0", "[semver_check]\nenabled = true\n");
    stable.install_stub(1, "--- failure function_missing: pub fn old removed ---\n", "", None);
    let output = stable.run(&["plan", "--json"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "2.0.0");
    let causes = plan["releases"][0]["causes"].as_array().unwrap();
    assert!(causes.contains(&serde_json::json!({"kind": "api-breaking"})), "{causes:?}");
    let added = plan["releases"][0]["added"].as_array().unwrap();
    assert!(added[0].as_str().unwrap().contains("function_missing"), "{added:?}");

    let plain = stable.run(&["plan"]);
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    assert!(String::from_utf8_lossy(&plain.stdout).contains("its public API has breaking changes"));

    let notes = stable.run(&["notes"]);
    assert!(notes.status.success(), "{}", String::from_utf8_lossy(&notes.stderr));
    assert!(String::from_utf8_lossy(&notes.stdout).contains("function_missing"));

    let zero = lib_fixture("0.2.0", "[semver_check]\nenabled = true\n");
    zero.install_stub(1, "breaking change in 0.x\n", "", None);
    let output = zero.run(&["plan", "--json"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "0.3.0");
    let causes = plan["releases"][0]["causes"].as_array().unwrap();
    assert!(causes.contains(&serde_json::json!({"kind": "api-breaking"})), "{causes:?}");
}

#[test]
fn multi_feature_matrix_passes_expected_flags_and_labels_reports() {
    let config =
        "[semver_check]\nenabled = false\n[packages.demo.semver_check]\nenabled = true\nfeatures = [[], ['default'], ['std', 'serde']]\n";
    let fixture = lib_fixture("1.0.0", config);
    let baseline = fixture.git(&["rev-parse", "v1.0.0^{commit}"]);
    let log = fixture.tools.path().join("calls.log");
    fixture.install_stub(1, "breaking item\n", "", Some(&log));

    let output = fixture.run(&["plan", "--json"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "2.0.0");

    let report = plan["releases"][0]["added"][0].as_str().unwrap();
    assert!(report.contains("Features: (none)"), "{report}");
    assert!(report.contains("Features: default"), "{report}");
    assert!(report.contains("Features: std, serde"), "{report}");

    let manifest = PathBuf::from(fixture.git(&["rev-parse", "--show-toplevel"])).join("Cargo.toml");
    let prefix = format!("check-release --manifest-path {} --package demo --baseline-rev {baseline}", manifest.display());
    let calls: Vec<String> = std::fs::read_to_string(&log).unwrap().lines().map(str::to_owned).collect();
    assert_eq!(
        calls,
        [
            format!("{prefix} --no-default-features"),
            format!("{prefix} --default-features"),
            format!("{prefix} --no-default-features --features std,serde"),
        ]
    );
}

#[test]
fn binary_only_crate_is_skipped_without_cargo_semver_checks() {
    let fixture = Fixture::new(
        &[
            ("Cargo.toml", "[package]\nname = 'cli'\nversion = '1.0.0'\n"),
            ("src/main.rs", "fn main() {}\n"),
            ("sendforth.toml", "[semver_check]\nenabled = true\n"),
        ],
        "v1.0.0",
    );
    fixture.commit("fix: update cli", &[("src/main.rs", "fn main() { println!(\"hi\"); }\n")]);

    let output = fixture.run_with_path(&["plan", "--json"], fixture.path_without_semver_checks());
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "1.0.1");
}

#[test]
fn missing_cargo_semver_checks_fails_loudly_in_plan_and_check() {
    let fixture = lib_fixture("1.0.0", "[semver_check]\nenabled = true\n");
    let path_without = fixture.path_without_semver_checks();
    let plan = fixture.run_with_path(&["plan"], path_without.clone());
    assert_eq!(plan.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&plan.stderr);
    assert!(stderr.contains("cargo-semver-checks"), "{stderr}");

    let check = fixture.run_with_path(&["check", "--json"], path_without);
    assert_eq!(check.status.code(), Some(1));
    let findings: Value = serde_json::from_slice(&check.stdout).unwrap();
    let message = findings["problems"][0]["message"].as_str().unwrap();
    assert!(message.contains("cargo-semver-checks"), "{message}");
}

#[test]
fn lib_crate_type_and_first_release_rules_are_respected() {
    let cdylib = Fixture::new(
        &[
            ("Cargo.toml", "[package]\nname = 'ffi'\nversion = '1.0.0'\n[lib]\ncrate-type = ['cdylib', 'staticlib']\n"),
            ("src/lib.rs", "pub fn f() {}\n"),
            ("sendforth.toml", "[semver_check]\nenabled = true\n"),
        ],
        "v1.0.0",
    );
    cdylib.commit("fix: tweak", &[("src/lib.rs", "pub fn g() {}\n")]);
    let output = cdylib.run_with_path(&["plan", "--json"], cdylib.path_without_semver_checks());
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "1.0.1");

    let rlib = Fixture::new(
        &[
            ("Cargo.toml", "[package]\nname = 'lib'\nversion = '1.0.0'\n[lib]\ncrate-type = ['rlib']\n"),
            ("src/lib.rs", "pub fn f() {}\n"),
            ("sendforth.toml", "[semver_check]\nenabled = true\n"),
        ],
        "v1.0.0",
    );
    rlib.commit("fix: break", &[("src/lib.rs", "pub fn g() {}\n")]);
    rlib.install_stub(1, "rlib break\n", "", None);
    let output = rlib.run(&["plan", "--json"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["releases"][0]["version"], "2.0.0");

    // A crate with no previous release tag is skipped even without cargo-semver-checks.
    let first = Fixture { directory: tempfile::tempdir().unwrap(), tools: tempfile::tempdir().unwrap() };
    first.git(&["init", "--quiet", "--initial-branch=main"]);
    first.git(&["remote", "add", "origin", "https://github.com/o/demo.git"]);
    first.commit(
        "feat: start",
        &[
            ("Cargo.toml", "[package]\nname = 'fresh'\nversion = '0.1.0'\n"),
            ("src/lib.rs", "pub fn f() {}\n"),
            ("sendforth.toml", "[semver_check]\nenabled = true\n"),
        ],
    );
    let output = first.run_with_path(&["plan", "--json"], first.path_without_semver_checks());
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn unexpected_exit_code_fails_loudly_with_stderr() {
    let fixture = lib_fixture("1.0.0", "[semver_check]\nenabled = true\n");
    fixture.install_stub(2, "", "internal rustdoc error", None);
    let output = fixture.run(&["plan"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cargo-semver-checks") && stderr.contains("internal rustdoc error"), "{stderr}");
}
