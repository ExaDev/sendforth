//! The GitHub action that puts sendforth on a runner's path.

use anyhow::{Context as _, Result};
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
/// A build runs before there are archives, and the file it gets has no digests. Nothing uses that one.
pub fn file(plan: &Plan, dist: &Path) -> Result<String> {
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
        let digest = if path.is_file() { digest::of(File::open(&path)?)? } else { String::new() };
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
        "case \"$archive\" in *.zip) unzip -q -o \"$archive\" ;; *) tar -xf \"$archive\" ;; esac\n",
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

    use super::*;
    use sendforth_core::history::Node;
    use sendforth_core::plan::{Repository, plan};
    use std::process::{Command, Stdio};

    #[test]
    fn the_action_installs_the_archive_that_the_release_has_for_its_runner() {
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
        };
        let configuration = serde_json::json!({
            "user_facing": {"enabled": false},
            "build": {"demo": {"targets": ["x86_64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-pc-windows-msvc"]}},
        });
        let plan = plan(&repository, &serde_json::from_value(configuration).unwrap()).unwrap();
        let dist = tempfile::tempdir().unwrap();
        std::fs::write(dist.path().join("demo-v1.0.0-x86_64-unknown-linux-musl.tar.gz"), "x").unwrap();
        let action: serde_json::Value = serde_saphyr::from_str(&file(&plan, dist.path()).unwrap()).unwrap();
        let script = action["runs"]["steps"][0]["run"].as_str().unwrap();
        let digest = digest::of(&b"x"[..]).unwrap();
        let arm = format!(
            "Linux-X64) archive=demo-v1.0.0-x86_64-unknown-linux-musl.tar.gz directory=demo-v1.0.0-x86_64-unknown-linux-musl digest={digest} ;;"
        );
        assert!(script.contains(&arm), "{script}");
        assert!(script.contains("macOS-ARM64)") && script.contains("Windows-X64) archive=demo-v1.0.0-x86_64-pc-windows-msvc.zip"));
        assert!(script.contains("https://github.com/o/demo/releases/download/v1.0.0/$archive"));
        // The first `bash` that Windows finds is the one of its Linux subsystem; workflows run the one of Git.
        let bash = if cfg!(windows) { r"C:\Program Files\Git\bin\bash.exe" } else { "bash" };
        let mut bash = Command::new(bash).arg("-n").stdin(Stdio::piped()).spawn().unwrap();
        std::io::Write::write_all(&mut bash.stdin.take().unwrap(), script.as_bytes()).unwrap();
        assert!(bash.wait().unwrap().success());
    }
}
