//! What the packages say about the release they belong to, and what the release calls its files.

use anyhow::{Context as _, Result, ensure};
use sendforth::digest;
use sendforth_core::build::Prepared;
use sendforth_core::plan::Plan;
use sendforth_core::target::{Os, Target};
use std::fs::File;
use std::path::Path;

/// The build in the configuration that makes the program.
pub const PROGRAM: &str = "sendforth";

/// The build in the configuration that makes the shared libraries.
pub const LIBRARY: &str = "library";

/// One release of sendforth.
#[derive(Clone, Debug)]
pub struct Release {
    /// Its version.
    pub version: semver::Version,
    /// Its tag.
    pub tag: String,
    /// Its repository's address.
    pub url: String,
    /// The platforms that have a shared library.
    pub targets: Vec<Target>,
}

impl Release {
    /// The release in a plan.
    ///
    /// # Errors
    ///
    /// Fails when the plan does not release sendforth's libraries.
    pub fn read(plan: &Plan) -> Result<Self> {
        let mut jobs = plan.jobs.iter().filter(|job| job.build == LIBRARY).peekable();
        let first = jobs.peek().context("the plan builds no libraries")?;
        let release = Prepared::new(plan, &first.build, &first.target)?.release;
        Ok(Self {
            version: release.version.clone(),
            tag: release.tag.clone(),
            url: plan.url.clone().context("the repository has no address")?,
            targets: jobs.map(|job| Ok(Target::parse(&job.target)?)).collect::<Result<_>>()?,
        })
    }

    /// The name of the macOS framework among the release's files.
    #[must_use]
    pub fn framework(&self) -> String {
        format!("{FRAMEWORK}.xcframework.zip")
    }

    /// Where the release's file `name` can be fetched from.
    #[must_use]
    pub fn asset(&self, name: &str) -> String {
        format!("{}/releases/download/{}/{name}", self.url, self.tag)
    }
}

/// The name of the shared library for `target` among the files of the release at `tag`.
#[must_use]
pub fn library(tag: &str, target: &Target) -> String {
    format!("libsendforth-{tag}-{}.{}", target.triple, extension(target))
}

/// The name of the macOS framework.
pub const FRAMEWORK: &str = "Sendforth";

/// The extension of a shared library.
#[must_use]
pub const fn extension(target: &Target) -> &'static str {
    match target.os {
        Os::Macos => "dylib",
        Os::Linux => "so",
        Os::Windows => "dll",
    }
}

/// The name that Cargo gives the shared library.
#[must_use]
pub fn built(target: &Target) -> String {
    let prefix = if target.os == Os::Windows { "" } else { "lib" };
    format!("{prefix}sendforth.{}", extension(target))
}

/// The digest of a file that the release will hold.
///
/// # Errors
///
/// Fails when the file is not there, because a package that names a file must be able to check it.
pub fn digest_of(files: &Path, name: &str) -> Result<String> {
    let path = files.join(name);
    ensure!(path.is_file(), "{} is missing; the release has to hold it before its tag is made", path.display());
    digest::of(File::open(&path)?)
}
