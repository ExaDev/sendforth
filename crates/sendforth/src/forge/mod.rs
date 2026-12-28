//! Releases, issues and pull requests on the service that hosts the repository.

pub mod github;

use anyhow::Result;
use schemars::JsonSchema;
use sendforth_core::tap::Asset;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// The seconds between one look for a release that must be there and the next.
const LISTED_AFTER: [u64; 5] = [1, 2, 4, 8, 16];

/// A release on a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// The forge's own id for it.
    pub id: u64,
    /// Whether only the repository's maintainers can see it.
    pub draft: bool,
    /// Whether the forge says that it is not for everyone.
    pub prerelease: bool,
    /// Its page.
    pub url: String,
    /// Its title.
    pub title: String,
    /// The notes it shows.
    pub body: String,
    /// The files attached to it.
    pub assets: Vec<Attached>,
}

/// A file attached to a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    /// The forge's own id for it.
    pub id: u64,
    /// Its size in bytes.
    pub size: u64,
    /// Whether it arrived whole.
    pub complete: bool,
    /// Its name, address and digest. The address is the one it has once the release is public.
    pub asset: Asset,
}

/// What a release says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    /// The tag it belongs to.
    pub tag: String,
    /// The title.
    pub title: String,
    /// The notes.
    pub body: String,
    /// Whether the forge should say that it is not for everyone.
    pub prerelease: bool,
    /// Whether the forge should call it the latest one.
    pub latest: bool,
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

/// The forge that hosts the repository at `url`.
///
/// # Errors
///
/// Fails when the address is not one of a repository on a forge that sendforth knows.
pub fn open(url: &str) -> Result<Box<dyn Forge>> {
    open_as(url, None)
}

/// The forge that hosts the repository at `url`, with this credential in place of the one in the environment.
///
/// # Errors
///
/// Fails when the address is not one of a repository on a forge that sendforth knows.
pub fn open_as(url: &str, token: Option<String>) -> Result<Box<dyn Forge>> {
    Ok(Box::new(github::GitHub::open(url, token)?))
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
    fn update(&self, id: u64, content: &Content, draft: bool) -> Result<Published>;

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
    fn read(&self, asset: u64) -> Result<Vec<u8>>;

    /// Removes an attached file.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn detach(&self, asset: u64) -> Result<()>;

    /// Opens the pull request, or brings the open one from the same branch up to date, and returns its page.
    ///
    /// # Errors
    ///
    /// Fails when the forge refuses.
    fn propose(&self, proposal: &Proposal) -> Result<String>;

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
    /// Fails when the forge refuses.
    fn attest(&self, bundle: &serde_json::Value) -> Result<()>;

    /// Whether the forge has a statement of this kind about the file with this SHA-256 digest.
    ///
    /// # Errors
    ///
    /// Fails when the forge cannot be asked.
    fn is_attested(&self, sha256: &str, kind: &str) -> Result<bool>;
}
