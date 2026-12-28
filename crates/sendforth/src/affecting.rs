//! The operation that says which packages a pull request affects.

use crate::operation::{Context, Effect, Operation};
use crate::planning::set_outputs;
use anyhow::Result;
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::packages::{Affected, affected};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fmt::{self, Display, Formatter};

/// Finds affected packages.
#[derive(Debug)]
pub struct FindAffected;

/// What `affected` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AffectedInput {
    /// The branch or commit that the change is compared with, such as `origin/main`. What happened there since does not count.
    #[arg(long, value_name = "REVISION")]
    base: String,
    /// Also set the outputs of this GitHub Actions step: `affected` says whether there is any package, and `matrix` lists them for `fromJSON`, each with its `package`, `directory` and `ecosystem`. A job with an empty matrix fails, so give it `if: needs.<job>.outputs.affected == 'true'`.
    #[arg(long)]
    #[serde(default)]
    github_output: bool,
}

/// The packages that a change affects.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct AffectedPackages {
    /// The packages, in the order of their names.
    packages: Vec<Affected>,
}

impl Operation for FindAffected {
    const NAME: &'static str = "affected";
    const ABOUT: &'static str = "List the packages that a pull request changes, and those that need them";
    const EFFECT: Effect = Effect::Read;
    type Input = AffectedInput;
    type Output = AffectedPackages;

    fn run(input: AffectedInput, context: &Context) -> Result<AffectedPackages> {
        let (git, loaded) = context.open()?;
        git.ensure_whole()?;
        let changed = git.changed_since(&input.base, "HEAD")?;
        // No change affects nothing, whatever the manifests say.
        let packages = if changed.is_empty() {
            Vec::new()
        } else {
            affected(&loaded.config, &git.name(git.address().as_deref())?, &git.files("HEAD")?, &changed)?
        };
        if input.github_output {
            let entry = |found: &Affected| json!({ "package": found.package, "directory": found.directory, "ecosystem": found.ecosystem });
            let matrix = json!({ "include": packages.iter().map(entry).collect::<Vec<_>>() });
            set_outputs(&[("affected", (!packages.is_empty()).to_string()), ("matrix", matrix.to_string())])?;
        }
        Ok(AffectedPackages { packages })
    }
}

impl Display for AffectedPackages {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.packages.is_empty() {
            return writeln!(formatter, "The change affects no package.");
        }
        self.packages.iter().try_for_each(|found| {
            write!(formatter, "{}  ({})", found.package, found.directory)?;
            if found.changed { writeln!(formatter) } else { writeln!(formatter, ", because it needs {}", found.needs.join(", ")) }
        })
    }
}
