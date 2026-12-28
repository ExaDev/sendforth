//! Container registries, over the interface that the Open Container Initiative defines.

use crate::credentials::variable;
use crate::digest;
use crate::forge::place::github_token;
use anyhow::{Context as _, Result, bail, ensure};
use docker_credential::{CredentialRetrievalError, DockerCredential};
use oci_client::blocking::Client;
use oci_client::client::{ClientConfig, ClientProtocol};
use oci_client::errors::OciDistributionError;
use oci_client::secrets::RegistryAuth;
use oci_client::{Reference, RegistryOperation};
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The media type of an image for several platforms.
pub(crate) const INDEX: &str = "application/vnd.oci.image.index.v1+json";
/// The media type of an image for one platform.
pub(crate) const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
/// The media type of an image's settings.
pub(crate) const CONFIG: &str = "application/vnd.oci.image.config.v1+json";
/// The media type of a compressed layer.
pub(crate) const LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
/// Everything that a registry may have under a tag.
const ANY: [&str; 4] =
    [INDEX, MANIFEST, "application/vnd.docker.distribution.manifest.list.v2+json", "application/vnd.docker.distribution.manifest.v2+json"];

/// What one document in a registry says about another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Descriptor {
    pub media_type: String,
    pub digest: String,
    pub size: usize,
}

impl Descriptor {
    /// Describes `content`.
    pub fn of(media_type: &str, content: &[u8]) -> Result<Self> {
        Ok(Self { media_type: media_type.to_owned(), digest: format!("sha256:{}", digest::of(content)?), size: content.len() })
    }
}

/// A manifest or an index, as the registry has it.
#[derive(Clone, Debug)]
pub(crate) struct Document {
    pub descriptor: Descriptor,
    pub bytes: Vec<u8>,
    pub value: Value,
}

impl Document {
    /// Reads a manifest or an index.
    pub fn new(bytes: Vec<u8>) -> Result<Self> {
        let value: Value = serde_json::from_slice(&bytes).context("a manifest is not JSON")?;
        let is_index = value.get("manifests").is_some();
        let kind = value.get("mediaType").and_then(Value::as_str).unwrap_or(if is_index { INDEX } else { MANIFEST });
        Ok(Self { descriptor: Descriptor::of(kind, &bytes)?, bytes, value })
    }

    /// One of its annotations.
    pub fn annotation(&self, name: &str) -> Option<&str> {
        self.value.get("annotations")?.get(name)?.as_str()
    }
}

/// A repository of images in a registry.
pub(crate) struct Repository {
    client: Client,
    /// Any reference in the repository. Each request gives it a tag or digest of its own.
    reference: Reference,
    auth: RegistryAuth,
}

/// The credential for a registry: the one that `docker login` stored, or else the job's own for the registry of GitHub or of its GitLab.
fn credential(registry: &str) -> Result<RegistryAuth> {
    // Docker knows its own registry by an older address.
    let known = if matches!(registry, "docker.io" | "index.docker.io") { "https://index.docker.io/v1/" } else { registry };
    match docker_credential::get_credential(known) {
        Ok(DockerCredential::UsernamePassword(user, password)) => return Ok(RegistryAuth::Basic(user, password)),
        Ok(DockerCredential::IdentityToken(_)) => {
            bail!("the credential for {registry} is an identity token, which only Docker can use; log in with a user name and a password")
        }
        Err(
            CredentialRetrievalError::NoCredentialConfigured
            | CredentialRetrievalError::ConfigNotFound
            | CredentialRetrievalError::ConfigReadError,
        ) => {}
        // What a helper printed can hold a secret, so only its name is repeated.
        Err(CredentialRetrievalError::HelperFailure { helper, .. }) => bail!("the credential helper `{helper}` failed for {registry}"),
        Err(error) => bail!("the credential for {registry} cannot be read: {error}"),
    }
    Ok(own(registry, github_token(), &variable).map_or(RegistryAuth::Anonymous, |(user, secret)| RegistryAuth::Basic(user, secret)))
}

/// The credential that a job has for the registry of its own forge. `token` is one for GitHub, and `read` reads the job's variables.
fn own(registry: &str, token: Option<String>, read: &dyn Fn(&str) -> Option<String>) -> Option<(String, String)> {
    if registry == "ghcr.io" {
        return Some((read("GITHUB_ACTOR").unwrap_or_else(|| "x-access-token".to_owned()), token?));
    }
    // GitLab names its registry and the credential for it together.
    read("CI_REGISTRY").filter(|own| own == registry)?;
    Some((read("CI_REGISTRY_USER")?, read("CI_REGISTRY_PASSWORD")?))
}

fn is_local(registry: &str) -> bool {
    let host = registry.split(':').next().unwrap_or(registry);
    matches!(host, "localhost" | "127.0.0.1")
}

/// Whether the registry says that something does not exist.
fn is_missing(error: &OciDistributionError) -> bool {
    matches!(
        error,
        OciDistributionError::ImageManifestNotFoundError(_)
            | OciDistributionError::RegistryError { code: 404, .. }
            | OciDistributionError::ServerError { code: 404, .. }
    )
}

impl Repository {
    /// The repository that `name` is in, such as `ghcr.io/owner/image`. `push` says whether it is to be written to, which needs a credential.
    ///
    /// # Errors
    ///
    /// Fails when the name is not one, and when the registry does not take the credential.
    pub fn open(name: &str, push: bool) -> Result<Self> {
        let reference: Reference = name.parse().with_context(|| format!("`{name}` is not the name of an image"))?;
        let registry = reference.resolve_registry().to_owned();
        let local = is_local(&registry);
        let auth = credential(&registry)?;
        if push && !local && auth == RegistryAuth::Anonymous {
            let how = if registry == "ghcr.io" {
                "set GITHUB_TOKEN to one with the permission `packages: write`"
            } else {
                "run `docker login` first"
            };
            bail!("nothing says who pushes to {registry}: {how}");
        }
        let protocol = if local { ClientProtocol::HttpsExcept(vec![registry.clone()]) } else { ClientProtocol::Https };
        let client = Client::new(ClientConfig { protocol, ..ClientConfig::default() });
        let operation = if push { RegistryOperation::Push } else { RegistryOperation::Pull };
        client.auth(&reference, &auth, operation).with_context(|| format!("{registry} refused the credential for {name}"))?;
        Ok(Self { client, reference, auth })
    }

    /// The registry and the repository in it.
    pub fn name(&self) -> String {
        format!("{}/{}", self.reference.registry(), self.reference.repository())
    }

    /// The registry's host.
    pub fn registry(&self) -> &str {
        self.reference.resolve_registry()
    }

    /// The tag or digest that the name of this repository came with.
    pub fn pointer(&self) -> String {
        self.reference.digest().or(self.reference.tag()).unwrap_or("latest").to_owned()
    }

    fn at(&self, pointer: &str) -> Reference {
        let (registry, repository) = (self.reference.registry().to_owned(), self.reference.repository().to_owned());
        if pointer.contains(':') {
            Reference::with_digest(registry, repository, pointer.to_owned())
        } else {
            Reference::with_tag(registry, repository, pointer.to_owned())
        }
    }

    /// The manifest or index under a tag or digest.
    pub fn document(&self, pointer: &str) -> Result<Option<Document>> {
        match self.client.pull_manifest_raw(&self.at(pointer), &self.auth, &ANY) {
            Ok((bytes, _)) => Document::new(bytes).map(Some),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("{}, {pointer} cannot be read", self.name())),
        }
    }

    /// The content that a descriptor names.
    pub fn blob(&self, digest: &str) -> Result<Vec<u8>> {
        let mut content = Vec::new();
        self.client.pull_blob(&self.reference, digest, &mut content).with_context(|| format!("{} lacks {digest}", self.name()))?;
        Ok(content)
    }

    /// Whether the repository has the content with this digest.
    pub fn has(&self, digest: &str) -> Result<bool> {
        self.client.blob_exists(&self.reference, digest).with_context(|| format!("{} cannot be asked for {digest}", self.name()))
    }

    /// Uploads content, unless the repository has it.
    pub fn upload(&self, content: &[u8]) -> Result<()> {
        let digest = format!("sha256:{}", digest::of(content)?);
        if !self.has(&digest)? {
            self.client
                .push_blob(&self.reference, content.to_vec(), &digest)
                .with_context(|| format!("{} did not take {digest}", self.name()))?;
        }
        Ok(())
    }

    /// Puts a manifest or an index under a tag, or under its own digest.
    pub fn put(&self, document: &Document, tag: Option<&str>) -> Result<()> {
        let pointer = tag.unwrap_or(&document.descriptor.digest);
        let kind = HeaderValue::from_str(&document.descriptor.media_type)?;
        let answer = self.client.push_manifest_raw(&self.at(pointer), document.bytes.clone(), kind);
        let answer = answer.with_context(|| format!("{} did not take the manifest {pointer}", self.name()))?;
        ensure!(answer.digest == document.descriptor.digest, "{} stored the manifest {pointer} changed", self.name());
        Ok(())
    }

    /// Whether a signed statement of this kind about `subject` is there.
    pub fn is_attested(&self, subject: &str, kind: &str) -> Result<bool> {
        let index = self.client.pull_referrers(&self.at(subject), None).with_context(|| format!("{} lists no statements", self.name()))?;
        for entry in index.manifests {
            // Some registries leave the annotations out of the list.
            let document = if entry.annotations.is_none() { self.document(&entry.digest)? } else { None };
            let listed = entry.annotations.as_ref().and_then(|annotations| annotations.get(PREDICATE)).map(String::as_str);
            if listed.or_else(|| document.as_ref()?.annotation(PREDICATE)) == Some(kind) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Attaches a signed statement to `subject`, where `cosign` and `gh` look for it.
    pub fn attest(&self, subject: &Descriptor, bundle: &Value, kind: &str, created: &str) -> Result<()> {
        const EMPTY: &[u8] = b"{}";
        let media_type = bundle.get("mediaType").and_then(Value::as_str).context("a signature has no media type")?;
        let content = serde_json::to_vec(bundle)?;
        let annotations = BTreeMap::from([
            ("org.opencontainers.image.created", created),
            ("dev.sigstore.bundle.content", "dsse-envelope"),
            (PREDICATE, kind),
        ]);
        let manifest = Document::new(serde_json::to_vec(&json!({
            "schemaVersion": 2,
            "mediaType": MANIFEST,
            "artifactType": media_type,
            "config": Descriptor::of("application/vnd.oci.empty.v1+json", EMPTY)?,
            "layers": [Descriptor::of(media_type, &content)?],
            "subject": subject,
            "annotations": annotations,
        }))?)?;
        self.upload(EMPTY)?;
        self.upload(&content)?;
        self.put(&manifest, None)?;
        // A registry that does not keep track of statements leaves it to its users to keep a list under a tag, and GitHub's is one.
        let known = self.client.pull_referrers(&self.at(&subject.digest), None)?;
        if known.manifests.iter().any(|entry| entry.digest == manifest.descriptor.digest) {
            return Ok(());
        }
        let mut entry = serde_json::to_value(&manifest.descriptor)?;
        if let Some(entry) = entry.as_object_mut() {
            entry.insert("artifactType".to_owned(), media_type.into());
            entry.insert("annotations".to_owned(), json!(annotations));
        }
        let mut entries = serde_json::to_value(&known.manifests)?.as_array().cloned().unwrap_or_default();
        entries.push(entry);
        let list = Document::new(serde_json::to_vec(&json!({ "schemaVersion": 2, "mediaType": INDEX, "manifests": entries }))?)?;
        self.put(&list, Some(&subject.digest.replace(':', "-")))
    }

    /// The configuration that gives another tool the credential for this registry, as Docker writes it.
    pub fn login(&self) -> Option<Value> {
        use base64::Engine as _;
        let RegistryAuth::Basic(user, password) = &self.auth else { return None };
        let secret = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        Some(json!({ "auths": { self.registry(): { "auth": secret } } }))
    }
}

/// The annotation that says what kind of statement a bundle holds.
const PREDICATE: &str = "dev.sigstore.bundle.predicateType";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jobs_own_credential_goes_only_to_the_registry_of_its_forge() {
        let gitlab = |name: &str| match name {
            "CI_REGISTRY" => Some("registry.example.com".to_owned()),
            "CI_REGISTRY_USER" | "CI_REGISTRY_PASSWORD" => Some(name.to_lowercase()),
            _ => None,
        };
        let pair = |user: &str, secret: &str| Some((user.to_owned(), secret.to_owned()));
        assert_eq!(own("registry.example.com", None, &gitlab), pair("ci_registry_user", "ci_registry_password"));
        assert_eq!(own("ghcr.io", Some("token".to_owned()), &gitlab), pair("x-access-token", "token"));
        // The runners of Gitea and Forgejo have no token for GitHub, whatever its variable holds.
        assert_eq!(own("ghcr.io", None, &gitlab), None);
        assert_eq!(own("docker.io", Some("token".to_owned()), &gitlab), None);
    }
}
