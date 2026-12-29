//! A server that answers as GitLab's documentation says its API does, for the project `g/s/demo`, and remembers what it was told.

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::{Arc, Mutex, MutexGuard};
use tiny_http::{Header, Method, Request, Response, Server};

#[derive(Debug, Default)]
pub struct State {
    pub releases: Vec<Value>,
    pub issues: Vec<Value>,
    pub requests: Vec<Value>,
    pub milestones: Vec<Value>,
    /// Each file of a package: its id, version, name and content.
    pub files: Vec<(u64, String, String, Vec<u8>)>,
    /// Every request that changes something.
    pub changes: Vec<String>,
    /// The address of the storage that downloads lead to, which is this server under another name.
    storage: String,
    next: u64,
    packages: std::collections::BTreeMap<String, u64>,
}

pub struct GitLab {
    pub url: String,
    state: Arc<Mutex<State>>,
}

/// The path of the project in the API, as one part of an address.
const PROJECT: &str = "/api/v4/projects/g%2Fs%2Fdemo";

/// The entries that GitLab puts on a page at most.
const PAGE: usize = 100;

impl GitLab {
    pub fn start() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let storage = url.replace("127.0.0.1", "localhost");
        let state = Arc::new(Mutex::new(State { storage, ..State::default() }));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let (status, answer) = shared.lock().unwrap().answer(&request, &body);
                // The answer that leads elsewhere holds the address.
                let to = if status == 302 { answer.clone() } else { Vec::new() };
                let location = Header::from_bytes("location", to).unwrap();
                request.respond(Response::from_data(answer).with_status_code(status).with_header(location)).ok();
            }
        });
        Self { url, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

fn has(request: &Request, name: &str, value: &str) -> bool {
    request.headers().iter().any(|header| header.field.to_string().eq_ignore_ascii_case(name) && header.value == value)
}

fn decoded(part: &str) -> String {
    percent_encoding::percent_decode_str(part).decode_utf8().unwrap().into_owned()
}

impl State {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    pub fn add_file(&mut self, file: (u64, String, String, Vec<u8>)) {
        // Search results reserve id 1 for my-release-files.
        let next = u64::try_from(self.packages.len()).unwrap() + 2;
        self.packages.entry(file.1.clone()).or_insert(next);
        self.files.push(file);
    }

    fn package_file(&self, (id, version, name, content): &(u64, String, String, Vec<u8>)) -> Value {
        let digest: String = Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect();
        json!({"id": id, "package_id": self.packages[version], "file_name": name, "size": content.len(), "file_sha256": digest})
    }

    fn answer(&mut self, request: &Request, body: &[u8]) -> (u16, Vec<u8>) {
        let (is_person, is_job) = (has(request, "authorization", "Bearer person"), has(request, "job-token", "job"));
        let text = |status: u16, value: Value| (status, value.to_string().into_bytes());
        if let Some(id) = request.url().strip_prefix("/storage/") {
            // Storage takes one credential, which is in the address.
            let is_other = request.headers().iter().any(|header| header.field.equiv("authorization") || header.field.equiv("job-token"));
            assert!(!is_other, "the storage got the credential of the forge");
            return (200, self.files.iter().find(|(own, ..)| own.to_string() == id).unwrap().3.clone());
        }
        if !is_person && !is_job {
            return text(401, json!({"message": "401 Unauthorized"}));
        }
        let (method, url) = (request.method(), request.url());
        if *method != Method::Get {
            self.changes.push(format!("{method} {url}"));
        }
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let query: Vec<(String, String)> =
            query.split('&').filter_map(|pair| pair.split_once('=')).map(|(name, value)| (name.to_owned(), decoded(value))).collect();
        let asked = |name: &str| query.iter().find(|(other, _)| other == name).map(|(_, value)| value.as_str()).unwrap_or_default();
        let path = path.strip_prefix(PROJECT).unwrap_or_else(|| panic!("{method} {url}"));
        let parts: Vec<String> = path.split('/').skip(1).map(decoded).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        // What the documentation of the job token allows.
        if is_job && !matches!(parts.first(), Some(&("releases" | "packages"))) {
            return text(403, json!({"message": "403 Forbidden"}));
        }
        let missing = || text(404, json!({"message": "404 Not found"}));
        let list = |entries: Vec<Value>| {
            let size = asked("per_page").parse().unwrap_or(20).min(PAGE);
            let page: usize = asked("page").parse().unwrap_or(1);
            text(200, json!(entries.into_iter().skip(size * (page - 1)).take(size).collect::<Vec<_>>()))
        };
        let sent: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        match (method, parts.as_slice()) {
            (Method::Get, []) => text(200, json!({"permissions": {"project_access": {"access_level": 40}, "group_access": null}})),
            (Method::Get, ["releases"]) => list(self.releases.clone()),
            (Method::Post, ["releases"]) => {
                if self.releases.iter().any(|release| release["tag_name"] == sent["tag_name"]) {
                    return text(409, json!({"message": "Release already exists"}));
                }
                let mut release = json!({"released_at": "the time of the request"});
                release.as_object_mut().unwrap().extend(sent.as_object().unwrap().clone());
                let links = sent["assets"]["links"].as_array().cloned().unwrap_or_default();
                release["assets"] =
                    json!({"links": links.into_iter().map(|mut link| { link["id"] = json!(self.id()); link }).collect::<Vec<_>>()});
                self.releases.push(release.clone());
                text(201, release)
            }
            (_, ["releases", tag, rest @ ..]) => {
                let id = self.id();
                let Some(at) = self.releases.iter().position(|release| release["tag_name"] == *tag) else {
                    // What an older version says to a job.
                    return if is_job { text(403, json!({"message": "403 Forbidden"})) } else { missing() };
                };
                let release = &mut self.releases[at];
                match (method, rest) {
                    (Method::Get, []) => text(200, release.clone()),
                    (Method::Put, []) => {
                        release.as_object_mut().unwrap().extend(sent.as_object().unwrap().clone());
                        text(200, release.clone())
                    }
                    (Method::Delete, []) => text(200, self.releases.remove(at)),
                    (Method::Post, ["assets", "links"]) => {
                        let mut link = sent;
                        link["id"] = json!(id);
                        release["assets"]["links"].as_array_mut().unwrap().push(link.clone());
                        text(201, link)
                    }
                    _ => panic!("{method} {url}"),
                }
            }
            (Method::Get, ["packages"]) => {
                // The search by name is a loose one.
                let wanted = asked("package_version");
                let mut versions: Vec<&String> =
                    self.files.iter().map(|(_, version, ..)| version).filter(|version| *version == wanted).collect();
                versions.dedup();
                let own =
                    versions.into_iter().map(|version| json!({"id": self.packages[version], "name": "release-files", "version": version}));
                list([json!({"id": 1, "name": "my-release-files", "version": wanted})].into_iter().chain(own).collect())
            }
            (Method::Delete, ["packages", id]) => {
                self.files.retain(|(_, version, ..)| self.packages[version].to_string() != *id);
                (204, Vec::new())
            }
            (Method::Get, ["packages", id, "package_files"]) => list(
                self.files
                    .iter()
                    .filter(|(_, version, ..)| self.packages[version].to_string() == *id)
                    .map(|file| self.package_file(file))
                    .collect(),
            ),
            (Method::Delete, ["packages", _, "package_files", file]) => {
                self.files.retain(|(id, ..)| id.to_string() != *file);
                (204, Vec::new())
            }
            (Method::Get, ["packages", "generic", "release-files", version, name]) => {
                let newest = self.files.iter().rev().find(|(_, own, file, _)| own == version && file == name);
                newest.map_or_else(missing, |(id, ..)| (302, format!("{}/storage/{id}", self.storage).into_bytes()))
            }
            (Method::Put, ["packages", "generic", "release-files", version, name]) => {
                assert_eq!(asked("select"), "package_file");
                let valid = |text: &str| text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
                if !valid(version) || !valid(name) {
                    return text(400, json!({"error": "package_version is invalid"}));
                }
                let file = (self.id(), (*version).to_owned(), (*name).to_owned(), body.to_vec());
                self.add_file(file);
                text(201, self.package_file(self.files.last().unwrap()))
            }
            (Method::Get, ["issues"]) => {
                let open = self.issues.iter().filter(|issue| issue["state"] == "opened");
                list(open.filter(|issue| issue["title"].as_str().unwrap().contains(asked("search"))).cloned().collect())
            }
            (Method::Post, ["issues"]) => {
                let iid = 100 + self.id();
                let issue = json!({"iid": iid, "title": sent["title"], "web_url": "", "state": "opened", "labels": [], "notes": []});
                self.issues.push(issue.clone());
                text(201, issue)
            }
            (_, ["issues", iid, rest @ ..]) => {
                let Some(issue) = self.issues.iter_mut().find(|issue| is(&issue["iid"], iid)) else { return missing() };
                match (method, rest) {
                    (Method::Get, []) => text(200, issue.clone()),
                    (Method::Put, []) => {
                        if sent["state_event"] == "close" {
                            issue["state"] = json!("closed");
                        }
                        for label in sent["add_labels"].as_str().unwrap_or_default().split(',').filter(|label| !label.is_empty()) {
                            let labels = issue["labels"].as_array_mut().unwrap();
                            if !labels.contains(&json!(label)) {
                                labels.push(json!(label));
                            }
                        }
                        issue["labels"].as_array_mut().unwrap().retain(|label| *label != sent["remove_labels"]);
                        text(200, issue.clone())
                    }
                    (Method::Get, ["notes"]) => list(issue["notes"].as_array().unwrap().clone()),
                    (Method::Post, ["notes"]) => {
                        issue["notes"].as_array_mut().unwrap().push(sent.clone());
                        text(201, sent)
                    }
                    _ => panic!("{method} {url}"),
                }
            }
            (Method::Get, ["milestones"]) => {
                list(self.milestones.iter().filter(|milestone| milestone["title"] == asked("title")).cloned().collect())
            }
            (Method::Put, ["milestones", id]) => {
                let milestone = self.milestones.iter_mut().find(|milestone| is(&milestone["id"], id)).unwrap();
                assert_eq!(sent["state_event"], "close");
                milestone["state"] = json!("closed");
                text(200, milestone.clone())
            }
            (Method::Get, ["merge_requests"]) => {
                let wanted = |request: &&Value| {
                    request["state"] == asked("state") && ["", request["source_branch"].as_str().unwrap()].contains(&asked("source_branch"))
                };
                list(self.requests.iter().filter(wanted).cloned().collect())
            }
            (Method::Post, ["merge_requests", _, "notes"]) => text(201, sent),
            (Method::Post, ["merge_requests"]) => {
                let mut request = sent;
                request["iid"] = json!(self.id());
                request["web_url"] = json!("https://gitlab.example.com/mr");
                request["state"] = json!("opened");
                request["source_project_id"] = json!(1);
                request["target_project_id"] = json!(1);
                request["labels"] = json!([request["labels"]]);
                self.requests.push(request.clone());
                text(201, request)
            }
            (Method::Put, ["merge_requests", iid]) => {
                let request = self.requests.iter_mut().find(|request| is(&request["iid"], iid)).unwrap();
                if sent["state_event"] == "close" {
                    request["state"] = json!("closed");
                } else {
                    request["title"] = sent["title"].clone();
                }
                text(200, request.clone())
            }
            (Method::Delete, ["repository", "tags", _]) => (204, Vec::new()),
            (Method::Get, ["pipelines"]) => list(vec![json!({"id": 7, "sha": asked("sha")})]),
            (Method::Get, ["pipelines", "7", "jobs"]) => list(vec![
                json!({"name": "test", "stage": "check", "status": "success", "web_url": ""}),
                json!({"name": "deploy", "stage": "last", "status": "manual", "web_url": ""}),
            ]),
            _ => panic!("{method} {url}"),
        }
    }
}

/// Whether a number is the one that a part of the address gives.
fn is(number: &Value, part: &str) -> bool {
    number.as_u64() == part.parse().ok()
}

#[test]
fn package_ids_distinguish_versions_with_equal_byte_sums() {
    let mut state = State::default();
    for (id, version) in [(1, "nightly-ab"), (2, "nightly-ba"), (3, "nightly-ab")] {
        state.add_file((id, version.to_owned(), id.to_string(), Vec::new()));
    }
    let ids: Vec<_> = state.files.iter().map(|file| state.package_file(file)["package_id"].clone()).collect();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(ids[0], ids[2]);
}
