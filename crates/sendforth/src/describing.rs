//! The operation that writes a change file.

use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use sendforth_core::change_file::{self, ChangeFile, DIRECTORY};
use sendforth_core::config::Level;
use sendforth_core::packages::{Packages, affected};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, IsTerminal as _, Write};

/// The most characters that a file or a branch is named with.
const LONGEST_NAME: usize = 50;

/// What an empty change file holds.
const EMPTY: &str = "---\n---\n";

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
    /// What changed, in one line for the release notes. Left out in a terminal to answer prompts instead.
    #[serde(default)]
    summary: Option<String>,
    /// Write an empty change file, which says that the change needs no release note.
    #[arg(long, conflicts_with_all = ["summary", "packages", "bump", "kind", "details", "base"])]
    #[serde(default)]
    empty: bool,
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
    /// The branch or commit to compare with when pre-selecting affected packages in interactive mode.
    #[arg(long, value_name = "REVISION")]
    #[serde(default)]
    base: Option<String>,
}

/// The answers collected interactively for a change file.
#[derive(Debug, PartialEq, Eq)]
struct Prompted {
    packages: Vec<String>,
    bump: Option<ChangeBump>,
    summary: String,
    details: Option<String>,
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = String::new();
    let bytes = reader.read_line(&mut line)?;
    Ok((bytes > 0).then(|| line.trim_end_matches(['\n', '\r']).to_owned()))
}

fn prompt_change(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    known: &Packages,
    preselected: &[String],
    input: &ChangeInput,
) -> Result<Prompted> {
    let names: Vec<&str> = known.ordered.iter().map(|package| package.id.as_str()).chain(known.groups.keys().map(String::as_str)).collect();
    let packages = match (input.packages.as_slice(), known.ordered.as_slice()) {
        ([], [only]) => vec![only.id.clone()],
        ([], _) => {
            writeln!(writer, "Packages:")?;
            for (index, name) in names.iter().enumerate() {
                let mark = if preselected.iter().any(|item| item == name) { "*" } else { " " };
                writeln!(writer, "  {}. [{mark}] {name}", index + 1)?;
            }
            let prompt = if preselected.is_empty() {
                "Packages (comma-separated numbers or names): ".to_owned()
            } else {
                format!("Packages [{}] (comma-separated numbers or names): ", preselected.join(", "))
            };
            loop {
                write!(writer, "{prompt}")?;
                writer.flush()?;
                let line = read_line(reader)?.context("input ended before packages were chosen")?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    if !preselected.is_empty() {
                        break preselected.to_vec();
                    }
                    writeln!(writer, "Choose at least one package.")?;
                    continue;
                }
                let mut chosen = Vec::new();
                let mut bad = None;
                for token in trimmed.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    let resolved = token
                        .parse::<usize>()
                        .ok()
                        .and_then(|number| number.checked_sub(1).and_then(|index| names.get(index).copied()))
                        .or_else(|| names.iter().copied().find(|name| *name == token));
                    match resolved {
                        Some(name) => {
                            if !chosen.iter().any(|item: &String| item == name) {
                                chosen.push(name.to_owned());
                            }
                        }
                        None => {
                            bad = Some(token.to_owned());
                            break;
                        }
                    }
                }
                if let Some(token) = bad {
                    writeln!(writer, "`{token}` is neither a package nor a group of this repository.")?;
                    continue;
                }
                if chosen.is_empty() {
                    writeln!(writer, "Choose at least one package.")?;
                    continue;
                }
                break chosen;
            }
        }
        (given, _) => given.to_vec(),
    };
    if let Some(name) = packages.iter().find(|name| !names.contains(&name.as_str())) {
        bail!("`{name}` is neither a package nor a group of this repository");
    }
    let bump = match input.bump {
        Some(bump) => Some(bump),
        None => loop {
            write!(writer, "Bump (patch/minor/major/none) [patch]: ")?;
            writer.flush()?;
            let line = read_line(reader)?.context("input ended before a bump level was chosen")?;
            match line.trim().to_ascii_lowercase().as_str() {
                "" | "patch" => break Some(ChangeBump::Patch),
                "minor" => break Some(ChangeBump::Minor),
                "major" => break Some(ChangeBump::Major),
                "none" => break Some(ChangeBump::None),
                other => writeln!(writer, "`{other}` is not one of patch, minor, major or none.")?,
            }
        },
    };
    let summary = loop {
        write!(writer, "Summary: ")?;
        writer.flush()?;
        let line = read_line(reader)?.context("input ended before a summary was given")?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            writeln!(writer, "Summary cannot be empty.")?;
            continue;
        }
        break trimmed.to_owned();
    };
    let details = match &input.details {
        Some(details) => Some(details.trim().to_owned()).filter(|text| !text.is_empty()),
        None => {
            write!(writer, "Details (optional, blank to skip): ")?;
            writer.flush()?;
            let line = read_line(reader)?.unwrap_or_default();
            let trimmed = line.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    };
    Ok(Prompted { packages, bump, summary, details })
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

/// The first unused change-file path in `.changeset` named after `stem`.
fn free_path(git: &Git, stem: &str) -> Result<String> {
    let mut names = std::iter::once(format!("{DIRECTORY}/{stem}.md")).chain((2..).map(|number| format!("{DIRECTORY}/{stem}-{number}.md")));
    names.find(|name| !git.directory().join(name).exists()).context("there is no free name for the file")
}

/// Writes `text` to `path` in `git`, honouring `context.dry_run`.
fn write_change(context: &Context, git: &Git, path: &str, text: &str) -> Result<Report> {
    let mut report = Report { dry_run: context.dry_run, ..Report::default() };
    report.act(format!("write {path}"), || {
        std::fs::create_dir_all(git.directory().join(DIRECTORY))?;
        Ok(std::fs::write(git.directory().join(path), text)?)
    })?;
    Ok(report)
}

impl Operation for Change {
    const NAME: &'static str = "change";
    const ABOUT: &'static str = "Write a change file, which says what the next release has to say";
    const EFFECT: Effect = Effect::Local;
    type Input = ChangeInput;
    type Output = Report;

    fn run(input: ChangeInput, context: &Context) -> Result<Report> {
        if input.empty {
            ensure!(
                input.summary.is_none()
                    && input.packages.is_empty()
                    && input.bump.is_none()
                    && input.kind.is_none()
                    && input.details.is_none()
                    && input.base.is_none(),
                "`--empty` takes no summary, package, bump, type, details or base"
            );
            let (git, loaded) = context.open()?;
            ensure!(loaded.config.change_files.enabled, "`change_files.enabled` is off, so nothing would read the file");
            let path = free_path(&git, "empty")?;
            return write_change(context, &git, &path, EMPTY);
        }
        let (repository, loaded) = context.read("HEAD")?;
        ensure!(loaded.config.change_files.enabled, "`change_files.enabled` is off, so nothing would read the file");
        let known = Packages::find(&loaded.config, &repository.name, &repository.files)?;
        let names: Vec<&String> = known.ordered.iter().map(|package| &package.id).chain(known.groups.keys()).collect();
        let git = context.git()?;
        let (packages, bump, summary, details) = match input.summary.clone() {
            Some(summary) => {
                let packages = match (input.packages.as_slice(), known.ordered.as_slice()) {
                    ([], [only]) => vec![only.id.clone()],
                    ([], _) => {
                        bail!(
                            "say with `--package` what it changes: {}",
                            names.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", ")
                        )
                    }
                    (given, _) => given.to_vec(),
                };
                if let Some(name) = packages.iter().find(|name| !names.contains(name)) {
                    bail!("`{name}` is neither a package nor a group of this repository");
                }
                let summary = summary.trim().to_owned();
                ensure!(!summary.is_empty() && !summary.contains('\n'), "the summary is one line, and `--details` holds the rest");
                let bump = input.bump.map(Level::from).or(if input.kind.is_none() { Some(Level::Patch) } else { None });
                let details = input.details.map(|details| details.trim().to_owned()).filter(|details| !details.is_empty());
                (packages, bump, summary, details)
            }
            None => {
                if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
                    bail!("give a summary, pass `--empty`, or run in a terminal for interactive prompts");
                }
                let changed = if let Some(base) = &input.base {
                    git.ensure_whole()?;
                    git.changed_since(base, "HEAD")?
                } else {
                    git.changed()?
                };
                let preselected: Vec<String> = if changed.is_empty() {
                    Vec::new()
                } else {
                    affected(&loaded.config, &repository.name, &repository.files, &changed)?
                        .into_iter()
                        .map(|found| found.package)
                        .filter(|id| known.ordered.iter().any(|package| package.id == *id))
                        .collect()
                };
                let stdin = std::io::stdin();
                let mut reader = stdin.lock();
                let stdout = std::io::stdout();
                let mut writer = stdout.lock();
                let prompted = prompt_change(&mut reader, &mut writer, &known, &preselected, &input)?;
                let bump = prompted.bump.map(Level::from);
                (prompted.packages, bump, prompted.summary, prompted.details)
            }
        };
        let effect = change_file::Effect { bump, kind: input.kind, ..change_file::Effect::default() };
        let change = ChangeFile {
            targets: packages.into_iter().map(|name| (name, effect.clone())).collect(),
            summary,
            details,
        };
        let text = change_file::write(&change)?;
        let slug = slug(&change.summary);
        ensure!(!slug.is_empty(), "the summary has no letter or digit to name the file with");
        let path = free_path(&git, &slug)?;
        write_change(context, &git, &path, &text)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a failed step in a fixture is a failed test")]
mod tests {
    use super::{Change, ChangeBump, ChangeInput, DIRECTORY, EMPTY, Prompted, prompt_change, slug};
    use crate::operation::{Context, Operation as _};
    use sendforth_core::config::Config;
    use sendforth_core::manifest::Files;
    use sendforth_core::packages::Packages;
    use std::io::Cursor;
    use std::process::Command;

    fn repository() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"];
        for arguments in
            [&["init", "--quiet", "--initial-branch=main"][..], &["commit", "--quiet", "--allow-empty", "--message=feat: start"]]
        {
            let output = Command::new("git").arg("-C").arg(directory.path()).args(identity).args(arguments).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        directory
    }

    fn sample_packages(entries: &[(&str, &str)]) -> Packages {
        let mut files = Files::new();
        for (path, text) in entries {
            files.insert((*path).to_owned(), Some((*text).to_owned()));
        }
        Packages::find(&Config::default(), "demo", &files).unwrap()
    }

    fn blank_input() -> ChangeInput {
        ChangeInput { summary: None, empty: false, packages: Vec::new(), bump: None, kind: None, details: None, base: None }
    }

    #[test]
    fn a_name_holds_whole_words_and_nothing_that_a_shell_or_git_reads() {
        assert_eq!(slug("Rotate `signing` keys: v2!"), "rotate-signing-keys-v2");
        assert_eq!(slug("..a//b~c^d:e"), "a-b-c-d-e");
        assert_eq!(slug("one two three four five six seven eight nine ten eleven"), "one-two-three-four-five-six-seven-eight-nine-ten");
        assert_eq!(slug(&"x".repeat(80)).len(), 50);
    }

    #[test]
    fn empty_writes_numbered_empty_change_files() {
        let directory = repository();
        let context = Context { directory: Some(directory.path().to_owned()), ..Context::default() };
        let empty = ChangeInput { empty: true, ..blank_input() };
        Change::run(empty.clone(), &context).unwrap();
        Change::run(empty.clone(), &context).unwrap();
        Change::run(empty, &context).unwrap();
        for name in ["empty.md", "empty-2.md", "empty-3.md"] {
            assert_eq!(std::fs::read_to_string(directory.path().join(DIRECTORY).join(name)).unwrap(), EMPTY);
        }
    }

    #[test]
    fn empty_rejects_summary_and_other_fields() {
        let command = crate::cli::command();
        assert!(command.clone().try_get_matches_from(["sendforth", "change", "--empty"]).is_ok());
        assert!(command.clone().try_get_matches_from(["sendforth", "change", "One line"]).is_ok());
        assert!(command.clone().try_get_matches_from(["sendforth", "change"]).is_ok());
        for rejected in [
            &["sendforth", "change", "--empty", "One line"][..],
            &["sendforth", "change", "--empty", "--package", "a"],
            &["sendforth", "change", "--empty", "--bump", "patch"],
            &["sendforth", "change", "--empty", "--type", "feat"],
            &["sendforth", "change", "--empty", "--details", "More"],
            &["sendforth", "change", "--empty", "--base", "main"],
        ] {
            assert!(command.clone().try_get_matches_from(rejected).is_err(), "{rejected:?}");
        }

        let directory = repository();
        let context = Context { directory: Some(directory.path().to_owned()), ..Context::default() };
        let base = ChangeInput { empty: true, ..blank_input() };
        for input in [
            ChangeInput { summary: Some("One line".to_owned()), ..base.clone() },
            ChangeInput { packages: vec!["a".to_owned()], ..base.clone() },
            ChangeInput { bump: Some(ChangeBump::Patch), ..base.clone() },
            ChangeInput { kind: Some("feat".to_owned()), ..base.clone() },
            ChangeInput { details: Some("More".to_owned()), ..base.clone() },
            ChangeInput { base: Some("main".to_owned()), ..base },
        ] {
            assert!(Change::run(input, &context).unwrap_err().to_string().contains("`--empty` takes no"));
        }
    }

    #[test]
    fn prompts_select_the_only_package_and_default_to_patch() {
        let packages = sample_packages(&[("Cargo.toml", "[package]\nname = 'only'\nversion = '0.1.0'\n")]);
        let mut reader = Cursor::new("\nRead empty input\n\n");
        let mut output = Vec::new();
        let prompted = prompt_change(&mut reader, &mut output, &packages, &[], &blank_input()).unwrap();
        assert_eq!(
            prompted,
            Prompted {
                packages: vec!["only".to_owned()],
                bump: Some(ChangeBump::Patch),
                summary: "Read empty input".to_owned(),
                details: None,
            }
        );
    }

    #[test]
    fn prompts_accept_preselected_affected_packages_and_custom_choices() {
        let packages = sample_packages(&[
            ("Cargo.toml", "[workspace]\nmembers = ['a', 'b']\n"),
            ("a/Cargo.toml", "[package]\nname = 'alpha'\nversion = '0.1.0'\n"),
            ("b/Cargo.toml", "[package]\nname = 'beta'\nversion = '0.1.0'\n"),
        ]);
        let preselected = vec!["alpha".to_owned()];
        let mut reader = Cursor::new("\nminor\nAdd flag\nMore context\n");
        let mut output = Vec::new();
        let prompted = prompt_change(&mut reader, &mut output, &packages, &preselected, &blank_input()).unwrap();
        assert_eq!(
            prompted,
            Prompted {
                packages: vec!["alpha".to_owned()],
                bump: Some(ChangeBump::Minor),
                summary: "Add flag".to_owned(),
                details: Some("More context".to_owned()),
            }
        );
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("1. [*] alpha") && text.contains("2. [ ] beta"), "{text}");

        let mut reader = Cursor::new("bad\n2,alpha\nloud\nmajor\n\nBreak API\n\n");
        let mut output = Vec::new();
        let prompted = prompt_change(&mut reader, &mut output, &packages, &[], &blank_input()).unwrap();
        assert_eq!(
            prompted,
            Prompted {
                packages: vec!["beta".to_owned(), "alpha".to_owned()],
                bump: Some(ChangeBump::Major),
                summary: "Break API".to_owned(),
                details: None,
            }
        );
    }

    #[test]
    fn prompts_fail_cleanly_on_end_of_input() {
        let packages = sample_packages(&[("Cargo.toml", "[package]\nname = 'only'\nversion = '0.1.0'\n")]);
        let mut reader = Cursor::new("patch\n");
        let mut output = Vec::new();
        let error = prompt_change(&mut reader, &mut output, &packages, &[], &blank_input()).unwrap_err();
        assert!(error.to_string().contains("summary"), "{error}");
    }

    #[test]
    fn omitting_summary_outside_a_terminal_fails() {
        let directory = repository();
        let context = Context { directory: Some(directory.path().to_owned()), ..Context::default() };
        let error = Change::run(blank_input(), &context).unwrap_err();
        assert!(error.to_string().contains("give a summary"), "{error}");
    }
}
