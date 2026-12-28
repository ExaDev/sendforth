//! Writes the files that sendforth's own release carries and nobody edits, and checks them before the release is public. The hooks `prepared` and `before_public` run it.

mod action;

use anyhow::{Context as _, Result, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<()> {
    let variable = |name: &str| std::env::var_os(name).with_context(|| format!("this runs as a hook of sendforth, which sets {name}"));
    if std::env::args().nth(1).as_deref() == Some("check") {
        let tag = variable("SENDFORTH_TAG")?.into_string().ok().context("the tag is not text")?;
        let output = Command::new("git").args(["show", &format!("{tag}:action.yml")]).output()?;
        ensure!(output.status.success(), "{tag} holds no action: {}", String::from_utf8_lossy(&output.stderr));
        return action::check(&String::from_utf8(output.stdout)?, &std::fs::read_to_string(variable("SENDFORTH_CHECKSUMS")?)?);
    }
    let plan = sendforth::steps::read_plan(&PathBuf::from(variable("SENDFORTH_PLAN")?))?;
    let is_build = variable("SENDFORTH_STEP")? != "release";
    std::fs::write("action.yml", action::file(&plan, Path::new("dist"), is_build)?)?;
    Ok(())
}
