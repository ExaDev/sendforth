//! Ansible collections and roles on their way to Galaxy, with a server that answers as Galaxy's does.
//!
//! The answers have the shapes that <https://github.com/pulp/pulp_ansible/blob/main/pulp_ansible/app/galaxy/v3/serializers.py> and <https://github.com/ansible/galaxy_ng/tree/main/galaxy_ng/app/api/v1> give them.

use crate::Demo;
use crate::registries::{multipart, sha256};
use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tiny_http::{Method, Response, Server};

const TOKEN: &str = "g4laxy";
const COLLECTION_TASK: &str = "/api/v3/imports/collections/0191b1c2-1111-7222-8333-444455556666/";
const ROLE_TASK: &str = "0191b1c2-aaaa-7bbb-8ccc-ddddeeeeffff";

#[derive(Debug, Default)]
struct State {
    /// What each collection archive says about itself, with its file name, content and digest, by version.
    collections: BTreeMap<String, (Value, String, Vec<u8>)>,
    /// How often the import has been asked for.
    looks: u32,
    /// Why the next import fails.
    failure: Option<&'static str>,
    /// The tags of the role's repository that the last import found, and those that the next one will.
    versions: Vec<String>,
    tags: Vec<String>,
    /// Every request that changes something.
    changes: Vec<String>,
}

struct Galaxy {
    url: String,
    state: Arc<Mutex<State>>,
}

impl Galaxy {
    fn start() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, base) = (Arc::clone(&state), url.clone());
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let header = |name: &'static str| {
                    let found = request.headers().iter().find(|header| header.field.equiv(name));
                    found.map(|header| header.value.to_string()).unwrap_or_default()
                };
                let (kind, authorised) = (header("content-type"), header("authorization") == format!("Token {TOKEN}"));
                let (method, url) = (request.method().clone(), request.url().to_owned());
                let (status, answer) = shared.lock().unwrap().answer(&base, &method, &url, &kind, authorised, &body);
                let json =
                    tiny_http::Header::from_bytes("content-type", if answer.starts_with(b"<") { "text/html" } else { "application/json" });
                request.respond(Response::from_data(answer).with_status_code(status).with_header(json.unwrap())).ok();
            }
        });
        Self { url, state }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

/// The variable that lets a job publish to the server of a test.
fn trusted() -> (&'static str, String) {
    ("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned())
}

/// The description that a collection archive holds of itself.
fn manifest(archive: &[u8]) -> Value {
    for entry in tar::Archive::new(GzDecoder::new(archive)).entries().unwrap() {
        let entry = entry.unwrap();
        if entry.path().unwrap().to_str() == Some("MANIFEST.json") {
            return serde_json::from_reader::<_, Value>(entry).unwrap()["collection_info"].clone();
        }
    }
    panic!("no MANIFEST.json")
}

impl State {
    fn answer(&mut self, base: &str, method: &Method, url: &str, kind: &str, authorised: bool, body: &[u8]) -> (u16, Vec<u8>) {
        let ok = |value: Value| (200, value.to_string().into_bytes());
        let missing =
            || (404, json!({"errors": [{"status": "404", "code": "not_found", "detail": "Not found."}]}).to_string().into_bytes());
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        if *method != Method::Get {
            self.changes.push(format!("{method} {path}"));
            if !authorised {
                return (401, json!({"errors": [{"detail": "Authentication credentials were not provided."}]}).to_string().into_bytes());
            }
        }
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (method, parts.as_slice()) {
            (Method::Get, [""]) => (200, b"<html>Galaxy</html>".to_vec()),
            (Method::Get, ["api"]) => ok(json!({"available_versions": {"v3": "v3/", "v1": "v1/"}})),
            (Method::Post, ["api", "v3", "artifacts", "collections"]) => {
                let (fields, (file, bytes)) = multipart(kind, body);
                assert_eq!(fields["sha256"], [sha256(&bytes)]);
                self.looks = 0;
                if self.failure.is_none() {
                    let info = manifest(&bytes);
                    let version = info["version"].as_str().unwrap().to_owned();
                    self.collections.insert(version, (info, file, bytes));
                }
                (202, json!({"task": COLLECTION_TASK}).to_string().into_bytes())
            }
            (Method::Get, _) if path == COLLECTION_TASK => {
                self.looks += 1;
                match (self.looks, self.failure) {
                    (1, _) => missing(),
                    (2, _) => ok(json!({"id": "x", "state": "running", "finished_at": null, "error": null, "messages": []})),
                    (_, Some(why)) => {
                        self.failure = None;
                        ok(json!({"id": "x", "state": "failed", "finished_at": "2026-01-01T00:00:00Z", "messages": [],
                            "error": {"code": "GALAXY0001", "description": why, "traceback": "..."}}))
                    }
                    _ => ok(json!({"id": "x", "state": "completed", "finished_at": "2026-01-01T00:00:00Z", "error": null,
                        "messages": [{"level": "INFO", "message": "fine", "time": 1.0}, {"level": "WARNING", "message": "no changelog found", "time": 2.0}]})),
                }
            }
            (Method::Get, ["api", "v3", "collections", "demo", "tools", rest @ ..]) if !self.collections.is_empty() => {
                let href = |version: &str| format!("/api/v3/collections/demo/tools/versions/{version}/");
                match rest {
                    [] => ok(json!({"href": "/api/v3/collections/demo/tools/", "namespace": "demo", "name": "tools",
                        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"})),
                    ["versions"] => {
                        let versions: Vec<Value> = self
                            .collections
                            .keys()
                            .map(|version| json!({"version": version, "href": href(version), "requires_ansible": null}))
                            .collect();
                        ok(json!({"meta": {"count": versions.len()}, "links": {"next": null}, "data": versions}))
                    }
                    ["versions", version] => match self.collections.get(*version) {
                        Some((info, file, bytes)) => ok(json!({
                            "version": version, "href": href(version), "download_url": format!("{base}/download/{file}"),
                            "artifact": {"filename": file, "sha256": sha256(bytes), "size": bytes.len()},
                            "namespace": {"name": "demo"}, "collection": {"name": "tools"}, "metadata": info, "signatures": [],
                        })),
                        None => missing(),
                    },
                    _ => missing(),
                }
            }
            (Method::Get, ["download", file]) => match self.collections.values().find(|(_, name, _)| name == file) {
                Some((_, _, bytes)) => (200, bytes.clone()),
                None => missing(),
            },
            (Method::Post, ["api", "v1", "imports"]) => {
                let sent: Value = serde_json::from_slice(body).unwrap();
                assert_eq!((&sent["github_user"], &sent["github_repo"]), (&json!("o"), &json!("demo")));
                self.looks = 0;
                ok(json!({"results": [{"pulp_id": ROLE_TASK, "github_user": "o", "github_repo": "demo"}]}))
            }
            (Method::Get, ["api", "v1", "imports"]) => {
                assert_eq!(query, format!("id={}", u128::from_str_radix(&ROLE_TASK.replace('-', ""), 16).unwrap()));
                self.looks += 1;
                let task = |state: &str, texts: &[&str]| {
                    let messages: Vec<Value> = texts.iter().map(|text| json!({"message_text": text, "message_type": "INFO"})).collect();
                    ok(json!({"results": [{"state": state, "summary_fields": {"task_messages": messages}}]}))
                };
                match (self.looks, self.failure.take()) {
                    (1, failure) => {
                        self.failure = failure;
                        task("RUNNING", &[])
                    }
                    (_, Some(why)) => task("FAILED", &["Starting import", why, "Traceback (most recent call last): ..."]),
                    _ => {
                        self.versions = self.tags.clone();
                        task("SUCCESS", &["done"])
                    }
                }
            }
            (Method::Get, ["api", "v1", "roles"]) => {
                assert_eq!(query, "owner__username=o&name=greet");
                ok(json!({"count": 1, "results": if self.versions.is_empty() { json!([]) } else { json!([{"id": 7, "name": "greet"}]) }}))
            }
            (Method::Get, ["api", "v1", "roles", "7", "versions"]) => {
                ok(json!({"results": self.versions.iter().map(|tag| json!({"name": tag})).collect::<Vec<_>>()}))
            }
            _ => missing(),
        }
    }
}

/// Needs `ansible-galaxy`, which not every machine has.
#[test]
#[ignore = "needs ansible-core; CI installs it for this test"]
fn a_collection_is_published_and_installs() {
    let galaxy = Galaxy::start();
    let mut demo = Demo::new();
    demo.environment.push(("ANSIBLE_HOME", demo.directory.path().join("ansible").display().to_string()));
    let description =
        "namespace: demo\nname: tools  # the name\nversion: 1.0.0\nreadme: README.md\nauthors: [A]\nlicense: [MIT]\ndependencies: {}\n";
    demo.commit(
        "feat: start",
        &[
            ("galaxy.yml", description),
            ("README.md", "# Tools\n"),
            ("roles/greet/tasks/main.yml", "- ansible.builtin.debug:\n    msg: old\n"),
            (".gitignore", "/packages\n"),
            ("sendforth.toml", &format!("[publish.galaxy]\nserver = '{}'\n", galaxy.url)),
        ],
    );
    demo.git(&["tag", "v1.0.0"]);
    demo.commit("feat: greet", &[("roles/greet/tasks/main.yml", "- ansible.builtin.debug:\n    msg: new\n")]);
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    assert_eq!(demo.plan()["releases"][0]["package"]["id"], "demo.tools");
    demo.step("pack");
    let publish = ["publish", "galaxy", "--plan", "plan.json"];
    demo.environment.push(trusted());
    assert!(demo.error(&publish).contains("has no package named `demo.tools` yet; its first version needs a token"));
    assert_eq!(galaxy.state().changes, [""; 0]);

    demo.environment.push(("ANSIBLE_GALAXY_TOKEN", TOKEN.to_owned()));
    galaxy.state().failure = Some("Invalid collection metadata. 'authors' is required");
    assert!(demo.error(&publish).contains("the import failed: Invalid collection metadata. 'authors' is required"));
    let done = demo.ok(&publish);
    assert!(done.contains("done: publish demo.tools 1.1.0") && done.contains("note: demo.tools: no changelog found"), "{done}");
    assert!(demo.ok(&publish).contains("already done: publish demo.tools 1.1.0"));

    // The plan lies beside the collection's files in the working tree, and is none of them.
    let state = galaxy.state();
    let mut archive = tar::Archive::new(GzDecoder::new(state.collections["1.1.0"].2.as_slice()));
    let held: Vec<String> = archive.entries().unwrap().map(|entry| entry.unwrap().path().unwrap().display().to_string()).collect();
    assert!(!held.iter().any(|path| path.contains("plan.json") || path.contains("packages")), "{held:?}");
    drop(state);

    let place = demo.directory.path().join("installed");
    let mut install = demo.command("ansible-galaxy", demo.directory.path());
    install.args(["collection", "install", "demo.tools", "--no-cache", "--server", &galaxy.url, "--collections-path"]).arg(&place);
    let output = install.env_remove("ANSIBLE_GALAXY_TOKEN").output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let installed = place.join("ansible_collections/demo/tools");
    assert!(std::fs::read_to_string(installed.join("roles/greet/tasks/main.yml")).unwrap().contains("msg: new"));
    let list = demo.command("ansible-galaxy", demo.directory.path()).args(["collection", "list", "-p"]).arg(&place).output().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains("demo.tools 1.1.0"), "{}", String::from_utf8_lossy(&list.stdout));
}

#[test]
fn an_archive_of_another_version_than_its_name_says_is_not_published() {
    let galaxy = Galaxy::start();
    let mut demo = Demo::new();
    let configuration = format!("[publish.galaxy]\nserver = '{}'\n", galaxy.url);
    demo.commit("feat: start", &[("galaxy.yml", "namespace: demo\nname: tools\nversion: 1.0.0\n"), ("sendforth.toml", &configuration)]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    std::fs::create_dir(demo.path().join("packages")).unwrap();
    let file = std::fs::File::create(demo.path().join("packages/demo-tools-1.0.0.tar.gz")).unwrap();
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::fast()));
    let manifest = json!({"collection_info": {"namespace": "demo", "name": "tools", "version": "2.0.0"}}).to_string();
    let mut header = tar::Header::new_ustar();
    header.set_size(manifest.len().try_into().unwrap());
    archive.append_data(&mut header, "MANIFEST.json", manifest.as_bytes()).unwrap();
    archive.into_inner().unwrap().finish().unwrap();
    demo.environment.extend([("ANSIBLE_GALAXY_TOKEN", TOKEN.to_owned()), trusted()]);
    let error = demo.error(&["publish", "galaxy", "--plan", "plan.json"]);
    assert!(error.contains("holds `demo.tools 2.0.0`, and the plan has `demo.tools 1.0.0`"), "{error}");
    assert_eq!(galaxy.state().changes, [""; 0]);
}

#[test]
fn a_role_is_imported_once_its_tag_is_public() {
    let galaxy = Galaxy::start();
    let mut demo = Demo::new();
    demo.commit(
        "feat: start",
        &[
            ("meta/main.yml", "galaxy_info:\n  role_name: greet\n  description: Greets.\n  license: MIT\ndependencies: []\n"),
            ("tasks/main.yml", "[]\n"),
            ("sendforth.toml", &format!("[publish.galaxy]\nserver = '{}'\n", galaxy.url)),
        ],
    );
    demo.git(&["tag", "v1.0.0"]);
    demo.commit("feat: greet", &[("tasks/main.yml", "- ansible.builtin.debug:\n")]);
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    galaxy.state().versions.push("v1.0.0".to_owned());
    let plan = demo.plan();
    assert_eq!((&plan["releases"][0]["package"]["ecosystem"], &plan["releases"][0]["tag"]), (&json!("galaxy-role"), &json!("v1.1.0")));
    demo.environment.push(("GALAXY_API_KEY", TOKEN.to_owned()));
    assert!(demo.error(&["publish", "galaxy", "--plan", "plan.json"]).contains("set SENDFORTH_REGISTRIES"));
    demo.environment.push(trusted());
    let publish = ["publish", "galaxy", "--plan", "plan.json"];
    galaxy.state().tags = vec!["v1.0.0".to_owned()];
    assert!(demo.error(&publish).contains("the import found no tag v1.1.0; `sendforth release` pushes it"));
    galaxy.state().failure = Some("No standalone namespace exists for o");
    let refused = demo.error(&publish);
    assert!(
        refused.contains("ended as FAILED: Starting import No standalone namespace exists for o") && !refused.contains("Traceback"),
        "{refused}"
    );
    demo.step("release");
    galaxy.state().tags.push("v1.1.0".to_owned());
    assert!(demo.ok(&publish).contains("done: have 127.0.0.1 import the role o.greet with the tag v1.1.0"));
    let changes = galaxy.state().changes.len();
    assert!(demo.ok(&publish).contains("already done: have 127.0.0.1 import the role"));
    assert_eq!(galaxy.state().changes.len(), changes);
    // The next run sees that the server has the last version.
    demo.step("finalise");
    demo.sync();
    assert_eq!(demo.plan()["unpublished"], Value::Null);
    galaxy.state().versions.pop();
    assert_eq!(demo.plan()["unpublished"][0]["release"]["tag"], "v1.1.0");
}
