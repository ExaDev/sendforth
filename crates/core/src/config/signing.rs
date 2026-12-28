//! The settings of the signatures beside a release's files, and of the statements of where the files were built.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How the files of the builds and the container images are signed. Nothing is signed unless one of these is set.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Signing {
    /// Sigstore signatures, which `cosign` verifies: `<file>.sigstore.json` for a file, and one in the registry for an image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigstore: Option<Sigstore>,
    /// OpenPGP signatures of the files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpg: Option<Gpg>,
    /// Whether to make a minisign signature of each file, `<file>.minisig`. The job needs the secret key file's text in `MINISIGN_PRIVATE_KEY`, and its password in `MINISIGN_PASSWORD` if it has one.
    pub minisign: bool,
    /// Whether to give the forge a signed statement of which workflow built each file and image, and one for each list of components. `gh attestation verify` checks them, and only GitHub keeps them.
    pub attestations: bool,
    /// The Sigstore services that sign without a stored key, when they are not the public ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub services: Option<SigstoreServices>,
}

/// Sigstore signatures.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Sigstore {
    /// A key that the `cosign` command takes: `env://COSIGN_PRIVATE_KEY`, or the address of one in a key service. The password is in `COSIGN_PASSWORD`. When left out, the identity of the CI job signs, and nothing is stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Whether to record a signature made with a key in the public log. One made without a key is always recorded.
    pub log: bool,
}

impl Default for Sigstore {
    fn default() -> Self {
        Self { key: None, log: true }
    }
}

/// OpenPGP signatures, which the `gpg` command makes. The job needs the secret key in `GPG_PRIVATE_KEY` unless `gpg` has it, and its passphrase in `GPG_PASSPHRASE` if it has one.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Gpg {
    /// The key to sign with, as an id, a fingerprint or an address. The first secret key when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Whether a signature is text, `<file>.asc`, or binary, `<file>.sig`.
    pub armor: bool,
}

impl Default for Gpg {
    fn default() -> Self {
        Self { key: None, armor: true }
    }
}

/// The addresses of a Sigstore instance.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SigstoreServices {
    /// The certificate authority, Fulcio.
    pub fulcio: String,
    /// The transparency log, Rekor, with version 1 of its interface. Without one, the timestamp proves when a signature was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rekor: Option<String>,
    /// The timestamp authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

impl Signing {
    /// The ends of the names of the signatures that each file gets.
    #[must_use]
    pub fn extensions(&self) -> Vec<&'static str> {
        let gpg = self.gpg.as_ref().map(|gpg| if gpg.armor { ".asc" } else { ".sig" });
        [self.sigstore.as_ref().map(|_| ".sigstore.json"), gpg, self.minisign.then_some(".minisig")].into_iter().flatten().collect()
    }

    /// The file that `name` is a signature of, or `None` when it is no signature.
    #[must_use]
    pub fn signed<'a>(&self, name: &'a str) -> Option<&'a str> {
        self.extensions().into_iter().find_map(|extension| name.strip_suffix(extension))
    }
}
