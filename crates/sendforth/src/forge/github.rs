//! GitHub, and GitHub Enterprise.

use super::place::{self, Place};
use super::{
    Attached, BranchCommit, CiJob, CiState, Content, Forge, Milestone, Page, Proposal, Proposed, Published, Ticket, media_type, name_of,
};
use crate::digest;
use crate::http::{self, Http, check_private, encoded, is_refused, is_uncertain};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use reqwest::blocking::Response;
use reqwest::{Method, StatusCode};
use sendforth_core::config::ForgeKind;
use sendforth_core::tap::Asset;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;

/// The number of entries GitHub puts on a page at most.
const PAGE: usize = 100;

/// A repository on GitHub.
#[derive(Clone, Debug)]
pub struct GitHub {
    http: Http,
    /// The address of the repository in the API.
    api: String,
    /// The address of the GraphQL API.
    graphql: String,
    /// The repository's `owner/name`.
    repository: String,
}

#[derive(Debug, Deserialize)]
struct Release {
    id: u64,
    tag_name: String,
    name: Option<String>,
    draft: bool,
    prerelease: bool,
    html_url: String,
    body: Option<String>,
    upload_url: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct Latest {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    id: u64,
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Issue {
    number: u64,
    html_url: String,
    title: String,
    #[serde(default)]
    labels: Vec<Label>,
    /// Present on a pull request, which the forge lists among the issues.
    pull_request: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct Label {
    name: String,
}

#[derive(Debug, Deserialize)]
struct RepositoryMilestone {
    number: u64,
    title: String,
    state: String,
}

impl From<Issue> for Ticket {
    fn from(issue: Issue) -> Self {
        let states = issue.labels.into_iter().map(|label| label.name).collect();
        Self { key: issue.number.to_string(), title: issue.title, url: issue.html_url, states }
    }
}

#[derive(Debug, Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Debug, Deserialize)]
struct Run {
    id: u64,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RunJobs {
    jobs: Vec<RunJob>,
}

#[derive(Debug, Deserialize)]
struct RunJob {
    name: String,
    status: String,
    conclusion: Option<String>,
    html_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Pull {
    number: u64,
    html_url: String,
    body: Option<String>,
    merged_at: Option<String>,
    head: PullHead,
}

#[derive(Debug, Deserialize)]
struct PullHead {
    #[serde(rename = "ref")]
    branch: String,
    /// The repository of the branch, which is gone when its fork was deleted.
    repo: Option<PullRepository>,
}

#[derive(Debug, Deserialize)]
struct PullRepository {
    url: String,
}

impl GitHub {
    /// The repository at `place`, with this credential, or the one in the environment.
    ///
    /// # Errors
    ///
    /// Fails when the HTTP client cannot start, or the environment names an address for the API that is not encrypted.
    pub fn open(place: &Place, credential: Option<String>) -> Result<Self> {
        // The runners of Gitea and Forgejo set this variable to their own API.
        let given = std::env::var("GITHUB_API_URL").ok().filter(|_| matches!(place::service(), None | Some(ForgeKind::Github)));
        let base = given.unwrap_or_else(|| match place.server.as_str() {
            "https://github.com" => "https://api.github.com".to_owned(),
            server => format!("{server}/api/v3"),
        });
        let graphql = std::env::var("GITHUB_GRAPHQL_URL")
            .ok()
            .filter(|value| !value.is_empty() && matches!(place::service(), None | Some(ForgeKind::Github)))
            .unwrap_or_else(|| derive_graphql(&base));
        check_private(&base)?;
        check_private(&graphql)?;
        Ok(Self {
            http: place::client(place, credential)?,
            api: format!("{base}/repos/{}", place.path),
            graphql,
            repository: place.path.clone(),
        })
    }

    /// The client, and the address of the repository in the API.
    pub(super) fn parts(self) -> (Http, String) {
        (self.http, self.api)
    }

    /// Every entry of a listing.
    fn list<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut entries = Vec::new();
        let joint = if path.contains('?') { '&' } else { '?' };
        for page in 1.. {
            let url = format!("{}/{path}{joint}per_page={PAGE}&page={page}", self.api);
            let more: Vec<T> = self.http.get(&url)?.with_context(|| format!("{url} does not exist, or the token cannot see it"))?;
            let last = more.len() < PAGE;
            entries.extend(more);
            if last {
                break;
            }
        }
        Ok(entries)
    }

    fn body(content: &Content, draft: bool) -> Value {
        json!({
            "tag_name": content.tag,
            "target_commitish": content.commit,
            "name": content.title,
            "body": content.body,
            "draft": draft,
            "prerelease": content.prerelease,
            // GitHub refuses the word for a draft or a prerelease.
            "make_latest": if content.latest && !draft && !content.prerelease { "true" } else { "false" },
        })
    }

    fn published(&self, release: Release) -> Result<Published> {
        // The upload address is a template that ends with the names of its parameters.
        let upload = release.upload_url.split('{').next().unwrap_or_default();
        let page = release.html_url.split("/releases/").next().unwrap_or_default().to_owned();
        check_private(upload)?;
        let assets = release
            .assets
            .into_iter()
            .map(|asset| Attached {
                id: asset.id,
                complete: asset.state == "uploaded",
                asset: Asset {
                    url: format!("{page}/releases/download/{}/{}", release.tag_name, asset.name),
                    sha256: asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:")).unwrap_or_default().to_owned(),
                    size: asset.size,
                    name: asset.name,
                },
            })
            .collect();
        Ok(Published {
            id: release.id,
            tag: release.tag_name,
            title: release.name.unwrap_or_default(),
            draft: release.draft,
            prerelease: Some(release.prerelease),
            url: release.html_url,
            body: release.body.unwrap_or_default(),
            assets,
        })
    }

    /// Fills in the digests that GitHub did not give, which it leaves out for files from before it kept them.
    fn with_digests(&self, mut release: Published) -> Result<Published> {
        for attached in release.assets.iter_mut().filter(|attached| attached.complete && attached.asset.sha256.is_empty()) {
            attached.asset.sha256 = digest::of(self.download(attached.id)?)?;
        }
        Ok(release)
    }

    fn download(&self, asset: u64) -> Result<Response> {
        let url = format!("{}/releases/assets/{asset}", self.api);
        self.http.send(&Method::GET, &url, &|request| Ok(request.header("accept", "application/octet-stream")))
    }

    /// Deletes a release's file, or does nothing when it is gone.
    fn delete(&self, asset: u64) -> Result<()> {
        match self.http.tell(&Method::DELETE, &format!("{}/releases/assets/{asset}", self.api), None) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    fn open_issues(&self, title: &str) -> Result<Vec<Issue>> {
        let issues: Vec<Issue> = self.list("issues?state=open&creator=app%2Fgithub-actions")?;
        let own: Vec<Issue> = issues.into_iter().filter(|issue| issue.title == title).collect();
        if own.is_empty() {
            // Opened with a person's token instead of the workflow's.
            return Ok(self.list::<Issue>("issues?state=open")?.into_iter().filter(|issue| issue.title == title).collect());
        }
        Ok(own)
    }
}

impl Forge for GitHub {
    fn check_access(&self) -> Result<()> {
        if !self.http.is_authorised() {
            bail!(
                "no token for GitHub; set GITHUB_TOKEN, in a workflow to `${{{{ github.token }}}}` with the permission `contents: write`"
            );
        }
        let repository: Value = self.http.get(&self.api)?.context("the repository does not exist, or the token cannot see it")?;
        // A workflow's token reports no permissions of its own, so only a definite refusal is one.
        if repository.pointer("/permissions/push") == Some(&Value::Bool(false)) && std::env::var_os("GITHUB_ACTIONS").is_none() {
            bail!("the GitHub token can read the repository and not write to it");
        }
        Ok(())
    }

    fn find(&self, tag: &str) -> Result<Option<Published>> {
        // The address by tag leaves drafts out.
        let Some(listed) = self.list::<Release>("releases")?.into_iter().find(|release| release.tag_name == tag) else { return Ok(None) };
        // The list is behind the release itself for a while after a change.
        let release: Option<Release> = self.http.get(&format!("{}/releases/{}", self.api, listed.id))?;
        release.map(|release| self.published(release).and_then(|release| self.with_digests(release))).transpose()
    }

    fn create(&self, content: &Content, draft: bool) -> Result<Published> {
        let url = format!("{}/releases", self.api);
        match self.http.json(&Method::POST, &url, &Self::body(content, draft)) {
            Ok(release) => self.published(release),
            // The release may be there although the answer was lost, and a second one would have the same tag.
            Err(error) if is_uncertain(&error) => self.expect(&content.tag)?.ok_or(error),
            Err(error) => Err(error),
        }
    }

    fn update(&self, release: &Published, content: &Content, draft: bool) -> Result<Published> {
        let url = format!("{}/releases/{}", self.api, release.id);
        self.published(self.http.json(&Method::PATCH, &url, &Self::body(content, draft))?)
    }

    fn pages(&self) -> Result<Vec<Page>> {
        let page = |release: Release| Page {
            id: release.id,
            tag: release.tag_name,
            draft: release.draft,
            url: release.html_url,
            body: release.body.unwrap_or_default(),
        };
        Ok(self.list::<Release>("releases")?.into_iter().map(page).collect())
    }

    fn rewrite(&self, page: &Page, body: &str) -> Result<()> {
        // Without the field, GitHub is documented to make the release that changes the latest one.
        let latest: Option<Latest> = self.http.get(&format!("{}/releases/latest", self.api))?;
        let is_latest = latest.is_some_and(|latest| latest.id == page.id);
        let change = json!({ "body": body, "make_latest": if is_latest { "true" } else { "false" } });
        self.http.tell(&Method::PATCH, &format!("{}/releases/{}", self.api, page.id), Some(&change))
    }

    fn remove(&self, release: &Published) -> Result<()> {
        for address in [format!("releases/{}", release.id), format!("git/refs/tags/{}", encoded(&release.tag))] {
            match self.http.tell(&Method::DELETE, &format!("{}/{address}", self.api), None) {
                // GitHub refuses with the second when there is no such tag.
                Err(error) if is_refused(&error, StatusCode::NOT_FOUND) || is_refused(&error, StatusCode::UNPROCESSABLE_ENTITY) => {}
                result => result?,
            }
        }
        Ok(())
    }

    fn attach(&self, release: &Published, file: &Path) -> Result<Attached> {
        let name = name_of(file)?;
        let size = file.metadata().with_context(|| format!("{} cannot be read", file.display()))?.len();
        let details: Release = self.http.get(&format!("{}/releases/{}", self.api, release.id))?.context("the release is gone")?;
        let upload = details.upload_url.split('{').next().unwrap_or_default().to_owned();
        check_private(&upload)?;
        let mut url = reqwest::Url::parse(&upload).context("GitHub gave an upload address that is not one")?;
        url.query_pairs_mut().append_pair("name", name);
        let response = self.http.send(&Method::POST, url.as_str(), &|request| {
            let body = reqwest::blocking::Body::sized(File::open(file)?, size);
            Ok(request.header("content-type", media_type(name)).body(body))
        })?;
        let asset: ReleaseAsset = http::read(response)?;
        // GitHub writes some characters of a name as dots, and every reference to the file would then be wrong.
        if asset.name != name {
            self.delete(asset.id)?;
            bail!("GitHub stores `{name}` as `{}`; give the file a name of letters, digits, `.`, `-` and `_`", asset.name);
        }
        let sha256 = digest::of(File::open(file)?)?;
        if let Some(stored) = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"))
            && stored != sha256
        {
            self.delete(asset.id)?;
            bail!("`{name}` arrived at GitHub changed; run the step again");
        }
        let url =
            format!("{}/releases/download/{}/{name}", details.html_url.split("/releases/").next().unwrap_or_default(), details.tag_name);
        Ok(Attached { id: asset.id, complete: true, asset: Asset { name: name.to_owned(), url, sha256, size } })
    }

    fn read(&self, _: &Published, asset: &Attached) -> Result<Vec<u8>> {
        Ok(self.download(asset.id)?.bytes()?.to_vec())
    }

    fn detach(&self, _: &Published, asset: &Attached) -> Result<()> {
        self.delete(asset.id)
    }

    fn propose(&self, proposal: &Proposal) -> Result<String> {
        let owner = self.api.rsplit('/').nth(1).unwrap_or_default();
        let open: Vec<Issue> = self.list(&format!("pulls?state=open&head={owner}:{}&base={}", proposal.head, proposal.base))?;
        let text = json!({ "title": proposal.title, "body": proposal.body });
        let pull: Issue = match open.first() {
            Some(pull) => self.http.json(&Method::PATCH, &format!("{}/pulls/{}", self.api, pull.number), &text)?,
            None => {
                let new = json!({
                    "title": proposal.title,
                    "body": proposal.body,
                    "head": proposal.head,
                    "base": proposal.base,
                    "draft": proposal.draft,
                });
                self.http.json(&Method::POST, &format!("{}/pulls", self.api), &new)?
            }
        };
        self.label(pull.number, &proposal.labels)?;
        Ok(pull.html_url)
    }

    fn commit_branch(&self, commit: &BranchCommit) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct RefObject {
            sha: String,
        }
        #[derive(Deserialize)]
        struct Reference {
            object: RefObject,
        }
        // `createCommitOnBranch` requires the branch ref to exist at `expected_head`.
        let existing: Option<Reference> = self.http.get(&format!("{}/git/ref/heads/{}", self.api, commit.branch))?;
        match existing {
            None => {
                let new = json!({ "ref": format!("refs/heads/{}", commit.branch), "sha": commit.expected_head });
                self.http.tell(&Method::POST, &format!("{}/git/refs", self.api), Some(&new))?;
            }
            Some(reference) if reference.object.sha != commit.expected_head => {
                let update = json!({ "sha": commit.expected_head, "force": true });
                self.http.tell(&Method::PATCH, &format!("{}/git/refs/heads/{}", self.api, commit.branch), Some(&update))?;
            }
            Some(_) => {}
        }
        let mut additions = Vec::new();
        let mut deletions = Vec::new();
        for file in &commit.files {
            match &file.content {
                Some(bytes) => {
                    let contents = base64::engine::general_purpose::STANDARD.encode(bytes);
                    additions.push(json!({ "path": file.path, "contents": contents }));
                }
                None => deletions.push(json!({ "path": file.path })),
            }
        }
        let (headline, body) = match commit.message.split_once('\n') {
            Some((first, rest)) => (first, Some(rest.trim_start_matches(['\r', '\n']))),
            None => (commit.message.as_str(), None),
        };
        let mut message = json!({ "headline": headline });
        if let (Some(body), Some(fields)) = (body.filter(|body| !body.is_empty()), message.as_object_mut()) {
            fields.insert("body".to_owned(), json!(body));
        }
        const MUTATION: &str =
            "mutation CreateReleaseCommit($input: CreateCommitOnBranchInput!) { createCommitOnBranch(input: $input) { commit { oid } } }";
        let payload = json!({
            "query": MUTATION,
            "variables": {
                "input": {
                    "branch": {
                        "repositoryNameWithOwner": self.repository,
                        "branchName": commit.branch,
                    },
                    "expectedHeadOid": commit.expected_head,
                    "message": message,
                    "fileChanges": {
                        "additions": additions,
                        "deletions": deletions,
                    },
                }
            }
        });
        let answer: Value = self.http.json(&Method::POST, &self.graphql, &payload)?;
        if let Some(errors) = answer.get("errors").and_then(Value::as_array).filter(|errors| !errors.is_empty()) {
            let messages = errors.iter().filter_map(|error| error.get("message").and_then(Value::as_str)).collect::<Vec<_>>().join("; ");
            let detail = if messages.is_empty() { Value::Array(errors.clone()).to_string() } else { messages };
            bail!("GitHub GraphQL createCommitOnBranch failed: {detail}");
        }
        let oid = answer
            .pointer("/data/createCommitOnBranch/commit/oid")
            .and_then(Value::as_str)
            .with_context(|| format!("GitHub GraphQL createCommitOnBranch returned no commit oid: {answer}"))?;
        Ok(Some(oid.to_owned()))
    }

    fn proposals(&self, prefix: &str) -> Result<Vec<Proposed>> {
        let pulls: Vec<Pull> = self.list("pulls?state=open")?;
        // Anyone can open one from a fork with a branch of any name.
        let is_own = |pull: &Pull| pull.head.repo.as_ref().is_some_and(|repository| repository.url.eq_ignore_ascii_case(&self.api));
        let own = pulls.into_iter().filter(|pull| pull.head.branch.starts_with(prefix) && is_own(pull));
        Ok(own
            .map(|pull| Proposed { number: pull.number, branch: pull.head.branch, url: pull.html_url, body: pull.body.unwrap_or_default() })
            .collect())
    }

    fn declined(&self, branch: &str) -> Result<Vec<String>> {
        let owner = self.api.rsplit('/').nth(1).unwrap_or_default();
        let pulls: Vec<Pull> = self.list(&format!("pulls?state=closed&head={owner}:{branch}"))?;
        Ok(pulls.into_iter().filter(|pull| pull.merged_at.is_none()).filter_map(|pull| pull.body).collect())
    }

    fn withdraw(&self, pull: u64, text: &str) -> Result<()> {
        self.comment(pull, text)?;
        self.http.tell(&Method::PATCH, &format!("{}/pulls/{pull}", self.api), Some(&json!({ "state": "closed" })))
    }

    fn comment(&self, issue: u64, text: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct Comment {
            body: Option<String>,
        }
        let there: Vec<Comment> = match self.list(&format!("issues/{issue}/comments")) {
            Ok(comments) => comments,
            // A commit can mention a number that is no issue here.
            Err(_) if self.http.get::<Value>(&format!("{}/issues/{issue}", self.api))?.is_none() => return Ok(()),
            Err(error) => return Err(error),
        };
        if there.iter().any(|comment| comment.body.as_deref() == Some(text)) {
            return Ok(());
        }
        match self.http.tell(&Method::POST, &format!("{}/issues/{issue}/comments", self.api), Some(&json!({ "body": text }))) {
            // A locked conversation takes no comment, and that is its owner's choice.
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => Ok(()),
            result => result,
        }
    }

    fn label(&self, issue: u64, labels: &[String]) -> Result<()> {
        if labels.is_empty() {
            return Ok(());
        }
        let result = self.http.tell(&Method::POST, &format!("{}/issues/{issue}/labels", self.api), Some(&json!({ "labels": labels })));
        match result {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) || is_refused(&error, StatusCode::GONE) => Ok(()),
            result => result,
        }
    }

    fn report(&self, title: &str, text: &str) -> Result<String> {
        if let Some(issue) = self.open_issues(title)?.into_iter().next() {
            self.comment(issue.number, text)?;
            return Ok(issue.html_url);
        }
        let issue: Issue = self
            .http
            .json(&Method::POST, &format!("{}/issues", self.api), &json!({ "title": title, "body": text }))
            .map_err(|error| anyhow!("{error:#}; a workflow needs the permission `issues: write` to open one"))?;
        Ok(issue.html_url)
    }

    fn resolve(&self, title: &str, text: &str) -> Result<()> {
        for issue in self.open_issues(title)? {
            self.comment(issue.number, text)?;
            self.http.tell(&Method::PATCH, &format!("{}/issues/{}", self.api, issue.number), Some(&json!({ "state": "closed" })))?;
        }
        Ok(())
    }

    fn milestone(&self, title: &str) -> Result<Option<Milestone>> {
        let milestones: Vec<RepositoryMilestone> = self.list("milestones?state=all")?;
        let found = milestones.into_iter().find(|milestone| milestone.title == title);
        Ok(found.map(|milestone| Milestone { id: milestone.number, open: milestone.state == "open" }))
    }

    fn close(&self, milestone: &Milestone) -> Result<()> {
        self.http.tell(&Method::PATCH, &format!("{}/milestones/{}", self.api, milestone.id), Some(&json!({ "state": "closed" })))
    }

    fn issues(&self, labels: &[String]) -> Result<Vec<Ticket>> {
        let issues: Vec<Issue> = self.list(&format!("issues?state=open&labels={}", encoded(&labels.join(","))))?;
        Ok(issues.into_iter().filter(|issue| issue.pull_request.is_none()).map(Ticket::from).collect())
    }

    fn issue(&self, number: u64) -> Result<Option<Ticket>> {
        let issue: Option<Issue> = self.http.get(&format!("{}/issues/{number}", self.api))?;
        Ok(issue.map(Ticket::from))
    }

    fn unlabel(&self, issue: u64, label: &str) -> Result<()> {
        match self.http.tell(&Method::DELETE, &format!("{}/issues/{issue}/labels/{}", self.api, encoded(label)), None) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    fn attest(&self, bundle: &Value) -> Result<()> {
        match self.http.tell(&Method::POST, &format!("{}/attestations", self.api), Some(&json!({ "bundle": bundle }))) {
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => {
                Err(anyhow!("{error:#}; a workflow needs the permission `attestations: write` to store one"))
            }
            result => result,
        }
    }

    fn is_attested(&self, sha256: &str, kind: &str) -> Result<bool> {
        #[derive(Default, Deserialize)]
        struct Known {
            attestations: Vec<Value>,
        }
        let mut url = reqwest::Url::parse(&format!("{}/attestations/sha256:{sha256}", self.api))?;
        url.query_pairs_mut().append_pair("predicate_type", kind);
        let known: Known = self.http.get(url.as_str())?.unwrap_or_default();
        Ok(!known.attestations.is_empty())
    }

    fn jobs(&self, commit: &str) -> Result<Vec<CiJob>> {
        let runs: Option<Runs> = self.http.get(&format!("{}/actions/runs?head_sha={commit}&per_page={PAGE}", self.api))?;
        let mut found = Vec::new();
        for run in runs.context("the repository does not exist, or the token cannot see it")?.workflow_runs {
            let jobs: Option<RunJobs> = self.http.get(&format!("{}/actions/runs/{}/jobs?per_page={PAGE}", self.api, run.id))?;
            let workflow = run.name.unwrap_or_default();
            found.extend(jobs.into_iter().flat_map(|jobs| jobs.jobs).map(|job| CiJob {
                workflow: workflow.clone(),
                name: job.name,
                state: match (job.status.as_str(), job.conclusion.as_deref()) {
                    ("completed", Some("success")) => CiState::Passed,
                    ("completed", Some("skipped" | "neutral")) => CiState::Skipped,
                    ("completed", _) => CiState::Failed,
                    ("in_progress", _) => CiState::Running,
                    _ => CiState::Waiting,
                },
                url: job.html_url.unwrap_or_default(),
            }));
        }
        Ok(found)
    }

    fn commit_author(&self, commit: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct User {
            login: String,
        }
        #[derive(Deserialize)]
        struct CommitPull {
            user: Option<User>,
        }
        #[derive(Deserialize)]
        struct CommitDetails {
            author: Option<User>,
        }
        let pulls: Vec<CommitPull> = self.http.get(&format!("{}/commits/{commit}/pulls", self.api))?.unwrap_or_default();
        if let Some(login) = pulls.into_iter().find_map(|pull| pull.user.map(|user| user.login)) {
            return Ok(Some(login));
        }
        let details: Option<CommitDetails> = self.http.get(&format!("{}/commits/{commit}", self.api))?;
        Ok(details.and_then(|found| found.author.map(|user| user.login)))
    }

    fn pull_author(&self, number: u64) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct User {
            login: String,
        }
        #[derive(Deserialize)]
        struct PullAuthor {
            user: Option<User>,
        }
        let pull: Option<PullAuthor> = self.http.get(&format!("{}/pulls/{number}", self.api))?;
        Ok(pull.and_then(|found| found.user.map(|user| user.login)))
    }
}

/// Derives the GraphQL endpoint from a REST API base URL.
fn derive_graphql(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base == "https://api.github.com" {
        "https://api.github.com/graphql".to_owned()
    } else if let Some(server) = base.strip_suffix("/api/v3") {
        format!("{server}/api/graphql")
    } else {
        format!("{base}/graphql")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic, reason = "test assertions")]
mod tests {
    use super::*;
    use crate::forge::BranchFile;
    use tiny_http::{Response, Server};

    fn test_github(url: &str) -> GitHub {
        let http = Http::new(Some("Bearer t0ken".to_owned())).unwrap();
        GitHub { http, api: format!("{url}/repos/o/r"), graphql: format!("{url}/graphql"), repository: "o/r".to_owned() }
    }

    #[test]
    fn derives_graphql_endpoint_from_rest_base() {
        assert_eq!(derive_graphql("https://api.github.com"), "https://api.github.com/graphql");
        assert_eq!(derive_graphql("https://git.example.com/api/v3"), "https://git.example.com/api/graphql");
        assert_eq!(derive_graphql("http://127.0.0.1:8080"), "http://127.0.0.1:8080/graphql");
        assert_eq!(derive_graphql("http://127.0.0.1:8080/"), "http://127.0.0.1:8080/graphql");
    }

    #[test]
    fn commit_branch_creates_ref_sends_changes_and_reports_graphql_errors() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let expected_sha = "1".repeat(40);
        let new_oid = "2".repeat(40);
        let expected_sha_copy = expected_sha.clone();
        let new_oid_copy = new_oid.clone();
        let worker = std::thread::spawn(move || {
            // 1: GET missing ref -> 404
            let request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("GET", "/repos/o/r/git/ref/heads/sendforth/release"));
            request.respond(Response::from_string(r#"{"message":"Not Found"}"#).with_status_code(404)).unwrap();

            // 2: POST create ref
            let mut request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("POST", "/repos/o/r/git/refs"));
            let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(body, json!({"ref": "refs/heads/sendforth/release", "sha": expected_sha_copy}));
            request.respond(Response::from_string("{}").with_status_code(201)).unwrap();

            // 3: POST /graphql -> success
            let mut request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("POST", "/graphql"));
            let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
            let input = &body["variables"]["input"];
            assert_eq!(input["branch"], json!({"repositoryNameWithOwner": "o/r", "branchName": "sendforth/release"}));
            assert_eq!(input["expectedHeadOid"], json!(expected_sha_copy));
            assert_eq!(input["message"], json!({"headline": "chore(release): 1.0.0", "body": "Sendforth-Release: proposed"}));
            assert_eq!(input["fileChanges"]["additions"], json!([{"path": "Cargo.toml", "contents": "dmVyc2lvbiA9ICIxLjAuMCI="}]));
            assert_eq!(input["fileChanges"]["deletions"], json!([{"path": ".changeset/one.md"}]));
            let answer = json!({"data": {"createCommitOnBranch": {"commit": {"oid": new_oid_copy}}}});
            request.respond(Response::from_string(answer.to_string())).unwrap();

            // 4: GET existing ref at different sha -> PATCH force update
            let request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("GET", "/repos/o/r/git/ref/heads/sendforth/release"));
            let old_ref = json!({"ref": "refs/heads/sendforth/release", "object": {"sha": "3".repeat(40)}});
            request.respond(Response::from_string(old_ref.to_string())).unwrap();

            let mut request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("PATCH", "/repos/o/r/git/refs/heads/sendforth/release"));
            let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(body, json!({"sha": expected_sha_copy, "force": true}));
            request.respond(Response::from_string("{}")).unwrap();

            // 5: POST /graphql -> HTTP 200 with GraphQL errors
            let request = server.recv().unwrap();
            assert_eq!((request.method().as_str(), request.url()), ("POST", "/graphql"));
            let answer = json!({"errors": [{"message": "Expected branch to point to another oid"}]});
            request.respond(Response::from_string(answer.to_string())).unwrap();
        });

        let github = test_github(&url);
        let commit = BranchCommit {
            branch: "sendforth/release".to_owned(),
            expected_head: expected_sha,
            message: "chore(release): 1.0.0\n\nSendforth-Release: proposed".to_owned(),
            files: vec![
                BranchFile { path: "Cargo.toml".to_owned(), content: Some(b"version = \"1.0.0\"".to_vec()) },
                BranchFile { path: ".changeset/one.md".to_owned(), content: None },
            ],
        };
        assert_eq!(github.commit_branch(&commit).unwrap(), Some(new_oid));
        let error = github.commit_branch(&commit).unwrap_err().to_string();
        assert!(error.contains("Expected branch to point to another oid"), "{error}");
        worker.join().unwrap();
    }
}
