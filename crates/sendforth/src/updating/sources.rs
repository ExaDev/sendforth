//! What versions there are of a dependency, and since when.

use crate::git::Git;
use crate::http::{Http, check_private};
use crate::registry::{index_path, wheel_or_source};
use anyhow::{Context as _, Result, bail, ensure};
use jiff::Timestamp;
use reqwest::{Method, Url};
use semver::Version;
use sendforth_core::config::{Ecosystem, UpdateRules};
use sendforth_core::manifest::normalise_python;
use sendforth_core::update::uses::Tags;
use sendforth_core::version;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt::{self, Debug, Formatter};
use std::rc::Rc;
use tempfile::TempDir;

/// A validated credential for one private update registry.
#[derive(Clone)]
pub(super) struct RegistryAuth {
    pub registry: String,
    pub host: String,
    pub username: Option<String>,
    pub token: String,
}

impl Debug for RegistryAuth {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegistryAuth")
            .field("registry", &self.registry)
            .field("host", &self.host)
            .field("has_username", &self.username.is_some())
            .finish_non_exhaustive()
    }
}

impl RegistryAuth {
    fn authorization(&self, ecosystem: Ecosystem) -> String {
        match &self.username {
            Some(username) => crate::http::basic(username, &self.token),
            None if ecosystem == Ecosystem::Cargo => self.token.clone(),
            None => format!("Bearer {}", self.token),
        }
    }
}

/// Reads the credential configured for `rules`, refusing forge tokens and untrusted hosts.
pub(super) fn registry_auth(ecosystem: Ecosystem, rules: &UpdateRules) -> Result<Option<RegistryAuth>> {
    if rules.token_env.is_none() && rules.username.is_none() && rules.username_env.is_none() {
        return Ok(None);
    }
    let section = format!("update.{}", ecosystem.as_str().replace('-', "_"));
    let Some(token_env) = rules.token_env.as_deref() else {
        bail!("{section}: set `token_env` when configuring registry authentication");
    };
    ensure!(
        !super::managers::CREDENTIALS.contains(&token_env),
        "{section}: `token_env` cannot name `{token_env}`, which is a credential of the forge"
    );
    if let Some(username_env) = rules.username_env.as_deref() {
        ensure!(
            !super::managers::CREDENTIALS.contains(&username_env),
            "{section}: `username_env` cannot name `{username_env}`, which is a credential of the forge"
        );
    }
    let Some(raw) = rules.registry.as_deref() else {
        bail!("{section}: `token_env` requires `registry` to name the host that may receive it");
    };
    let clean = raw.trim_start_matches("sparse+").trim_end_matches('/');
    let public: &[&str] = match ecosystem {
        Ecosystem::Cargo => &["index.crates.io"],
        Ecosystem::Python => &["pypi.org"],
        Ecosystem::Go => &["proxy.golang.org"],
        _ => &["registry.npmjs.org"],
    };
    crate::registry::check_trusted(clean, public)?;
    let host = Url::parse(clean)?.host_str().unwrap_or_default().to_owned();
    let token =
        std::env::var(token_env).ok().filter(|value| !value.is_empty()).with_context(|| format!("{section}: `{token_env}` is not set"))?;
    let username = match rules.username_env.as_deref() {
        Some(name) => {
            Some(std::env::var(name).ok().filter(|value| !value.is_empty()).with_context(|| format!("{section}: `{name}` is not set"))?)
        }
        None => rules.username.clone(),
    };
    Ok(Some(RegistryAuth { registry: clean.to_owned(), host, username, token }))
}

/// One version that a registry has.
#[derive(Clone, Debug)]
pub(super) struct Offer {
    pub version: Version,
    /// The version as the registry and a lockfile write it.
    pub written: String,
    /// When it was published, in seconds since the Unix epoch.
    published: Option<i64>,
    /// Whether it can be installed without running code of its own first.
    pub built: bool,
}

type OfferCache = BTreeMap<(Ecosystem, String, String), Option<Rc<Vec<Offer>>>>;

/// Everything that was asked, so that nothing is asked twice.
pub(super) struct Sources {
    http: Http,
    github: Http,
    /// The address of GitHub's API and of its pages.
    api: String,
    server: String,
    offers: OfferCache,
    tags: BTreeMap<String, Rc<Tags>>,
    times: BTreeMap<(String, String), Option<i64>>,
    scratch: TempDir,
}

fn seconds(time: &str) -> Option<i64> {
    time.parse::<Timestamp>().ok().map(Timestamp::as_second)
}

/// A module's path in the address of a proxy, which writes a capital letter as `!` and the small one. See <https://go.dev/ref/mod#goproxy-protocol>.
fn go_path(module: &str) -> String {
    module.chars().flat_map(|c| if c.is_ascii_uppercase() { vec!['!', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

impl Sources {
    pub fn new(token: Option<&str>) -> Result<Self> {
        let server = std::env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".to_owned());
        let api = std::env::var("GITHUB_API_URL").unwrap_or_else(|_| "https://api.github.com".to_owned());
        check_private(&api)?;
        let scratch = tempfile::tempdir()?;
        Git::bare(scratch.path()).run(["init", "--quiet", "--bare"], &[])?;
        Ok(Self {
            http: Http::new(None)?,
            github: Http::new(token.map(|token| format!("Bearer {token}")))?,
            api,
            server,
            offers: BTreeMap::new(),
            tags: BTreeMap::new(),
            times: BTreeMap::new(),
            scratch,
        })
    }

    /// The address of a repository on GitHub.
    pub fn github(&self, repository: &str) -> String {
        format!("{}/{repository}", self.server)
    }

    /// Downloads `url` and returns its SHA-256 digest in hexadecimal.
    pub fn download(&self, url: &str) -> Result<String> {
        check_private(url)?;
        let response = self.http.send(&Method::GET, url, &Ok)?;
        crate::digest::of(response).with_context(|| format!("could not hash {url}"))
    }

    fn client(&self, ecosystem: Ecosystem, auth: Option<&RegistryAuth>) -> Result<Http> {
        match auth {
            Some(auth) => Http::new(Some(auth.authorization(ecosystem))),
            None => Ok(self.http.clone()),
        }
    }

    /// The versions of `name`, withdrawn ones left out, or `None` when the registry does not know it.
    pub fn offers(
        &mut self,
        ecosystem: Ecosystem,
        registry: Option<&str>,
        auth: Option<&RegistryAuth>,
        name: &str,
    ) -> Result<Option<Rc<Vec<Offer>>>> {
        let key = (ecosystem, registry.unwrap_or_default().to_owned(), name.to_owned());
        if let Some(known) = self.offers.get(&key) {
            return Ok(known.clone());
        }
        let client = self.client(ecosystem, auth)?;
        let found = match ecosystem {
            Ecosystem::Cargo => self.crates(&client, registry.unwrap_or("https://index.crates.io"), name),
            Ecosystem::Python => self.python(&client, registry.unwrap_or("https://pypi.org/simple"), name),
            Ecosystem::Go => self.go(&client, registry.unwrap_or("https://proxy.golang.org"), name),
            _ => self.npm(&client, registry.unwrap_or("https://registry.npmjs.org"), name),
        };
        let found = found.with_context(|| format!("could not see which versions of {name} there are"))?.map(Rc::new);
        self.offers.insert(key, found.clone());
        Ok(found)
    }

    /// When the version that is `written` so was published.
    pub fn published(
        &mut self,
        ecosystem: Ecosystem,
        registry: Option<&str>,
        auth: Option<&RegistryAuth>,
        name: &str,
        written: &str,
    ) -> Result<Option<i64>> {
        if ecosystem == Ecosystem::Go {
            #[derive(Deserialize)]
            struct Info {
                #[serde(rename = "Time")]
                time: String,
            }
            let key = (name.to_owned(), written.to_owned());
            if let Some(known) = self.times.get(&key) {
                return Ok(*known);
            }
            let proxy = registry.unwrap_or("https://proxy.golang.org").trim_end_matches('/');
            let client = self.client(ecosystem, auth)?;
            let info: Option<Info> = client.get(&format!("{proxy}/{}/@v/{}.info", go_path(name), go_path(written)))?;
            let time = info.and_then(|info| seconds(&info.time));
            self.times.insert(key, time);
            return Ok(time);
        }
        let offers = self.offers(ecosystem, registry, auth, name)?;
        Ok(offers.and_then(|offers| offers.iter().find(|offer| offer.written == written)?.published))
    }

    fn crates(&self, client: &Http, index: &str, name: &str) -> Result<Option<Vec<Offer>>> {
        #[derive(Deserialize)]
        struct Line {
            vers: Version,
            yanked: bool,
            pubtime: Option<String>,
        }
        let index = index.trim_start_matches("sparse+").trim_end_matches('/');
        let url = format!("{index}/{}", index_path(name));
        let response = match client.send(&Method::GET, &url, &Ok) {
            Err(error) if crate::http::is_refused(&error, reqwest::StatusCode::NOT_FOUND) => return Ok(None),
            response => response?,
        };
        let text = response.text()?;
        let lines = text
            .lines()
            .map(serde_json::from_str::<Line>)
            .collect::<Result<Vec<_>, _>>()
            .with_context(|| format!("{url} holds no crate"))?;
        let offer = |line: Line| Offer {
            written: line.vers.to_string(),
            version: line.vers,
            published: line.pubtime.as_deref().and_then(seconds),
            built: true,
        };
        Ok(Some(lines.into_iter().filter(|line| !line.yanked).map(offer).collect()))
    }

    fn npm(&self, client: &Http, registry: &str, name: &str) -> Result<Option<Vec<Offer>>> {
        #[derive(Deserialize)]
        struct Package {
            #[serde(default)]
            versions: Map<String, Value>,
            #[serde(default)]
            time: BTreeMap<String, Value>,
            #[serde(rename = "dist-tags", default)]
            tags: BTreeMap<String, String>,
        }
        let url = format!("{}/{}", registry.trim_end_matches('/'), name.replace('/', "%2f"));
        let Some(package) = client.get::<Package>(&url)? else { return Ok(None) };
        // What is newer than `latest` was published for those who ask for it by another name.
        let latest = package.tags.get("latest").and_then(|latest| Version::parse(latest).ok());
        let offer = |(written, manifest): (&String, &Value)| {
            let version = Version::parse(written).ok()?;
            let wanted = latest.as_ref().is_none_or(|latest| version <= *latest || !version.pre.is_empty());
            let published = package.time.get(written).and_then(Value::as_str).and_then(seconds);
            (wanted && manifest.get("deprecated").is_none_or(|deprecated| deprecated == &Value::Bool(false) || deprecated == ""))
                .then(|| Offer { version, written: written.clone(), published, built: true })
        };
        Ok(Some(package.versions.iter().filter_map(offer).collect()))
    }

    fn python(&self, client: &Http, index: &str, name: &str) -> Result<Option<Vec<Offer>>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct File {
            filename: String,
            upload_time: Option<String>,
            #[serde(default)]
            yanked: Value,
        }
        #[derive(Deserialize)]
        struct Project {
            files: Vec<File>,
        }
        let url = format!("{}/{}/", index.trim_end_matches('/'), normalise_python(name));
        let Some(project) = client.get_as::<Project>(&url, "application/vnd.pypi.simple.v1+json")? else { return Ok(None) };
        let mut offers: BTreeMap<String, Offer> = BTreeMap::new();
        // A file is withdrawn when the field holds true or a reason.
        for file in project.files.into_iter().filter(|file| matches!(file.yanked, Value::Null | Value::Bool(false))) {
            let Some((_, written, wheel)) = wheel_or_source(&file.filename) else { continue };
            let Some(version) = version::from_python(written) else { continue };
            let published = file.upload_time.as_deref().and_then(seconds);
            let offer =
                offers.entry(written.to_owned()).or_insert_with(|| Offer { version, written: written.to_owned(), published, built: false });
            offer.built |= wheel.is_some();
            // A file can be added long after the first ones, so a version is as old as its newest file.
            offer.published = offer.published.zip(published).map(|(a, b)| a.max(b));
        }
        Ok(Some(offers.into_values().collect()))
    }

    fn go(&self, client: &Http, proxy: &str, name: &str) -> Result<Option<Vec<Offer>>> {
        let url = format!("{}/{}/@v/list", proxy.trim_end_matches('/'), go_path(name));
        let response = match client.send(&Method::GET, &url, &Ok) {
            Err(error)
                if [reqwest::StatusCode::NOT_FOUND, reqwest::StatusCode::GONE]
                    .iter()
                    .any(|status| crate::http::is_refused(&error, *status)) =>
            {
                return Ok(None);
            }
            response => response?,
        };
        let offer = |line: &str| {
            let version = Version::parse(line.strip_prefix('v')?).ok()?;
            Some(Offer { version, written: line.to_owned(), published: None, built: true })
        };
        Ok(Some(response.text()?.lines().filter_map(|line| offer(line.trim())).collect()))
    }

    /// The tags of a git repository, each with the commit it leads to.
    pub fn tags(&mut self, url: &str) -> Result<Rc<Tags>> {
        if let Some(known) = self.tags.get(url) {
            return Ok(Rc::clone(known));
        }
        let listing = Git::bare(self.scratch.path()).text(["ls-remote", "--tags", "--", url])?;
        let mut tags = Tags::new();
        for (commit, name) in listing.lines().filter_map(|line| line.split_once("\trefs/tags/")) {
            // The second line of an annotated tag has the commit, and the first the tag's own object.
            match name.strip_suffix("^{}") {
                Some(name) => tags.insert(name.to_owned(), commit.to_owned()),
                None => tags.insert(name.to_owned(), commit.to_owned()),
            };
        }
        let tags = Rc::new(tags);
        self.tags.insert(url.to_owned(), Rc::clone(&tags));
        Ok(tags)
    }

    /// Since when the version with this tag has been out: since its release on GitHub or since the commit that the tag leads to now, whichever is later. A tag can move to another commit long after its release, unless GitHub says that the release is immutable.
    pub fn tagged_at(&mut self, url: &str, tag: &str) -> Result<Option<i64>> {
        #[derive(Deserialize)]
        struct Release {
            published_at: Option<String>,
            #[serde(default)]
            immutable: bool,
        }
        let key = (url.to_owned(), tag.to_owned());
        if let Some(known) = self.times.get(&key) {
            return Ok(*known);
        }
        let mut release = None;
        if let Some(repository) = url.strip_prefix(&format!("{}/", self.server)) {
            let address = format!("{}/repos/{}/releases/tags/{tag}", self.api, repository.trim_end_matches(".git"));
            release = self.github.get::<Release>(&address)?;
        }
        let published = release.as_ref().and_then(|release| seconds(release.published_at.as_deref()?));
        let mut time = published.filter(|_| release.is_some_and(|release| release.immutable));
        if time.is_none() {
            let git = Git::bare(self.scratch.path());
            git.run(["fetch", "--quiet", "--no-tags", "--depth=1", "--filter=blob:none", "--", url, &format!("refs/tags/{tag}")], &[])?;
            let committed: i64 = git.text(["show", "--no-patch", "--format=%ct", "FETCH_HEAD^{commit}"])?.trim().parse()?;
            time = Some(published.map_or(committed, |published| published.max(committed)));
        }
        self.times.insert(key, time);
        Ok(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_with_capitals_has_an_address_of_its_own() {
        assert_eq!(go_path("github.com/BurntSushi/toml"), "github.com/!burnt!sushi/toml");
    }
}
