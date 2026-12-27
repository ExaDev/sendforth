//! The release planner behind `sendforth`.
//!
//! Everything here is a function of its arguments: commits, tags, file contents, configuration and the time are passed in, and a release plan comes out. Nothing reads a file, the network, a process, the clock or the current directory.

pub mod commit;
pub mod config;
pub mod filter;
pub mod tag;
pub mod version;
