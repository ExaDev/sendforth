//! Pull requests that take files from a fork to somebody else's repository on GitHub, made through its API because a clone of a package index can be enormous.

use super::github::GitHub;
use super::place::Place;
use crate::http::Http;
use anyhow::{Context as _, Result};
use reqwest::Method;
use sendforth_core::tap::{File, Proposal};
use serde::Deserialize;
use serde_json::{Value, json};

/// A change to propose.
#[derive(Clone, Debug)]
pub struct Contribution<'a> {
    /// Where a repository on the same server is.
    pub home: &'a Place,
    /// The fork, as `owner/name`. It can be the repository itself.
    pub fork: &'a str,
    /// The branch to make there.
    pub branch: &'a str,
    /// The pull request.
    pub proposal: &'a Proposal,
    /// The files.
    pub files: &'a [File],
    /// The token that may write to the fork and open pull requests.
    pub token: Option<String>,
}

#[derive(Deserialize)]
struct Repository {
    default_branch: String,
}

#[derive(Deserialize)]
struct Object {
    sha: String,
}

#[derive(Deserialize)]
struct Reference {
    object: Object,
}

#[derive(Deserialize)]
struct Commit {
    tree: Object,
}

#[derive(Deserialize)]
struct Pull {
    html_url: String,
}

/// A file's name inside an address.
fn escaped(path: &str) -> String {
    path.split('/')
        .map(|part| part.replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3F"))
        .collect::<Vec<_>>()
        .join("/")
}

impl Contribution<'_> {
    fn at(&self, repository: &str) -> Result<(Http, String)> {
        let github = GitHub::open(&Place { path: repository.to_owned(), ..self.home.clone() }, self.token.clone())?;
        Ok(github.parts())
    }

    /// The branch to merge into.
    fn base(&self, http: &Http, api: &str) -> Result<String> {
        if let Some(base) = &self.proposal.base {
            return Ok(base.clone());
        }
        let repository: Option<Repository> = http.get(api)?;
        Ok(repository.with_context(|| format!("{} does not exist, or the token cannot see it", self.proposal.repository))?.default_branch)
    }

    /// The pull request from this branch, whatever became of it. A closed one is its reader's answer, so it is not asked again.
    fn existing(&self, http: &Http, api: &str) -> Result<Option<String>> {
        let owner = self.fork.split('/').next().unwrap_or_default();
        let pulls: Option<Vec<Pull>> = http.get(&format!("{api}/pulls?state=all&head={owner}:{}", self.branch))?;
        Ok(pulls.into_iter().flatten().next().map(|pull| pull.html_url))
    }

    /// Whether the repository has every file as it is here.
    fn is_merged(&self, http: &Http, api: &str, base: &str) -> Result<bool> {
        for file in self.files {
            let address = format!("{api}/contents/{}?ref={base}", escaped(&file.path));
            let found: Option<Value> = http.get(&address)?;
            // GitHub breaks the text into lines.
            let text = found.as_ref().and_then(|found| found.get("content")?.as_str()).map(|text| text.replace('\n', ""));
            let bytes = text.and_then(|text| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text).ok());
            if bytes.as_deref() != Some(file.text.as_bytes()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether there is nothing left to propose.
    ///
    /// # Errors
    ///
    /// Fails when GitHub cannot be asked.
    pub fn is_done(&self) -> Result<bool> {
        let (http, api) = self.at(&self.proposal.repository)?;
        Ok(self.existing(&http, &api)?.is_some() || self.is_merged(&http, &api, &self.base(&http, &api)?)?)
    }

    /// Commits the files to a branch of the fork, on the newest commit of the branch to merge into, and opens the pull request. Returns its page.
    ///
    /// # Errors
    ///
    /// Fails when GitHub refuses any of it.
    pub fn propose(&self) -> Result<String> {
        let (upstream, target) = self.at(&self.proposal.repository)?;
        let base = self.base(&upstream, &target)?;
        let (fork, source) = self.at(self.fork)?;
        if self.fork != self.proposal.repository {
            // The commit to build on has to be in the fork.
            let sync = fork.json::<Value>(&Method::POST, &format!("{source}/merge-upstream"), &json!({ "branch": base }));
            sync.with_context(|| {
                format!(
                    "the branch `{base}` of {} cannot follow {}; give the fork no commits of its own there",
                    self.fork, self.proposal.repository
                )
            })?;
        }
        let tip: Option<Reference> = fork.get(&format!("{source}/git/ref/heads/{base}"))?;
        let tip = tip.with_context(|| format!("{} has no branch `{base}`", self.fork))?.object.sha;
        let commit: Option<Commit> = fork.get(&format!("{source}/git/commits/{tip}"))?;
        let entry = |file: &File| json!({ "path": file.path, "mode": if file.executable { "100755" } else { "100644" }, "type": "blob", "content": file.text });
        let tree = json!({
            "base_tree": commit.with_context(|| format!("{} has no commit {tip}", self.fork))?.tree.sha,
            "tree": self.files.iter().map(entry).collect::<Vec<_>>(),
        });
        let tree: Object = fork.json(&Method::POST, &format!("{source}/git/trees"), &tree)?;
        let commit = json!({ "message": self.proposal.title, "tree": tree.sha, "parents": [tip] });
        let commit: Object = fork.json(&Method::POST, &format!("{source}/git/commits"), &commit)?;
        // The branch can be left from a run that stopped before the pull request was open.
        let there: Option<Reference> = fork.get(&format!("{source}/git/ref/heads/{}", self.branch))?;
        if there.is_some() {
            let update = json!({ "sha": commit.sha, "force": true });
            fork.tell(&Method::PATCH, &format!("{source}/git/refs/heads/{}", self.branch), Some(&update))?;
        } else {
            let new = json!({ "ref": format!("refs/heads/{}", self.branch), "sha": commit.sha });
            fork.tell(&Method::POST, &format!("{source}/git/refs"), Some(&new))?;
        }
        let owner = self.fork.split('/').next().unwrap_or_default();
        let pull = json!({
            "title": self.proposal.title,
            "body": self.proposal.body,
            "head": format!("{owner}:{}", self.branch),
            "base": base,
            "draft": self.proposal.draft,
            "maintainer_can_modify": self.fork != self.proposal.repository,
        });
        match upstream.json::<Pull>(&Method::POST, &format!("{target}/pulls"), &pull) {
            Ok(pull) => Ok(pull.html_url),
            // It can be open although the answer was lost.
            Err(error) => self.existing(&upstream, &target)?.ok_or(error),
        }
    }
}
