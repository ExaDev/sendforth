//! Everything `sendforth` does, for its command line, its other front ends and other languages.

#[cfg(feature = "bindings")]
boltffi::scaffolding!();

#[cfg(feature = "bindings")]
mod bindings;

pub mod affecting;
pub mod assets;
pub mod building;
pub mod checking;
pub mod cli;
pub mod configuration;
pub mod converting;
pub mod digest;
pub mod following;
pub mod forge;
pub mod git;
pub mod hooks;
pub mod http;
pub mod library;
mod linux;
pub mod mcp;
pub mod operation;
pub mod packing;
pub mod planning;
mod plugins;
mod promoting;
pub mod registry;
pub mod releasing;
pub mod skill;
pub mod steps;
pub mod tapping;
pub mod tui;
pub mod updating;
