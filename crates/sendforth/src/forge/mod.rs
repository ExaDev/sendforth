//! Releases, issues and pull requests on the service that hosts the repository.

pub mod contribution;
pub mod gitea;
pub mod github;
pub mod gitlab;
pub mod place;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use sendforth_core::config::{ForgeKind, ForgeSettings};
use sendforth_core::tap::Asset;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// The seconds between one look for a release that must be there and the next.
const LISTED_AFTER: [u64; 5] = [1, 2, 4, 8, 16];

/// A release on a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// The forge's own id for it. Zero on a forge that knows releases by their tags.
    pub id: u64,
    /// The tag it belongs to.
    pub tag: String,
    /// The title it shows.
    pub title: String,
    /// Whether it is still kept from the public.
    pub draft: bool,
    /// Whether the forge says that it is not for everyone. `None` on a forge that says nothing about that.
    pub prerelease: Option<bool>,
    /// Its page.
    pub url: String,
    /// The notes it shows.
    pub body: String,
    /// The files attached to it.
    pub assets: Vec<Attached>,
}

/// The page of a release, without its files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// The forge's own id for the release. Zero on a forge that knows releases by their tags.
    pub id: u64,
    /// The tag it belongs to.
    pub tag: String,
    /// Whether it is still kept from the public.
    pub draft: bool,
    /// Its address.
    pub url: String,
    /// The notes it shows.
    pub body: String,
}

/// A file attached to a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    /// The forge's own id for it.
    pub id: u64,
    /// Whether it arrived whole.
    pub complete: bool,
    /// Its name, address, digest and size. The address is the one it has once the release is public.
    pub asset: Asset,
}

/// What a release says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    /// The tag it belongs to.
    pub tag: String,
    /// The commit to put the tag on when it does not exist.
    pub commit: String,
    /// The title.
    pub title: String,
    /// The notes.
    pub body: String,
    /// Whether the forge should say that it is not for everyone.
    pub prerelease: bool,
    /// Whether the forge should call it the latest one.
    pub latest: bool,
    /// When it was released, in seconds since the Unix epoch, for a release that gets its page later.
    pub released: Option<i64>,
}

/// A pull request to open or to bring up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// The branch it merges.
    pub head: String,
    /// The branch it merges into.
    pub base: String,
    /// The title.
    pub title: String,
    /// The text.
    pub body: String,
    /// The labels.
    pub labels: Vec<String>,
    /// Whether the pull request is opened as a draft.
    pub draft: bool,
}

/// A file change in a commit written through a forge's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchFile {
    /// The file's path, from the repository's root.
    pub path: String,
    /// The file's bytes, or `None` to remove it.
    pub content: Option<Vec<u8>>,
}

/// A commit to write directly on a branch through a forge's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCommit {
    /// The branch to commit on.
    pub branch: String,
    /// The commit that the branch is expected to start from.
    pub expected_head: String,
    /// The commit message.
    pub message: String,
    /// The files to add, update or delete.
    pub files: Vec<BranchFile>,
}

/// A pull request that is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposed {
    /// Its number.
    pub number: u64,
    /// The branch it merges.
    pub branch: String,
    /// Its page.
    pub url: String,
    /// The text.
    pub body: String,
}

/// One job that a CI service runs for a commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CiJob {
    /// The workflow it belongs to.
    pub workflow: String,
    /// Its name.
    pub name: String,
    /// How far it is.
    pub state: CiState,
    /// Its page.
    pub url: String,
}

/// How far a CI job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CiState {
    /// It has not started.
    Waiting,
    /// It runs.
    Running,
    /// It succeeded.
    Passed,
    /// It failed or was stopped.
    Failed,
    /// It did not have to run.
    Skipped,
}

/// A milestone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Milestone {
    /// The forge's own id for it.
    pub id: u64,
    /// Whether it is open.
    pub open: bool,
}

/// An issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Ticket {
    /// What its tracker calls it, such as `12` or `DEMO-12`.
    pub key: String,
    /// Its title.
    pub title: String,
    /// Its page.
    pub url: String,
    /// Its labels on a forge, or its status in a tracker that has one.
    pub states: Vec<String>,
}

/// The forge that hosts the repository at `url`.
///
/// # Errors
///
/// Fails when the address is not one of a repository on a forge, or nothing but the address itself names the server.
pub fn open(kind: ForgeKind, url: &str, settings: &ForgeSettings) -> Result<Box<dyn Forge>> {
    open_as(kind, url, settings, None)
}

/// The forge that hosts the repository at `url`, with this credential in place of the one in the environment.
///
/// # Errors
///
/// Fails when the address is not one of a repository on a forge, or nothing but the address itself names the server.
pub fn open_as(kind: ForgeKind, url: &str, settings: &ForgeSettings, token: Option<String>) -> Result<Box<dyn Forge>> {
    if kind == ForgeKind::Git {
        let host = url.split('/').nth(2).unwrap_or(url);
        bail!("{host} is not a forge that sendforth knows; if it is one, set `forge.kind` and `forge.url`");
    }
    let place = place::place(kind, url, settings)?;
    Ok(match kind {
        ForgeKind::Gitlab => Box::new(gitlab::GitLab::open(&place, token)?),
        ForgeKind::Gitea | ForgeKind::Forgejo => Box::new(gitea::Gitea::open(&place, token)?),
        ForgeKind::Github | ForgeKind::Git => Box::new(github::GitHub::open(&place, token)?),
    })
}

/// The name that a file is attached under.
fn name_of(file: &Path) -> Result<&str> {
    file.file_name().and_then(|name| name.to_str()).with_context(|| format!("{} has no usable name", file.display()))
}

/// The media type of an asset, by its extension.
fn media_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("gz" | "tgz") => "application/gzip",
        Some("zip" | "whl") => "application/zip",
        Some("json") => "application/json",
        Some("sha256" | "txt" | "SHA256SUMS") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// A service that hosts the repository.
pub trait Forge {
    /// Fails unless the credential can write releases.
    ///
    /// # Errors
    ///
    /// Fails with what is missing.
    fn check_access(&self) -> Result<()>;

    /// The release with this tag, drafts included.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn find(&self, tag: &str) -> Result<Option<Published>>;

    /// The release with this tag, which an earlier step made. A forge can take some seconds to list a new release, so this looks again for a while before it says that there is none.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn expect(&self, tag: &str) -> Result<Option<Published>> {
        for wait in LISTED_AFTER {
            if let Some(found) = self.find(tag)? {
                return Ok(Some(found));
            }
            std::thread::sleep(Duration::from_secs(wait));
        }
        self.find(tag)
    }

    /// Makes a release for a tag that exists. A draft is not public.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn create(&self, content: &Content, draft: bool) -> Result<Published>;

    /// Changes what a release says and whether it is a draft.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn update(&self, release: &Published, content: &Content, draft: bool) -> Result<Published>;

    /// The page of every release. A draft is among them only where the forge itself lists it as one.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn pages(&self) -> Result<Vec<Page>>;

    /// Whether there is a draft for this tag that [`Forge::pages`] leaves out.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn hides_draft(&self, _tag: &str) -> Result<bool> {
        Ok(false)
    }

    /// Changes the notes of a release and nothing else: it keeps its title, and stays the latest one, a prerelease or a draft if it is that.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn rewrite(&self, page: &Page, body: &str) -> Result<()>;

    /// Removes a release, its files and its tag.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn remove(&self, release: &Published) -> Result<()>;

    /// Attaches a file under its own name.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or the forge refuses.
    fn attach(&self, release: &Published, file: &Path) -> Result<Attached>;

    /// The content of an attached file.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn read(&self, release: &Published, asset: &Attached) -> Result<Vec<u8>>;

    /// Removes an attached file.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn detach(&self, release: &Published, asset: &Attached) -> Result<()>;

    /// Opens the pull request, or brings the open one from the same branch up to date, and returns its page.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn propose(&self, proposal: &Proposal) -> Result<String>;

    /// Commits files directly on a branch through the forge's API, creating or resetting the branch to `expected_head` first. Returns `Ok(None)` when this forge does not support committing through its API.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses or reports an error.
    fn commit_branch(&self, _commit: &BranchCommit) -> Result<Option<String>> {
        Ok(None)
    }

    /// The open pull requests from branches of this repository whose names start with `prefix`.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn proposals(&self, prefix: &str) -> Result<Vec<Proposed>>;

    /// The texts of the pull requests from this branch that were closed without being merged.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn declined(&self, branch: &str) -> Result<Vec<String>>;

    /// Closes a pull request, and says why.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn withdraw(&self, pull: u64, text: &str) -> Result<()>;

    /// Comments on an issue or pull request, unless a comment with the same text is there.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn comment(&self, issue: u64, text: &str) -> Result<()>;

    /// Labels an issue or pull request.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn label(&self, issue: u64, labels: &[String]) -> Result<()>;

    /// Opens an issue with this title, or adds to the open one, and returns its page.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn report(&self, title: &str, text: &str) -> Result<String>;

    /// Closes the open issues with this title.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn resolve(&self, title: &str, text: &str) -> Result<()>;

    /// The milestone with this title.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn milestone(&self, title: &str) -> Result<Option<Milestone>>;

    /// Closes a milestone.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn close(&self, milestone: &Milestone) -> Result<()>;

    /// The open issues that have all of these labels, newest first.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn issues(&self, labels: &[String]) -> Result<Vec<Ticket>>;

    /// The issue with this number.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn issue(&self, number: u64) -> Result<Option<Ticket>>;

    /// Takes a label off an issue that has it.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn unlabel(&self, issue: u64, label: &str) -> Result<()>;

    /// The CI jobs of a commit.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn jobs(&self, commit: &str) -> Result<Vec<CiJob>>;

    /// Stores a signed statement about files, where the forge's own tools look for it.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses. Only GitHub has a place for them.
    fn attest(&self, _bundle: &serde_json::Value) -> Result<()> {
        bail!("only GitHub keeps statements of where files were built")
    }

    /// Whether the forge has a statement of this kind about the file with this SHA-256 digest.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn is_attested(&self, _sha256: &str, _kind: &str) -> Result<bool> {
        Ok(false)
    }

    /// The forge username of the author of a commit or its associated pull request, when known.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn commit_author(&self, _commit: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// The forge username of the author of a pull or merge request, when known.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn pull_author(&self, _number: u64) -> Result<Option<String>> {
        Ok(None)
    }
}
