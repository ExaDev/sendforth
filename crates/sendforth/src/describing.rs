//! The operation that writes a change file.

use crate::operation::{Context, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use sendforth_core::change_file::{self, ChangeFile, DIRECTORY};
use sendforth_core::config::Level;
use sendforth_core::packages::Packages;
use serde::{Deserialize, Serialize};

/// The most characters that a file or a branch is named with.
const LONGEST_NAME: usize = 50;

/// Writes a change file.
#[derive(Debug)]
pub struct Change;

/// What a change releases, as the command line names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeBump {
    /// Nothing, though the notes of the next release mention it when it has a type.
    None,
    /// A patch version.
    Patch,
    /// A minor version.
    Minor,
    /// A major version.
    Major,
}

impl From<ChangeBump> for Level {
    fn from(bump: ChangeBump) -> Self {
        match bump {
            ChangeBump::None => Self::None,
            ChangeBump::Patch => Self::Patch,
            ChangeBump::Minor => Self::Minor,
            ChangeBump::Major => Self::Major,
        }
    }
}

/// What `change` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeInput {
    /// What changed, in one line for the release notes.
    summary: String,
    /// A package or a group that it changes. Needed only when the repository releases several.
    #[arg(long = "package", id = "packages", value_name = "NAME")]
    #[serde(default)]
    packages: Vec<String>,
    /// What it releases. What the type says when left out, and otherwise a patch version.
    #[arg(long, value_enum)]
    #[serde(default)]
    bump: Option<ChangeBump>,
    /// Its type, which decides the section of the notes as a commit's does.
    #[arg(long = "type", id = "kind", value_name = "TYPE")]
    #[serde(default)]
    kind: Option<String>,
    /// More about it, in Markdown.
    #[arg(long)]
    #[serde(default)]
    details: Option<String>,
}

/// Text as part of a file's or a branch's name: its letters and digits in lower case, and a hyphen for whatever is between them.
pub(crate) fn slug(text: &str) -> String {
    let mut slug = String::new();
    for word in text.split(|character: char| !character.is_alphanumeric()).filter(|word| !word.is_empty()) {
        let word = word.to_lowercase();
        if !slug.is_empty() && slug.chars().count() + word.chars().count() >= LONGEST_NAME {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    slug.chars().take(LONGEST_NAME).collect()
}

impl Operation for Change {
    const NAME: &'static str = "change";
    const ABOUT: &'static str = "Write a change file, which says what the next release has to say";
    const EFFECT: Effect = Effect::Local;
    type Input = ChangeInput;
    type Output = Report;

    fn run(input: ChangeInput, context: &Context) -> Result<Report> {
        let (repository, loaded) = context.read("HEAD")?;
        ensure!(loaded.config.change_files.enabled, "`change_files.enabled` is off, so nothing would read the file");
        let known = Packages::find(&loaded.config, &repository.name, &repository.files)?;
        let names: Vec<&String> = known.ordered.iter().map(|package| &package.id).chain(known.groups.keys()).collect();
        let packages = match (input.packages.as_slice(), known.ordered.as_slice()) {
            ([], [only]) => vec![only.id.clone()],
            ([], _) => {
                bail!("say with `--package` what it changes: {}", names.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", "))
            }
            (given, _) => given.to_vec(),
        };
        if let Some(name) = packages.iter().find(|name| !names.contains(name)) {
            bail!("`{name}` is neither a package nor a group of this repository");
        }
        let summary = input.summary.trim();
        ensure!(!summary.is_empty() && !summary.contains('\n'), "the summary is one line, and `--details` holds the rest");
        let bump = input.bump.map(Level::from).or(if input.kind.is_none() { Some(Level::Patch) } else { None });
        let effect = change_file::Effect { bump, kind: input.kind, ..change_file::Effect::default() };
        let change = ChangeFile {
            targets: packages.into_iter().map(|name| (name, effect.clone())).collect(),
            summary: summary.to_owned(),
            details: input.details.map(|details| details.trim().to_owned()).filter(|details| !details.is_empty()),
        };
        let text = change_file::write(&change)?;
        let git = context.git()?;
        let slug = slug(summary);
        ensure!(!slug.is_empty(), "the summary has no letter or digit to name the file with");
        let names = std::iter::once(format!("{DIRECTORY}/{slug}.md")).chain((2..).map(|number| format!("{DIRECTORY}/{slug}-{number}.md")));
        let mut names = names.filter(|name| !git.directory().join(name).exists());
        let path = names.next().context("there is no free name for the file")?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        report.act(format!("write {path}"), || {
            std::fs::create_dir_all(git.directory().join(DIRECTORY))?;
            Ok(std::fs::write(git.directory().join(&path), text)?)
        })?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::slug;

    #[test]
    fn a_name_holds_whole_words_and_nothing_that_a_shell_or_git_reads() {
        assert_eq!(slug("Rotate `signing` keys: v2!"), "rotate-signing-keys-v2");
        assert_eq!(slug("..a//b~c^d:e"), "a-b-c-d-e");
        assert_eq!(slug("one two three four five six seven eight nine ten eleven"), "one-two-three-four-five-six-seven-eight-nine-ten");
        assert_eq!(slug(&"x".repeat(80)).len(), 50);
    }
}
