//! The operations that find problems before a release does.

use crate::configuration;
use crate::credentials;
use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::planning::Draft;
use anyhow::{Context as _, Result, ensure};
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use sendforth_core::buildable;
use sendforth_core::commit::Parser;
use sendforth_core::config::Config;
use sendforth_core::filter;
use sendforth_core::packages::Package;
use sendforth_core::plan::Plan;
use sendforth_core::plugin::Protocol;
use sendforth_core::publishable::{go_versions, obstacles};
use sendforth_core::tap::{TapError, assumed_assets, deliveries};
use sendforth_core::template::TemplateData;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;

/// Takes nothing.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NoInput {}

/// What a check found.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Findings {
    /// What was checked.
    checked: Vec<String>,
    /// What would make a release fail or go wrong. The check passes when there is none.
    problems: Vec<Problem>,
    /// What a person should know, although nothing is wrong.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

/// One problem.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Problem {
    /// What has the problem: a file, a commit or a package.
    subject: String,
    /// What is wrong, and what to do about it.
    message: String,
}

impl Findings {
    fn passed(&self) -> bool {
        self.problems.is_empty()
    }
}

impl Display for Findings {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.problems.iter().try_for_each(|problem| writeln!(formatter, "{}: {}", problem.subject, problem.message))?;
        self.notes.iter().try_for_each(|note| writeln!(formatter, "note: {note}"))?;
        if self.passed() { writeln!(formatter, "No problems in {}.", self.checked.join(", ")) } else { Ok(()) }
    }
}

/// Validates a repository.
#[derive(Debug)]
pub struct Check;

impl Operation for Check {
    const NAME: &'static str = "check";
    const ABOUT: &'static str = "Check the configuration, the manifests and the next release for problems";
    const EFFECT: Effect = Effect::Read;
    type Input = NoInput;
    type Output = Findings;

    fn run(_: NoInput, context: &Context) -> Result<Findings> {
        let mut findings = Findings {
            checked: vec!["the configuration".to_owned(), "the manifests".to_owned(), "the next release".to_owned()],
            problems: Vec::new(),
            notes: Vec::new(),
        };
        match crate::planning::draft(context) {
            Ok(Draft { repository, plan, notes }) => {
                let packages: Vec<&Package> = plan
                    .versions()
                    .map(|release| &release.package)
                    .chain(plan.unchanged.iter().map(|unchanged| &unchanged.package))
                    .collect();
                if let Err(error) = crate::releasing::check_writable(&context.git()?, &plan) {
                    findings.problems.push(Problem { subject: "the new versions".to_owned(), message: format!("{error:#}") });
                }
                let mut obstacles = obstacles(&repository.files, &packages, &plan.config.publish)?;
                obstacles.extend(go_versions(&plan));
                obstacles.extend(buildable::obstacles(&repository.files, &plan));
                findings.problems.extend(obstacles.into_iter().map(|found| Problem { subject: found.file, message: found.problem }));
                findings.problems.extend(taps(&plan));
                findings.problems.extend(plan.warnings.into_iter().map(|message| Problem { subject: "plan".to_owned(), message }));
                findings.notes = notes;
                findings.notes.extend(credentials::absent(&plan.config));
            }
            Err(error) => findings.problems.push(Problem { subject: "plan".to_owned(), message: format!("{error:#}") }),
        }
        Ok(findings)
    }

    fn passed(output: &Findings) -> bool {
        output.passed()
    }
}

/// What would keep the files for package managers from being written once the release is public.
fn taps(plan: &Plan) -> Option<Problem> {
    let written = || {
        let units = plan.units();
        let assets =
            units.iter().map(|unit| Ok((unit.tag, assumed_assets(plan, unit.tag)?))).collect::<Result<BTreeMap<_, _>, TapError>>()?;
        deliveries(plan, &|tag| assets.get(tag).cloned().unwrap_or_default())
    };
    let subject = plan.config_file.clone().unwrap_or_else(|| "taps".to_owned());
    written().err().map(|error| Problem { subject, message: error.to_string() })
}

/// Validates commit messages.
#[derive(Debug)]
pub struct CheckMessage;

/// The messages to check: one text, one file, or a range of commits.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[group(required = true, multiple = false)]
#[serde(default, deny_unknown_fields)]
pub struct MessageInput {
    /// A file that holds one message, as git gives to a `commit-msg` hook.
    file: Option<PathBuf>,
    /// One message.
    #[arg(long)]
    message: Option<String>,
    /// The commits to check, such as `origin/main..HEAD`.
    #[arg(long)]
    range: Option<String>,
}

impl Operation for CheckMessage {
    const NAME: &'static str = "check-message";
    const ABOUT: &'static str = "Check that commit messages are ones a release can be worked out from";
    const EFFECT: Effect = Effect::Read;
    type Input = MessageInput;
    type Output = Findings;

    fn run(input: MessageInput, context: &Context) -> Result<Findings> {
        let (git, loaded) = context.open()?;
        let messages = match (input.file, input.message, input.range) {
            (Some(file), None, None) => {
                let text = std::fs::read_to_string(&file).with_context(|| format!("{} cannot be read", file.display()))?;
                vec![(file.display().to_string(), without_comments(&text))]
            }
            (None, Some(message), None) => vec![("the message".to_owned(), message)],
            (None, None, Some(range)) => in_range(&git, &range)?,
            _ => anyhow::bail!("give one of `file`, `message` and `range`"),
        };
        let parser = Parser::new(&loaded.config.commits)?;
        let mut problems = Vec::new();
        for (subject, message) in &messages {
            problems.extend(problem(&parser, &loaded.config, message)?.map(|message| Problem { subject: subject.clone(), message }));
        }
        Ok(Findings { checked: vec![format!("{} commit message(s)", messages.len())], problems, notes: Vec::new() })
    }

    fn passed(output: &Findings) -> bool {
        output.passed()
    }
}

/// A message file without the comments and the diff that git puts in it for the author to read.
fn without_comments(text: &str) -> String {
    let lines = text.lines().take_while(|line| !line.starts_with("# ------------------------ >8 ------------------------"));
    lines.filter(|line| !line.starts_with('#')).collect::<Vec<_>>().join("\n")
}

/// The messages of the commits in `range`, except merges.
fn in_range(git: &Git, range: &str) -> Result<Vec<(String, String)>> {
    ensure!(range.contains(".."), "`{range}` is not a range of commits, such as `origin/main..HEAD`");
    let output = String::from_utf8(git.run(["log", "--no-merges", "-z", "--format=%h%n%B", "--end-of-options", range], &[])?)?;
    Ok(output.split('\0').filter_map(|entry| entry.split_once('\n')).map(|(id, message)| (id.to_owned(), message.to_owned())).collect())
}

/// What is wrong with a message, or `None`.
pub(crate) fn problem(parser: &Parser, config: &Config, message: &str) -> Result<Option<String>> {
    let header = message.trim_start().lines().next().unwrap_or_default();
    if header.starts_with("Merge ") {
        return Ok(None);
    }
    let Some(parsed) = parser.parse(message) else {
        return Ok(Some(format!("`{header}` is not a conventional commit header, such as `fix(parser): accept empty input`")));
    };
    let settings = &config.commits;
    if !settings.types.is_empty() && !settings.types.iter().any(|kind| kind.eq_ignore_ascii_case(&parsed.kind)) {
        return Ok(Some(format!("the type `{}` is not one of {}", parsed.kind, settings.types.join(", "))));
    }
    let allowed = filter::globs(settings.scopes.iter().map(String::as_str))?;
    Ok(parsed
        .scope
        .filter(|scope| !settings.scopes.is_empty() && !allowed.is_match(scope))
        .map(|scope| format!("the scope `{scope}` is not one of {}", settings.scopes.join(", "))))
}

/// Shows the configuration.
#[derive(Debug)]
pub struct Resolve;

/// The configuration in force.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Resolved {
    /// The file it was found in, or `standard input`. Absent when there is none.
    file: Option<String>,
    /// The files that also hold a configuration and were ignored.
    ignored: Vec<String>,
    /// The configuration, with everything it extends merged in and every default filled in.
    config: Config,
}

impl Operation for Resolve {
    const NAME: &'static str = "config";
    const ABOUT: &'static str = "Show the configuration in force and where it comes from";
    const EFFECT: Effect = Effect::Read;
    type Input = NoInput;
    type Output = Resolved;

    fn run(_: NoInput, context: &Context) -> Result<Resolved> {
        let (_, loaded) = context.open()?;
        Ok(Resolved { file: loaded.file, ignored: loaded.ignored, config: loaded.config })
    }
}

impl Display for Resolved {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "# {}", self.file.as_deref().unwrap_or("no configuration found; these are the defaults"))?;
        formatter.write_str(&toml::to_string(&self.config).map_err(|_| fmt::Error)?)
    }
}

/// Shows a schema.
#[derive(Debug)]
pub struct ShowSchema;

/// What a schema can describe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Described {
    /// The configuration file.
    #[default]
    Configuration,
    /// The plan file.
    Plan,
    /// What a plugin reads, and what it answers to each call.
    Plugin,
    /// What a template of the notes or the changelog can use.
    Template,
}

/// What `schema` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SchemaInput {
    /// What to describe.
    #[arg(value_enum, default_value_t)]
    of: Described,
}

/// A JSON Schema.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct JsonSchemaDocument(Map<String, Value>);

impl Operation for ShowSchema {
    const NAME: &'static str = "schema";
    const ABOUT: &'static str = "Print the JSON Schema of the configuration, a plan, a plugin or a template";
    const EFFECT: Effect = Effect::Read;
    type Input = SchemaInput;
    type Output = JsonSchemaDocument;

    fn run(input: SchemaInput, _: &Context) -> Result<JsonSchemaDocument> {
        let schema = match input.of {
            Described::Configuration => configuration::schema(),
            Described::Plan => configuration::schema_of::<Plan>(),
            Described::Plugin => configuration::schema_of::<Protocol>(),
            Described::Template => configuration::schema_of::<TemplateData>(),
        };
        Ok(JsonSchemaDocument(schema.as_object().cloned().context("the schema is not an object")?))
    }
}

impl Display for JsonSchemaDocument {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "{:#}", Value::Object(self.0.clone()))
    }
}
