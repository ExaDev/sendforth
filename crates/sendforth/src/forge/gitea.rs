//! Gitea, and Forgejo, which has the same interface.

use super::place::{Place, token_variables};
use super::{Attached, CiJob, CiState, Content, Forge, Milestone, Page, Proposal, Proposed, Published, Ticket, media_type, name_of};
use crate::digest;
use crate::http::{self, Http, encoded, is_refused, is_uncertain};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use jiff::Timestamp;
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use sendforth_core::config::ForgeKind;
use sendforth_core::tap::Asset;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// The number of entries to ask for on a page. A server may be set to give fewer.
const PAGE: usize = 50;

/// How often and how long apart the server is asked whether it has taken note of a pushed tag.
const LOOKS: (u32, Duration) = (120, Duration::from_millis(500));

/// The colour of a label that did not exist, which is the one that GitHub gives.
const COLOUR: &str = "#ededed";

/// A repository on Gitea or Forgejo.
#[derive(Clone, Debug)]
pub struct Gitea {
    http: Http,
    kind: ForgeKind,
    /// The server's address, which is the only one that the credential goes to.
    server: String,
    /// The repository's web address.
    page: String,
    /// The address of the repository in the API.
    api: String,
    /// The digests of the files that were read, by id, for a server that keeps none.
    digests: RefCell<BTreeMap<u64, String>>,
}

#[derive(Debug, Deserialize)]
struct PushedTag {
    /// The object that the tag is: one of its own when it has a message, and otherwise the commit.
    id: String,
}

#[derive(Debug, Deserialize)]
struct TagObject {
    tagger: Tagger,
}

#[derive(Debug, Deserialize)]
struct Tagger {
    date: Timestamp,
}

#[derive(Debug, Deserialize)]
struct Updated {
    updated_at: Timestamp,
}

#[derive(Debug, Deserialize)]
struct Release {
    id: u64,
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
    html_url: String,
    #[serde(default)]
    assets: Option<Vec<ReleaseAsset>>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    id: u64,
    name: String,
    size: u64,
    browser_download_url: String,
    /// Only newer versions of Gitea keep one.
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Issue {
    number: u64,
    title: String,
    html_url: String,
    #[serde(default)]
    labels: Option<Vec<Label>>,
}

#[derive(Debug, Deserialize)]
struct Label {
    id: u64,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    name: String,
    label: String,
    repo_id: i64,
}

#[derive(Debug, Deserialize)]
struct Pull {
    number: u64,
    html_url: String,
    head: Branch,
    base: Branch,
    #[serde(default)]
    body: String,
    #[serde(default)]
    merged: bool,
}

#[derive(Debug, Deserialize)]
struct RepositoryMilestone {
    id: u64,
    title: String,
    state: String,
}

#[derive(Debug, Deserialize)]
struct Combined {
    statuses: Option<Vec<Status>>,
}

#[derive(Debug, Deserialize)]
struct Status {
    context: String,
    status: String,
    target_url: String,
}

impl Pull {
    /// Whether its branch is in the repository itself. Anyone can open one from a fork with a branch of any name.
    const fn is_own(&self) -> bool {
        self.head.repo_id == self.base.repo_id
    }
}

impl From<Issue> for Ticket {
    fn from(issue: Issue) -> Self {
        let states = issue.labels.into_iter().flatten().map(|label| label.name).collect();
        Self { key: issue.number.to_string(), title: issue.title, url: issue.html_url, states }
    }
}

impl Gitea {
    /// The repository at `place`, with this credential, or the one in the environment.
    ///
    /// # Errors
    ///
    /// Fails when the HTTP client cannot start.
    pub fn open(place: &Place, credential: Option<String>) -> Result<Self> {
        Ok(Self {
            http: super::place::client(place, credential)?,
            kind: place.kind,
            server: place.server.clone(),
            page: place.url(),
            api: format!("{}/api/v1/repos/{}", place.server, place.path),
            digests: RefCell::default(),
        })
    }

    /// Waits until the server seems to have taken note of a pushed tag, which it does some time after it has answered the push. If there is a draft for the tag by then, it makes the draft public, whatever is missing from it. Returns `false` when the tag was not pushed by a release.
    fn settle(&self, tag: &str) -> Result<bool> {
        let Some(pushed) = self.http.get::<PushedTag>(&format!("{}/tags/{}", self.api, encoded(tag)))? else { return Ok(false) };
        let Some(object) = self.http.get::<TagObject>(&format!("{}/git/tags/{}", self.api, pushed.id))? else { return Ok(false) };
        for _ in 0..LOOKS.0 {
            let response = self.http.send(&Method::GET, &self.api, &Ok)?;
            // The tag has the time of this machine, and the repository that of the server.
            let theirs = response.headers().get("date").and_then(|date| httpdate::parse_http_date(date.to_str().ok()?).ok());
            let theirs = i64::try_from(theirs.context("the server does not tell the time")?.duration_since(UNIX_EPOCH)?.as_secs())?;
            let tagged = object.tagger.date.as_second() + theirs - Timestamp::now().as_second();
            let updated: Updated = http::read(response)?;
            // This is the last thing that the server writes down about a push. It counts in seconds, and something else may have changed in the same one.
            let updated = updated.updated_at.as_second();
            if updated > tagged || (updated == tagged && theirs > tagged + 1) {
                return Ok(true);
            }
            std::thread::sleep(LOOKS.1);
        }
        bail!("{} has not taken note of the tag {tag} yet, and would show a release that is not complete; run the step again", self.server)
    }

    /// Makes a draft for a tag that was pushed, and makes sure that it stays one.
    ///
    /// The server keeps an entry among its releases for each tag that it has taken note of, and a release for the tag takes that entry over. So a release with a higher number than another draft made just before it did not find one, and the server is yet to make it public.
    fn draft(&self, content: &Content) -> Result<Published> {
        let mark = Content { tag: format!("{}.sendforth", content.tag), latest: false, ..content.clone() };
        // A run that was stopped here may have left one.
        if let Some(old) = self.find(&mark.tag)? {
            self.remove(&old)?;
        }
        let mark = self.make(&mark, true)?;
        let made = self.make(content, true)?;
        self.remove(&mark)?;
        for _ in 0..if made.id > mark.id { LOOKS.0 } else { 1 } {
            let now: Release = self.http.get(&format!("{}/releases/{}", self.api, made.id))?.context("the release is gone")?;
            if !now.draft {
                return self.update(&made, content, true);
            }
            if made.id > mark.id {
                std::thread::sleep(LOOKS.1);
            }
        }
        Ok(made)
    }

    fn make(&self, content: &Content, draft: bool) -> Result<Published> {
        match self.http.json(&Method::POST, &format!("{}/releases", self.api), &Self::body(content, draft)) {
            Ok(release) => self.published(release),
            // The release may be there although the answer was lost.
            Err(error) if is_uncertain(&error) => self.find(&content.tag)?.ok_or(error),
            Err(error) => Err(error),
        }
    }

    /// Every entry of a listing.
    fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut entries = Vec::new();
        let joint = if path.contains('?') { '&' } else { '?' };
        for page in 1.. {
            let url = format!("{}/{path}{joint}limit={PAGE}&page={page}", self.api);
            let more: Vec<T> = self.http.get(&url)?.with_context(|| format!("{url} does not exist, or the token cannot see it"))?;
            // Only an empty page is the last one, because the server decides how much a page holds.
            if more.is_empty() {
                break;
            }
            entries.extend(more);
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
            // Forgejo has no such field, and shows the newest release that is not a prerelease first.
            "make_latest": if content.latest && !draft && !content.prerelease { "true" } else { "false" },
        })
    }

    fn published(&self, release: Release) -> Result<Published> {
        let mut assets = Vec::new();
        for asset in release.assets.into_iter().flatten() {
            let given = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:")).map(str::to_owned);
            let sha256 = match given {
                Some(sha256) => sha256,
                None => self.digest(asset.id, &asset.browser_download_url)?,
            };
            let url = format!("{}/releases/download/{}/{}", self.page, release.tag_name, asset.name);
            assets.push(Attached { id: asset.id, complete: true, asset: Asset { name: asset.name, url, sha256, size: asset.size } });
        }
        Ok(Published {
            id: release.id,
            tag: release.tag_name,
            title: release.name,
            draft: release.draft,
            prerelease: Some(release.prerelease),
            url: release.html_url,
            body: release.body,
            assets,
        })
    }

    /// The digest of a file that the server keeps none for.
    fn digest(&self, id: u64, url: &str) -> Result<String> {
        if let Some(known) = self.digests.borrow().get(&id) {
            return Ok(known.clone());
        }
        let own = url.strip_prefix(&self.server).is_some_and(|path| path.starts_with('/'));
        ensure!(own, "the server says that a file is at {url}, which is not on it; correct its ROOT_URL");
        let sha256 = digest::of(self.http.send(&Method::GET, url, &Ok)?)?;
        self.digests.borrow_mut().insert(id, sha256.clone());
        Ok(sha256)
    }

    fn open_issues(&self, title: &str) -> Result<Vec<Issue>> {
        let issues: Vec<Issue> = self.list("issues?state=open&type=issues")?;
        Ok(issues.into_iter().filter(|issue| issue.title == title).collect())
    }

    /// The ids of these labels, which are made when they do not exist.
    fn label_ids(&self, labels: &[String]) -> Result<Vec<u64>> {
        let known: Vec<Label> = self.list("labels")?;
        let mut ids = Vec::new();
        for name in labels {
            let id = match known.iter().find(|label| label.name == *name) {
                Some(label) => label.id,
                None => {
                    let new = json!({ "name": name, "color": COLOUR });
                    let made: Label = self.http.json(&Method::POST, &format!("{}/labels", self.api), &new)?;
                    made.id
                }
            };
            ids.push(id);
        }
        Ok(ids)
    }
}

impl Forge for Gitea {
    fn check_access(&self) -> Result<()> {
        if !self.http.is_authorised() {
            let name = token_variables(self.kind).first().copied().unwrap_or_default();
            bail!("no token for {}; set {name} to one that may write to the repository", self.server);
        }
        let repository: Value = self.http.get(&self.api)?.context("the repository does not exist, or the token cannot see it")?;
        if repository.pointer("/permissions/push") == Some(&Value::Bool(false)) {
            bail!("the token for {} can read the repository and not write to it", self.server);
        }
        Ok(())
    }

    fn find(&self, tag: &str) -> Result<Option<Published>> {
        // The address by tag leaves drafts out.
        let release = self.list::<Release>("releases")?.into_iter().find(|release| release.tag_name == tag);
        release.map(|release| self.published(release)).transpose()
    }

    fn create(&self, content: &Content, draft: bool) -> Result<Published> {
        if draft && self.settle(&content.tag)? { self.draft(content) } else { self.make(content, draft) }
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
            body: release.body,
        };
        Ok(self.list::<Release>("releases")?.into_iter().map(page).collect())
    }

    fn rewrite(&self, page: &Page, body: &str) -> Result<()> {
        // The server keeps every field that is left out.
        self.http.tell(&Method::PATCH, &format!("{}/releases/{}", self.api, page.id), Some(&json!({ "body": body })))
    }

    fn remove(&self, release: &Published) -> Result<()> {
        // Without its release the tag still has an entry among them, which is in the way of another release for it.
        for address in [format!("releases/{}", release.id), format!("tags/{}", encoded(&release.tag))] {
            match self.http.tell(&Method::DELETE, &format!("{}/{address}", self.api), None) {
                Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => {}
                result => result?,
            }
        }
        Ok(())
    }

    fn attach(&self, release: &Published, file: &Path) -> Result<Attached> {
        let name = name_of(file)?;
        let size = file.metadata().with_context(|| format!("{} cannot be read", file.display()))?.len();
        let url = format!("{}/releases/{}/assets?name={}", self.api, release.id, encoded(name));
        let response = self.http.send(&Method::POST, &url, &|request| {
            let part = Part::reader_with_length(File::open(file)?, size).file_name(name.to_owned()).mime_str(media_type(name))?;
            Ok(request.multipart(Form::new().part("attachment", part)))
        })?;
        let asset: ReleaseAsset = http::read(response)?;
        let sha256 = digest::of(File::open(file)?)?;
        let stored = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"));
        let changed = asset.name != name || asset.size != size || stored.is_some_and(|stored| stored != sha256);
        let attached = Attached {
            id: asset.id,
            complete: true,
            asset: Asset {
                name: name.to_owned(),
                url: format!("{}/releases/download/{}/{name}", self.page, release.tag),
                sha256,
                size: asset.size,
            },
        };
        if changed {
            self.detach(release, &attached)?;
            bail!("`{name}` arrived at {} changed; run the step again", self.server);
        }
        Ok(attached)
    }

    fn read(&self, _: &Published, asset: &Attached) -> Result<Vec<u8>> {
        Ok(self.http.send(&Method::GET, &asset.asset.url, &Ok)?.bytes()?.to_vec())
    }

    fn detach(&self, release: &Published, asset: &Attached) -> Result<()> {
        match self.http.tell(&Method::DELETE, &format!("{}/releases/{}/assets/{}", self.api, release.id, asset.id), None) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    fn propose(&self, proposal: &Proposal) -> Result<String> {
        let open: Vec<Pull> = self.list("pulls?state=open")?;
        let title = if proposal.draft && !proposal.title.starts_with("WIP: ") && !proposal.title.starts_with("Draft: ") {
            format!("WIP: {}", proposal.title)
        } else {
            proposal.title.clone()
        };
        let mut text = json!({ "title": title, "body": proposal.body });
        let pull: Pull = match open.iter().find(|pull| pull.is_own() && pull.head.name == proposal.head && pull.base.name == proposal.base)
        {
            Some(pull) => self.http.json(&Method::PATCH, &format!("{}/pulls/{}", self.api, pull.number), &text)?,
            None => {
                if let Some(fields) = text.as_object_mut() {
                    fields.extend([("head".to_owned(), json!(proposal.head)), ("base".to_owned(), json!(proposal.base))]);
                }
                self.http.json(&Method::POST, &format!("{}/pulls", self.api), &text)?
            }
        };
        self.label(pull.number, &proposal.labels)?;
        Ok(pull.html_url)
    }

    fn proposals(&self, prefix: &str) -> Result<Vec<Proposed>> {
        let pulls: Vec<Pull> = self.list("pulls?state=open")?;
        let own = pulls.into_iter().filter(|pull| pull.head.name.starts_with(prefix) && pull.is_own());
        Ok(own.map(|pull| Proposed { number: pull.number, branch: pull.head.name, url: pull.html_url, body: pull.body }).collect())
    }

    fn declined(&self, branch: &str) -> Result<Vec<String>> {
        let pulls: Vec<Pull> = self.list("pulls?state=closed")?;
        // The server forgets the name of a branch that is gone, and keeps it in the label.
        let own = pulls.into_iter().filter(|pull| !pull.merged && pull.is_own());
        Ok(own.filter(|pull| pull.head.name == branch || pull.head.label == branch).map(|pull| pull.body).collect())
    }

    fn withdraw(&self, pull: u64, text: &str) -> Result<()> {
        self.comment(pull, text)?;
        self.http.tell(&Method::PATCH, &format!("{}/pulls/{pull}", self.api), Some(&json!({ "state": "closed" })))
    }

    fn comment(&self, issue: u64, text: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct Comment {
            body: String,
        }
        let url = format!("{}/issues/{issue}/comments", self.api);
        // A commit can mention a number that is no issue here.
        let Some(there) = self.http.get::<Vec<Comment>>(&url)? else { return Ok(()) };
        if there.iter().any(|comment| comment.body == text) {
            return Ok(());
        }
        match self.http.tell(&Method::POST, &url, Some(&json!({ "body": text }))) {
            // A locked conversation takes no comment, and that is its owner's choice.
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => Ok(()),
            result => result,
        }
    }

    fn label(&self, issue: u64, labels: &[String]) -> Result<()> {
        if labels.is_empty() || self.issue(issue)?.is_none() {
            return Ok(());
        }
        let ids = self.label_ids(labels)?;
        self.http.tell(&Method::POST, &format!("{}/issues/{issue}/labels", self.api), Some(&json!({ "labels": ids })))
    }

    fn report(&self, title: &str, text: &str) -> Result<String> {
        if let Some(issue) = self.open_issues(title)?.into_iter().next() {
            self.comment(issue.number, text)?;
            return Ok(issue.html_url);
        }
        let issue: Issue = self.http.json(&Method::POST, &format!("{}/issues", self.api), &json!({ "title": title, "body": text }))?;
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
        Ok(found.map(|milestone| Milestone { id: milestone.id, open: milestone.state == "open" }))
    }

    fn close(&self, milestone: &Milestone) -> Result<()> {
        self.http.tell(&Method::PATCH, &format!("{}/milestones/{}", self.api, milestone.id), Some(&json!({ "state": "closed" })))
    }

    fn issues(&self, labels: &[String]) -> Result<Vec<Ticket>> {
        let issues: Vec<Issue> = self.list(&format!("issues?state=open&type=issues&labels={}", encoded(&labels.join(","))))?;
        Ok(issues.into_iter().map(Ticket::from).collect())
    }

    fn issue(&self, number: u64) -> Result<Option<Ticket>> {
        let issue: Option<Issue> = self.http.get(&format!("{}/issues/{number}", self.api))?;
        Ok(issue.map(Ticket::from))
    }

    fn unlabel(&self, issue: u64, label: &str) -> Result<()> {
        let there: Vec<Label> = self.http.get(&format!("{}/issues/{issue}/labels", self.api))?.unwrap_or_default();
        let Some(label) = there.iter().find(|there| there.name == label) else { return Ok(()) };
        self.http.tell(&Method::DELETE, &format!("{}/issues/{issue}/labels/{}", self.api, label.id), None)
    }

    /// The statuses that the forge's own CI service gives a commit, one for each job, and those of any other service.
    fn jobs(&self, commit: &str) -> Result<Vec<CiJob>> {
        let mut found: Vec<CiJob> = Vec::new();
        for page in 1.. {
            let url = format!("{}/commits/{commit}/status?limit={PAGE}&page={page}", self.api);
            let combined: Combined = self.http.get(&url)?.ok_or_else(|| anyhow!("{} does not have the commit {commit}", self.page))?;
            let statuses = combined.statuses.unwrap_or_default();
            // A version that does not divide the list into pages answers with the same one again.
            let known =
                statuses.first().is_none_or(|first| found.iter().any(|job| job.url == first.target_url && job.name == name(first).1));
            if known {
                break;
            }
            found.extend(statuses.iter().map(|status| CiJob {
                workflow: name(status).0.to_owned(),
                name: name(status).1.to_owned(),
                state: match status.status.as_str() {
                    "success" | "warning" => CiState::Passed,
                    "skipped" => CiState::Skipped,
                    "running" => CiState::Running,
                    "pending" => CiState::Waiting,
                    _ => CiState::Failed,
                },
                url: if status.target_url.starts_with('/') {
                    format!("{}{}", self.server, status.target_url)
                } else {
                    status.target_url.clone()
                },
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
        struct CommitDetails {
            author: Option<User>,
        }
        let details: Option<CommitDetails> = self.http.get(&format!("{}/git/commits/{commit}", self.api))?;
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

/// The workflow and the job in the name of a status, which the forge writes as `workflow / job (event)`.
fn name(status: &Status) -> (&str, &str) {
    status.context.split_once(" / ").unwrap_or(("", &status.context))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "test assertions")]
mod tests {
    use super::*;
    use tiny_http::{Response, Server};

    #[test]
    fn draft_proposals_prefix_wip_once() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let worker = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            assert_eq!(request.method().as_str(), "GET");
            request.respond(Response::from_string("[]")).unwrap();

            let mut request = server.recv().unwrap();
            assert_eq!(request.method().as_str(), "POST");
            let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(body["title"], json!("WIP: chore(release): 1.0.0"));
            let reply = json!({
                "number": 1,
                "html_url": "http://example.invalid/pulls/1",
                "head": {"ref": "sendforth/release", "label": "sendforth/release", "repo_id": 1},
                "base": {"ref": "main", "label": "main", "repo_id": 1},
                "body": "",
                "merged": false
            });
            request.respond(Response::from_string(reply.to_string())).unwrap();

            let request = server.recv().unwrap();
            assert_eq!(request.method().as_str(), "GET");
            request.respond(Response::from_string(json!([reply]).to_string())).unwrap();

            // `list` fetches pages until it receives an empty page.
            let request = server.recv().unwrap();
            assert_eq!(request.method().as_str(), "GET");
            request.respond(Response::from_string("[]")).unwrap();

            let mut request = server.recv().unwrap();
            assert_eq!(request.method().as_str(), "PATCH");
            let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
            assert_eq!(body["title"], json!("WIP: chore(release): 1.0.0"));
            request.respond(Response::from_string(reply.to_string())).unwrap();
        });

        let gitea = Gitea {
            http: Http::new(Some("Bearer t0ken".to_owned())).unwrap(),
            kind: ForgeKind::Gitea,
            server: url.clone(),
            page: format!("{url}/o/r"),
            api: format!("{url}/api/v1/repos/o/r"),
            digests: RefCell::default(),
        };
        let draft = Proposal {
            head: "sendforth/release".to_owned(),
            base: "main".to_owned(),
            title: "chore(release): 1.0.0".to_owned(),
            body: "Notes".to_owned(),
            labels: Vec::new(),
            draft: true,
        };
        gitea.propose(&draft).unwrap();
        let already = Proposal { title: "WIP: chore(release): 1.0.0".to_owned(), ..draft };
        gitea.propose(&already).unwrap();
        worker.join().unwrap();
    }
}
