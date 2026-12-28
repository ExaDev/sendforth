//! The planner, over repositories built in memory.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

mod notes;
mod packages;
mod publishable;
mod rewrite;
mod support;
mod tap;
mod versions;
