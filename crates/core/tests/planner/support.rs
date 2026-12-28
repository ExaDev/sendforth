//! Builds a repository's history in memory.

use sendforth_core::commit::{Change, Commit};
use sendforth_core::config::Config;
use sendforth_core::filter::is_judged_by_content;
use sendforth_core::history::{Node, Tag};
use sendforth_core::plan::{Cause, Plan, PlanError, Release, Repository, plan};
use std::collections::BTreeMap;

/// A linear history. Commits are named by their number, newest last.
#[derive(Clone, Default)]
pub struct Fixture {
    files: BTreeMap<String, String>,
    commits: Vec<Commit>,
    tags: Vec<Tag>,
}

impl Fixture {
    /// A repository whose first commit adds `files` and releases nothing.
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self::default().commit("chore: start", files)
    }

    /// Commits `files`, each a path and its new text.
    pub fn commit(mut self, message: &str, files: &[(&str, &str)]) -> Self {
        let changes = files
            .iter()
            .map(|(path, text)| {
                let before = self.files.insert((*path).to_owned(), (*text).to_owned());
                let judged = is_judged_by_content(path);
                Change { path: (*path).to_owned(), before: before.filter(|_| judged), after: judged.then(|| (*text).to_owned()) }
            })
            .collect();
        let parents = self.commits.last().map(|commit| commit.id.clone()).into_iter().collect();
        let id = format!("{:040x}", self.commits.len() + 1);
        self.commits.push(Commit { id, parents, message: message.to_owned(), author: "A".to_owned(), time: 0, changes });
        self
    }

    /// Commits a change to one source file.
    pub fn touch(self, message: &str, path: &str) -> Self {
        let text = self.commits.len().to_string();
        self.commit(message, &[(path, &text)])
    }

    /// Merges a branch that has one commit, which changes `path`.
    pub fn merge(mut self, message: &str, path: &str) -> Self {
        let main = self.commits.last().unwrap().id.clone();
        self = self.touch(message, path);
        let branch = self.commits.last().unwrap().clone();
        let id = format!("{:040x}", self.commits.len() + 1);
        let parents = vec![main, branch.id.clone()];
        self.commits.push(Commit { id, parents, message: "Merge branch 'x'".to_owned(), ..branch });
        self
    }

    /// Tags the newest commit.
    pub fn tag(mut self, names: &[&str]) -> Self {
        let commit = self.commits.last().unwrap().id.clone();
        self.tags.extend(names.iter().map(|name| Tag { name: (*name).to_owned(), commit: commit.clone(), planned: None }));
        self
    }

    pub fn repository(&self) -> Repository {
        let commits: Vec<Commit> = self.commits.iter().rev().cloned().collect();
        Repository {
            name: "demo".to_owned(),
            url: Some("https://example.com/demo".to_owned()),
            branch: Some("main".to_owned()),
            head: commits.first().unwrap().id.clone(),
            time: 0,
            graph: commits.iter().map(|commit| Node { id: commit.id.clone(), parents: commit.parents.clone() }).collect(),
            tags: self.tags.clone(),
            commits,
            files: self.files.iter().map(|(path, text)| (path.clone(), Some(text.clone()))).collect(),
            absent: Vec::new(),
        }
    }

    pub fn try_plan(&self, config: &str) -> Result<Plan, PlanError> {
        plan(&self.repository(), &configuration(config))
    }

    pub fn plan(&self, config: &str) -> Plan {
        self.try_plan(config).unwrap_or_else(|error| panic!("{error}"))
    }

    /// The tags a plan would create, in release order.
    pub fn tags(&self, config: &str) -> Vec<String> {
        self.plan(config).releases.into_iter().map(|release| release.tag).collect()
    }
}

/// Reads a configuration written in TOML.
pub fn configuration(text: &str) -> Config {
    toml::from_str(text).unwrap_or_else(|error| panic!("{error}"))
}

/// The release of one package.
pub fn release<'a>(plan: &'a Plan, id: &str) -> &'a Release {
    plan.releases.iter().find(|release| release.package.id == id).unwrap_or_else(|| panic!("{id} does not release"))
}

/// The packages whose release caused this one.
pub fn dependencies(release: &Release) -> Vec<&str> {
    release
        .causes
        .iter()
        .filter_map(|cause| if let Cause::Dependency { package } = cause { Some(package.as_str()) } else { None })
        .collect()
}
