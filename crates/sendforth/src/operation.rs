//! The operations, each defined once. The command line, the MCP server, the terminal interface and the C entry point are all made from [`ALL`].

use crate::configuration::{self, Loaded, Source};
use crate::git::{Git, Surroundings};
use anyhow::{Context as _, Result};
use clap::{ArgMatches, Args, Command, FromArgMatches as _};
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt::Display;
use std::path::PathBuf;

/// What an operation can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Effect {
    /// Nothing.
    Read,
    /// Files on this machine.
    Local,
    /// A forge, a registry or another remote service.
    Remote,
}

/// Where an operation runs, which every front end lets the caller choose.
#[derive(Clone, Debug, Default)]
pub struct Context {
    /// A directory in the repository. The current one when absent.
    pub directory: Option<PathBuf>,
    /// Where the configuration comes from.
    pub source: Source,
    /// Whether to say what would be done and change nothing.
    pub dry_run: bool,
}

impl Context {
    /// The repository.
    pub(crate) fn git(&self) -> Result<Git> {
        let directory = self.directory.clone().map_or_else(std::env::current_dir, Ok)?;
        Git::open(&directory)
    }

    /// The repository and its configuration.
    pub(crate) fn open(&self) -> Result<(Git, Loaded)> {
        let git = self.git()?;
        let loaded = configuration::load(git.directory(), &self.source)?;
        Ok((git, loaded))
    }

    /// The repository as it is at `revision`, and its configuration.
    pub(crate) fn read(&self, revision: &str) -> Result<(sendforth_core::plan::Repository, Loaded)> {
        let (git, loaded) = self.open()?;
        let repository = git.repository(revision, &loaded.config, &Surroundings::read()?)?;
        Ok((repository, loaded))
    }
}

/// One thing `sendforth` does.
pub trait Operation {
    /// The name every front end uses.
    const NAME: &'static str;
    /// What it does, in one sentence.
    const ABOUT: &'static str;
    /// What it can change.
    const EFFECT: Effect;
    /// What it takes. Its fields are the command's arguments and the tool's parameters.
    type Input: Args + Serialize + DeserializeOwned + JsonSchema;
    /// What it returns: data, which also displays as text for people.
    type Output: Serialize + JsonSchema + Display;

    /// Does it.
    ///
    /// # Errors
    ///
    /// Fails with a reason that says what to do about it.
    fn run(input: Self::Input, context: &Context) -> Result<Self::Output>;

    /// Whether the output is good news. A check that found a problem did its work and did not pass.
    #[must_use]
    fn passed(_: &Self::Output) -> bool {
        true
    }
}

/// The result of an operation, as data and as text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The data.
    pub value: Value,
    /// The text.
    pub text: String,
    /// Whether it is good news.
    pub passed: bool,
}

/// An operation without its types, so that all of them fit in one table.
#[derive(Clone, Copy, Debug)]
pub struct Definition {
    /// The name every front end uses.
    pub name: &'static str,
    /// What it does, in one sentence.
    pub about: &'static str,
    /// What it can change.
    pub effect: Effect,
    /// Adds the operation's arguments to a command.
    pub arguments: fn(Command) -> Command,
    /// Turns parsed arguments into the operation's input.
    pub input: fn(&ArgMatches) -> Result<Value>,
    /// The schema of the input.
    pub input_schema: fn() -> Schema,
    /// The schema of the output.
    pub output_schema: fn() -> Schema,
    /// Runs the operation.
    pub run: fn(Value, &Context) -> Result<Outcome>,
}

/// The JSON Schema of a type, complete in itself.
fn schema_of<T: JsonSchema>() -> Schema {
    SchemaSettings::draft2020_12().into_generator().into_root_schema_for::<T>()
}

const fn define<O: Operation>() -> Definition {
    Definition {
        name: O::NAME,
        about: O::ABOUT,
        effect: O::EFFECT,
        arguments: |command| O::Input::augment_args(command),
        input: |matches| Ok(serde_json::to_value(O::Input::from_arg_matches(matches)?)?),
        input_schema: schema_of::<O::Input>,
        output_schema: schema_of::<O::Output>,
        run: |input, context| {
            let input = serde_path_to_error::deserialize(input).with_context(|| format!("the input of `{}`", O::NAME))?;
            let output = O::run(input, context)?;
            Ok(Outcome { value: serde_json::to_value(&output)?, text: output.to_string(), passed: O::passed(&output) })
        },
    }
}

/// Every operation.
pub const ALL: &[Definition] = &[
    define::<crate::planning::MakePlan>(),
    define::<crate::planning::Next>(),
    define::<crate::planning::Notes>(),
    define::<crate::planning::Identity>(),
    define::<crate::releasing::Prepare>(),
    define::<crate::building::MakeBuild>(),
    define::<crate::releasing::MakeRelease>(),
    define::<crate::assets::Upload>(),
    define::<crate::assets::Finalise>(),
    define::<crate::tapping::Tap>(),
    define::<crate::following::Status>(),
    define::<crate::converting::Init>(),
    define::<crate::checking::Check>(),
    define::<crate::checking::CheckMessage>(),
    define::<crate::checking::Resolve>(),
    define::<crate::checking::ConfigurationSchema>(),
];

/// The operation with this name.
#[must_use]
pub fn find(name: &str) -> Option<&'static Definition> {
    ALL.iter().find(|definition| definition.name == name)
}
