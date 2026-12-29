//! The planner, over repositories built in memory.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

mod affected;
mod buildable;
mod change_files;
mod channels;
mod downloads;
mod managers;
mod notes;
mod others;
mod packages;
mod past;
mod publishable;
mod rewrite;
mod support;
mod tap;
mod unreleased;
mod update;
mod versions;
