//! A server that answers as crates.io, npm and PyPI do, and as GitHub does when a job asks who it is. What is published to it can be installed from it.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tiny_http::{Header, Method, Response, Server};

#[derive(Debug, Default)]
pub struct State {
    /// The lines of the index, by crate.
    pub crates: BTreeMap<String, Vec<Value>>,
    /// The npm packages, as the registry describes them.
    pub npm: BTreeMap<String, Value>,
    /// The fields and the file name of each upload to the Python index.
    pub python: Vec<(BTreeMap<String, Vec<String>>, String)>,
    /// What was published, in order.
    pub published: Vec<String>,
    /// Names whose next upload is refused.
    pub refused: Vec<String>,
    /// The npm packages that only those with a credential see.
    pub hidden: Vec<String>,
    /// Whether the credential of a trusted publisher can only write.
    pub write_only: bool,
    /// The reader that the Python index wants an identity to name.
    pub audience: Option<String>,
    /// How many of the next uploads are told to come back in a second.
    pub busy: u32,
    /// How many more uploads are taken before each is told to come back after so many seconds.
    pub limit: Option<(u32, u32)>,
    /// Crates that do not trust the workflow whose identity a short-lived credential was given out for.
    pub distrusting: Vec<String>,
    /// Stored credentials that may do anything.
    pub owners: Vec<String>,
    /// Stored credentials that may only make new packages.
    pub starters: Vec<String>,
    /// The files, by their address.
    files: BTreeMap<String, Vec<u8>>,
    /// The credentials that were given out, each with the package it is for.
    pub tokens: BTreeMap<String, String>,
}

pub struct Registries {
    pub url: String,
    state: Arc<Mutex<State>>,
}

struct Request {
    method: Method,
    url: String,
    authorization: String,
    kind: String,
    body: Vec<u8>,
}

struct Answer {
    status: u16,
    kind: &'static str,
    again: Option<String>,
    body: Vec<u8>,
}

fn ok(value: &Value) -> Answer {
    Answer { status: 200, kind: "application/json", again: None, body: value.to_string().into_bytes() }
}

fn refuse(status: u16, why: &str) -> Answer {
    Answer { status, ..ok(&json!({"errors": [{"detail": why}], "error": why})) }
}

impl Registries {
    pub fn start() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, base) = (Arc::clone(&state), url.clone());
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let header = |name: &'static str| {
                    request
                        .headers()
                        .iter()
                        .find(|header| header.field.equiv(name))
                        .map(|header| header.value.to_string())
                        .unwrap_or_default()
                };
                let sent = Request {
                    method: request.method().clone(),
                    url: request.url().replace("%2f", "/").replace("%2F", "/").replace("%40", "@"),
                    authorization: header("authorization"),
                    kind: header("content-type"),
                    body,
                };
                let answer = shared.lock().unwrap().answer(&base, &sent);
                let mut response = Response::from_data(answer.body).with_status_code(answer.status);
                response.add_header(Header::from_bytes("content-type", answer.kind).unwrap());
                if let Some(again) = answer.again {
                    response.add_header(Header::from_bytes("retry-after", again).unwrap());
                }
                request.respond(response).ok();
            }
        });
        Self { url, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Has a first version of a crate that a trusted publisher can add to.
    pub fn know_crate(&self, name: &str) {
        let line = json!({"name": name, "vers": "1.0.0", "deps": [], "cksum": "0".repeat(64), "features": {}, "yanked": false});
        self.state().crates.insert(name.to_owned(), vec![line]);
    }

    /// Has a first version of an npm package that a trusted publisher can add to.
    pub fn know_npm(&self, name: &str) {
        let package =
            json!({"name": name, "versions": {"1.0.0": {"name": name, "version": "1.0.0", "dist": {}}}, "dist-tags": {"latest": "1.0.0"}});
        self.state().npm.insert(name.to_owned(), package);
    }

    /// The configuration that publishes here.
    pub fn configuration(&self) -> String {
        let url = &self.url;
        format!(
            "[publish.cargo]\nindex = '{url}/index'\n[publish.npm]\nregistry = '{url}/npm'\n[publish.python]\nupload = '{url}/legacy/'\nindex = '{url}/simple'\n"
        )
    }

    /// The variables that a GitHub job with `id-token: write` has, and the one that lets it publish here.
    pub fn identity(&self) -> [(&'static str, String); 3] {
        [
            ("SENDFORTH_REGISTRIES", "localhost 127.0.0.1".to_owned()),
            ("ACTIONS_ID_TOKEN_REQUEST_URL", format!("{}/identity?version=2", self.url)),
            ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "request".to_owned()),
        ]
    }
}

/// A part of an address without its escapes.
pub fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let (byte, after) = match first {
            b'+' => (b' ', after),
            b'%' => (u8::from_str_radix(std::str::from_utf8(&after[..2]).unwrap(), 16).unwrap(), &after[2..]),
            byte => (*byte, after),
        };
        bytes.push(byte);
        rest = after;
    }
    String::from_utf8(bytes).unwrap()
}

/// The audience of an identity token this server made.
fn audience(token: &Value) -> String {
    let claims = URL_SAFE_NO_PAD.decode(token.as_str().unwrap().split('.').nth(1).unwrap()).unwrap();
    serde_json::from_slice::<Value>(&claims).unwrap()["aud"].as_str().unwrap().to_owned()
}

impl State {
    /// Gives out a credential for one package, or for all of them when `package` is empty.
    fn grant(&mut self, package: &str) -> Answer {
        let token = format!("token-{}", self.tokens.len() + 1);
        self.tokens.insert(token.clone(), package.to_owned());
        ok(&json!({"token": token}))
    }

    /// Why an upload of this package with this credential fails, if it does.
    fn stop(&mut self, token: Option<&str>, package: &str) -> Option<Answer> {
        if self.busy > 0 {
            self.busy -= 1;
            let again = httpdate::fmt_http_date(std::time::SystemTime::now());
            return Some(Answer { again: Some(again), ..refuse(429, "too many requests") });
        }
        if let Some((left, pause)) = &mut self.limit {
            if *left == 0 {
                return Some(Answer { again: Some(pause.to_string()), ..refuse(429, "too many requests") });
            }
            *left -= 1;
        }
        if let Some(at) = self.refused.iter().position(|name| name == package) {
            self.refused.remove(at);
            return Some(refuse(400, "refused for the test"));
        }
        if token.is_some_and(|token| self.starters.iter().any(|starter| starter == token)) {
            let known = self.crates.contains_key(package) || self.npm.contains_key(package);
            return known.then(|| refuse(403, "this token may only make new packages"));
        }
        if token.is_some_and(|token| self.owners.iter().any(|owner| owner == token)) {
            return None;
        }
        if self.distrusting.iter().any(|name| name == package) {
            return Some(refuse(403, "the credential is for other crates"));
        }
        let granted = token.and_then(|token| self.tokens.get(token));
        granted.is_none_or(|granted| !granted.is_empty() && granted != package).then(|| refuse(401, "no credential for this package"))
    }

    fn answer(&mut self, base: &str, request: &Request) -> Answer {
        let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        let sent: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let bearer = request.authorization.strip_prefix("Bearer ");
        match (&request.method, path) {
            (Method::Get, "/identity") => {
                assert_eq!(bearer, Some("request"));
                let audience = decoded(query.rsplit('=').next().unwrap());
                // A private repository's packages get no public signature, which needs a service that is not here.
                let claims = json!({"aud": audience, "repository_visibility": "private"}).to_string();
                ok(&json!({"value": format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims))}))
            }
            (Method::Get, "/index/config.json") => ok(&json!({"dl": format!("{base}/files"), "api": base})),
            (Method::Get, path) if path.starts_with("/index/") => match self.crates.get(path.rsplit('/').next().unwrap()) {
                Some(lines) => {
                    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
                    Answer { kind: "text/plain", body: text.into_bytes(), ..ok(&Value::Null) }
                }
                None => refuse(404, "no such crate"),
            },
            (Method::Post, "/api/v1/trusted_publishing/tokens") => {
                assert_eq!(audience(&sent["jwt"]), "127.0.0.1");
                self.grant("")
            }
            (Method::Delete, "/api/v1/trusted_publishing/tokens") => {
                self.tokens.remove(bearer.unwrap()).unwrap();
                Answer { status: 204, body: Vec::new(), ..ok(&Value::Null) }
            }
            (Method::Put, "/api/v1/crates/new") => self.crate_upload(bearer.or(Some(&request.authorization)), &request.body),
            (Method::Get, "/_/oidc/audience") => ok(&json!({"audience": self.audience.as_deref().unwrap_or("demo")})),
            (Method::Post, "/_/oidc/mint-token") => {
                assert_eq!(audience(&sent["token"]), "demo");
                self.grant("")
            }
            (Method::Post, "/legacy/") => self.python_upload(request),
            (Method::Get, path) if path.starts_with("/simple/") => {
                self.simple(base, path.trim_start_matches("/simple/").trim_end_matches('/'))
            }
            (Method::Get, path) if path.starts_with("/files/") => match self.files.get(path) {
                Some(bytes) => Answer { kind: "application/octet-stream", body: bytes.clone(), ..ok(&Value::Null) },
                None => refuse(404, "no such file"),
            },
            (Method::Post, path) if path.starts_with("/npm/-/npm/v1/oidc/token/exchange/package/") => {
                let identity = Value::from(bearer.unwrap());
                assert_eq!(audience(&identity), "npm:127.0.0.1");
                self.grant(path.trim_start_matches("/npm/-/npm/v1/oidc/token/exchange/package/"))
            }
            (Method::Get, path) if path.starts_with("/npm/") => match self.npm.get(path.trim_start_matches("/npm/")) {
                Some(package) if !self.hidden.iter().any(|name| package["name"] == *name) || (bearer.is_some() && !self.write_only) => {
                    ok(package)
                }
                Some(_) => refuse(404, "no such package"),
                None => refuse(404, "no such package"),
            },
            (Method::Put, path) if path.starts_with("/npm/-/package/") => {
                let (name, tag) = path.trim_start_matches("/npm/-/package/").split_once("/dist-tags/").unwrap();
                if let Some(answer) = self.stop(bearer, name) {
                    return answer;
                }
                self.npm.get_mut(name).unwrap()["dist-tags"][tag] = sent;
                ok(&json!({"ok": true}))
            }
            (Method::Put, path) if path.starts_with("/npm/") => self.npm_upload(base, bearer, path.trim_start_matches("/npm/"), &sent),
            // npm asks for advisories, which are none of this server's concern.
            (Method::Post, path) if path.starts_with("/npm/-/npm/v1/security/") => ok(&json!({})),
            (method, path) => panic!("{method} {path}"),
        }
    }

    fn crate_upload(&mut self, token: Option<&str>, body: &[u8]) -> Answer {
        let part = |at: usize| {
            let length = usize::try_from(u32::from_le_bytes(body[at..at + 4].try_into().unwrap())).unwrap();
            (&body[at + 4..at + 4 + length], at + 4 + length)
        };
        let (metadata, next) = part(0);
        let (file, end) = part(next);
        assert_eq!(end, body.len());
        let metadata: Value = serde_json::from_slice(metadata).unwrap();
        let name = metadata["name"].as_str().unwrap().to_owned();
        if let Some(answer) = self.stop(token, &name) {
            return answer;
        }
        let version = metadata["vers"].as_str().unwrap();
        let dependencies: Vec<Value> = metadata["deps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|dependency| {
                let mut dependency = dependency.as_object().unwrap().clone();
                dependency.insert("req".to_owned(), dependency["version_req"].clone());
                Value::Object(dependency)
            })
            .collect();
        for dependency in &dependencies {
            assert!(self.crates.contains_key(dependency["name"].as_str().unwrap()), "{name} came before what it needs");
        }
        let line = json!({"name": name, "vers": version, "deps": dependencies, "cksum": sha256(file), "features": metadata["features"], "yanked": false});
        self.files.insert(format!("/files/{name}/{version}/download"), file.to_vec());
        self.published.push(format!("{name} {version}"));
        self.crates.entry(name).or_default().push(line);
        ok(&json!({"warnings": {"invalid_categories": [], "invalid_badges": [], "other": ["be kind"]}}))
    }

    fn npm_upload(&mut self, base: &str, token: Option<&str>, name: &str, sent: &Value) -> Answer {
        if let Some(answer) = self.stop(token, name) {
            return answer;
        }
        let (version, manifest) = sent["versions"].as_object().unwrap().iter().next().unwrap();
        let mut manifest = manifest.clone();
        let file = format!("{name}-{version}.tgz");
        let bytes = STANDARD.decode(sent["_attachments"][&file]["data"].as_str().unwrap()).unwrap();
        assert_eq!(sent["_attachments"][&file]["length"], bytes.len());
        let address = format!("/files/{file}");
        manifest["dist"]["tarball"] = format!("{base}{address}").into();
        manifest["_access"] = sent["access"].clone();
        self.files.insert(address, bytes);
        self.published.push(format!("{name} {version}"));
        let package = self.npm.entry(name.to_owned()).or_insert_with(|| json!({"name": name, "versions": {}, "dist-tags": {}}));
        package["versions"][version] = manifest;
        let tags: Map<String, Value> = sent["dist-tags"].as_object().unwrap().clone();
        package["dist-tags"].as_object_mut().unwrap().extend(tags);
        ok(&json!({"ok": true}))
    }

    fn python_upload(&mut self, request: &Request) -> Answer {
        let (fields, (file, bytes)) = multipart(&request.kind, &request.body);
        let credential =
            request.authorization.strip_prefix("Basic ").map(|text| String::from_utf8(STANDARD.decode(text).unwrap()).unwrap());
        let token = credential.as_deref().and_then(|credential| credential.strip_prefix("__token__:"));
        if let Some(answer) = self.stop(token, &file) {
            return answer;
        }
        assert_eq!(fields["sha256_digest"], [sha256(&bytes)]);
        self.files.insert(format!("/files/{file}"), bytes);
        self.published.push(file.clone());
        self.python.push((fields, file));
        Answer { body: Vec::new(), ..ok(&Value::Null) }
    }

    fn simple(&self, base: &str, name: &str) -> Answer {
        let of_project = self.python.iter().filter(|(fields, _)| fields["name"][0].to_lowercase().replace('_', "-") == name);
        let files: Vec<Value> = of_project
            .map(|(fields, file)| json!({"filename": file, "url": format!("{base}/files/{file}"), "hashes": {"sha256": fields["sha256_digest"][0]}}))
            .collect();
        if files.is_empty() {
            return refuse(404, "no such project");
        }
        Answer { kind: "application/vnd.pypi.simple.v1+json", ..ok(&json!({"meta": {"api-version": "1.0"}, "name": name, "files": files})) }
    }
}

/// The fields of a form, and the name and content of the file in it.
pub fn multipart(kind: &str, body: &[u8]) -> (BTreeMap<String, Vec<String>>, (String, Vec<u8>)) {
    let boundary = format!("--{}", kind.split("boundary=").nth(1).unwrap());
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut content = (String::new(), Vec::new());
    for part in split(body, boundary.as_bytes()).into_iter().skip(1) {
        let Some(at) = find(part, b"\r\n\r\n") else { continue };
        let headers = String::from_utf8(part[..at].to_vec()).unwrap();
        let value = &part[at + 4..part.len() - 2];
        let quoted = |name: &str| headers.split(&format!("{name}=\"")).nth(1).map(|rest| rest.split('"').next().unwrap().to_owned());
        match quoted("filename") {
            Some(file) => content = (file, value.to_vec()),
            None => fields.entry(quoted(" name").unwrap()).or_default().push(String::from_utf8(value.to_vec()).unwrap()),
        }
    }
    (fields, content)
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn find(text: &[u8], wanted: &[u8]) -> Option<usize> {
    text.windows(wanted.len()).position(|window| window == wanted)
}

fn split<'a>(mut text: &'a [u8], by: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    while let Some(at) = find(text, by) {
        parts.push(&text[..at]);
        text = &text[at + by.len()..];
    }
    parts.push(text);
    parts
}
