//! GitLab.
//!
//! GitLab has no draft of a release: whoever may see the project sees a release from the moment it exists, one with a date in the future included. So a draft here is a generic package of the project, which holds the files and a description of the release, and the release itself is made in one request, with a link to every file, when it is complete.

use super::place::Place;
use super::{Attached, CiJob, CiState, Content, Forge, Milestone, Page, Proposal, Proposed, Published, Ticket, name_of};
use crate::digest;
use crate::http::{self, Http, encoded, is_refused, is_uncertain};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::blocking::Body;
use reqwest::{Method, StatusCode};
use sendforth_core::changelog::timestamp;
use sendforth_core::tap::Asset;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;

/// The number of entries GitLab puts on a page at most.
const PAGE: usize = 100;

/// The generic package that holds the files of releases, one version for each tag.
const PACKAGE: &str = "release-files";

/// The file in a draft's package that says what the release will say.
const DRAFT: &str = "sendforth-draft.json";

/// The lowest role that may make releases, which is Developer.
const DEVELOPER: u64 = 30;

/// A project on GitLab.
#[derive(Clone, Debug)]
pub struct GitLab {
    http: Http,
    /// Whether the credential is that of a CI job, which reaches releases and packages and little else.
    is_job: bool,
    /// The project's web address.
    page: String,
    /// The address of the project in the API.
    api: String,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    name: String,
    description: Option<String>,
    assets: Assets,
}

#[derive(Debug, Deserialize)]
struct Assets {
    links: Vec<Link>,
}

#[derive(Debug, Deserialize)]
struct Link {
    id: u64,
    name: String,
    url: String,
}

#[derive(Debug, Deserialize)]
struct Package {
    id: u64,
    name: String,
    version: String,
}

#[derive(Debug, Deserialize)]
struct PackageFile {
    id: u64,
    file_name: String,
    size: u64,
    file_sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Issue {
    iid: u64,
    title: String,
    web_url: String,
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct MergeRequest {
    iid: u64,
    web_url: String,
    source_branch: String,
    source_project_id: Option<u64>,
    target_project_id: u64,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProjectMilestone {
    id: u64,
    state: String,
}

#[derive(Debug, Deserialize)]
struct Pipeline {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct PipelineJob {
    name: String,
    stage: String,
    status: String,
    web_url: String,
}

/// What a draft holds besides its files.
#[derive(Debug, Serialize, Deserialize)]
struct Draft {
    title: String,
    body: String,
}

impl MergeRequest {
    /// Whether its branch is in the project itself. Anyone can open one from a fork with a branch of any name.
    fn is_own(&self) -> bool {
        self.source_project_id == Some(self.target_project_id)
    }
}

impl From<Issue> for Ticket {
    fn from(issue: Issue) -> Self {
        Self { key: issue.iid.to_string(), title: issue.title, url: issue.web_url, states: issue.labels }
    }
}

/// The package version of a tag. A version may hold letters, digits, `.`, `_`, `+` and `-`, and every other character of a tag is written as its code.
fn version_of(tag: &str) -> String {
    let mut version = String::new();
    for byte in tag.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-') {
            version.push(char::from(byte));
        } else {
            version.push_str(&format!("_{byte:02X}"));
        }
    }
    version
}

impl GitLab {
    /// The project at `place`, with this credential, or the one in `GITLAB_TOKEN`, or the job's own.
    ///
    /// # Errors
    ///
    /// Fails when the HTTP client cannot start.
    pub fn open(place: &Place, credential: Option<String>) -> Result<Self> {
        let http = super::place::client(place, credential)?;
        Ok(Self {
            is_job: http.is_authorised_by(super::place::JOB_TOKEN),
            http,
            page: place.url(),
            api: format!("{}/api/v4/projects/{}", place.server, encoded(&place.path)),
        })
    }

    /// Every entry of a listing.
    fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut entries = Vec::new();
        let joint = if path.contains('?') { '&' } else { '?' };
        for page in 1.. {
            let url = format!("{}/{path}{joint}per_page={PAGE}&page={page}", self.api);
            let more: Vec<T> = self.http.get(&url)?.with_context(|| format!("{url} does not exist, or the token cannot see it"))?;
            if more.is_empty() {
                break;
            }
            entries.extend(more);
        }
        Ok(entries)
    }

    /// Fails when the credential is one that GitLab does not let do this.
    fn check_person(&self, what: &str) -> Result<()> {
        ensure!(
            !self.is_job,
            "GitLab does not let a job's own token {what}; set GITLAB_TOKEN to a project access token with the scope `api`"
        );
        Ok(())
    }

    fn release(&self, tag: &str) -> Result<Option<Release>> {
        match self.http.get(&format!("{}/releases/{}", self.api, encoded(tag))) {
            // Older versions ask whether the caller may read a release before they see that there is none.
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => {
                Ok(self.list::<Release>("releases")?.into_iter().find(|release| release.tag_name == tag))
            }
            result => result,
        }
    }

    /// The package with this version.
    fn package(&self, version: &str) -> Result<Option<Package>> {
        let found: Vec<Package> =
            self.list(&format!("packages?package_type=generic&package_name={PACKAGE}&package_version={}", encoded(version)))?;
        Ok(found.into_iter().find(|package| package.name == PACKAGE && package.version == version))
    }

    /// The files of a package, the newest of each name.
    fn files(&self, package: &Package) -> Result<Vec<PackageFile>> {
        let mut files: Vec<PackageFile> = self.list(&format!("packages/{}/package_files", package.id))?;
        files.sort_by(|a, b| a.file_name.cmp(&b.file_name).then(b.id.cmp(&a.id)));
        files.dedup_by(|next, kept| next.file_name == kept.file_name);
        Ok(files)
    }

    /// The address of a package's file.
    fn address(&self, version: &str, name: &str) -> String {
        format!("{}/packages/generic/{PACKAGE}/{}/{}", self.api, encoded(version), encoded(name))
    }

    /// A file of a package as the file of the release at `tag`.
    fn attached(&self, tag: &str, file: PackageFile) -> Result<Attached> {
        let sha256 = file.file_sha256.with_context(|| format!("GitLab keeps no digest of `{}`", file.file_name))?;
        // This address stays the same for as long as the release has a file of this name, and needs no credential on a public project.
        let url = format!("{}/-/releases/{}/downloads/{}", self.page, encoded(tag), file.file_name);
        Ok(Attached { id: file.id, complete: true, asset: Asset { name: file.file_name, url, sha256, size: file.size } })
    }

    /// A release that people can see, with those of its links that lead to a package of releases.
    fn public(&self, release: Release) -> Result<Published> {
        let start = format!("/packages/generic/{PACKAGE}/");
        let version = |link: &Link| link.url.split_once(&start).and_then(|(_, rest)| rest.split('/').next()).map(str::to_owned);
        let mut assets = Vec::new();
        if let Some(version) = release.assets.links.iter().find_map(version) {
            let package = self.package(&version)?.with_context(|| format!("the files of the release {} are gone", release.tag_name))?;
            for file in self.files(&package)? {
                if release.assets.links.iter().any(|link| link.name == file.file_name) {
                    assets.push(self.attached(&release.tag_name, file)?);
                }
            }
        }
        Ok(Published {
            id: 0,
            url: format!("{}/-/releases/{}", self.page, encoded(&release.tag_name)),
            tag: release.tag_name,
            title: release.name,
            draft: false,
            prerelease: None,
            body: release.description.unwrap_or_default(),
            assets,
        })
    }

    /// The draft for this tag.
    fn draft(&self, tag: &str) -> Result<Option<Published>> {
        let version = version_of(tag);
        let Some(package) = self.package(&version)? else { return Ok(None) };
        let files = self.files(&package)?;
        if !files.iter().any(|file| file.file_name == DRAFT) {
            return Ok(None);
        }
        let draft: Draft = self.http.get(&self.address(&version, DRAFT))?.context("the draft's description is gone")?;
        let files = files.into_iter().filter(|file| file.file_name != DRAFT);
        Ok(Some(Published {
            id: 0,
            tag: tag.to_owned(),
            title: draft.title,
            draft: true,
            prerelease: None,
            url: format!("{}/-/packages/{}", self.page, package.id),
            body: draft.body,
            assets: files.map(|file| self.attached(tag, file)).collect::<Result<_>>()?,
        }))
    }

    /// Puts a file into the package of a tag in place of any other of its name.
    fn put(&self, tag: &str, name: &str, body: &dyn Fn() -> Result<Body>) -> Result<PackageFile> {
        let version = version_of(tag);
        if let Some(package) = self.package(&version)? {
            // GitLab would keep both.
            for file in self.files(&package)?.into_iter().filter(|file| file.file_name == name) {
                self.delete_file(&package, file.id)?;
            }
        }
        let url = format!("{}?select=package_file", self.address(&version, name));
        http::read(self.http.send(&Method::PUT, &url, &|request| Ok(request.body(body()?)))?)
    }

    fn delete_file(&self, package: &Package, file: u64) -> Result<()> {
        match self.http.tell(&Method::DELETE, &format!("{}/packages/{}/package_files/{file}", self.api, package.id), None) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    /// Writes down what a draft says.
    fn describe(&self, content: &Content) -> Result<()> {
        let text = serde_json::to_vec(&Draft { title: content.title.clone(), body: content.body.clone() })?;
        self.put(&content.tag, DRAFT, &|| Ok(text.clone().into())).map(|_| ())
    }

    fn link(&self, version: &str, name: &str) -> Value {
        json!({ "name": name, "url": self.address(version, name), "direct_asset_path": format!("/{name}"), "link_type": "package" })
    }

    /// Makes the release that people see, with links to these files of the package of the tag `from`.
    fn publish(&self, content: &Content, from: &str, assets: &[Attached]) -> Result<Published> {
        let version = version_of(from);
        let links: Vec<Value> = assets.iter().map(|attached| self.link(&version, &attached.asset.name)).collect();
        let mut release = json!({
            "tag_name": content.tag,
            // GitLab makes the tag there when it does not exist.
            "ref": content.commit,
            "name": content.title,
            "description": content.body,
            "assets": { "links": links },
        });
        if let (Some(released), Some(release)) = (content.released, release.as_object_mut()) {
            // The latest release is the one with the latest date, which is that of the request when none is given.
            release.insert("released_at".to_owned(), timestamp(released).into());
        }
        match self.http.json(&Method::POST, &format!("{}/releases", self.api), &release) {
            Ok(release) => self.public(release),
            // The release may be there although the answer was lost.
            Err(error) if is_uncertain(&error) => match self.release(&content.tag)? {
                Some(release) => self.public(release),
                None => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    fn open_issues(&self, title: &str) -> Result<Vec<Issue>> {
        let issues: Vec<Issue> = self.list(&format!("issues?state=opened&in=title&search={}", encoded(title)))?;
        Ok(issues.into_iter().filter(|issue| issue.title == title).collect())
    }
}

impl Forge for GitLab {
    fn check_access(&self) -> Result<()> {
        ensure!(
            self.http.is_authorised(),
            "no token for GitLab; in a pipeline of the project the job's own is used, and elsewhere GITLAB_TOKEN with the scope `api`"
        );
        if self.is_job {
            // GitLab does not show the project itself to a job.
            let _: Value =
                self.http.get(&format!("{}/releases?per_page=1", self.api))?.context("the job may not see the project's releases")?;
            return Ok(());
        }
        let project: Value = self.http.get(&self.api)?.context("the project does not exist, or the token cannot see it")?;
        let role = |of: &str| project.pointer(&format!("/permissions/{of}/access_level")).and_then(Value::as_u64);
        let role = role("project_access").max(role("group_access"));
        // An administrator has no role in the project, and may do everything.
        ensure!(
            role.is_none_or(|role| role >= DEVELOPER),
            "the GitLab token can read the project and not make releases; give it the role Developer or a higher one"
        );
        Ok(())
    }

    fn find(&self, tag: &str) -> Result<Option<Published>> {
        match self.release(tag)? {
            Some(release) => self.public(release).map(Some),
            None => self.draft(tag),
        }
    }

    fn create(&self, content: &Content, draft: bool) -> Result<Published> {
        if !draft {
            return self.publish(content, &content.tag, &[]);
        }
        self.describe(content)?;
        self.draft(&content.tag)?.context("GitLab does not show the package that it has just taken")
    }

    fn update(&self, release: &Published, content: &Content, draft: bool) -> Result<Published> {
        if release.draft && draft {
            self.describe(content)?;
            return self.draft(&content.tag)?.context("GitLab does not show the package that it has just taken");
        }
        if release.draft {
            // Files may have come since the caller looked, and one without a link would never be found.
            let draft = self.draft(&release.tag)?.with_context(|| format!("the files of the release {} are gone", release.tag))?;
            let public = self.publish(content, &release.tag, &draft.assets)?;
            if let Some(package) = self.package(&version_of(&release.tag))? {
                for file in self.files(&package)?.into_iter().filter(|file| file.file_name == DRAFT) {
                    self.delete_file(&package, file.id)?;
                }
            }
            return Ok(public);
        }
        ensure!(!draft, "a release on GitLab cannot be hidden again");
        let text = json!({ "name": content.title, "description": content.body });
        self.public(self.http.json(&Method::PUT, &format!("{}/releases/{}", self.api, encoded(&release.tag)), &text)?)
    }

    fn pages(&self) -> Result<Vec<Page>> {
        let page = |release: Release| Page {
            id: 0,
            draft: false,
            url: format!("{}/-/releases/{}", self.page, encoded(&release.tag_name)),
            tag: release.tag_name,
            body: release.description.unwrap_or_default(),
        };
        Ok(self.list::<Release>("releases")?.into_iter().map(page).collect())
    }

    fn hides_draft(&self, tag: &str) -> Result<bool> {
        let Some(package) = self.package(&version_of(tag))? else { return Ok(false) };
        Ok(self.files(&package)?.iter().any(|file| file.file_name == DRAFT))
    }

    fn rewrite(&self, page: &Page, body: &str) -> Result<()> {
        // GitLab keeps every field that is left out.
        let url = format!("{}/releases/{}", self.api, encoded(&page.tag));
        self.http.tell(&Method::PUT, &url, Some(&json!({ "description": body })))
    }

    fn remove(&self, release: &Published) -> Result<()> {
        let mut version = version_of(&release.tag);
        if !release.draft {
            let url = format!("{}/releases/{}", self.api, encoded(&release.tag));
            let start = format!("/packages/generic/{PACKAGE}/");
            let links = self.release(&release.tag)?.map(|release| release.assets.links).unwrap_or_default();
            if let Some(own) = links.iter().find_map(|link| link.url.split_once(&start)?.1.split('/').next()) {
                version = own.to_owned();
            }
            match self.http.tell(&Method::DELETE, &url, None) {
                Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => {}
                result => result?,
            }
        }
        if let Some(package) = self.package(&version)? {
            self.http.tell(&Method::DELETE, &format!("{}/packages/{}", self.api, package.id), None)?;
        }
        if self.is_job {
            // A job may only read tags here, and removes them with git.
            return Ok(());
        }
        match self.http.tell(&Method::DELETE, &format!("{}/repository/tags/{}", self.api, encoded(&release.tag)), None) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    fn attach(&self, release: &Published, file: &Path) -> Result<Attached> {
        let name = name_of(file)?;
        ensure!(
            name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')),
            "GitLab gives `{name}` no lasting address; give the file a name of letters, digits, `.`, `-` and `_`"
        );
        ensure!(name != DRAFT, "`{DRAFT}` is the name of the file that describes a draft; give this one another name");
        let size = file.metadata().with_context(|| format!("{} cannot be read", file.display()))?.len();
        let made = self.put(&release.tag, name, &|| Ok(Body::sized(File::open(file)?, size)))?;
        let sha256 = digest::of(File::open(file)?)?;
        if made.file_sha256.as_ref() != Some(&sha256) {
            if let Some(package) = self.package(&version_of(&release.tag))? {
                self.delete_file(&package, made.id)?;
            }
            bail!("`{name}` arrived at GitLab changed; run the step again");
        }
        if !release.draft {
            let link = self.link(&version_of(&release.tag), name);
            self.http.tell(&Method::POST, &format!("{}/releases/{}/assets/links", self.api, encoded(&release.tag)), Some(&link))?;
        }
        self.attached(&release.tag, made)
    }

    fn read(&self, release: &Published, asset: &Attached) -> Result<Vec<u8>> {
        let url = self.address(&version_of(&release.tag), &asset.asset.name);
        Ok(self.http.send(&Method::GET, &url, &Ok)?.bytes()?.to_vec())
    }

    fn detach(&self, release: &Published, asset: &Attached) -> Result<()> {
        if !release.draft {
            let links = self.release(&release.tag)?.map(|release| release.assets.links).unwrap_or_default();
            for link in links.iter().filter(|link| link.name == asset.asset.name) {
                self.http.tell(
                    &Method::DELETE,
                    &format!("{}/releases/{}/assets/links/{}", self.api, encoded(&release.tag), link.id),
                    None,
                )?;
            }
        }
        match self.package(&version_of(&release.tag))? {
            Some(package) => self.delete_file(&package, asset.id),
            None => Ok(()),
        }
    }

    fn propose(&self, proposal: &Proposal) -> Result<String> {
        self.check_person("open merge requests")?;
        let (source, target) = (encoded(&proposal.head), encoded(&proposal.base));
        let open: Vec<MergeRequest> = self.list(&format!("merge_requests?state=opened&source_branch={source}&target_branch={target}"))?;
        let title = if proposal.draft && !proposal.title.starts_with("Draft: ") && !proposal.title.starts_with("WIP: ") {
            format!("Draft: {}", proposal.title)
        } else {
            proposal.title.clone()
        };
        let mut text = json!({ "title": title, "description": proposal.body, "add_labels": proposal.labels.join(",") });
        let request: MergeRequest = match open.iter().find(|request| request.is_own()) {
            Some(request) => self.http.json(&Method::PUT, &format!("{}/merge_requests/{}", self.api, request.iid), &text)?,
            None => {
                if let Some(fields) = text.as_object_mut() {
                    fields.remove("add_labels");
                    fields.extend([
                        ("labels".to_owned(), json!(proposal.labels.join(","))),
                        ("source_branch".to_owned(), json!(proposal.head)),
                        ("target_branch".to_owned(), json!(proposal.base)),
                    ]);
                }
                self.http.json(&Method::POST, &format!("{}/merge_requests", self.api), &text)?
            }
        };
        Ok(request.web_url)
    }

    fn proposals(&self, prefix: &str) -> Result<Vec<Proposed>> {
        self.check_person("see merge requests")?;
        let requests: Vec<MergeRequest> = self.list("merge_requests?state=opened")?;
        let own = requests.into_iter().filter(|request| request.source_branch.starts_with(prefix) && request.is_own());
        Ok(own
            .map(|request| Proposed {
                number: request.iid,
                branch: request.source_branch,
                url: request.web_url,
                body: request.description.unwrap_or_default(),
            })
            .collect())
    }

    fn declined(&self, branch: &str) -> Result<Vec<String>> {
        self.check_person("see merge requests")?;
        let requests: Vec<MergeRequest> = self.list(&format!("merge_requests?state=closed&source_branch={}", encoded(branch)))?;
        let own = requests.into_iter().filter(MergeRequest::is_own);
        Ok(own.filter_map(|request| request.description).collect())
    }

    fn withdraw(&self, pull: u64, text: &str) -> Result<()> {
        self.check_person("close merge requests")?;
        let url = format!("{}/merge_requests/{pull}", self.api);
        self.http.tell(&Method::POST, &format!("{url}/notes"), Some(&json!({ "body": text })))?;
        self.http.tell(&Method::PUT, &url, Some(&json!({ "state_event": "close" })))
    }

    fn comment(&self, issue: u64, text: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct Note {
            body: String,
        }
        self.check_person("comment on issues")?;
        // A commit can mention a number that is no issue here.
        if self.issue(issue)?.is_none() {
            return Ok(());
        }
        let there: Vec<Note> = self.list(&format!("issues/{issue}/notes"))?;
        if there.iter().any(|note| note.body == text) {
            return Ok(());
        }
        match self.http.tell(&Method::POST, &format!("{}/issues/{issue}/notes", self.api), Some(&json!({ "body": text }))) {
            // A locked discussion takes no comment, and that is its owner's choice.
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => Ok(()),
            result => result,
        }
    }

    fn label(&self, issue: u64, labels: &[String]) -> Result<()> {
        if labels.is_empty() {
            return Ok(());
        }
        self.check_person("label issues")?;
        match self.http.tell(&Method::PUT, &format!("{}/issues/{issue}", self.api), Some(&json!({ "add_labels": labels.join(",") }))) {
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(()),
            result => result,
        }
    }

    fn report(&self, title: &str, text: &str) -> Result<String> {
        self.check_person("open issues")?;
        if let Some(issue) = self.open_issues(title)?.into_iter().next() {
            self.comment(issue.iid, text)?;
            return Ok(issue.web_url);
        }
        let issue: Issue =
            self.http.json(&Method::POST, &format!("{}/issues", self.api), &json!({ "title": title, "description": text }))?;
        Ok(issue.web_url)
    }

    fn resolve(&self, title: &str, text: &str) -> Result<()> {
        self.check_person("close issues")?;
        for issue in self.open_issues(title)? {
            self.comment(issue.iid, text)?;
            self.http.tell(&Method::PUT, &format!("{}/issues/{}", self.api, issue.iid), Some(&json!({ "state_event": "close" })))?;
        }
        Ok(())
    }

    fn milestone(&self, title: &str) -> Result<Option<Milestone>> {
        self.check_person("see milestones")?;
        let found: Vec<ProjectMilestone> = self.list(&format!("milestones?title={}", encoded(title)))?;
        Ok(found.into_iter().next().map(|milestone| Milestone { id: milestone.id, open: milestone.state == "active" }))
    }

    fn close(&self, milestone: &Milestone) -> Result<()> {
        self.http.tell(&Method::PUT, &format!("{}/milestones/{}", self.api, milestone.id), Some(&json!({ "state_event": "close" })))
    }

    fn issues(&self, labels: &[String]) -> Result<Vec<Ticket>> {
        self.check_person("see issues")?;
        let issues: Vec<Issue> = self.list(&format!("issues?state=opened&labels={}", encoded(&labels.join(","))))?;
        Ok(issues.into_iter().map(Ticket::from).collect())
    }

    fn issue(&self, number: u64) -> Result<Option<Ticket>> {
        self.check_person("see issues")?;
        let issue: Option<Issue> = self.http.get(&format!("{}/issues/{number}", self.api))?;
        Ok(issue.map(Ticket::from))
    }

    fn unlabel(&self, issue: u64, label: &str) -> Result<()> {
        self.check_person("label issues")?;
        self.http.tell(&Method::PUT, &format!("{}/issues/{issue}", self.api), Some(&json!({ "remove_labels": label })))
    }

    fn jobs(&self, commit: &str) -> Result<Vec<CiJob>> {
        self.check_person("see pipelines")?;
        let pipelines: Vec<Pipeline> = self.list(&format!("pipelines?sha={}", encoded(commit)))?;
        let mut found = Vec::new();
        for pipeline in pipelines {
            let jobs: Vec<PipelineJob> = self.list(&format!("pipelines/{}/jobs", pipeline.id))?;
            found.extend(jobs.into_iter().map(|job| CiJob {
                workflow: job.stage,
                name: job.name,
                state: match job.status.as_str() {
                    "success" => CiState::Passed,
                    // Nobody has to start a manual job.
                    "skipped" | "manual" => CiState::Skipped,
                    "running" | "canceling" => CiState::Running,
                    "failed" | "canceled" => CiState::Failed,
                    _ => CiState::Waiting,
                },
                url: job.web_url,
            }));
        }
        Ok(found)
    }

    fn commit_author(&self, commit: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct User {
            username: String,
        }
        #[derive(Deserialize)]
        struct Entry {
            author: Option<User>,
        }
        let requests: Vec<Entry> =
            self.http.get(&format!("{}/repository/commits/{commit}/merge_requests", self.api))?.unwrap_or_default();
        Ok(requests.into_iter().find_map(|request| request.author.map(|user| user.username)))
    }

    fn pull_author(&self, number: u64) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct User {
            username: String,
        }
        #[derive(Deserialize)]
        struct Entry {
            author: Option<User>,
        }
        let request: Option<Entry> = self.http.get(&format!("{}/merge_requests/{number}", self.api))?;
        Ok(request.and_then(|found| found.author.map(|user| user.username)))
    }
}

#[cfg(test)]
mod tests {
    use super::version_of;

    #[test]
    fn each_tag_has_a_package_version_that_gitlab_takes() {
        assert_eq!(version_of("v1.2.3-rc.1+b"), "v1.2.3-rc.1+b");
        assert_eq!(version_of("@scope/a-v1.0.0"), "_40scope_2Fa-v1.0.0");
    }
}
