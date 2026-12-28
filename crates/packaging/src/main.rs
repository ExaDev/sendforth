//! The command that sendforth's configuration and workflows run to make its packages.

use anyhow::{Context as _, Result, bail};
use packaging::making;
use packaging::release::Release;
use std::path::Path;

/// The value of a variable that sendforth sets for the commands it runs.
fn given(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set; sendforth sets it for the commands in its configuration"))
}

/// The plan that sendforth or the workflow names.
fn plan() -> Result<sendforth_core::plan::Plan> {
    sendforth::steps::read_plan(Path::new(&given("SENDFORTH_PLAN")?))
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["library"] => making::library(&given("SENDFORTH_TARGET")?, &given("SENDFORTH_TAG")?, Path::new(&given("SENDFORTH_OUTPUT")?)),
        ["packages"] => making::packages(&Release::read(&plan()?)?),
        ["tag"] => {
            let plan = plan()?;
            making::tag(&plan, &Release::read(&plan)?)
        }
        ["check"] => making::check(&Release::read(&plan()?)?, &std::fs::read_to_string(given("SENDFORTH_CHECKSUMS")?)?),
        _ => bail!("say what to make: `library`, `packages` or `tag`, or `check` what was tagged"),
    }
}
