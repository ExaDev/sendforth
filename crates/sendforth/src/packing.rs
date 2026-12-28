//! The operation that makes the files that registries take.

use crate::building::tool;
use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::registry;
use crate::releasing::write_manifests;
use crate::steps::{Report, Session};
use anyhow::{Context as _, Result, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::config::Ecosystem;
use sendforth_core::filter;
use sendforth_core::manifest::parse;
use sendforth_core::plan::{Plan, Release};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Packs packages.
#[derive(Debug)]
pub struct Pack;

/// What `pack` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The directory to put the packages in.
    #[arg(long, value_name = "DIRECTORY", default_value = "packages")]
    #[serde(default = "output")]
    output: PathBuf,
}

fn output() -> PathBuf {
    "packages".into()
}

impl Operation for Pack {
    const NAME: &'static str = "pack";
    const ABOUT: &'static str = "Make the packages for the registries, with each language's own tool";
    const EFFECT: Effect = Effect::Local;
    type Input = PackInput;
    type Output = Report;

    fn run(input: PackInput, context: &Context) -> Result<Report> {
        let mut session = Session::open(context, &input.plan, Self::NAME)?;
        session.check_head()?;
        let output = std::path::absolute(&input.output)?;
        let earlier: BTreeSet<String> = session.plan.unpublished.iter().map(|entry| entry.commit.clone()).collect();
        for commit in earlier {
            session.at(&commit, |session| pack(session, &output))?;
        }
        pack(&mut session, &output)?;
        Ok(session.report)
    }
}

/// Packs the releases of the session's plan from its working tree.
fn pack(session: &mut Session, output: &Path) -> Result<()> {
    let plan = session.plan.clone();
    let of = |ecosystem| -> Vec<&Release> {
        plan.releases.iter().filter(|release| release.package.published && release.package.ecosystem == ecosystem).collect()
    };
    let (crates, npm, python, galaxy) = (of(Ecosystem::Cargo), of(Ecosystem::Npm), of(Ecosystem::Python), of(Ecosystem::Galaxy));
    if [&crates, &npm, &python, &galaxy].iter().all(|releases| releases.is_empty()) {
        return Ok(());
    }
    let written = write_manifests(session)?;
    let root = session.git.directory().to_owned();
    let named = |release: &Release| format!("pack {} {}", release.package.id, release.version);
    if !session.report.dry_run {
        std::fs::create_dir_all(output).with_context(|| format!("{} cannot be made", output.display()))?;
    }
    if !crates.is_empty() {
        let names: Vec<&str> = crates.iter().map(|release| release.package.published_name.as_str()).collect();
        session.report.act(format!("pack the crates {}", names.join(", ")), || pack_crates(&root, &crates, output))?;
    }
    for release in npm {
        session.report.act(named(release), || pack_npm(&root, release, output))?;
    }
    for release in python {
        session.report.act(named(release), || pack_python(&root, release, output))?;
    }
    for release in galaxy {
        let git = session.git.clone();
        session.report.act(named(release), || pack_collection(&git, &plan, &written, release, output))?;
    }
    Ok(())
}

/// Packs an Ansible collection from a copy of what the repository holds of it and what the release has `written`. Ansible's own tool takes every file it finds, and the working tree has the plan and the packages in it.
fn pack_collection(git: &Git, plan: &Plan, written: &BTreeSet<String>, release: &Release, output: &Path) -> Result<()> {
    let copy = tempfile::tempdir()?;
    let extra = filter::globs(plan.config.commit.files.iter().map(String::as_str))?;
    let listed = |arguments: &[&str]| -> Result<Vec<String>> {
        let listing = git.run(arguments, &[])?;
        Ok(listing
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    };
    let mut paths = listed(&["ls-files", "-z"])?;
    paths.extend(
        listed(&["ls-files", "--others", "--exclude-standard", "-z"])?
            .into_iter()
            .filter(|path| extra.is_match(path) || written.contains(path)),
    );
    let directory = &release.package.directory;
    for path in paths {
        let inside =
            if directory.is_empty() { Some(path.as_str()) } else { path.strip_prefix(directory).and_then(|rest| rest.strip_prefix('/')) };
        let (Some(inside), source) = (inside, git.directory().join(&path)) else { continue };
        let target = copy.path().join(inside);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        copy_entry(&source, &target).with_context(|| format!("{path} cannot be copied"))?;
    }
    let mut command = Command::new("ansible-galaxy");
    command.args(["collection", "build", "--force", "--output-path"]).arg(output).arg(copy.path()).current_dir(copy.path());
    tool(&mut command)?;
    let file = format!("{}-{}.tar.gz", release.package.published_name.replace('.', "-"), release.version);
    ensure!(output.join(&file).is_file(), "`ansible-galaxy` did not make {file}");
    Ok(())
}

/// Copies a file, or a symbolic link as one, which Ansible keeps when it leads to a file of the collection.
fn copy_entry(source: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    if std::fs::symlink_metadata(source)?.is_symlink() {
        return Ok(std::os::unix::fs::symlink(std::fs::read_link(source)?, target)?);
    }
    std::fs::copy(source, target)?;
    Ok(())
}

/// Packs crates in one run, because one that needs another of them compiles against that one's new version, which no registry has yet.
fn pack_crates(root: &Path, releases: &[&Release], output: &Path) -> Result<()> {
    let manifest = |release: &Release| root.join(&release.package.directory).join("Cargo.toml");
    // Crates of different workspaces have different lockfiles and target directories, so each workspace is a run of its own.
    let mut workspaces: Vec<(PathBuf, PathBuf, Vec<&Release>)> = Vec::new();
    let mut elsewhere = false;
    for release in releases {
        let mut command = Command::new("cargo");
        command.args(["metadata", "--no-deps", "--format-version=1", "--manifest-path"]).arg(manifest(release));
        let metadata: Value = serde_json::from_slice(&tool(&mut command)?).context("cargo described the workspace in an unknown way")?;
        let directory =
            |name: &str| metadata.get(name).and_then(Value::as_str).map(PathBuf::from).with_context(|| format!("cargo named no {name}"));
        let (workspace, target) = (directory("workspace_root")?, directory("target_directory")?);
        // `publish` names the registries of a crate that is not for crates.io.
        let packages = metadata.get("packages").and_then(Value::as_array).into_iter().flatten();
        elsewhere |= packages
            .filter(|package| package.get("name").and_then(Value::as_str) == Some(&release.package.published_name))
            .any(|package| package.get("publish").is_some_and(Value::is_array));
        match workspaces.iter_mut().find(|(known, ..)| *known == workspace) {
            Some((.., members)) => members.push(release),
            None => workspaces.push((workspace, target, vec![release])),
        }
    }
    for (workspace, target, members) in workspaces {
        let mut command = Command::new("cargo");
        // The new versions are in the working tree and in no commit.
        command.args(["package", "--allow-dirty", "--manifest-path"]).arg(workspace.join("Cargo.toml"));
        if !elsewhere {
            // Cargo works this out by itself, except on a machine whose configuration puts a mirror in the place of crates.io.
            command.args(["--registry", "crates-io"]);
        }
        for release in &members {
            command.args(["--package", &release.package.published_name]);
        }
        tool(&mut command)?;
        for release in members {
            let file = format!("{}-{}.crate", release.package.published_name, release.version);
            let made = target.join("package").join(&file);
            std::fs::copy(&made, output.join(&file)).with_context(|| format!("cargo did not make {}", made.display()))?;
        }
    }
    Ok(())
}

/// Packs an npm package with the package manager that the repository uses, since only that one knows its `workspace:` ranges.
fn pack_npm(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let has = |file: &str| root.join(file).is_file();
    let (program, arguments): (&str, &[&str]) = if has("pnpm-lock.yaml") {
        ("pnpm", &["pack", "--pack-destination"])
    } else if has("bun.lock") || has("bun.lockb") {
        ("bun", &["pm", "pack", "--destination"])
    } else if has("yarn.lock") {
        ("yarn", &["pack", "--out"])
    } else {
        ("npm", &["pack", "--pack-destination"])
    };
    // On Windows all but Bun are scripts, which have to be named in full.
    let mut command = Command::new(if cfg!(windows) && program != "bun" { format!("{program}.cmd") } else { program.to_owned() });
    command.args(arguments).current_dir(root.join(&release.package.directory));
    let file = format!("{}-{}.tgz", release.package.published_name.trim_start_matches('@').replace('/', "-"), release.version);
    // Yarn wants the file's name where the others want its directory.
    command.arg(if program == "yarn" { output.join(&file) } else { output.to_owned() });
    tool(&mut command)?;
    let packed = std::fs::read(output.join(&file)).with_context(|| format!("`{program}` did not make {file}"))?;
    let missing = registry::missing_files(&packed)?;
    ensure!(missing.is_empty(), "{file} does not hold {}, which its package.json names", missing.join(", "));
    Ok(())
}

/// Packs a Python package's source, and a wheel too unless it needs one for each platform, which `build` makes.
fn pack_python(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let directory = root.join(&release.package.directory);
    let text = std::fs::read_to_string(directory.join("pyproject.toml"))?;
    let manifest = parse("pyproject.toml", &text).map_err(anyhow::Error::msg)?;
    let backend = manifest.pointer("/build-system/build-backend").and_then(Value::as_str).unwrap_or_default();
    let mut command;
    if backend == "maturin" {
        command = Command::new("maturin");
        command.args(["sdist", "--out"]);
    } else if Command::new("uv").arg("--version").output().is_ok_and(|output| output.status.success()) {
        command = Command::new("uv");
        command.args(["build", "--package", &release.package.published_name, "--out-dir"]);
    } else {
        command = Command::new(if cfg!(windows) { "python" } else { "python3" });
        command.args(["-m", "build", "--outdir"]);
    }
    tool(command.arg(output).current_dir(&directory)).map(|_| ())
}
