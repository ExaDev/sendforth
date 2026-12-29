//! The operation that writes the scripts which install a release.

use crate::assets::collect;
use crate::digest;
use crate::forge::Published;
use crate::operation::{Context, Effect, Operation};
use crate::steps::{Report, read_plan};
use anyhow::{Context as _, Result, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::buildable;
use sendforth_core::install::{InstallError, InstallScript};
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;

/// Writes install scripts.
#[derive(Debug)]
pub struct WriteInstallScripts;

/// What `install-scripts` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstallScriptsInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The directory to write the scripts into.
    #[arg(long, value_name = "PATH", default_value = "dist")]
    #[serde(default = "output")]
    output: PathBuf,
    /// The archives that `build` made for every target, or directories that hold them.
    #[arg(value_name = "FILES", default_value = "dist")]
    #[serde(default = "files")]
    files: Vec<PathBuf>,
}

fn output() -> PathBuf {
    "dist".into()
}

fn files() -> Vec<PathBuf> {
    vec![output()]
}

impl Operation for WriteInstallScripts {
    const NAME: &'static str = "install-scripts";
    const ABOUT: &'static str = "Write the scripts that install a release, from its finished archives";
    const EFFECT: Effect = Effect::Local;
    type Input = InstallScriptsInput;
    type Output = Report;

    fn run(input: InstallScriptsInput, context: &Context) -> Result<Report> {
        let directory = context.directory.clone().unwrap_or_default();
        let plan = read_plan(&directory.join(&input.plan))?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        if plan.releases.is_empty() || plan.proposed {
            return Ok(report);
        }
        let scripts = InstallScript::all(&plan)?;
        if scripts.is_empty() {
            report.notes.push("no build in the configuration has `install_scripts`".to_owned());
            return Ok(report);
        }
        ensure!(plan.purpose != Purpose::Snapshot, "a snapshot is never released, so an install script would find no archive");
        for script in &scripts {
            let build = plan.config.build.get(script.build).context("the plan has no such build")?;
            let problems = buildable::installers(script.build, build);
            ensure!(problems.is_empty(), "build.{}: {}", script.build, problems.join("; "));
        }
        let paths: Vec<PathBuf> = input.files.iter().map(|path| directory.join(path)).collect();
        // A dry run may come before there is anything to install.
        let found = if report.dry_run { BTreeMap::new() } else { collect(&paths)? };
        let mut digests = BTreeMap::new();
        for archive in scripts.iter().flat_map(InstallScript::archives) {
            if let Some(path) = found.get(archive) {
                digests.insert(archive.to_owned(), digest::of(File::open(path)?)?);
            }
        }
        let output = directory.join(&input.output);
        for script in &scripts {
            let action = format!("write {}, which installs {} from {}", script.file, script.build, listed(script));
            report.act(action, || {
                let text = script.write(&plan, &digests)?;
                std::fs::create_dir_all(&output)?;
                let sum = format!("{}  {}\n", digest::of(text.as_bytes())?, script.file);
                // The script comes first among its files, and the only other one has its checksum.
                for (name, content) in script.assets().iter().zip([text, sum]) {
                    std::fs::write(output.join(name), content)?;
                }
                Ok(())
            })?;
        }
        Ok(report)
    }
}

fn listed(script: &InstallScript<'_>) -> String {
    script.archives().collect::<Vec<_>>().join(", ")
}

/// Fails unless each script of a drafted release holds the digests of the archives that the release has. A run that repeats an earlier one leaves the files that are there, so a script can come from another build than its archives.
pub(crate) fn check(plan: &Plan, release: &Published, tag: &str) -> Result<()> {
    let digests: BTreeMap<String, String> =
        release.assets.iter().map(|attached| (attached.asset.name.clone(), attached.asset.sha256.clone())).collect();
    for script in InstallScript::all(plan)?.iter().filter(|script| script.tag == tag) {
        let Some(there) = digests.get(&script.file) else { continue };
        let text = match script.write(plan, &digests) {
            // The caller says which files are missing.
            Err(InstallError::Missing(_)) => continue,
            text => text?,
        };
        ensure!(
            *there == digest::of(text.as_bytes())?,
            "`{}` of the release {tag} is not for the archives that the release has; delete it and {} from the draft, and run the workflow again",
            script.file,
            listed(script)
        );
    }
    Ok(())
}
