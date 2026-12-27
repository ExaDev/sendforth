//! The examples in the README work.

#![allow(clippy::unwrap_used, reason = "a README without its examples is a failed test")]

use sendforth::configuration::{Source, load};
use std::path::Path;

fn readme() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md")).unwrap()
}

/// The code blocks in this language.
fn blocks(language: &str) -> Vec<String> {
    let text = readme();
    let blocks = text.split("\n```").filter_map(|block| block.strip_prefix(language)?.strip_prefix('\n'));
    blocks.map(str::to_owned).collect()
}

#[test]
fn the_configuration_loads_and_plans_what_it_names() {
    let examples = blocks("toml");
    assert!(!examples.is_empty());
    for example in examples {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("sendforth.config.toml"), &example).unwrap();
        let config = load(directory.path(), &Source::Search).unwrap().config;
        for target in config.build.values().flat_map(|build| &build.targets) {
            sendforth_core::target::Target::parse(target.triple()).unwrap();
        }
    }
}

#[test]
fn every_command_exists_and_takes_its_arguments() {
    let examples = [blocks("sh"), blocks("yaml")].concat().join("\n");
    let lines = examples.lines().map(|line| line.trim().trim_start_matches("- run: ")).filter(|line| line.starts_with("sendforth"));
    let commands: Vec<Vec<&str>> = lines.map(|line| line.split('#').next().unwrap().split_whitespace().collect()).collect();
    assert!(commands.len() > 1, "{examples}");
    for command in commands {
        sendforth::cli::command().try_get_matches_from(&command).unwrap();
    }
}
