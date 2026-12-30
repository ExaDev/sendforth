//! Everything `sendforth` does, for its command line, its other front ends and other languages.

#[cfg(feature = "bindings")]
boltffi::scaffolding!();

#[cfg(feature = "bindings")]
mod bindings;

pub mod affecting;
pub mod announcing;
pub mod assets;
pub mod backfilling;
pub mod building;
mod bundling;
pub mod checking;
pub mod cli;
pub mod configuration;
pub mod converting;
mod credentials;
pub mod delivering;
pub mod describing;
pub mod digest;
pub mod following;
pub mod forge;
pub mod git;
pub mod hooks;
pub mod http;
pub mod images;
pub mod library;
mod linux;
mod macos;
pub mod mcp;
mod notary;
mod oci;
pub mod operation;
pub mod packing;
pub mod planning;
mod plugins;
mod promoting;
pub mod registry;
pub mod releasing;
mod sbom;
pub mod scripting;
mod semver;
pub mod signing;
pub mod skill;
pub mod steps;
pub mod tapping;
pub mod tracking;
pub mod tui;
pub mod updating;
pub mod versioning;
mod windows;
