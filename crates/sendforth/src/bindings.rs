//! What other languages call.

use crate::git::{Git, Surroundings};
use crate::operation::Context;
use crate::{cli, library, planning};
use boltffi::{error, export};
use sendforth_core::config::Config;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;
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
        let mut repository = git.repository("HEAD", &config, &Surroundings::read()?)?;
        planning::complete(&git, &mut repository, &config, Purpose::Release)
    };
    Ok(planned()?)
}

/// Runs any operation. `input` is a JSON object of the operation's own fields and of `directory`, `config` and `dry_run`; the result is the operation's output as JSON.
#[export]
pub fn call(operation: String, input: String) -> Result<String, Failure> {
    Ok(library::run(&operation, &input)?.value.to_string())
}

/// Runs an operation as the command line does, with the arguments that follow `sendforth` there, and returns what the command would print.
#[export]
pub fn command(arguments: Vec<String>) -> Result<String, Failure> {
    Ok(cli::capture(&arguments)?)
}
