//! Buckets of Amazon S3 and of services with its interface.

use super::{Store, below, directory};
use crate::digest;
use crate::http::{Http, check_private, is_refused};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use reqwest::blocking::Body;
use reqwest::{Method, StatusCode};
use rusty_s3::actions::{GetObject, HeadObject, PutObject};
use rusty_s3::{Credentials, S3Action, UrlStyle};
use sendforth_core::config::S3Store;
use sendforth_core::unit::Unit;
use std::fs::File;
use std::path::Path;
use std::time::Duration;

/// How long the signature of a request is valid. A slow upload may take longer, because only its start is checked.
const VALID: Duration = Duration::from_secs(900);

/// The metadata that holds the digest, for a service that does not keep the checksum it is given.
const DIGEST: &str = "x-amz-meta-sha256";

/// A bucket.
pub struct Bucket {
    http: Http,
    bucket: rusty_s3::Bucket,
    credentials: Credentials,
    settings: S3Store,
}

impl Bucket {
    /// The bucket in `settings`, with the credential in the variables that Amazon's own tools read.
    pub fn open(settings: &S3Store) -> Result<Self> {
        let endpoint = settings.endpoint.clone().unwrap_or_else(|| format!("https://s3.{}.amazonaws.com", settings.region));
        check_private(&endpoint)?;
        let is_path = settings.path_style.unwrap_or(settings.endpoint.is_some());
        let style = if is_path { UrlStyle::Path } else { UrlStyle::VirtualHost };
        let bucket = rusty_s3::Bucket::new(endpoint.parse()?, style, settings.bucket.clone(), settings.region.clone());
        let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let needed =
            |name: &str| read(name).with_context(|| format!("{name} is not set; a workflow can get one from Amazon with its identity"));
        let (key, secret) = (needed("AWS_ACCESS_KEY_ID")?, needed("AWS_SECRET_ACCESS_KEY")?);
        let credentials = match read("AWS_SESSION_TOKEN") {
            Some(token) => Credentials::new_with_token(key, secret, token),
            None => Credentials::new(key, secret),
        };
        Ok(Self {
            // The address of a request holds its signature.
            http: Http::new(None)?.hiding(&format!("the bucket {}", settings.bucket)),
            bucket: bucket.with_context(|| format!("`{}` cannot be a bucket at {endpoint}", settings.bucket))?,
            credentials,
            settings: settings.clone(),
        })
    }
}

impl Store for Bucket {
    fn place(&self, unit: &Unit<'_>, name: &str) -> Result<String> {
        Ok(below(directory(&self.settings.path, unit)?.trim_start_matches('/'), name))
    }

    fn sha256(&self, place: &str) -> Result<Option<String>> {
        let url = HeadObject::new(&self.bucket, Some(&self.credentials), place).sign(VALID);
        let response = match self.http.send(&Method::HEAD, url.as_str(), &Ok) {
            Ok(response) => response,
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => return Ok(None),
            Err(error) if is_refused(&error, StatusCode::FORBIDDEN) => {
                bail!(
                    "{error:#}; the credential needs `s3:GetObject` and `s3:ListBucket`, without which a missing file looks like a forbidden one"
                )
            }
            Err(error) => return Err(error),
        };
        if let Some(sha256) = response.headers().get(DIGEST).and_then(|value| value.to_str().ok()) {
            return Ok(Some(sha256.to_owned()));
        }
        let url = GetObject::new(&self.bucket, Some(&self.credentials), place).sign(VALID);
        digest::of(self.http.send(&Method::GET, url.as_str(), &Ok)?).map(Some)
    }

    fn put(&self, place: &str, file: &Path, sha256: &str) -> Result<()> {
        // The service compares what arrives with this.
        let bytes = (0..sha256.len()).step_by(2).map(|at| u8::from_str_radix(sha256.get(at..at + 2).unwrap_or_default(), 16));
        let bytes = bytes.collect::<Result<Vec<u8>, _>>().map_err(|_| anyhow!("`{sha256}` is not a digest"))?;
        let mut headers = self.settings.headers.clone();
        headers.insert("x-amz-checksum-sha256".to_owned(), base64::engine::general_purpose::STANDARD.encode(bytes));
        headers.insert(DIGEST.to_owned(), sha256.to_owned());
        let mut action = PutObject::new(&self.bucket, Some(&self.credentials), place);
        for (name, value) in &headers {
            action.headers_mut().insert(name.as_str(), value.as_str());
        }
        let url = action.sign(VALID);
        let size = file.metadata()?.len();
        self.http.send(&Method::PUT, url.as_str(), &|request| {
            let request = headers.iter().fold(request, |request, (name, value)| request.header(name, value));
            // The client leaves the length of an empty body out, and the service wants to be told.
            Ok(request.header("content-length", size).body(Body::sized(File::open(file)?, size)))
        })?;
        Ok(())
    }
}
