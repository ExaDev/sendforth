//! Makes what only sendforth's own release carries: its GitHub action, and its libraries for other languages.

pub mod action;
pub mod code;
pub mod go;
pub mod jvm;
pub mod making;
pub mod model;
pub mod node;
pub mod python;
pub mod release;
pub mod ruby;
pub mod swift;

/// What every package says that it is.
pub const DESCRIPTION: &str = "Release your repository: versions from commits, tags, GitHub releases, registries, Homebrew and Scoop";
