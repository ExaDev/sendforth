//! The `sendforth` command.

use std::process::ExitCode;

fn main() -> ExitCode {
    sendforth::cli::main(std::env::args_os())
}
