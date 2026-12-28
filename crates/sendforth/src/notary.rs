//! Apple's notary service, which looks at signed software and vouches for it.

use crate::credentials::{self, APPLE_NOTARY};
use crate::digest;
use crate::http::{Http, Refused, check_private};
use anyhow::{Context as _, Result, anyhow, bail};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::Method;
use rusty_s3::{Bucket, Credentials, S3Action as _, UrlStyle};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long one request's token is good for. Apple refuses more than 20 minutes.
const TOKEN_LIFE: u64 = 10 * 60;

/// The notary service, for the holder of one key.
pub(crate) struct Notary {
    key: EcdsaKeyPair,
    key_id: String,
    issuer: String,
    /// The address of the service.
    address: String,
    /// The address of the storage that files are uploaded to.
    storage: String,
    /// How long to wait between two looks, and how long in all.
    patience: (Duration, Duration),
}

#[derive(Deserialize)]
struct Answer<T> {
    data: Data<T>,
}

#[derive(Deserialize)]
struct Data<T> {
    id: String,
    attributes: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    aws_access_key_id: String,
    aws_secret_access_key: String,
    aws_session_token: String,
    bucket: String,
    object: String,
}

#[derive(Deserialize)]
struct Progress {
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Log {
    developer_log_url: String,
}

impl Notary {
    /// The service with the key in the environment.
    ///
    /// # Errors
    ///
    /// Fails when a variable is missing or the key is not one of App Store Connect.
    pub fn open() -> Result<Self> {
        credentials::require(&APPLE_NOTARY, "notarisation")?;
        let [key, key_id, issuer] = APPLE_NOTARY.map(|name| credentials::variable(name).unwrap_or_default());
        Self::new(&key, key_id, issuer)
    }

    fn new(key: &str, key_id: String, issuer: String) -> Result<Self> {
        let text = String::from_utf8(credentials::file(key)).context("APPLE_NOTARY_KEY is not a key file")?;
        let body: String = text.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
        // The reason would quote the key, so it is left out.
        let refused = || anyhow!("APPLE_NOTARY_KEY is not the `.p8` file that App Store Connect gives");
        let der = STANDARD.decode(body).map_err(|_| refused())?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der).map_err(|_| refused())?;
        Ok(Self {
            key,
            key_id,
            issuer,
            address: "https://appstoreconnect.apple.com/notary/v2".to_owned(),
            storage: "https://s3.us-west-2.amazonaws.com".to_owned(),
            patience: (Duration::from_secs(15), Duration::from_secs(60 * 60)),
        })
    }

    /// A client that proves who asks. Each request gets its own, since a wait can be longer than a token's life.
    fn http(&self) -> Result<Http> {
        check_private(&self.address)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let header = json!({ "alg": "ES256", "kid": self.key_id, "typ": "JWT" });
        let claims = json!({ "iss": self.issuer, "iat": now, "exp": now + TOKEN_LIFE, "aud": "appstoreconnect-v1" });
        let text = [header, claims].map(|part| URL_SAFE_NO_PAD.encode(part.to_string())).join(".");
        let signature = self.key.sign(&SystemRandom::new(), text.as_bytes()).map_err(|_| anyhow!("the notary key cannot sign"))?;
        Http::new(Some(format!("Bearer {text}.{}", URL_SAFE_NO_PAD.encode(signature))))
    }

    /// Has Apple look at a zip file, a disk image or an installer package, and waits for the verdict.
    ///
    /// # Errors
    ///
    /// Fails with what Apple found wrong when it does not accept the file.
    pub fn notarise(&self, file: &Path) -> Result<()> {
        let name = file.file_name().context("a file has no name")?.to_string_lossy().into_owned();
        let sha256 = digest::of(File::open(file)?)?;
        let submissions = format!("{}/submissions", self.address);
        let answer: Answer<Place> = self.http()?.json(&Method::POST, &submissions, &json!({ "submissionName": name, "sha256": sha256 }))?;
        self.upload(&answer.data.attributes, file)?;
        let address = format!("{submissions}/{}", answer.data.id);
        let started = Instant::now();
        loop {
            let progress: Option<Answer<Progress>> = self.http()?.get(&address)?;
            let status = progress.context("Apple lost the submission")?.data.attributes.status;
            match status.as_str() {
                "Accepted" => return Ok(()),
                "In Progress" if started.elapsed() < self.patience.1 => std::thread::sleep(self.patience.0),
                "In Progress" => bail!("Apple has not decided about {name} yet; its submission is {}", answer.data.id),
                _ => bail!("Apple did not accept {name} ({status}): {}", self.findings(&address)?),
            }
        }
    }

    fn upload(&self, place: &Place, file: &Path) -> Result<()> {
        // A bucket on this machine has no host name of its own.
        let style = if self.storage.starts_with("https://") { UrlStyle::VirtualHost } else { UrlStyle::Path };
        let bucket = Bucket::new(self.storage.parse()?, style, place.bucket.clone(), "us-west-2")?;
        let access = Credentials::new_with_token(
            place.aws_access_key_id.clone(),
            place.aws_secret_access_key.clone(),
            place.aws_session_token.clone(),
        );
        let url = bucket.put_object(Some(&access), &place.object).sign(Duration::from_secs(60 * 60));
        let size = file.metadata()?.len();
        let sent = Http::new(None)?
            .send(&Method::PUT, url.as_str(), &|request| Ok(request.body(reqwest::blocking::Body::sized(File::open(file)?, size))));
        match sent {
            Ok(_) => Ok(()),
            // The address holds the temporary credential, so the error must not.
            Err(error) => match error.downcast_ref::<Refused>() {
                Some(refused) => bail!("Apple's storage refused the upload with {}", refused.status),
                None => bail!("Apple's storage could not be reached"),
            },
        }
    }

    /// What Apple's log says is wrong, one finding after the other.
    fn findings(&self, submission: &str) -> Result<String> {
        let log: Option<Answer<Log>> = self.http()?.get(&format!("{submission}/logs"))?;
        let address = log.context("Apple has no log of it")?.data.attributes.developer_log_url;
        // The address is open to whoever has it for a while, so it is not printed either.
        let log: Option<Value> = Http::new(None)?.get(&address).map_err(|_| anyhow!("Apple's log of it cannot be read"))?;
        let log = log.context("Apple's log of it is gone")?;
        let text = |value: &Value, field: &str| value.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
        let issues = log.get("issues").and_then(Value::as_array).cloned().unwrap_or_default();
        if issues.is_empty() {
            return Ok(text(&log, "statusSummary"));
        }
        Ok(issues.iter().map(|issue| format!("{}: {}", text(issue, "path"), text(issue, "message"))).collect::<Vec<_>>().join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, KeyPair as _, UnparsedPublicKey};
    use std::sync::{Arc, Mutex};
    use tiny_http::{Method, Response, Server};

    /// A server that answers as Apple's documentation says, and that has `verdict` about everything. Returns what it was asked.
    fn apple(verdict: &'static str, public: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let (base, seen) = (url.clone(), Arc::new(Mutex::new(Vec::new())));
        let asked = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut looks = 0;
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let path = request.url().split('?').next().unwrap().to_owned();
                let query = request.url().to_owned();
                if path.starts_with("/v2") {
                    let bearer = request.headers().iter().find(|header| header.field.equiv("authorization")).unwrap().value.to_string();
                    let token = bearer.strip_prefix("Bearer ").unwrap();
                    let (text, signature) = token.rsplit_once('.').unwrap();
                    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
                    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &public).verify(text.as_bytes(), &signature).unwrap();
                    let part = |index| -> Value {
                        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text.split('.').nth(index).unwrap()).unwrap()).unwrap()
                    };
                    assert_eq!(
                        (&part(0)["kid"], &part(1)["iss"], &part(1)["aud"]),
                        (&json!("K1"), &json!("I1"), &json!("appstoreconnect-v1"))
                    );
                }
                asked.lock().unwrap().push(format!("{} {path}", request.method()));
                let answer = match (request.method(), path.as_str()) {
                    (Method::Post, "/v2/submissions") => {
                        let sent: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(sent, json!({ "submissionName": "demo.zip", "sha256": digest::of(&b"signed"[..]).unwrap() }));
                        json!({ "data": { "id": "S1", "type": "submissionsPostResponse", "attributes": {
                            "awsAccessKeyId": "A", "awsSecretAccessKey": "B", "awsSessionToken": "C", "bucket": "b", "object": "prod/o",
                        } }, "meta": {} })
                    }
                    (Method::Put, "/b/prod/o") => {
                        assert!(body == b"signed" && query.contains("X-Amz-Signature=") && query.contains("X-Amz-Security-Token=C"));
                        json!({})
                    }
                    (Method::Get, "/v2/submissions/S1") => {
                        looks += 1;
                        let status = if looks == 1 { "In Progress" } else { verdict };
                        json!({ "data": { "id": "S1", "type": "submissions", "attributes": { "status": status, "name": "demo.zip" } } })
                    }
                    (Method::Get, "/v2/submissions/S1/logs") => {
                        json!({ "data": { "id": "S1", "type": "submissionsLog", "attributes": { "developerLogUrl": format!("{base}/log") } } })
                    }
                    (Method::Get, "/log") => {
                        json!({ "status": "Invalid", "statusSummary": "Archive contains critical validation errors", "issues": [
                            { "severity": "error", "path": "demo.zip/demo", "message": "The signature does not include a secure timestamp." },
                        ] })
                    }
                    other => panic!("{other:?}"),
                };
                request.respond(Response::from_string(answer.to_string())).unwrap();
            }
        });
        (url, seen)
    }

    fn submit(verdict: &'static str) -> (Result<()>, Vec<String>) {
        let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(der.as_ref()));
        let mut notary = Notary::new(&pem, "K1".to_owned(), "I1".to_owned()).unwrap();
        let (url, asked) = apple(verdict, notary.key.public_key().as_ref().to_vec());
        notary.address = format!("{url}/v2");
        notary.storage = url;
        notary.patience.0 = Duration::ZERO;
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("demo.zip");
        std::fs::write(&file, "signed").unwrap();
        let result = notary.notarise(&file);
        let asked = asked.lock().unwrap().clone();
        (result, asked)
    }

    #[test]
    fn a_file_is_uploaded_for_notarisation_and_waited_for() {
        let (result, asked) = submit("Accepted");
        result.unwrap();
        let look = "GET /v2/submissions/S1";
        assert_eq!(asked, ["POST /v2/submissions", "PUT /b/prod/o", look, look]);
    }

    #[test]
    fn a_file_that_apple_refuses_fails_with_what_apple_found() {
        let error = format!("{:#}", submit("Invalid").0.unwrap_err());
        assert!(error.contains("demo.zip/demo: The signature does not include a secure timestamp."), "{error}");
        let error = Notary::new("bm90IGEga2V5", String::new(), String::new()).err().unwrap().to_string();
        assert!(error.contains(".p8") && !error.contains("bm90"), "{error}");
    }
}
