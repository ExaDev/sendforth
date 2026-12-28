//! Signatures and signed statements made with the identity of the CI job, for packages, files and images.

use super::identity;
use crate::forge::place::service;
use crate::http::check_private;
use anyhow::{Context as _, Result, anyhow, bail};
use sendforth_core::config::{ForgeKind, SigstoreServices};
use serde_json::{Map, Value, json};
use sigstore_oidc::IdentityToken;
use sigstore_sign::{Signer, SigningContext, SigningServices, SigstoreInstance};
use std::path::Path;
use tokio::runtime::Runtime;

/// The claims in which GitHub and GitLab say who can see the repository.
const VISIBILITY: [&str; 2] = ["repository_visibility", "project_visibility"];

/// Whether the token says that everyone can see the repository.
fn is_public(token: &str) -> bool {
    VISIBILITY.iter().any(|name| identity::claim(token, name).is_some_and(|visibility| visibility == "public"))
}

/// The kind of a statement of where something was built.
pub(crate) const PROVENANCE: &str = "https://slsa.dev/provenance/v1";

/// Something that a statement is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Subject {
    pub name: String,
    pub algorithm: &'static str,
    pub digest: String,
}

/// Signs without a stored key: the CI service vouches for the job, and Sigstore gives it a certificate for one signature.
pub(crate) struct Keyless {
    runtime: Runtime,
    context: SigningContext,
    /// Whether the name of the repository may be shown in a public log.
    pub public: bool,
}

/// The job's identity, for the signing service. `None` where nothing vouches for the job.
fn token() -> Result<Option<String>> {
    identity::token("sigstore", "SIGSTORE_ID_TOKEN")
}

impl Keyless {
    /// Gets ready to sign with these services, or else with the public ones, or with GitHub's own unless the job's identity says that its repository is public. `None` where nothing vouches for the job.
    ///
    /// # Errors
    ///
    /// Fails when the addresses of the services are not known or not encrypted.
    pub fn open(services: Option<&SigstoreServices>) -> Result<Option<Self>> {
        let Some(token) = token()? else { return Ok(None) };
        let public = is_public(&token);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let context = match services {
            Some(services) => {
                for address in [Some(&services.fulcio), services.rekor.as_ref(), services.timestamp.as_ref()].into_iter().flatten() {
                    check_private(address)?;
                }
                let chosen = match (&services.rekor, &services.timestamp) {
                    (Some(rekor), None) => SigningServices::new(&services.fulcio, rekor),
                    (Some(rekor), Some(timestamp)) => SigningServices::new(&services.fulcio, rekor).with_tsa_url(timestamp),
                    (None, Some(timestamp)) => SigningServices::without_transparency_log(&services.fulcio, timestamp),
                    (None, None) => bail!("sign.services needs `rekor` or `timestamp`, or nothing proves when a signature was made"),
                };
                SigningContext::new(chosen)
            }
            None => {
                let instance = if public { SigstoreInstance::PublicGood } else { SigstoreInstance::GitHub };
                runtime
                    .block_on(SigningContext::for_instance(instance))
                    .map_err(|error| anyhow!("the addresses of the signing services cannot be read: {error}"))?
            }
        };
        Ok(Some(Self { runtime, context, public }))
    }

    /// A signer with a fresh token, because one lives for a few minutes and there can be many files.
    fn signer(&self) -> Result<Signer> {
        let token = token()?.context("the CI service no longer vouches for this job")?;
        let token = IdentityToken::from_jwt(&token).map_err(|error| anyhow!("the CI service's identity token cannot be used: {error}"))?;
        Ok(self.context.signer(token))
    }

    /// Signs a statement, and returns the bundle that proves it.
    pub fn state(&self, subjects: &[Subject], kind: &str, predicate: &Value) -> Result<Value> {
        self.state_as("v1", subjects, kind, predicate)
    }

    /// Signs a statement in this version of the form of statements.
    fn state_as(&self, form: &str, subjects: &[Subject], kind: &str, predicate: &Value) -> Result<Value> {
        let about = subjects.iter().map(|subject| subject.name.as_str()).collect::<Vec<_>>().join(", ");
        let subjects: Vec<Value> =
            subjects.iter().map(|subject| json!({ "name": subject.name, "digest": { subject.algorithm: subject.digest } })).collect();
        let statement = json!({
            "_type": format!("https://in-toto.io/Statement/{form}"),
            "subject": subjects,
            "predicateType": kind,
            "predicate": predicate,
        });
        let statement = serde_json::to_vec(&statement)?;
        let bundle = self
            .runtime
            .block_on(self.signer()?.sign_raw_statement(&statement))
            .map_err(|error| anyhow!("the statement about {about} cannot be signed: {error}"))?;
        let text = bundle.to_json().map_err(|error| anyhow!("the signature of {about} cannot be written: {error}"))?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Signs a file, and returns the bundle that proves it.
    pub fn sign(&self, file: &Path) -> Result<String> {
        let content = std::fs::File::open(file).with_context(|| format!("{} cannot be read", file.display()))?;
        let bundle = self
            .runtime
            .block_on(self.signer()?.sign_reader(content))
            .map_err(|error| anyhow!("{} cannot be signed: {error}", file.display()))?;
        bundle.to_json().map_err(|error| anyhow!("the signature of {} cannot be written: {error}", file.display()))
    }
}

/// A signer for a package registry's public statements. `None` where there is no identity, and unless it says that the repository is public, because the public log shows the repository's name.
fn publisher() -> Result<Option<Keyless>> {
    Ok(Keyless::open(None)?.filter(|signer| signer.public))
}

/// Reads the variables of the CI service.
type Variables<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The variables of a GitLab job that npm wants a statement to repeat.
const GITLAB_VARIABLES: &[&str] = &[
    "CI",
    "CI_API_GRAPHQL_URL",
    "CI_API_V4_URL",
    "CI_BUILD_BEFORE_SHA",
    "CI_BUILD_ID",
    "CI_BUILD_NAME",
    "CI_BUILD_REF",
    "CI_BUILD_REF_NAME",
    "CI_BUILD_REF_SLUG",
    "CI_BUILD_STAGE",
    "CI_COMMIT_BEFORE_SHA",
    "CI_COMMIT_BRANCH",
    "CI_COMMIT_REF_NAME",
    "CI_COMMIT_REF_PROTECTED",
    "CI_COMMIT_REF_SLUG",
    "CI_COMMIT_SHA",
    "CI_COMMIT_SHORT_SHA",
    "CI_COMMIT_TIMESTAMP",
    "CI_COMMIT_TITLE",
    "CI_CONFIG_PATH",
    "CI_DEFAULT_BRANCH",
    "CI_DEPENDENCY_PROXY_DIRECT_GROUP_IMAGE_PREFIX",
    "CI_DEPENDENCY_PROXY_GROUP_IMAGE_PREFIX",
    "CI_DEPENDENCY_PROXY_SERVER",
    "CI_DEPENDENCY_PROXY_USER",
    "CI_JOB_ID",
    "CI_JOB_NAME",
    "CI_JOB_NAME_SLUG",
    "CI_JOB_STAGE",
    "CI_JOB_STARTED_AT",
    "CI_JOB_URL",
    "CI_NODE_TOTAL",
    "CI_PAGES_DOMAIN",
    "CI_PAGES_URL",
    "CI_PIPELINE_CREATED_AT",
    "CI_PIPELINE_ID",
    "CI_PIPELINE_IID",
    "CI_PIPELINE_SOURCE",
    "CI_PIPELINE_URL",
    "CI_PROJECT_CLASSIFICATION_LABEL",
    "CI_PROJECT_DESCRIPTION",
    "CI_PROJECT_ID",
    "CI_PROJECT_NAME",
    "CI_PROJECT_NAMESPACE",
    "CI_PROJECT_NAMESPACE_ID",
    "CI_PROJECT_PATH",
    "CI_PROJECT_PATH_SLUG",
    "CI_PROJECT_REPOSITORY_LANGUAGES",
    "CI_PROJECT_ROOT_NAMESPACE",
    "CI_PROJECT_TITLE",
    "CI_PROJECT_URL",
    "CI_PROJECT_VISIBILITY",
    "CI_REGISTRY",
    "CI_REGISTRY_IMAGE",
    "CI_REGISTRY_USER",
    "CI_RUNNER_DESCRIPTION",
    "CI_RUNNER_ID",
    "CI_RUNNER_TAGS",
    "CI_SERVER_HOST",
    "CI_SERVER_NAME",
    "CI_SERVER_PORT",
    "CI_SERVER_PROTOCOL",
    "CI_SERVER_REVISION",
    "CI_SERVER_SHELL_SSH_HOST",
    "CI_SERVER_SHELL_SSH_PORT",
    "CI_SERVER_URL",
    "CI_SERVER_VERSION",
    "CI_SERVER_VERSION_MAJOR",
    "CI_SERVER_VERSION_MINOR",
    "CI_SERVER_VERSION_PATCH",
    "CI_TEMPLATE_REGISTRY_HOST",
    "GITLAB_CI",
    "GITLAB_FEATURES",
    "GITLAB_USER_ID",
    "GITLAB_USER_LOGIN",
    "RUNNER_GENERATE_ARTIFACTS_METADATA",
];

fn variable(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

/// What says which run of which GitHub workflow built something, in the form that `build_type` names.
fn workflow(build_type: &str, builder: &str) -> Result<Value> {
    let repository = variable("GITHUB_REPOSITORY")?;
    let reference = variable("GITHUB_REF")?;
    let workflow = variable("GITHUB_WORKFLOW_REF")?;
    let path = workflow.strip_prefix(&format!("{repository}/")).and_then(|rest| rest.split('@').next());
    let address = format!("{}/{repository}", variable("GITHUB_SERVER_URL")?);
    Ok(json!({
        "buildDefinition": {
            "buildType": build_type,
            "externalParameters": {
                "workflow": { "ref": reference, "repository": address, "path": path.context("GITHUB_WORKFLOW_REF names another repository")? },
            },
            "internalParameters": { "github": {
                "event_name": variable("GITHUB_EVENT_NAME")?,
                "repository_id": variable("GITHUB_REPOSITORY_ID")?,
                "repository_owner_id": variable("GITHUB_REPOSITORY_OWNER_ID")?,
                "runner_environment": variable("RUNNER_ENVIRONMENT")?,
            } },
            "resolvedDependencies": [{ "uri": format!("git+{address}@{reference}"), "digest": { "gitCommit": variable("GITHUB_SHA")? } }],
        },
        "runDetails": {
            "builder": { "id": builder },
            "metadata": {
                "invocationId": format!("{address}/actions/runs/{}/attempts/{}", variable("GITHUB_RUN_ID")?, variable("GITHUB_RUN_ATTEMPT")?),
            },
        },
    }))
}

/// What GitHub's attestations say about where a file or an image was built.
pub(crate) fn built() -> Result<Value> {
    let builder = format!("{}/{}", variable("GITHUB_SERVER_URL")?, variable("GITHUB_WORKFLOW_REF")?);
    workflow("https://actions.github.io/buildtypes/workflow/v1", &builder)
}

/// The statement of which workflow built a package. `None` where nothing vouches for it.
pub fn provenance(subject: &str, algorithm: &'static str, digest: &str) -> Result<Option<Value>> {
    // Registries know how to check a build of these two. Gitea and Forgejo set the variables of the first.
    let service = service().filter(|service| matches!(service, ForgeKind::Github | ForgeKind::Gitlab));
    let Some((service, signer)) = service.zip(publisher()?) else { return Ok(None) };
    let subject = Subject { name: subject.to_owned(), algorithm, digest: digest.to_owned() };
    if service == ForgeKind::Gitlab {
        let predicate = gitlab(&|name| std::env::var(name).ok())?;
        return signer.state_as("v0.1", &[subject], "https://slsa.dev/provenance/v0.2", &predicate).map(Some);
    }
    let builder = format!("https://github.com/actions/runner/{}", variable("RUNNER_ENVIRONMENT")?);
    let predicate = workflow("https://slsa-framework.github.io/github-actions-buildtypes/workflow/v1", &builder)?;
    signer.state(&[subject], PROVENANCE, &predicate).map(Some)
}

/// What npm wants to know about a build in GitLab CI, in the older form that its own client uses there.
fn gitlab(read: Variables<'_>) -> Result<Value> {
    let variable = |name: &str| read(name).with_context(|| format!("{name} is not set"));
    let project = variable("CI_PROJECT_URL")?;
    let source = format!("git+{project}");
    let digest = json!({ "sha1": variable("CI_COMMIT_SHA")? });
    let parameters: Map<String, Value> =
        GITLAB_VARIABLES.iter().filter_map(|name| Some(((*name).to_owned(), Value::String(read(name)?)))).collect();
    Ok(json!({
        "buildType": "https://github.com/npm/cli/gitlab/v0alpha1",
        "builder": { "id": format!("{project}/-/runners/{}", variable("CI_RUNNER_ID")?) },
        "invocation": {
            "configSource": { "uri": source, "digest": digest, "entryPoint": variable("CI_JOB_NAME")? },
            "parameters": parameters,
            "environment": {
                "name": read("CI_RUNNER_DESCRIPTION"),
                "architecture": read("CI_RUNNER_EXECUTABLE_ARCH"),
                "server": variable("CI_SERVER_URL")?,
                "project": variable("CI_PROJECT_PATH")?,
                "job": { "id": variable("CI_JOB_ID")? },
                "pipeline": { "id": variable("CI_PIPELINE_ID")?, "ref": read("CI_CONFIG_PATH") },
            },
        },
        "metadata": {
            "buildInvocationId": variable("CI_JOB_URL")?,
            "completeness": { "parameters": true, "environment": true, "materials": false },
            "reproducible": false,
        },
        "materials": [{ "uri": source, "digest": digest }],
    }))
}

/// The statement of who published a Python distribution, in the form that PEP 740 gives it. `None` where nothing vouches for it.
pub fn publication(file: &str, sha256: &str) -> Result<Option<Value>> {
    let Some(signer) = publisher()? else { return Ok(None) };
    let subject = Subject { name: file.to_owned(), algorithm: "sha256", digest: sha256.to_owned() };
    let bundle = signer.state(&[subject], "https://docs.pypi.org/attestations/publish/v1", &Value::Null)?;
    let part = |pointer: &str| bundle.pointer(pointer).cloned().with_context(|| format!("the signature of {file} lacks {pointer}"));
    Ok(Some(json!({
        "version": 1,
        "verification_material": {
            "certificate": part("/verificationMaterial/certificate/rawBytes")?,
            "transparency_entries": part("/verificationMaterial/tlogEntries")?,
        },
        "envelope": { "statement": part("/dsseEnvelope/payload")?, "signature": part("/dsseEnvelope/signatures/0/sig")? },
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    #[test]
    fn only_a_repository_that_says_it_is_public_gets_into_the_public_log() {
        let public = |claims: Value| is_public(&format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims.to_string())));
        assert!(public(json!({ "repository_visibility": "public" })));
        assert!(public(json!({ "project_visibility": "public" })));
        for claims in [json!({ "repository_visibility": "private" }), json!({ "project_visibility": "internal" }), json!({})] {
            assert!(!public(claims.clone()), "{claims}");
        }
    }

    #[test]
    fn a_gitlab_build_is_described_as_npm_describes_it() {
        let read = |name: &str| match name {
            "CI_PROJECT_URL" => Some("https://gitlab.com/g/demo".to_owned()),
            "CI_COMMIT_SHA" => Some("1f".repeat(20)),
            "CI_RUNNER_ID" => Some("7".to_owned()),
            // Neither of these may become public with the statement.
            "CI_JOB_TOKEN" | "CI_REGISTRY_PASSWORD" => Some("s3cret".to_owned()),
            name if name.starts_with("CI_J") || name.starts_with("CI_P") || name == "CI_SERVER_URL" => Some(name.to_lowercase()),
            _ => None,
        };
        let said = gitlab(&read).unwrap();
        assert_eq!(said["buildType"], "https://github.com/npm/cli/gitlab/v0alpha1");
        assert_eq!(said["builder"]["id"], "https://gitlab.com/g/demo/-/runners/7");
        assert_eq!(said["invocation"]["configSource"]["digest"]["sha1"], "1f".repeat(20));
        assert_eq!(said["invocation"]["parameters"]["CI_JOB_NAME"], "ci_job_name");
        assert_eq!(said["materials"][0]["uri"], "git+https://gitlab.com/g/demo");
        assert!(!said.to_string().contains("s3cret"));
        assert!(gitlab(&|_| None).err().unwrap().to_string().contains("CI_PROJECT_URL is not set"));
    }
}
