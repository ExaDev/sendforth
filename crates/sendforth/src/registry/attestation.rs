//! Signed statements of where a package was built and who published it, made with the identity of the CI job.

use super::identity;
use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};
use sigstore_oidc::IdentityToken;
use sigstore_sign::SigningContext;

/// The claims in which GitHub and GitLab say who can see the repository.
const VISIBILITY: [&str; 2] = ["repository_visibility", "project_visibility"];

/// An identity for the public signing service. `None` where there is none, and unless it says that the repository is public, because the public log shows the repository's name.
fn signer() -> Result<Option<String>> {
    Ok(identity::token("sigstore", "SIGSTORE_ID_TOKEN")?.filter(|token| is_public(token)))
}

/// Whether the token says that everyone can see the repository.
fn is_public(token: &str) -> bool {
    VISIBILITY.iter().any(|name| identity::claim(token, name).is_some_and(|visibility| visibility == "public"))
}

/// Signs a statement about one file, and returns the bundle that proves it.
fn sign(token: &str, subject: &str, algorithm: &str, digest: &str, kind: &str, predicate: &Value) -> Result<Value> {
    let statement = json!({
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{ "name": subject, "digest": { algorithm: digest } }],
        "predicateType": kind,
        "predicate": predicate,
    });
    let statement = serde_json::to_vec(&statement)?;
    let token = IdentityToken::from_jwt(token).map_err(|error| anyhow!("the CI service's identity token cannot be used: {error}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let bundle = runtime
        .block_on(async { SigningContext::production().await?.signer(token).sign_raw_statement(&statement).await })
        .map_err(|error| anyhow!("the statement about {subject} cannot be signed: {error}"))?;
    let text = bundle.to_json().map_err(|error| anyhow!("the signature of {subject} cannot be written: {error}"))?;
    Ok(serde_json::from_str(&text)?)
}

fn variable(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set"))
}

/// The statement of which workflow built an npm package. `None` where nothing vouches for it.
pub fn provenance(subject: &str, sha512: &str) -> Result<Option<Value>> {
    // The statement describes a GitHub workflow, which is the only kind this knows how to describe.
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return Ok(None);
    }
    let Some(token) = signer()? else { return Ok(None) };
    let repository = variable("GITHUB_REPOSITORY")?;
    let reference = variable("GITHUB_REF")?;
    let workflow = variable("GITHUB_WORKFLOW_REF")?;
    let path = workflow.strip_prefix(&format!("{repository}/")).and_then(|rest| rest.split('@').next());
    let address = format!("{}/{repository}", variable("GITHUB_SERVER_URL")?);
    let predicate = json!({
        "buildDefinition": {
            "buildType": "https://slsa-framework.github.io/github-actions-buildtypes/workflow/v1",
            "externalParameters": {
                "workflow": { "ref": reference, "repository": address, "path": path.context("GITHUB_WORKFLOW_REF names another repository")? },
            },
            "internalParameters": { "github": {
                "event_name": variable("GITHUB_EVENT_NAME")?,
                "repository_id": variable("GITHUB_REPOSITORY_ID")?,
                "repository_owner_id": variable("GITHUB_REPOSITORY_OWNER_ID")?,
            } },
            "resolvedDependencies": [{ "uri": format!("git+{address}@{reference}"), "digest": { "gitCommit": variable("GITHUB_SHA")? } }],
        },
        "runDetails": {
            "builder": { "id": format!("https://github.com/actions/runner/{}", variable("RUNNER_ENVIRONMENT")?) },
            "metadata": {
                "invocationId": format!("{address}/actions/runs/{}/attempts/{}", variable("GITHUB_RUN_ID")?, variable("GITHUB_RUN_ATTEMPT")?),
            },
        },
    });
    sign(&token, subject, "sha512", sha512, "https://slsa.dev/provenance/v1", &predicate).map(Some)
}

/// The statement of who published a Python distribution, in the form that PEP 740 gives it. `None` where nothing vouches for it.
pub fn publication(file: &str, sha256: &str) -> Result<Option<Value>> {
    let Some(token) = signer()? else { return Ok(None) };
    let bundle = sign(&token, file, "sha256", sha256, "https://docs.pypi.org/attestations/publish/v1", &Value::Null)?;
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
}
