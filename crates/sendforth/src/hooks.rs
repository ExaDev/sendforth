//! Runs the repository's own commands at points of a release.

use anyhow::{Context as _, Result, ensure};
use sendforth_core::plan::Plan;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

/// The system's shell, about to run `command` in `directory`.
#[must_use]
pub fn shell(directory: &Path, command: &str) -> Command {
    let mut shell = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
    shell.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(command).current_dir(directory).stdin(Stdio::null());
    shell
}

/// Runs one hook of the operation `step`, with `more` in its environment. What it prints goes to standard error, since standard output carries the operation's own result.
///
/// # Errors
///
/// Fails when the command cannot start or reports a failure.
pub fn run(directory: &Path, command: &str, plan: &Plan, plan_file: &Path, step: &str, more: &[(&str, &OsStr)]) -> Result<()> {
    let mut shell = shell(directory, command);
    shell.env("SENDFORTH_PLAN", plan_file).env("SENDFORTH_STEP", step).envs(more.iter().copied());
    if let [unit] = plan.units().as_slice() {
        shell.env("SENDFORTH_VERSION", unit.version.to_string()).env("SENDFORTH_TAG", unit.tag);
    }
    let status = shell.stdout(std::io::stderr()).status().with_context(|| format!("`{command}` cannot start"))?;
    ensure!(status.success(), "`{command}` failed ({status})");
    Ok(())
}
