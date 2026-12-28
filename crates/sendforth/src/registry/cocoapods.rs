//! A git repository of podspecs. The trunk of CocoaPods is read-only, as <https://blog.cocoapods.org/CocoaPods-Specs-Repo/> announced.

use super::{First, Presence, Registry, Wanted, check_content, check_trusted, field, only};
use crate::git::{Author, Git};
use crate::steps::Report;
use crate::tapping::{Target, elsewhere, host, tap_token};
use anyhow::{Context as _, Result};
use reqwest::Url;
use semver::Version;
use sendforth_core::config::{Config, SpecsRepository};
use sendforth_core::plan::{Plan, Release};
use sendforth_core::tap::File;
use std::cell::OnceCell;
use std::path::{Path, PathBuf};

/// A repository of podspecs.
pub struct Specs {
    repository: String,
    /// The address of the repository that is released. The other one is on the same forge.
    url: Option<String>,
    /// The configured name and address of whoever commits.
    author: (Option<String>, Option<String>),
    /// What git has of the repository, once something has been asked of it.
    copy: OnceCell<Copied>,
}

struct Copied {
    git: Git,
    remote: String,
    branch: String,
    // Held because dropping it removes the files.
    _scratch: tempfile::TempDir,
}

impl Copied {
    fn target(&self) -> Target<'_> {
        Target { git: &self.git, remote: &self.remote, branch: &self.branch }
    }
}

/// Where CocoaPods looks for a version.
fn place(name: &str, version: &Version) -> String {
    format!("{name}/{version}/{name}.podspec.json")
}

impl Specs {
    pub fn new(settings: &SpecsRepository, config: &Config, url: Option<&str>) -> Self {
        Self {
            repository: settings.repository.clone(),
            url: url.map(str::to_owned),
            author: (config.commit.author_name.clone(), config.commit.author_email.clone()),
            copy: OnceCell::new(),
        }
    }

    fn copy(&self) -> Result<&Copied> {
        if self.copy.get().is_none() {
            let scratch = tempfile::tempdir()?;
            // Looking needs no credential where everybody may look, so one that may not go there is left out.
            let token = tap_token().filter(|_| self.check().is_ok());
            let (git, remote, branch) = elsewhere(&host(self.url.as_deref())?, &self.repository, scratch.path(), token.as_deref())?;
            self.copy.set(Copied { git, remote, branch, _scratch: scratch }).ok();
        }
        self.copy.get().context("the copy of the repository is gone")
    }
}

impl Registry for Specs {
    fn name(&self) -> &str {
        &self.repository
    }

    fn check(&self) -> Result<()> {
        // GitHub's runner sets this for each step, and no step can change it for another.
        let own = std::env::var("GITHUB_SERVER_URL").ok().and_then(|url| Url::parse(&url).ok()?.host_str().map(str::to_owned));
        let public: Vec<&str> = std::iter::once("github.com").chain(own.as_deref()).collect();
        check_trusted(&host(self.url.as_deref())?, &public)
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let copy = self.copy()?;
        let tip = copy.target().tip()?.with_context(|| format!("{} has no branch `{}`", self.repository, copy.branch))?;
        let has = |path: &str| copy.git.run(["cat-file", "-e", &format!("{tip}:{path}")], &[]).is_ok();
        let name = &wanted.package.published_name;
        Ok(match (has(&place(name, wanted.version)), has(name)) {
            (true, _) => Presence::Version,
            (false, true) => Presence::Package,
            (false, false) => Presence::Nothing,
        })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        only(files, &format!("{}-{}.podspec.json", wanted.package.published_name, wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let podspec: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file)?).with_context(|| format!("{} is not JSON", file.display()))?;
        check_content(file, field(&podspec, "name"), field(&podspec, "version"), wanted)
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        if self.presence(&Wanted { package: &release.package, version, wheels: 0 })? == Presence::Version {
            report.already(format!("publish {name} {version} to {}", self.repository));
            return Ok(());
        }
        let copy = self.copy()?;
        let author = Author::choose(&copy.git, self.author.0.as_deref(), self.author.1.as_deref());
        let file = File { path: place(name, version), text: std::fs::read_to_string(file)?, executable: false, merged: false };
        // What `pod repo push` calls such a commit.
        copy.target().bring_up_to_date(report, &[file], &self.repository, &format!("[Add] {name} ({version})"), &author)?;
        Ok(())
    }

    fn has_credential(&self) -> bool {
        tap_token().is_some()
    }

    fn first(&self, _: &str) -> Option<First> {
        Some(First {
            before: None,
            token: format!("make one that may write to {} and set it in SENDFORTH_TAP_TOKEN", self.repository),
            instead: None,
            afterwards: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_to_no_other_forge() {
        let settings = SpecsRepository { repository: "o/specs".to_owned() };
        let check = |url| Specs::new(&settings, &Config::default(), Some(url)).check();
        assert!(check("https://github.com/o/demo").is_ok());
        let error = check("https://git.example.com/o/demo").unwrap_err().to_string();
        assert!(error.contains("set SENDFORTH_REGISTRIES"), "{error}");
    }
}
