//! Servers that take a file at an address, and Artifactory, which is one of them.

use super::{Store, below, directory, secret, variable};
use crate::digest;
use crate::http::{Http, Trust, basic, check_private, encoded, is_refused};
use anyhow::{Context as _, Result, ensure};
use reqwest::blocking::Body;
use reqwest::{Method, StatusCode};
use sendforth_core::config::{ArtifactoryStore, HttpMethod, HttpStore};
use sendforth_core::pattern::Pattern;
use sendforth_core::unit::Unit;
use sha1::Digest as _;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

/// The header in which Artifactory gives and takes a digest.
const DIGEST: &str = "x-checksum-sha256";

/// Where a server puts files.
enum Address {
    /// At the address that this gives.
    Whole(Pattern),
    /// Below this address, in this directory.
    Below(String, Pattern),
}

/// A server that takes files.
pub struct Web {
    http: Http,
    address: Address,
    method: Method,
    readable: bool,
    headers: BTreeMap<String, Pattern>,
    secret: String,
    /// Whether it tells digests, and takes one to compare the file with.
    is_artifactory: bool,
}

/// Whether a header holds the entry's secret.
pub(super) fn has_secret(settings: &HttpStore) -> bool {
    settings.headers.values().any(|value| value.as_str().contains("{secret}"))
}

impl Web {
    /// The server in the entry `name` of the configuration.
    pub fn open(name: &str, settings: &HttpStore) -> Result<Self> {
        let secret = secret(name);
        ensure!(secret.is_some() || !has_secret(settings), "{} is not set, and a header holds `{{secret}}`", variable(name));
        let authorization = match (&settings.username, &secret) {
            (Some(username), Some(secret)) => Some(basic(username, secret)),
            (Some(_), None) => anyhow::bail!("{} is not set; it holds the password", variable(name)),
            (None, Some(secret)) if !has_secret(settings) => Some(format!("Bearer {secret}")),
            _ => None,
        };
        if secret.is_some() {
            check_private(settings.url.as_str().split('{').next().unwrap_or_default())?;
        }
        let trust =
            Trust { authorities: settings.certificates.as_deref().map(Path::new), identity: settings.identity.as_deref().map(Path::new) };
        Ok(Self {
            http: Http::trusting(authorization, trust)?,
            address: Address::Whole(settings.url.clone()),
            method: if settings.method == HttpMethod::Put { Method::PUT } else { Method::POST },
            readable: settings.readable,
            headers: settings.headers.clone(),
            secret: secret.unwrap_or_default(),
            is_artifactory: false,
        })
    }

    /// The repository of Artifactory in the entry `name` of the configuration.
    pub fn artifactory(name: &str, settings: &ArtifactoryStore) -> Result<Self> {
        let secret = secret(name)
            .with_context(|| format!("{} is not set; it holds an access token, or the password of `username`", variable(name)))?;
        check_private(&settings.url)?;
        let authorization = settings.username.as_ref().map_or_else(|| format!("Bearer {secret}"), |username| basic(username, &secret));
        let trust =
            Trust { authorities: settings.certificates.as_deref().map(Path::new), identity: settings.identity.as_deref().map(Path::new) };
        Ok(Self {
            http: Http::trusting(Some(authorization), trust)?,
            address: Address::Below(settings.url.trim_end_matches('/').to_owned(), settings.path.clone()),
            method: Method::PUT,
            readable: true,
            headers: BTreeMap::new(),
            secret: String::new(),
            is_artifactory: true,
        })
    }

    /// The configured headers, for a file with this digest.
    fn headers(&self, sha256: &str) -> Result<Vec<(String, String)>> {
        let values = [("secret", self.secret.as_str()), ("sha256", sha256)];
        self.headers.iter().map(|(name, value)| Ok((name.clone(), value.render(&values)?))).collect()
    }
}

impl Store for Web {
    fn place(&self, unit: &Unit<'_>, name: &str) -> Result<String> {
        match &self.address {
            Address::Whole(url) => {
                let (package, version, tag, file) =
                    (encoded(unit.name), encoded(&unit.version.to_string()), encoded(unit.tag), encoded(name));
                Ok(url.render(&[("file", &file), ("name", &package), ("version", &version), ("tag", &tag)])?)
            }
            Address::Below(url, path) => {
                let path = below(directory(path, unit)?.trim_start_matches('/'), name);
                Ok(format!("{url}/{}", path.split('/').map(encoded).collect::<Vec<_>>().join("/")))
            }
        }
    }

    fn sha256(&self, place: &str) -> Result<Option<String>> {
        if !self.readable {
            return Ok(None);
        }
        // Any of them can hold the secret, and the server may lead to its storage.
        let http = self.http.clone().carrying(self.headers("")?);
        let method = if self.is_artifactory { Method::HEAD } else { Method::GET };
        let response = http.send(&method, place, &Ok);
        let response = match response {
            Ok(response) => response,
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => return Ok(None),
            Err(error) if self.is_artifactory => return Err(error),
            Err(error) => {
                return Err(error)
                    .context("a file is read back before it is sent; when the server never lets this credential, set `readable = false`");
            }
        };
        if self.is_artifactory {
            let digest = response.headers().get(DIGEST).and_then(|value| value.to_str().ok());
            return digest.map(|digest| Some(digest.to_owned())).with_context(|| format!("the server told no digest of {place}"));
        }
        digest::of(response).map(Some)
    }

    fn put(&self, place: &str, file: &Path, sha256: &str) -> Result<()> {
        let mut headers = self.headers(sha256)?;
        if self.is_artifactory {
            // By default it refuses to serve a file that came without these.
            headers.extend([(DIGEST.to_owned(), sha256.to_owned()), ("x-checksum-sha1".to_owned(), sha1_of(file)?)]);
        }
        let size = file.metadata()?.len();
        self.http.send(&self.method, place, &|request| {
            let request = headers.iter().fold(request, |request, (name, value)| request.header(name, value));
            Ok(request.body(Body::sized(File::open(file)?, size)))
        })?;
        Ok(())
    }
}

fn sha1_of(file: &Path) -> Result<String> {
    let mut hash = sha1::Sha1::new();
    std::io::copy(&mut File::open(file)?, &mut Writer(&mut hash))?;
    Ok(digest::hex(&hash.finalize()))
}

/// Lets a file be copied into a hash.
struct Writer<'a>(&'a mut sha1::Sha1);

impl std::io::Write for Writer<'_> {
    fn write(&mut self, part: &[u8]) -> std::io::Result<usize> {
        self.0.update(part);
        Ok(part.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
