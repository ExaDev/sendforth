//! Which forge a repository is on, and which credential goes there.

use crate::http::{Http, check_private};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::Url;
use sendforth_core::config::{ForgeKind, ForgeSettings};

/// The servers that everyone may use.
const PUBLIC: [(ForgeKind, &str); 4] = [
    (ForgeKind::Github, "https://github.com"),
    (ForgeKind::Gitlab, "https://gitlab.com"),
    (ForgeKind::Forgejo, "https://codeberg.org"),
    (ForgeKind::Gitea, "https://gitea.com"),
];

/// A repository on a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The kind of server.
    pub kind: ForgeKind,
    /// The server's address.
    pub server: String,
    /// The repository's path on it, such as `owner/name`.
    pub path: String,
}

impl Place {
    /// The repository's web address.
    #[must_use]
    pub fn url(&self) -> String {
        format!("{}/{}", self.server, self.path)
    }
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The kind of forge whose CI service this job runs in. Gitea and Forgejo also set the variables of GitHub.
#[must_use]
pub fn service() -> Option<ForgeKind> {
    let is_set = |name: &str| variable(name).is_some();
    if is_set("FORGEJO_ACTIONS") {
        Some(ForgeKind::Forgejo)
    } else if is_set("GITEA_ACTIONS") {
        Some(ForgeKind::Gitea)
    } else if is_set("GITLAB_CI") {
        Some(ForgeKind::Gitlab)
    } else {
        is_set("GITHUB_ACTIONS").then_some(ForgeKind::Github)
    }
}

/// The server that this job's environment names.
fn own_server() -> Option<(ForgeKind, String)> {
    let kind = service().unwrap_or(ForgeKind::Github);
    let name = if kind == ForgeKind::Gitlab { "CI_SERVER_URL" } else { "GITHUB_SERVER_URL" };
    Some((kind, variable(name)?.trim_end_matches('/').to_owned()))
}

/// The servers that everyone may use, and the one that this job's environment names.
pub(crate) fn known_servers() -> impl Iterator<Item = String> {
    PUBLIC.into_iter().map(|(_, server)| server.to_owned()).chain(own_server().map(|(_, server)| server))
}

/// The path of the repository at `url` on `server`, when it is there.
fn path_on<'a>(server: &str, url: &'a str) -> Option<&'a str> {
    url.strip_prefix(server)?.strip_prefix('/')
}

/// Finds which forge hosts the repository whose remote has the web address `url`, and the address that its pages have there. A server that nothing names is a plain git server.
///
/// # Errors
///
/// Fails when the settings name a server that the remote is not on, or do not say what it is.
pub fn locate(settings: &ForgeSettings, url: &str) -> Result<(ForgeKind, String)> {
    if let Some(server) = settings.url.as_deref().map(|server| server.trim_end_matches('/')) {
        let base = Url::parse(server).with_context(|| format!("`forge.url` is `{server}`, which is not an address"))?;
        let remote = Url::parse(url).with_context(|| format!("the remote's address `{url}` is not one"))?;
        ensure!(
            base.host_str() == remote.host_str(),
            "`forge.url` is {server}, and the remote `origin` is on {}; correct the one that is wrong",
            remote.host_str().unwrap_or_default()
        );
        // The remote's own address has the port of git or SSH, and says nothing about the scheme.
        let path = remote.path().trim_start_matches('/');
        let below = base.path().trim_matches('/');
        let path = path.strip_prefix(below).filter(|_| !below.is_empty()).map_or(path, |path| path.trim_start_matches('/'));
        let known = || PUBLIC.into_iter().find(|(_, public)| *public == server).map(|(kind, _)| kind);
        let kind = settings.kind.or_else(|| own_server().filter(|(_, own)| own == server).map(|(kind, _)| kind)).or_else(known);
        let kind = kind.with_context(|| format!("set `forge.kind` to say what {server} runs"))?;
        return Ok((kind, format!("{server}/{path}")));
    }
    if let Some(kind) = settings.kind {
        return Ok((kind, url.to_owned()));
    }
    if let Some((kind, public)) = PUBLIC.into_iter().find(|(_, public)| path_on(public, url).is_some()) {
        // A job on a mirror of GitHub that calls itself github.com does not exist, so the public address decides.
        return Ok((kind, path_on(public, url).map_or_else(String::new, |path| format!("{public}/{path}"))));
    }
    if let Some((kind, server)) = own_server() {
        // An address that came from SSH has no port and no scheme of its own.
        let plain = |address: &str| address.split_once("://").map(|(_, rest)| rest.to_owned());
        let path = plain(&server).and_then(|server| Some(plain(url)?.strip_prefix(&server)?.strip_prefix('/')?.to_owned()));
        if let Some(path) = path {
            return Ok((kind, format!("{server}/{path}")));
        }
    }
    Ok((ForgeKind::Git, url.to_owned()))
}

/// The server of a repository at `url`. Its credential goes there, so the public servers, the environment and the configuration are the only ones asked: anyone can write a remote's address.
///
/// # Errors
///
/// Fails when none of them names the server.
pub fn place(kind: ForgeKind, url: &str, settings: &ForgeSettings) -> Result<Place> {
    let configured = settings.url.iter().map(|server| server.trim_end_matches('/').to_owned());
    let own = own_server().into_iter().filter(|(own, _)| *own == kind).map(|(_, server)| server);
    let public = PUBLIC.into_iter().filter(|(public, _)| *public == kind).map(|(_, server)| server.to_owned());
    let mut servers = configured.chain(own).chain(public);
    let found = servers.find_map(|server| path_on(&server, url).map(str::to_owned).map(|path| Place { kind, server, path }));
    let Some(place) = found else {
        let host = url.split('/').nth(2).unwrap_or(url);
        bail!("{host} is a server that nothing vouches for, so no token is sent to it; set `forge.url` to its address, `https://{host}`");
    };
    check_private(&place.server)?;
    Ok(place)
}

/// The variables that hold a token a person made for a kind of forge.
#[must_use]
pub const fn token_variables(kind: ForgeKind) -> &'static [&'static str] {
    match kind {
        ForgeKind::Github => &["GITHUB_TOKEN", "GH_TOKEN"],
        ForgeKind::Gitlab => &["GITLAB_TOKEN"],
        ForgeKind::Gitea => &["GITEA_TOKEN"],
        ForgeKind::Forgejo => &["FORGEJO_TOKEN"],
        ForgeKind::Git => &[],
    }
}

/// The token for github.com in this environment. The runners of Gitea and Forgejo give their own server's token the name that GitHub's has.
#[must_use]
pub fn github_token() -> Option<String> {
    let is_other = matches!(service(), Some(ForgeKind::Gitea | ForgeKind::Forgejo));
    token_variables(ForgeKind::Github).iter().filter(|_| !is_other).find_map(|name| variable(name))
}

/// A client that sends this token, or the one in the environment for the server of `place`.
///
/// # Errors
///
/// Fails when the HTTP client cannot start.
pub fn client(place: &Place, token: Option<String>) -> Result<Http> {
    if let Some(token) = token {
        return Http::new(Some(format!("Bearer {token}")));
    }
    let is_own = own_server().is_some_and(|(_, server)| server == place.server);
    let given = token_variables(place.kind).iter().find_map(|name| variable(name));
    let token = match (service(), place.kind) {
        (_, ForgeKind::Github) => github_token(),
        (Some(ForgeKind::Gitea | ForgeKind::Forgejo), ForgeKind::Gitea | ForgeKind::Forgejo) if is_own => {
            given.or_else(|| variable("GITHUB_TOKEN"))
        }
        _ => given,
    };
    if token.is_none() && place.kind == ForgeKind::Gitlab && is_own {
        // GitLab takes the token of a job only in this header.
        if let Some(token) = variable("CI_JOB_TOKEN") {
            return Http::with_header(JOB_TOKEN, token);
        }
    }
    Http::new(token.map(|token| format!("Bearer {token}")))
}

/// The header of a GitLab job's token.
pub const JOB_TOKEN: &str = "job-token";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_leads_to_its_forge() {
        let none = ForgeSettings::default();
        for (url, kind) in [
            ("https://github.com/o/r", ForgeKind::Github),
            ("https://gitlab.com/g/s/r", ForgeKind::Gitlab),
            ("https://codeberg.org/o/r", ForgeKind::Forgejo),
            ("https://gitea.com/o/r", ForgeKind::Gitea),
            ("https://git.example.com/o/r", ForgeKind::Git),
            ("https://github.com.example.com/o/r", ForgeKind::Git),
        ] {
            assert_eq!(locate(&none, url).unwrap(), (kind, url.to_owned()));
        }
    }

    #[test]
    fn a_server_of_ones_own_is_named_with_its_scheme_port_and_path() {
        let settings = ForgeSettings { kind: Some(ForgeKind::Gitea), url: Some("http://localhost:3000/git/".to_owned()) };
        let (kind, url) = locate(&settings, "https://localhost/git/o/r").unwrap();
        assert_eq!((kind, url.as_str()), (ForgeKind::Gitea, "http://localhost:3000/git/o/r"));
        let place = place(kind, &url, &settings).unwrap();
        assert_eq!((place.server.as_str(), place.path.as_str()), ("http://localhost:3000/git", "o/r"));
        assert!(locate(&settings, "https://example.com/o/r").unwrap_err().to_string().contains("example.com"));
        let unnamed = ForgeSettings { kind: None, ..settings };
        assert!(locate(&unnamed, "https://localhost/git/o/r").unwrap_err().to_string().contains("forge.kind"));
    }

    #[test]
    fn a_token_goes_to_no_server_that_only_the_remote_names() {
        let settings = ForgeSettings { kind: Some(ForgeKind::Gitlab), url: None };
        let (kind, url) = locate(&settings, "https://evil.example.com/o/r").unwrap();
        assert_eq!(kind, ForgeKind::Gitlab);
        assert!(place(kind, &url, &settings).unwrap_err().to_string().contains("nothing vouches for"));
        let open = ForgeSettings { kind: Some(ForgeKind::Gitlab), url: Some("http://git.example.com".to_owned()) };
        assert!(place(kind, "http://git.example.com/o/r", &open).unwrap_err().to_string().contains("not encrypted"));
    }
}
