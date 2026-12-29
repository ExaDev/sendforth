//! The release planner behind `sendforth`.
//!
//! Everything here is a function of its arguments: commits, tags, file contents, configuration and the time are passed in, and a release plan comes out. Nothing reads a file, the network, a process, the clock or the current directory.

#[cfg(feature = "bindings")]
boltffi::scaffolding!();

#[cfg(feature = "bindings")]
pub mod bindings;
pub mod build;
pub mod buildable;
pub mod change_file;
pub mod changelog;
pub mod channel;
pub mod commit;
pub mod config;
pub mod document;
pub mod downloads;
pub mod filter;
pub mod history;
pub mod image;
pub mod install;
pub mod links;
pub mod manifest;
pub mod notes;
pub mod packages;
pub mod pattern;
pub mod plan;
pub mod plugin;
pub mod publishable;
pub mod rewrite;
pub mod tag;
pub mod tap;
pub mod target;
pub mod template;
pub mod unit;
pub mod unreleased;
pub mod update;
pub mod version;
pub mod wix;
