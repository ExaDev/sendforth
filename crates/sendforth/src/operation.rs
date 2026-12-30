//! The operations, each defined once. The command line, the MCP server, the terminal interface and the C entry point are all made from [`ALL`].

use crate::configuration::{self, Loaded, Source};
use crate::git::{Git, Surroundings};
use anyhow::{Context as _, Result};
use clap::{ArgMatches, Args, Command, FromArgMatches as _};
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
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
    /// A branch on this machine and an issue in its tracker, which releases nothing.
    Issue,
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

impl Definition {
    /// Whether the operation carries out a plan that another one made.
    #[must_use]
    pub fn takes_plan(&self) -> bool {
        (self.input_schema)().get("properties").and_then(|properties| properties.get("plan")).is_some()
    }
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
    define::<crate::affecting::FindAffected>(),
    define::<crate::describing::Change>(),
    define::<crate::versioning::SetVersion>(),
    define::<crate::releasing::Prepare>(),
    define::<crate::building::MakeBuild>(),
    define::<crate::packing::Pack>(),
    define::<crate::scripting::WriteInstallScripts>(),
    define::<crate::signing::Sign>(),
    define::<crate::releasing::MakeRelease>(),
    define::<crate::assets::Upload>(),
    define::<crate::images::MakeImages>(),
    define::<crate::assets::Finalise>(),
    define::<crate::registry::Publish>(),
    define::<crate::delivering::Deliver>(),
    define::<crate::tapping::Tap>(),
    define::<crate::updating::MakeUpdates>(),
    define::<crate::announcing::Announce>(),
    define::<crate::backfilling::Backfill>(),
    define::<crate::following::Status>(),
    define::<crate::tracking::ListIssues>(),
    define::<crate::tracking::Start>(),
    define::<crate::tracking::Move>(),
    define::<crate::converting::Init>(),
    define::<crate::skill::WriteSkill>(),
    define::<crate::checking::Check>(),
    define::<crate::checking::CheckChanges>(),
    define::<crate::checking::CheckMessage>(),
    define::<crate::checking::Resolve>(),
    define::<crate::checking::ShowSchema>(),
];

/// What a call by name takes besides the operation's own input, each with its type and what it is for.
pub const COMMON: [(&str, &str, &str); 3] = [
    ("directory", "string", "A directory in the repository. The current one when left out."),
    ("config", "string", "The configuration file to use instead of the one that the search finds."),
    ("dry_run", "boolean", "Whether to say what would be done and change nothing."),
];

/// The schema of the input of a call by name: the operation's own, and [`COMMON`].
#[must_use]
pub fn call_schema(operation: &Definition) -> Map<String, Value> {
    let mut schema = (operation.input_schema)().to_value().as_object().cloned().unwrap_or_default();
    // A schema that only refers to another one has no type at the top, and the readers of these want one.
    schema.entry("type").or_insert_with(|| "object".into());
    let properties = schema.entry("properties").or_insert_with(|| json!({}));
    if let Some(properties) = properties.as_object_mut() {
        properties.extend(COMMON.map(|(name, kind, about)| (name.to_owned(), json!({ "type": kind, "description": about }))));
    }
    schema
}

impl Context {
    /// This context with the fields of [`COMMON`] that `input` holds, which are taken out of it.
    ///
    /// # Errors
    ///
    /// Fails when one of them has another type.
    pub fn take(mut self, input: &mut Map<String, Value>) -> Result<Self> {
        let [directory, config, dry_run] = COMMON.map(|(name, ..)| input.remove(name).filter(|value| !value.is_null()));
        if let Some(directory) = directory {
            self.directory = Some(directory.as_str().context("`directory` is not text")?.into());
        }
        if let Some(config) = config {
            self.source = Source::File(config.as_str().context("`config` is not text")?.into());
        }
        if let Some(dry_run) = dry_run {
            self.dry_run = dry_run.as_bool().context("`dry_run` is neither true nor false")?;
        }
        Ok(self)
    }
}

/// The operation with this name.
#[must_use]
pub fn find(name: &str) -> Option<&'static Definition> {
    ALL.iter().find(|definition| definition.name == name)
}
