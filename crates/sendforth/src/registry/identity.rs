//! The identity that a CI service vouches for, which a registry takes in place of a stored credential.

use crate::http::{Http, check_private};
use anyhow::{Context as _, Result};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;

/// Whether [`token`] has anything to ask.
pub fn is_available(variable: &str) -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set(variable) || (set("ACTIONS_ID_TOKEN_REQUEST_URL") && set("ACTIONS_ID_TOKEN_REQUEST_TOKEN"))
}

/// This repository and the file of the running workflow, as the forms of a trusted publisher ask for them.
pub fn workflow() -> String {
    let named = std::env::var("GITHUB_WORKFLOW_REF").ok().and_then(|reference| {
        let (repository, path) = reference.split('@').next()?.split_once("/.github/workflows/")?;
        Some(format!("the repository {repository} and its workflow {path}"))
    });
    named.unwrap_or_else(|| "this repository and the workflow that publishes".to_owned())
}

/// A signed statement by the CI service of which workflow this is, for one reader. `None` outside CI and in a job without the permission.
///
/// `variable` is where a CI service that cannot make one on demand, such as GitLab's, puts it. Gitea and Forgejo make them as GitHub does.
///
/// # Errors
///
/// Fails when the service refuses to make one.
pub fn token(audience: &str, variable: &str) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Answer {
        value: String,
    }
    if let Ok(token) = std::env::var(variable) {
        return Ok(Some(token));
    }
    let (Ok(address), Ok(secret)) = (std::env::var("ACTIONS_ID_TOKEN_REQUEST_URL"), std::env::var("ACTIONS_ID_TOKEN_REQUEST_TOKEN")) else {
        return Ok(None);
    };
    check_private(&address)?;
    let mut address = Url::parse(&address).context("ACTIONS_ID_TOKEN_REQUEST_URL is not an address")?;
    address.query_pairs_mut().append_pair("audience", audience);
    let answer: Option<Answer> = Http::new(Some(format!("Bearer {secret}")))?.get(address.as_str())?;
    Ok(Some(answer.context("the CI service made no identity token")?.value))
}

/// One claim of a token. The reader of the token checks the signature; this only looks.
pub fn claim(token: &str, name: &str) -> Option<String> {
    let payload = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    claims.get(name)?.as_str().map(str::to_owned)
}

/// Why nothing can be published, for a person.
pub const NO_CREDENTIAL: &str = "in GitHub Actions the job needs the permission `id-token: write`, in GitLab CI an entry of `id_tokens` and in Forgejo Actions `enable-openid-connect: true`, and the registry a trusted publisher for it; elsewhere set";
