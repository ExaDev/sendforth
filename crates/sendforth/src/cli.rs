//! The command line, made from the operations, and the commands that open the other front ends.

use crate::configuration::Source;
use crate::operation::{ALL, Context, find};
use anyhow::{Context as _, Result, ensure};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use clap_complete::Shell;
use std::ffi::OsString;
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

/// The whole command.
#[must_use]
pub fn command() -> Command {
    let root = Command::new("sendforth")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Releases a repository: versions from commits, tags, releases on a forge, registries, Homebrew and Scoop")
        .arg(
            Arg::new("directory")
                .long("directory")
                .short('C')
                .global(true)
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .help("Run in this directory instead of the current one"),
        )
        .arg(
            Arg::new("config")
                .long("config")
                .global(true)
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help("Use this configuration instead of searching for one; `-` reads it from standard input"),
        )
        .arg(Arg::new("dry-run").long("dry-run").global(true).action(ArgAction::SetTrue).help("Say what would be done, and change nothing"))
        .arg(Arg::new("json").long("json").global(true).action(ArgAction::SetTrue).help("Print the result as JSON"));
    let shells = Arg::new("shell").required(true).value_parser(value_parser!(Shell)).help("The shell");
    let pages = Arg::new("output").required(true).value_name("DIRECTORY").value_parser(value_parser!(PathBuf)).help("Where to write them");
    let root = root
        .subcommand(Command::new("tui").about("Open the terminal interface, as `sendforth` alone does in a terminal"))
        .subcommand(Command::new("mcp").about("Serve every operation to an agent over the Model Context Protocol"))
        .subcommand(Command::new("completions").about("Print a shell's completion script").arg(shells))
        .subcommand(Command::new("man").about("Write the manual pages").arg(pages));
    ALL.iter().fold(root, |root, operation| {
        // The arguments bring the description of their own type along, so the operation's comes after them.
        root.subcommand((operation.arguments)(Command::new(operation.name)).about(operation.about).long_about(None))
    })
}

/// Runs the command line and returns the exit code: 0 for success, 1 for a failure and 2 for arguments that make no sense.
pub fn main(arguments: impl IntoIterator<Item = OsString>) -> ExitCode {
    let matches = match command().try_get_matches_from(arguments) {
        Ok(matches) => matches,
        Err(error) => {
            // Nothing is left to report to when the terminal is gone.
            error.print().ok();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    match run(&matches) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            writeln!(std::io::stderr(), "error: {error:#}").ok();
            ExitCode::FAILURE
        }
    }
}

/// Runs the chosen operation and says whether it passed.
fn run(matches: &ArgMatches) -> Result<bool> {
    let (name, arguments) = matches.subcommand().unwrap_or(("", matches));
    let context = context(arguments)?;
    match name {
        "" if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) => {
            command().write_long_help(&mut std::io::stderr())?;
            return Ok(false);
        }
        "" | "tui" => return crate::tui::run(&context).map(|()| true),
        "mcp" => return crate::mcp::serve(context).map(|()| true),
        "completions" => {
            let shell = arguments.get_one::<Shell>("shell").copied().context("no shell was given")?;
            clap_complete::generate(shell, &mut command(), "sendforth", &mut std::io::stdout());
            return Ok(true);
        }
        "man" => {
            let directory = arguments.get_one::<PathBuf>("output").context("no directory was given")?;
            std::fs::create_dir_all(directory)?;
            clap_mangen::generate_to(command(), directory)?;
            return Ok(true);
        }
        _ => {}
    }
    let (text, passed) = operate(name, arguments, &context)?;
    match std::io::stdout().write_all(text.as_bytes()) {
        // The reader has what it wanted, as in `sendforth plan | head`.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(passed),
        written => Ok(written.map(|()| passed)?),
    }
}

/// Runs an operation and returns what it prints, and whether it passed.
fn operate(name: &str, arguments: &ArgMatches, context: &Context) -> Result<(String, bool)> {
    let operation = find(name).with_context(|| format!("`{name}` is not an operation"))?;
    let outcome = (operation.run)((operation.input)(arguments)?, context)?;
    let text = if arguments.get_flag("json") { format!("{:#}\n", outcome.value) } else { outcome.text };
    Ok((text, outcome.passed))
}

/// Runs an operation as the command line would, for a caller in this process, and returns what the command would print.
///
/// # Errors
///
/// Fails when the arguments make no sense, or the operation fails or does not pass.
pub fn capture(arguments: &[String]) -> Result<String> {
    let matches = match command().try_get_matches_from(std::iter::once("sendforth").chain(arguments.iter().map(String::as_str))) {
        // The help and the version arrive as errors that belong on standard output.
        Err(asked) if !asked.use_stderr() => return Ok(asked.to_string()),
        matches => matches?,
    };
    let (name, arguments) = matches.subcommand().context("the arguments name no operation; `--help` lists them")?;
    let (text, passed) = operate(name, arguments, &context(arguments)?)?;
    ensure!(passed, "{}", text.trim_end());
    Ok(text)
}

fn context(arguments: &ArgMatches) -> Result<Context> {
    Ok(Context {
        directory: arguments.get_one::<PathBuf>("directory").cloned(),
        source: source(arguments)?,
        dry_run: arguments.get_flag("dry-run"),
    })
}

fn source(arguments: &ArgMatches) -> Result<Source> {
    match arguments.get_one::<PathBuf>("config") {
        None => Ok(Source::Search),
        Some(path) if path.as_os_str() == "-" => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            Ok(Source::Text(text))
        }
        Some(path) => Ok(Source::File(path.clone())),
    }
}
