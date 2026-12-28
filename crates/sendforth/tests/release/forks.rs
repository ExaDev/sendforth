//! Repositories that answer as GitHub's git data API does, a package index and a fork of it among them.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tiny_http::Method;

type Files = BTreeMap<String, String>;

#[derive(Debug, Default)]
pub struct Forks {
    /// The commit of each branch, by the repository's name and the branch's.
    pub branches: BTreeMap<(String, String), String>,
    /// The files and the message of each commit.
    pub commits: BTreeMap<String, (Files, String)>,
    /// The trees that were made and are in no commit yet.
    trees: BTreeMap<String, Files>,
    /// Each fork's own origin.
    pub upstream: BTreeMap<String, String>,
    /// The pull requests, with the repository they are for.
    pub pulls: Vec<Value>,
}

impl Forks {
    /// Adds a commit to the branch `main` of a repository.
    pub fn commit(&mut self, repository: &str, files: &[(&str, &str)]) {
        let files = files.iter().map(|(path, text)| ((*path).to_owned(), (*text).to_owned())).collect();
        let id = format!("commit-{}", self.commits.len());
        self.commits.insert(id.clone(), (files, "by hand".to_owned()));
        self.branches.insert((repository.to_owned(), "main".to_owned()), id);
    }

    /// The files and the message at a branch.
    pub fn at(&self, repository: &str, branch: &str) -> &(Files, String) {
        &self.commits[&self.branches[&(repository.to_owned(), branch.to_owned())]]
    }

    pub fn answer(&mut self, method: &Method, path: &str, query: &str, sent: &Value) -> (u16, Value) {
        let parts: Vec<&str> = path.splitn(3, '/').collect();
        let repository = parts[..2].join("/");
        let rest = parts.get(2).copied().unwrap_or_default();
        let missing = (404, json!({"message": "Not Found"}));
        let text = |field: &str| sent[field].as_str().unwrap().to_owned();
        let key = |branch: &str| (repository.clone(), branch.to_owned());
        if !self.branches.contains_key(&key("main")) {
            return missing;
        }
        if let Some(branch) = rest.strip_prefix("git/ref/heads/") {
            return self.branches.get(&key(branch)).map_or(missing, |id| (200, json!({"object": {"sha": id}})));
        }
        if let Some(branch) = rest.strip_prefix("git/refs/heads/") {
            assert_eq!((method, &sent["force"]), (&Method::Patch, &json!(true)));
            self.branches.insert(key(branch), text("sha"));
            return (200, json!({}));
        }
        if let Some(id) = rest.strip_prefix("git/commits/") {
            return (200, json!({"tree": {"sha": format!("tree-of-{id}")}}));
        }
        if let Some(file) = rest.strip_prefix("contents/") {
            let (files, _) = self.at(&repository, query.strip_prefix("ref=").unwrap());
            // GitHub breaks lines in the text.
            return files.get(file).map_or(missing, |text| {
                let content = STANDARD.encode(text);
                let (first, second) = content.split_at(content.len() / 2);
                (200, json!({"content": format!("{first}\n{second}\n")}))
            });
        }
        match (method, rest) {
            (Method::Get, "") => (200, json!({"default_branch": "main"})),
            (Method::Get, "pulls") => {
                let head = query.split('&').find_map(|part| part.strip_prefix("head=")).unwrap();
                let all: Vec<&Value> = self.pulls.iter().filter(|pull| pull["repository"] == *repository && pull["head"] == head).collect();
                (200, json!(all))
            }
            (Method::Post, "merge-upstream") => {
                let origin = (self.upstream[&repository].clone(), text("branch"));
                self.branches.insert(key(&text("branch")), self.branches[&origin].clone());
                (200, json!({"merge_type": "fast-forward"}))
            }
            (Method::Post, "git/trees") => {
                let base = text("base_tree");
                let mut files = self.commits[base.strip_prefix("tree-of-").unwrap()].0.clone();
                for entry in sent["tree"].as_array().unwrap() {
                    files.insert(entry["path"].as_str().unwrap().to_owned(), entry["content"].as_str().unwrap().to_owned());
                }
                let id = format!("tree-{}", self.trees.len());
                self.trees.insert(id.clone(), files);
                (201, json!({"sha": id}))
            }
            (Method::Post, "git/commits") => {
                let id = format!("commit-{}", self.commits.len());
                self.commits.insert(id.clone(), (self.trees[&text("tree")].clone(), text("message")));
                (201, json!({"sha": id}))
            }
            (Method::Post, "git/refs") => {
                self.branches.insert(key(text("ref").strip_prefix("refs/heads/").unwrap()), text("sha"));
                (201, json!({}))
            }
            (Method::Post, "pulls") => {
                let number = self.pulls.len() + 1;
                let mut pull = sent.clone();
                pull["repository"] = repository.clone().into();
                pull["html_url"] = format!("https://github.com/{repository}/pull/{number}").into();
                self.pulls.push(pull.clone());
                (201, pull)
            }
            _ => panic!("{method} {path}"),
        }
    }
}
