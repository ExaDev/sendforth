//! The settings of container images.

use super::InstalledFile;
use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A container image that holds the Linux binaries of a build, for each of its platforms.
///
/// The placeholders in names, tags, labels, variables and arguments are `{name}`, `{version}`, `{major}`, `{minor}`, `{patch}`, `{tag}`, `{commit}`, and `{repository}` for the repository's owner and name in lower case.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Image {
    /// Where to push it, such as `ghcr.io/{repository}`. A workflow's `GITHUB_TOKEN` is the credential for `ghcr.io`, and a GitLab job has its own for the registry in `CI_REGISTRY`; `docker login` stores those for others.
    pub names: Vec<Pattern>,
    /// The build whose binaries it holds. The one with the image's name when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// The tags. One that holds `{version}` is never moved. Any other moves to the newest release, and a prerelease or a version for another channel leaves it alone. A maintenance branch moves only those that hold `{major}` or `{minor}`. A nightly has the tag that moves to each nightly, `unreleased.nightly_tag`, in place of those.
    #[serde(default = "tags")]
    pub tags: Vec<Pattern>,
    /// The targets of the build to use. Every Linux target when left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The image to add the binaries to, such as `gcr.io/distroless/static-debian12:nonroot`. When left out the image holds nothing else, not even certificates, and only binaries that need no system library run in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Files to add besides the binaries, which go into `/usr/local/bin`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<InstalledFile>,
    /// What a container runs. The first binary when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// The arguments that a container gets when its user gives none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// The user that a container runs as. The base image's when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The directory that a container starts in. The base image's when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    /// Environment variables of a container.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, Pattern>,
    /// Ports that a container listens on, such as `8080/tcp`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<String>,
    /// Labels, which the image's index also has as annotations. They are added to the version, revision, source, title, description, licence and time that sendforth writes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, Pattern>,
    /// Your own Dockerfile, from the repository's root, which `docker buildx` builds. It finds each platform's binaries in the directory `$TARGETPLATFORM`, and `files` under their own paths. The settings from `base` to `ports` belong in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dockerfile: Option<String>,
    /// Build arguments for your own Dockerfile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub arguments: BTreeMap<String, Pattern>,
}

fn tags() -> Vec<Pattern> {
    vec![Pattern::known("{version}"), Pattern::known("latest")]
}
