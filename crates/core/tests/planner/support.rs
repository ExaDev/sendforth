//! Builds a repository's history in memory.

use sendforth_core::channel::Tip;
use sendforth_core::commit::{Change, Commit};
use sendforth_core::config::{Config, ForgeKind};
use sendforth_core::filter::is_judged_by_content;
use sendforth_core::history::{Node, Tag};
use sendforth_core::plan::{Cause, Plan, PlanError, Release, Repository, plan};
use std::collections::BTreeMap;

/// A history whose commits are named by their number, newest last. It is linear until a test makes a branch.
#[derive(Clone, Default)]
pub struct Fixture {
    /// The branch that commits go to. The empty name stands for `main`.
    branch: String,
    tips: BTreeMap<String, String>,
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
        let parents = self.tips.get(&self.branch).cloned().into_iter().collect();
        let id = format!("{:040x}", self.commits.len() + 1);
        self.tips.insert(self.branch.clone(), id.clone());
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
        let main = self.head();
        self = self.touch(message, path);
        let branch = self.commits.last().unwrap().clone();
        let id = format!("{:040x}", self.commits.len() + 1);
        let parents = vec![main, branch.id.clone()];
        self.tips.insert(self.branch.clone(), id.clone());
        self.commits.push(Commit { id, parents, message: "Merge branch 'x'".to_owned(), ..branch });
        self
    }

    fn head(&self) -> String {
        self.tips[&self.branch].clone()
    }

    /// Goes to this branch, which starts at the current commit when it is new.
    pub fn switch(mut self, branch: &str) -> Self {
        let head = self.head();
        self.branch = if branch == "main" { String::new() } else { branch.to_owned() };
        self.tips.entry(self.branch.clone()).or_insert(head);
        self
    }

    /// Merges the newest commit of another branch into this one.
    pub fn take(mut self, branch: &str) -> Self {
        let theirs = self.tips[if branch == "main" { "" } else { branch }].clone();
        let id = format!("{:040x}", self.commits.len() + 1);
        let parents = vec![self.head(), theirs];
        self.tips.insert(self.branch.clone(), id.clone());
        let message = format!("Merge branch '{branch}'");
        self.commits.push(Commit { id, parents, message, author: "A".to_owned(), time: 0, changes: Vec::new() });
        self
    }

    /// Tags the newest commit, as a release for one channel.
    pub fn tag_for(self, channel: &str, name: &str) -> Self {
        let mut tagged = self.tag(&[name]);
        tagged.tags.last_mut().unwrap().channel = Some(channel.to_owned());
        tagged
    }

    /// Tags the newest commit.
    pub fn tag(mut self, names: &[&str]) -> Self {
        let commit = self.head();
        self.tags.extend(names.iter().map(|name| Tag { name: (*name).to_owned(), commit: commit.clone(), planned: None, channel: None }));
        self
    }

    pub fn repository(&self) -> Repository {
        let commits: Vec<Commit> = self.commits.iter().rev().cloned().collect();
        let name = |branch: &str| if branch.is_empty() { "main".to_owned() } else { branch.to_owned() };
        Repository {
            name: "demo".to_owned(),
            url: Some("https://example.com/demo".to_owned()),
            forge: ForgeKind::default(),
            branch: Some(name(&self.branch)),
            head: self.head(),
            branches: self.tips.iter().map(|(branch, head)| Tip { name: name(branch), head: head.clone() }).collect(),
            time: 0,
            graph: commits.iter().map(|commit| Node { id: commit.id.clone(), parents: commit.parents.clone() }).collect(),
            tags: self.tags.clone(),
            commits,
            files: self.files.iter().map(|(path, text)| (path.clone(), Some(text.clone()))).collect(),
            absent: Vec::new(),
            requests: Vec::new(),
            added: Vec::new(),
            semver_breaking: Vec::new(),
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
