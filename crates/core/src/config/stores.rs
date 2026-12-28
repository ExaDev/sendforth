//! The settings of the servers that a release's files are copied to, and of the archive of its source.
//!
//! No setting here holds a credential, because the plan holds the configuration and a workflow stores the plan. Each names the variable that does.

use super::ArchiveFormat;
use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A server that `deliver` copies the files of a release to.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Store {
    /// A bucket of Amazon S3, or of a service with its interface.
    S3(S3Store),
    /// A repository of files in Artifactory.
    Artifactory(ArtifactoryStore),
    /// Any server that takes a file at an address.
    Http(HttpStore),
    /// A directory reached through SSH.
    Ssh(SshStore),
    /// A directory reached through FTP.
    Ftp(FtpStore),
}

impl Store {
    /// Globs of the names of the files to copy. Every file when empty.
    #[must_use]
    pub fn files(&self) -> &[String] {
        match self {
            Self::S3(store) => &store.files,
            Self::Artifactory(store) => &store.files,
            Self::Http(store) => &store.files,
            Self::Ssh(store) => &store.files,
            Self::Ftp(store) => &store.files,
        }
    }
}

/// Where the files of one release go when nothing else is set.
fn directory() -> Pattern {
    Pattern::known("{name}/{tag}")
}

fn region() -> String {
    "us-east-1".to_owned()
}

/// A bucket. The credential is in `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and, for one that expires, `AWS_SESSION_TOKEN`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct S3Store {
    /// The bucket.
    pub bucket: String,
    /// Its region.
    #[serde(default = "region")]
    pub region: String,
    /// The address of a service other than Amazon's, such as `https://minio.example.com`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Whether the bucket is the first part of the path and not of the host name. On when `endpoint` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_style: Option<bool>,
    /// The start of each key. The placeholders are `{name}`, `{version}` and `{tag}`.
    #[serde(default = "directory")]
    pub path: Pattern,
    /// Headers to store with each file, by name in lower case, such as `cache-control`, `content-disposition` or `x-amz-acl`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Globs of the names of the files to copy. Every file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// A repository in Artifactory. The password, or without a `username` the access token, is in `SENDFORTH_UPLOAD_<NAME>`, where `<NAME>` is that of this entry in capitals.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtifactoryStore {
    /// The address of the repository, such as `https://example.jfrog.io/artifactory/releases`.
    pub url: String,
    /// The directory in it. The placeholders are `{name}`, `{version}` and `{tag}`.
    #[serde(default = "directory")]
    pub path: Pattern,
    /// The user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// A file of certificates in PEM form to trust besides the system's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificates: Option<String>,
    /// A PEM file with this side's own certificate and its key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Globs of the names of the files to copy. Every file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// How a file is sent.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HttpMethod {
    /// `PUT`.
    #[default]
    Put,
    /// `POST`.
    Post,
}

fn yes() -> bool {
    true
}

/// A server that takes files. The secret is in `SENDFORTH_UPLOAD_<NAME>`, where `<NAME>` is that of this entry in capitals. It is the password of `username`, or whatever a header holds it as, or without either a bearer token.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpStore {
    /// The address of each file. The placeholders are `{file}`, `{name}`, `{version}` and `{tag}`.
    pub url: Pattern,
    /// How it is sent.
    #[serde(default)]
    pub method: HttpMethod,
    /// Whether a file can be read back from its address, which is how a second run finds that there is nothing to do. When it cannot, each run sends every file.
    #[serde(default = "yes")]
    pub readable: bool,
    /// The user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Headers to send with each file. The placeholders are `{secret}` and `{sha256}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Pattern>,
    /// A file of certificates in PEM form to trust besides the system's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificates: Option<String>,
    /// A PEM file with this side's own certificate and its key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Globs of the names of the files to copy. Every file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// How files go through SSH.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SshProtocol {
    /// SFTP, which needs no shell on the server.
    #[default]
    Sftp,
    /// The older protocol of `scp`, for a server without SFTP. It needs a shell there.
    Scp,
}

/// A directory reached with the `ssh` programs of this machine, their configuration and their agent. A private key can also be in `SENDFORTH_UPLOAD_<NAME>`, where `<NAME>` is that of this entry in capitals.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SshStore {
    /// The server.
    pub host: String,
    /// The user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// How files are sent.
    #[serde(default)]
    pub protocol: SshProtocol,
    /// The lines of a `known_hosts` file for the server, which `ssh-keyscan` prints. This machine's own file when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hosts: Option<String>,
    /// The directory. The placeholders are `{name}`, `{version}` and `{tag}`.
    #[serde(default = "directory")]
    pub path: Pattern,
    /// Globs of the names of the files to copy. Every file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// How an FTP connection is encrypted.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FtpEncryption {
    /// From the point where the client asks for it, before the password.
    #[default]
    Explicit,
    /// From the start, on a port of its own.
    Implicit,
    /// Not at all: everyone on the way can read the password and change the files.
    None,
}

/// A directory reached through FTP. The password is in `SENDFORTH_UPLOAD_<NAME>`, where `<NAME>` is that of this entry in capitals.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FtpStore {
    /// The server.
    pub host: String,
    /// The user.
    pub username: String,
    /// The port. 21 when left out, or 990 for implicit encryption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// How the connection is encrypted.
    #[serde(default)]
    pub encryption: FtpEncryption,
    /// The directory. The placeholders are `{name}`, `{version}` and `{tag}`.
    #[serde(default = "directory")]
    pub path: Pattern,
    /// A file of certificates in PEM form to trust besides the system's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificates: Option<String>,
    /// Globs of the names of the files to copy. Every file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// An archive of the source at the release's tag. Forges offer one of their own, whose digest can change.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SourceArchive {
    /// The archive's name without its extension, which is also the directory in it. The placeholders are `{name}`, `{version}` and `{tag}`.
    pub name: Pattern,
    /// Its format, `tar.gz` or `zip`.
    pub format: ArchiveFormat,
}

impl Default for SourceArchive {
    fn default() -> Self {
        Self { name: Pattern::known("{name}-{version}-source"), format: ArchiveFormat::TarGz }
    }
}

/// Builds between releases, whose versions are never tagged.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Unreleased {
    /// The version of what `plan --snapshot` builds. The placeholders are `{version}`, the version that comes next, `{date}`, such as `20260131`, and `{commit}`, the start of its id.
    pub snapshot: Pattern,
    /// The version of what `plan --nightly` releases, with the same placeholders.
    pub nightly: Pattern,
    /// The tag that moves to each nightly. `nightly` when left out, and `{name}-nightly` in a repository that releases several things.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nightly_tag: Option<Pattern>,
}

impl Default for Unreleased {
    fn default() -> Self {
        // A commit's id can be all digits with a zero in front, which is no part of a version. The letter prevents that.
        Self {
            snapshot: Pattern::known("{version}-snapshot.{date}.g{commit}"),
            nightly: Pattern::known("{version}-nightly.{date}.g{commit}"),
            nightly_tag: None,
        }
    }
}
