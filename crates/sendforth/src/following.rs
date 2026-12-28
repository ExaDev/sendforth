//! The operation that follows a commit through CI.

use crate::forge::place::locate;
use crate::forge::{CiJob, CiState, open};
use crate::operation::{Context, Effect, Operation};
use anyhow::{Context as _, Result};
use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};

/// Shows CI jobs.
#[derive(Debug)]
pub struct Status;

/// What `status` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusInput {
    /// The commit, tag or branch to look at.
    #[arg(default_value = "HEAD")]
    #[serde(default = "head")]
    revision: String,
}

fn head() -> String {
    "HEAD".to_owned()
}

/// Where the CI jobs of a commit are.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Progress {
    /// The commit.
    commit: String,
    /// Whether no job is waiting or running any more.
    settled: bool,
    /// Its jobs.
    jobs: Vec<CiJob>,
}

impl Operation for Status {
    const NAME: &'static str = "status";
    const ABOUT: &'static str = "Show how far a commit's CI jobs are";
    const EFFECT: Effect = Effect::Read;
    type Input = StatusInput;
    type Output = Progress;

    fn run(input: StatusInput, context: &Context) -> Result<Progress> {
        let (git, loaded) = context.open()?;
        let commit = git.commit_of(&input.revision).with_context(|| format!("`{}` names no commit", input.revision))?;
        let url = git.address().context("the repository has no remote named `origin` on a forge")?;
        let (kind, url) = locate(&loaded.config.forge, &url)?;
        let jobs = open(kind, &url, &loaded.config.forge)?.jobs(&commit)?;
        Ok(Progress { commit, settled: jobs.iter().all(|job| !matches!(job.state, CiState::Waiting | CiState::Running)), jobs })
    }

    fn passed(output: &Progress) -> bool {
        output.jobs.iter().all(|job| job.state != CiState::Failed)
    }
}

impl Display for Progress {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.jobs.is_empty() {
            return writeln!(formatter, "No CI job for {}.", self.commit);
        }
        self.jobs.iter().try_for_each(|job| {
            let state = match job.state {
                CiState::Waiting => "waiting",
                CiState::Running => "running",
                CiState::Passed => "passed",
                CiState::Failed => "failed",
                CiState::Skipped => "skipped",
            };
            writeln!(formatter, "{state:<8} {} / {}", job.workflow, job.name)
        })
    }
}
