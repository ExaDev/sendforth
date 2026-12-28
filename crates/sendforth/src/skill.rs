//! The operation that teaches an agent to use sendforth: a skill in the format of <https://agentskills.io/specification>, made from the operations themselves.

use crate::operation::{ALL, Context, Definition, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result};
use clap::{Arg, Args, Command, ValueEnum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use std::path::Path;

/// The skill's name, which its directory has too.
const NAME: &str = "sendforth";

/// The file with every argument, which an agent reads only when it needs one.
const REFERENCE: &str = "references/operations.md";

/// Writes the skill.
#[derive(Debug)]
pub struct WriteSkill;

/// The agents, by where they look for skills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    /// Claude Code, in `.claude/skills`.
    #[default]
    ClaudeCode,
    /// Every agent that follows the agent-skills convention, in `.agents/skills`.
    Any,
}

/// What `skill` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SkillInput {
    /// The agent to write it for, which decides the directory: `claude-code` or `any`.
    #[arg(long, value_enum, default_value_t)]
    agent: Agent,
    /// Write it for every project of this user, and not only for this repository.
    #[arg(long)]
    user: bool,
}

/// What an agent reads to decide whether the skill helps.
#[derive(Serialize)]
struct Frontmatter {
    name: &'static str,
    description: &'static str,
    license: &'static str,
    compatibility: &'static str,
    metadata: Metadata,
}

#[derive(Serialize)]
struct Metadata {
    version: &'static str,
}

/// A piece of Markdown.
enum Block {
    Heading(usize, String),
    Text(String),
    List(Vec<String>),
    Numbered(Vec<String>),
}

struct Page(Vec<Block>);

impl Display for Page {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for (index, block) in self.0.iter().enumerate() {
            if index > 0 {
                writeln!(formatter)?;
            }
            match block {
                Block::Heading(level, text) => writeln!(formatter, "{} {text}", "#".repeat(*level))?,
                Block::Text(text) => writeln!(formatter, "{text}")?,
                Block::List(items) => items.iter().try_for_each(|item| writeln!(formatter, "- {item}"))?,
                Block::Numbered(items) => items.iter().zip(1..).try_for_each(|(item, number)| writeln!(formatter, "{number}. {item}"))?,
            }
        }
        Ok(())
    }
}

const fn changes(operation: &Definition) -> &'static str {
    match operation.effect {
        Effect::Read => "changes nothing",
        Effect::Local => "changes files on this machine",
        Effect::Issue => "changes the branch that is checked out and an issue",
        Effect::Remote => "changes a remote service",
    }
}

/// The skill's first file: what sendforth is for, how to release with it, and what there is.
fn overview() -> Result<String> {
    let frontmatter = Frontmatter {
        name: NAME,
        description: "Releases a repository with the sendforth command: works out versions from commits, tags them, makes GitHub releases with their files, publishes packages, and updates dependencies. Use when asked to plan, check, cut, finish or explain a release, to predict the next version, to write release notes, or to configure sendforth.",
        license: env!("CARGO_PKG_LICENSE"),
        compatibility: "Needs the sendforth program on the path, git, and a clone with the whole history",
        metadata: Metadata { version: env!("CARGO_PKG_VERSION") },
    };
    let text = |text: &str| Block::Text(text.to_owned());
    let heading = |text: &str| Block::Heading(2, text.to_owned());
    let list = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect();
    let operations = ALL.iter().map(|operation| format!("`{}`: {}. It {}.", operation.name, operation.about, changes(operation)));
    let page = Page(vec![
        Block::Heading(1, NAME.to_owned()),
        text(
            "sendforth releases a repository from its commits. A plan says what would be released and why, and every later step carries out that plan and nothing else.",
        ),
        heading("Before you release"),
        Block::Numbered(list(&[
            "Run `sendforth check`. It finds what would make the release fail.",
            "Run `sendforth plan --output plan.json`, and show the user the versions and the reasons.",
            "Run the next step with `--dry-run`, and show the user what it would do.",
            "Wait for the user to agree. A tag, a public release and a published package cannot be taken back.",
        ])),
        heading("Rules"),
        Block::List(list(&[
            "Add `--json` to read the result as data.",
            "Most repositories release from a workflow. Look in `.github/workflows` before you run a step that changes a remote service by hand.",
            "A step that failed can be run again with the same plan. It does only what is still missing.",
            "When a step says that the branch has moved, make a new plan. Never edit a plan file.",
            "Never print a token. sendforth reads credentials from the environment.",
        ])),
        heading("Operations"),
        Block::Text(format!(
            "Run each as `sendforth <name>`. [{REFERENCE}]({REFERENCE}) lists the arguments of each. `sendforth mcp` serves the same operations over the Model Context Protocol."
        )),
        Block::List(operations.collect()),
        heading("Configuration"),
        text(
            "None is needed. `sendforth config` shows the settings in force and the file they come from, `sendforth init` writes a file, and `sendforth schema` prints the JSON Schema that describes every setting.",
        ),
    ]);
    Ok(format!("---\n{}---\n\n{page}", serde_saphyr::to_string(&frontmatter)?))
}

/// One argument, as a person would type it, with what it is for.
fn argument(argument: &Arg) -> String {
    let value = argument.get_value_names().unwrap_or_default().first().map(|name| format!("<{name}>")).unwrap_or_default();
    let takes_value = argument.get_action().takes_values();
    let written = match argument.get_long() {
        Some(long) if takes_value => format!("--{long} {value}"),
        Some(long) => format!("--{long}"),
        None => value,
    };
    let required = if argument.is_required_set() { " Required." } else { "" };
    let about = argument.get_help().map(ToString::to_string).unwrap_or_default();
    let ending = if about.is_empty() || about.ends_with(['.', '?']) { "" } else { "." };
    format!("`{written}`: {about}{ending}{required}")
}

/// Every operation with its arguments.
fn reference() -> String {
    let mut blocks = vec![
        Block::Heading(1, "Operations".to_owned()),
        Block::Text("Every operation also takes `--directory <PATH>`, `--config <FILE>`, `--dry-run` and `--json`.".to_owned()),
    ];
    for operation in ALL {
        let command = (operation.arguments)(Command::new(operation.name));
        let arguments: Vec<String> = command.get_arguments().map(argument).collect();
        blocks.push(Block::Heading(2, operation.name.to_owned()));
        blocks.push(Block::Text(format!("{}. It {}.", operation.about, changes(operation))));
        blocks.push(if arguments.is_empty() {
            Block::Text("It takes no arguments of its own.".to_owned())
        } else {
            Block::List(arguments)
        });
    }
    Page(blocks).to_string()
}

impl Operation for WriteSkill {
    const NAME: &'static str = "skill";
    const ABOUT: &'static str = "Write the skill that teaches an agent to use sendforth";
    const EFFECT: Effect = Effect::Local;
    type Input = SkillInput;
    type Output = Report;

    fn run(input: SkillInput, context: &Context) -> Result<Report> {
        let root = if input.user {
            std::env::home_dir().context("this user has no home directory")?
        } else {
            context.git()?.directory().to_owned()
        };
        let holder = match input.agent {
            Agent::ClaudeCode => ".claude",
            Agent::Any => ".agents",
        };
        let place = root.join(holder).join("skills").join(NAME);
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        for (file, text) in [("SKILL.md", overview()?), (REFERENCE, reference())] {
            write(&mut report, &place.join(file), &text)?;
        }
        Ok(report)
    }
}

fn write(report: &mut Report, path: &Path, text: &str) -> Result<()> {
    let action = format!("write {}", path.display());
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == text) {
        report.already(action);
        return Ok(());
    }
    report.act(action, || {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        Ok(std::fs::write(path, text)?)
    })?;
    Ok(())
}
