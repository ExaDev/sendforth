//! Writes the files that sendforth's own release carries and nobody edits. The release's `prepared` hook runs it.

mod action;

use anyhow::{Context as _, Result};
use std::path::Path;

fn main() -> Result<()> {
    let plan = std::env::var_os("SENDFORTH_PLAN").context("this runs as a hook of sendforth, which sets SENDFORTH_PLAN")?;
    let plan = sendforth::steps::read_plan(Path::new(&plan))?;
    std::fs::write("action.yml", action::file(&plan, Path::new("dist"))?)?;
    Ok(())
}
