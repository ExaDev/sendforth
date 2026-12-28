//! The GitHub action that puts sendforth on a runner's path.

use anyhow::{Context as _, Result, ensure};
use sendforth::digest;
use sendforth_core::build::Prepared;
use sendforth_core::plan::Plan;
use sendforth_core::target::{Arch, Os};
use serde::Serialize;
use std::fs::File;
use std::path::Path;

#[derive(Serialize)]
struct Action {
    name: &'static str,
    description: &'static str,
    author: &'static str,
    branding: Branding,
    runs: Runs,
}

#[derive(Serialize)]
struct Branding {
    icon: &'static str,
    color: &'static str,
}

#[derive(Serialize)]
struct Runs {
    using: &'static str,
    steps: Vec<Step>,
}

#[derive(Serialize)]
struct Step {
    shell: &'static str,
    run: String,
}

/// The action for the release in `plan`. It holds the digests of the archives in `dist`, so that whoever pins the action's commit pins the program too.
///
/// # Errors
///
/// Fails when an archive is missing, unless `is_build`: a build runs before there are archives, and nothing uses the file it gets.
pub fn file(plan: &Plan, dist: &Path, is_build: bool) -> Result<String> {
    let mut arms = String::new();
    let mut version = String::new();
    for job in &plan.jobs {
        let job = Prepared::new(plan, &job.build, &job.target)?;
        let archive = job.archive().context("the action installs an archive, and this build makes none")?;
        let system = match job.target.os {
            Os::Macos => "macOS",
            Os::Linux => "Linux",
            Os::Windows => "Windows",
        };
        let processor = if job.target.arch == Arch::Arm64 { "ARM64" } else { "X64" };
        let path = dist.join(&archive);
        let digest = if is_build {
            String::new()
        } else {
            digest::of(File::open(&path).with_context(|| format!("{} is missing", path.display()))?)?
        };
        arms.push_str(&format!("  {system}-{processor}) archive={archive} directory={} digest={digest} ;;\n", job.stem));
        version.clone_from(&job.release.tag);
    }
    let url = plan.url.as_deref().context("the repository has no address")?;
    let run = [
        "set -euo pipefail\ncase \"$RUNNER_OS-$RUNNER_ARCH\" in\n",
        &arms,
        "  *) echo \"::error::sendforth has no program for $RUNNER_OS on $RUNNER_ARCH\"; exit 1 ;;\nesac\n",
        "cd \"$RUNNER_TEMP\"\n",
        &format!(
            "curl --fail --silent --show-error --location --retry 5 --output \"$archive\" \"{url}/releases/download/{version}/$archive\"\n"
        ),
        "if command -v sha256sum >/dev/null; then sum=sha256sum; else sum='shasum -a 256'; fi\n",
        "echo \"$digest  $archive\" | $sum --check -\n",
        // The runners' bash has no `unzip`, and its own `tar` does not read a zip file. The one of Windows does.
        "case \"$archive\" in *.zip) \"$SYSTEMROOT/System32/tar.exe\" -xf \"$archive\" ;; *) tar -xf \"$archive\" ;; esac\n",
        "echo \"$RUNNER_TEMP/$directory\" >> \"$GITHUB_PATH\"\n",
    ]
    .concat();
    let action = Action {
        name: "Set up sendforth",
        description: "Puts sendforth on the path, at the version of this action",
        author: "ExaDev",
        branding: Branding { icon: "send", color: "blue" },
        runs: Runs { using: "composite", steps: vec![Step { shell: "bash", run }] },
    };
    Ok(serde_saphyr::to_string(&action)?)
}

/// Checks that the action installs the files of the release, whose checksums `listed` has in the form that `sha256sum --check` reads.
///
/// # Errors
///
/// Fails when it installs others. The tag has the action already, so that release can only be deleted along with its tag and made again.
pub fn check(action: &str, listed: &str) -> Result<()> {
    let mut found = 0;
    for line in action.lines().filter(|line| line.contains(" digest=")) {
        let value = |name: &str| line.split_whitespace().find_map(|word| word.strip_prefix(name)).unwrap_or_default();
        let (archive, digest) = (value("archive="), value("digest="));
        ensure!(
            listed.lines().any(|entry| entry == format!("{digest}  {archive}")),
            "the tagged action installs another {archive} than the release has; delete the draft and its tag, and run the workflow again"
        );
        found += 1;
    }
    ensure!(found > 0, "the tagged action installs nothing");
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

    use super::*;
    use sendforth_core::history::Node;
    use sendforth_core::plan::{Repository, plan};
    use std::process::Command;

    const ARCHIVES: [&str; 3] = ["x86_64-unknown-linux-musl.tar.gz", "aarch64-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.zip"];

    /// The plan that releases `demo` 1.0.0 for one target of each system.
    fn demo() -> Plan {
        let commit = sendforth_core::commit::Commit {
            id: "a".repeat(40),
            parents: Vec::new(),
            message: "feat: start".to_owned(),
            author: "T".to_owned(),
            time: 0,
            changes: Vec::new(),
        };
        let repository = Repository {
            name: "demo".to_owned(),
            url: Some("https://github.com/o/demo".to_owned()),
            branch: None,
            head: commit.id.clone(),
            time: 0,
            graph: vec![Node { id: commit.id.clone(), parents: Vec::new() }],
            tags: Vec::new(),
            commits: vec![commit],
            files: std::iter::once(("Cargo.toml".to_owned(), Some("[package]\nname='demo'\nversion='1.0.0'\n".to_owned()))).collect(),
            absent: Vec::new(),
            branches: Vec::new(),
            requests: Vec::new(),
            added: Vec::new(),
        };
        let configuration = serde_json::json!({
            "user_facing": {"enabled": false},
            "build": {"demo": {"targets": ["x86_64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-pc-windows-msvc"]}},
        });
        plan(&repository, &serde_json::from_value(configuration).unwrap()).unwrap()
    }

    #[test]
    fn the_action_installs_the_archive_that_the_release_has_for_its_runner() {
        let plan = demo();
        let dist = tempfile::tempdir().unwrap();
        assert!(file(&plan, dist.path(), true).is_ok());
        let mut listed = String::new();
        for target in ARCHIVES {
            assert!(file(&plan, dist.path(), false).is_err(), "{target} is missing");
            std::fs::write(dist.path().join(format!("demo-v1.0.0-{target}")), "x").unwrap();
            listed.push_str(&format!("{}  demo-v1.0.0-{target}\n", digest::of(&b"x"[..]).unwrap()));
        }
        let text = file(&plan, dist.path(), false).unwrap();
        assert!(check(&text, &listed).is_ok());
        assert!(check(&text, &listed.replacen(['a', '2'], "b", 1)).is_err());
        assert!(check(&file(&plan, dist.path(), true).unwrap(), &listed).is_err());
        let action: serde_json::Value = serde_saphyr::from_str(&text).unwrap();
        let script = action["runs"]["steps"][0]["run"].as_str().unwrap();
        let digest = digest::of(&b"x"[..]).unwrap();
        let arm = format!(
            "Linux-X64) archive=demo-v1.0.0-x86_64-unknown-linux-musl.tar.gz directory=demo-v1.0.0-x86_64-unknown-linux-musl digest={digest} ;;"
        );
        assert!(script.contains(&arm), "{script}");
        assert!(script.contains("macOS-ARM64)") && script.contains("Windows-X64) archive=demo-v1.0.0-x86_64-pc-windows-msvc.zip"));
        assert!(script.contains("https://github.com/o/demo/releases/download/v1.0.0/$archive"));
    }

    /// Runs the action's script as a runner of this system does, with a `curl` that takes the archive from `dist`.
    #[test]
    fn the_action_unpacks_the_archive_and_puts_it_on_the_path() {
        let (system, processor, target) = if cfg!(windows) {
            ("Windows", "X64", "x86_64-pc-windows-msvc.zip")
        } else if cfg!(target_os = "macos") {
            ("macOS", "ARM64", "aarch64-apple-darwin.tar.gz")
        } else {
            ("Linux", "X64", "x86_64-unknown-linux-musl.tar.gz")
        };
        let (dist, temporary) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for name in ARCHIVES {
            std::fs::write(dist.path().join(format!("demo-v1.0.0-{name}")), "x").unwrap();
        }
        let archive = format!("demo-v1.0.0-{target}");
        let directory = archive.trim_end_matches(".zip").trim_end_matches(".tar.gz");
        std::fs::create_dir(dist.path().join(directory)).unwrap();
        std::fs::write(dist.path().join(directory).join("demo"), "program").unwrap();
        // `-a` takes the format from the file's name.
        let tar = if cfg!(windows) { r"C:\Windows\System32\tar.exe" } else { "tar" };
        assert!(Command::new(tar).args(["-a", "-cf", &archive, directory]).current_dir(dist.path()).status().unwrap().success());

        let action: serde_json::Value = serde_saphyr::from_str(&file(&demo(), dist.path(), false).unwrap()).unwrap();
        let script = format!("curl() {{ cp \"$DIST/$archive\" .; }}\n{}", action["runs"]["steps"][0]["run"].as_str().unwrap());
        // The first `bash` that Windows finds is the one of its Linux subsystem; workflows run the one of Git.
        let bash = if cfg!(windows) { r"C:\Program Files\Git\bin\bash.exe" } else { "bash" };
        let on_path = temporary.path().join("path");
        let output = Command::new(bash)
            .args(["--noprofile", "--norc", "-c", &script])
            .envs([("RUNNER_OS", system), ("RUNNER_ARCH", processor)])
            .envs([("DIST", dist.path()), ("RUNNER_TEMP", temporary.path()), ("GITHUB_PATH", on_path.as_path())])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let added = std::fs::read_to_string(on_path).unwrap();
        assert_eq!(std::fs::read_to_string(Path::new(added.trim_end()).join("demo")).unwrap(), "program");
    }
}
