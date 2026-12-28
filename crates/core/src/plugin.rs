//! What sendforth and a plugin say to each other.
//!
//! A plugin is a program that sendforth starts once for each call, with one [`Request`] as JSON on its standard input. It writes one answer as JSON to its standard output, whose type depends on the call, and ends with status 0. What it has to say to a person goes to its standard error.
//!
//! A call comes again whenever a step of a release does, so a plugin looks at what exists before it changes anything.

use crate::plan::Plan;
use crate::version::Bump;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The version of what they say. It goes up when a plugin written for the version before would misread a request, or when an answer that was right before is refused. A new field in a request changes nothing for a plugin, which ignores the fields it does not know.
pub const PROTOCOL: u32 = 1;

/// The settings that a plugin defines for itself, as the configuration holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct PluginOptions(Map<String, Value>);

impl PluginOptions {
    /// Whether there is none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<PluginOptions> for Map<String, Value> {
    fn from(options: PluginOptions) -> Self {
        options.0
    }
}

impl From<Map<String, Value>> for PluginOptions {
    fn from(options: Map<String, Value>) -> Self {
        Self(options)
    }
}

/// A step of a release that a plugin can take part in.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PluginStep {
    /// The versions are worked out.
    Plan,
    /// They are written into the working tree.
    Prepare,
    /// One target is compiled.
    Build,
    /// The tags are pushed and the releases drafted. A nightly has no such step for plugins.
    Release,
    /// Files are attached to the releases.
    Upload,
    /// Packages go to a registry, which those of a nightly do not.
    Publish,
    /// The releases are made public. A nightly has no such step for plugins.
    Finalise,
    /// A step failed.
    Failure,
}

/// A plugin of a plan, in the order of the configuration's `plugins`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Participant {
    /// The name it gave itself.
    pub name: String,
    /// The steps it takes part in.
    pub steps: Vec<PluginStep>,
}

/// What sendforth asks of a plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Request {
    /// The version of the protocol.
    pub protocol: u32,
    /// Whether to change nothing and only say what would be done. It always holds for `describe` and `plan`.
    pub dry_run: bool,
    /// The plugin's own settings from the configuration.
    pub options: PluginOptions,
    /// The call.
    #[serde(flatten)]
    pub call: Call,
}

/// The calls, each with what it is about. The plugin runs in the repository's root, or for `publish` in the directory that `sendforth publish` runs in, which need not be a checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "call", rename_all = "kebab-case")]
pub enum Call {
    /// Say who you are and which steps you take part in. The answer is a [`Description`].
    Describe,
    /// Look at what is about to be released, or built between releases when the plan's `purpose` says so. The answer is a [`PlanAnswer`].
    Plan {
        /// The plan as it is without what plugins ask for.
        plan: Box<Plan>,
    },
    /// The new versions are in the working tree. The answer is a [`FilesAnswer`] with the files you changed, from the repository's root.
    Prepare {
        /// The plan.
        plan: Box<Plan>,
        /// The tags whose versions were written.
        tags: Vec<String>,
    },
    /// One target was compiled. The answer is a [`FilesAnswer`] with the files you wrote into `output`, by their paths in it.
    Build {
        /// The plan.
        plan: Box<Plan>,
        /// The build's name in the configuration.
        build: String,
        /// Its Rust target triple.
        target: String,
        /// The absolute path of the directory whose files are attached to the release later.
        output: String,
    },
    /// The tags are pushed and the releases are drafted. The answer is a [`StepAnswer`].
    Release {
        /// The plan.
        plan: Box<Plan>,
    },
    /// Files were attached to the releases. The answer is a [`StepAnswer`].
    Upload {
        /// The plan.
        plan: Box<Plan>,
        /// The absolute paths of the files.
        files: Vec<String>,
    },
    /// `sendforth publish plugins` runs. The answer is a [`StepAnswer`].
    Publish {
        /// The plan.
        plan: Box<Plan>,
        /// The absolute paths of the packages.
        files: Vec<String>,
    },
    /// The releases are public, and the `released` hooks have run. What must stop a release from becoming public is a `before_public` hook. The answer is a [`StepAnswer`].
    Finalise {
        /// The plan.
        plan: Box<Plan>,
    },
    /// `release`, `upload`, `image`, `finalise`, `deliver`, `announce`, `tap` or `publish plugins` failed. A failed upload to one of sendforth's own registries is not reported, because no plugin starts in a job that may publish there, and nor is a failed `sign`, whose job holds the keys. The answer is a [`StepAnswer`].
    Failure {
        /// The plan.
        plan: Box<Plan>,
        /// The operation that failed.
        step: String,
        /// Why.
        error: String,
    },
}

/// Who a plugin is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Description {
    /// The version of the protocol that it speaks.
    pub protocol: u32,
    /// Its name, for messages.
    pub name: String,
    /// The steps it takes part in. It gets no other call.
    pub steps: Vec<PluginStep>,
}

/// What a plugin makes of a plan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PlanAnswer {
    /// Why nothing may be released. The plan fails with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refuse: Option<String>,
    /// Packages to release with at least a given bump.
    pub bumps: Vec<BumpRequest>,
    /// Markdown to add to the notes of a package's release.
    pub notes: Vec<AddedNotes>,
    /// What a person should know before going ahead.
    pub warnings: Vec<String>,
}

/// A package that a plugin wants to release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BumpRequest {
    /// The package's id.
    pub package: String,
    /// The bump, which only counts when it is larger than the one that the package has.
    pub bump: Bump,
    /// Why.
    pub reason: String,
}

/// Something to add to a package's notes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddedNotes {
    /// The package's id.
    pub package: String,
    /// The text, which goes below the sections.
    pub markdown: String,
}

/// What a plugin did in a step.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct StepAnswer {
    /// Each thing, in order.
    pub steps: Vec<Step>,
    /// What a person should know or still has to do.
    pub notes: Vec<String>,
}

/// What a plugin did in a step that makes files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FilesAnswer {
    /// The files. In a dry run, those that it would write.
    pub files: Vec<String>,
    /// Each thing, in order.
    pub steps: Vec<Step>,
    /// What a person should know or still has to do.
    pub notes: Vec<String>,
}

impl From<StepAnswer> for FilesAnswer {
    fn from(answer: StepAnswer) -> Self {
        Self { files: Vec::new(), steps: answer.steps, notes: answer.notes }
    }
}

/// One thing that a step did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// What it is, as `push the tag v1.0.0`.
    pub action: String,
    /// What became of it.
    pub outcome: StepOutcome,
}

/// What became of one thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StepOutcome {
    /// It was done now.
    Done,
    /// It had been done before.
    Already,
    /// It would be done without `--dry-run`.
    Planned,
}

/// The whole protocol: the request, and the answer to each call by the call's name.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Protocol {
    /// What a plugin reads.
    pub request: Request,
    /// What it writes.
    pub answers: Answers,
}

/// The answer to each call.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub struct Answers {
    /// To `describe`.
    pub describe: Description,
    /// To `plan`.
    pub plan: PlanAnswer,
    /// To `prepare`.
    pub prepare: FilesAnswer,
    /// To `build`.
    pub build: FilesAnswer,
    /// To `release`.
    pub release: StepAnswer,
    /// To `upload`.
    pub upload: StepAnswer,
    /// To `publish`.
    pub publish: StepAnswer,
    /// To `finalise`.
    pub finalise: StepAnswer,
    /// To `failure`.
    pub failure: StepAnswer,
}
