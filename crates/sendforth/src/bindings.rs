//! What other languages call.

use crate::git::{Git, Surroundings};
use crate::operation::Context;
use crate::planning;
use crate::releasing::is_proposal;
use boltffi::{error, export};
use sendforth_core::config::Config;
use sendforth_core::plan::{self, Plan};
use std::path::{Path, PathBuf};

/// Why a call failed, in words.
#[error]
#[derive(Clone, Debug)]
pub enum Failure {
    /// The operation refused or could not finish.
    Failed {
        /// The reason, and what to do about it.
        message: String,
    },
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed { message: format!("{error:#}") }
    }
}

/// Plans the release of the repository that holds `directory`, with the configuration found in it.
#[export]
pub fn plan(directory: String) -> Result<Plan, Failure> {
    let context = Context { directory: Some(PathBuf::from(directory)), ..Context::default() };
    Ok(planning::make(&context)?)
}

/// Plans the release of the repository that holds `directory` with `config` in place of the configuration found in it.
#[export]
pub fn plan_with(directory: String, config: Config) -> Result<Plan, Failure> {
    let planned = || -> anyhow::Result<Plan> {
        let git = Git::open(Path::new(&directory))?;
        let mut plan = plan::plan(&git.repository("HEAD", &config, &Surroundings::read()?)?, &config)?;
        if is_proposal(&git, &plan)? {
            plan.propose();
        }
        Ok(plan)
    };
    Ok(planned()?)
}
