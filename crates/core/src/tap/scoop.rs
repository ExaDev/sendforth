//! Scoop manifests.

use super::{Context, Destination, Manager, TapError};
use crate::config::{Listing, Scoop};
use crate::target::{Arch, Os};
use serde::Serialize;
use std::collections::BTreeMap;

impl Manager for Scoop {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, _: &str) -> String {
        "bucket".to_owned()
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{name}.json"))
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        context.commit(self, vec![(format!("{}.json", context.name), context.scoop()?)])
    }
}

impl Context<'_> {
    fn scoop(&self) -> Result<String, TapError> {
        let mut architecture = BTreeMap::new();
        let mut programs = Vec::new();
        for (job, asset) in self.archives_allowing_tree(Os::Windows)? {
            programs = if job.build.makes() == crate::config::Makes::Tree {
                job.tree_launchers()
            } else {
                job.programs().into_iter().map(|program| job.target.program(program)).collect()
            };
            let name = if job.target.arch == Arch::Arm64 { "arm64" } else { "64bit" };
            architecture.insert(
                name,
                Download { url: &asset.url, hash: &asset.sha256, extract_dir: job.build.archive.directory.then(|| job.stem.clone()) },
            );
        }
        if architecture.is_empty() {
            return Err(self.missing(format!("build.{} has no Windows target", self.build)));
        }
        let manifest = Manifest {
            version: self.release.version.to_string(),
            description: self.description()?,
            homepage: self.homepage()?,
            license: self.license().ok_or_else(|| self.missing("set `listing.license`"))?,
            architecture,
            bin: programs,
        };
        let mut json = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(&mut json, serde_json::ser::PrettyFormatter::with_indent(b"    "));
        manifest.serialize(&mut serializer).map_err(|error| self.missing(error.to_string()))?;
        json.push(b'\n');
        String::from_utf8(json).map_err(|error| self.missing(error.to_string()))
    }
}

/// A Scoop manifest.
#[derive(Serialize)]
struct Manifest<'a> {
    version: String,
    description: &'a str,
    homepage: &'a str,
    license: &'a str,
    architecture: BTreeMap<&'static str, Download<'a>>,
    bin: Vec<String>,
}

/// What Scoop downloads for one architecture.
#[derive(Serialize)]
struct Download<'a> {
    url: &'a str,
    hash: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    extract_dir: Option<String>,
}
