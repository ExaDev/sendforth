//! A server that answers as GitHub's API does, for one repository, and remembers what it was told.

use crate::forks::Forks;
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use tiny_http::{Method, Response, Server};

#[derive(Debug, Default)]
pub struct State {
    pub releases: Vec<Value>,
    pub issues: Vec<Value>,
    pub pulls: Vec<Value>,
    /// The releases of other repositories, by repository and tag.
    pub published: BTreeMap<String, Value>,
    /// The signed statements that were stored.
    pub attestations: Vec<Value>,
    /// The repositories besides `o/demo`.
    pub forks: Forks,
    pub milestones: Vec<Value>,
    /// Where the repository itself is, in which GitHub makes and removes tags.
    pub repository: Option<PathBuf>,
    /// The content of each asset, by id.
    files: Vec<(u64, Vec<u8>)>,
    /// The id of the release that is called the latest.
    pub latest: Option<u64>,
    /// Every request that changes something.
    pub changes: Vec<String>,
    /// Every GET request path seen by the server.
    pub reads: Vec<String>,
    /// Login names returned for commit author lookups, keyed by full SHA.
    pub commit_authors: BTreeMap<String, String>,
    /// Whether to do the next change and then answer as a gateway that timed out.
    pub lose_next_answer: bool,
    /// How many of the next lists of releases leave the newest one out.
    pub late: usize,
    next: u64,
}

pub struct GitHub {
    pub url: String,
    state: Arc<Mutex<State>>,
}

impl GitHub {
    pub fn start() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, base) = (Arc::clone(&state), url.clone());
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let authorised =
                    request.headers().iter().any(|header| header.field.equiv("authorization") && header.value == "Bearer t0ken");
                // A file of a release is for everybody.
                let download = request.url().split_once("/releases/download/").map(|(_, file)| file.to_owned());
                let (status, answer) = if let Some((tag, name)) = download.as_deref().and_then(|file| file.split_once('/')) {
                    (200, shared.lock().unwrap().content(tag, name))
                } else if authorised {
                    let mut state = shared.lock().unwrap();
                    let answer = state.answer(&base, request.method(), request.url(), &body);
                    if *request.method() != Method::Get && std::mem::take(&mut state.lose_next_answer) { (504, Vec::new()) } else { answer }
                } else {
                    (401, json!({"message": "Bad credentials"}).to_string().into_bytes())
                };
                request.respond(Response::from_data(answer).with_status_code(status)).ok();
            }
        });
        Self { url, state }
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// The release with this tag.
    pub fn release(&self, tag: &str) -> Value {
        self.state().releases.iter().find(|release| release["tag_name"] == tag).cloned().unwrap_or_else(|| panic!("no release {tag}"))
    }

    /// The names of a release's files, sorted.
    pub fn assets(&self, tag: &str) -> Vec<String> {
        let mut names: Vec<String> =
            self.release(tag)["assets"].as_array().unwrap().iter().map(|asset| asset["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        names
    }

    /// The content of a release's file.
    pub fn file(&self, tag: &str, name: &str) -> Vec<u8> {
        self.state().content(tag, name)
    }
}

impl State {
    fn content(&self, tag: &str, name: &str) -> Vec<u8> {
        let release = self.releases.iter().find(|release| release["tag_name"] == tag).unwrap();
        let asset = release["assets"].as_array().unwrap().iter().find(|asset| asset["name"] == name).unwrap();
        self.files.iter().find(|(id, _)| asset["id"] == *id).unwrap().1.clone()
    }

    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Runs git in the repository, and returns whether it worked.
    fn git(&self, arguments: &[&str]) -> bool {
        Command::new("git").arg("-C").arg(self.repository.as_ref().unwrap()).args(arguments).status().unwrap().success()
    }

    fn git_output(&self, arguments: &[&str], input: &[u8]) -> Output {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(self.repository.as_ref().unwrap())
            .args(arguments)
            .env("GIT_AUTHOR_NAME", "github-actions[bot]")
            .env("GIT_AUTHOR_EMAIL", "41898282+github-actions[bot]@users.noreply.github.com")
            .env("GIT_COMMITTER_NAME", "github-actions[bot]")
            .env("GIT_COMMITTER_EMAIL", "41898282+github-actions[bot]@users.noreply.github.com")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            stdin.write_all(input).unwrap();
        }
        child.wait_with_output().unwrap()
    }

    fn graphql(&mut self, sent: &Value) -> (u16, Vec<u8>) {
        let input = &sent["variables"]["input"];
        let branch = input["branch"]["branchName"].as_str().unwrap();
        let expected = input["expectedHeadOid"].as_str().unwrap();
        let ref_name = format!("refs/heads/{branch}");
        let current = self.git_output(&["rev-parse", "--verify", &ref_name], &[]);
        let current_sha = String::from_utf8_lossy(&current.stdout).trim().to_owned();
        if !current.status.success() || current_sha != expected {
            let answer = json!({"errors": [{"message": format!("Expected branch to point to {expected} but was {current_sha}")}]});
            return (200, answer.to_string().into_bytes());
        }
        let index_dir = tempfile::tempdir().unwrap();
        let index = index_dir.path().join("index");
        let with_index = |state: &Self, args: &[&str]| -> Output {
            let mut command = Command::new("git");
            command
                .arg("-C")
                .arg(state.repository.as_ref().unwrap())
                .env("GIT_INDEX_FILE", &index)
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command.output().unwrap()
        };
        assert!(with_index(self, &["read-tree", expected]).status.success());
        if let Some(additions) = input["fileChanges"]["additions"].as_array() {
            for addition in additions {
                let path = addition["path"].as_str().unwrap();
                let bytes = base64::engine::general_purpose::STANDARD.decode(addition["contents"].as_str().unwrap()).unwrap();
                let hashed = self.git_output(&["hash-object", "-w", "--stdin"], &bytes);
                assert!(hashed.status.success());
                let blob = String::from_utf8_lossy(&hashed.stdout).trim().to_owned();
                assert!(with_index(self, &["update-index", "--add", "--cacheinfo", "100644", &blob, path]).status.success());
            }
        }
        if let Some(deletions) = input["fileChanges"]["deletions"].as_array() {
            for deletion in deletions {
                let path = deletion["path"].as_str().unwrap();
                let exists = self.git_output(&["cat-file", "-e", &format!("{expected}:{path}")], &[]);
                if !exists.status.success() {
                    let answer = json!({"errors": [{"message": format!("Cannot delete missing file {path}")}]});
                    return (200, answer.to_string().into_bytes());
                }
                let line = format!("0 0000000000000000000000000000000000000000\t{path}\n");
                let mut command = Command::new("git");
                command
                    .arg("-C")
                    .arg(self.repository.as_ref().unwrap())
                    .env("GIT_INDEX_FILE", &index)
                    .args(["update-index", "--index-info"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let mut child = command.spawn().unwrap();
                if let Some(mut stdin) = child.stdin.take() {
                    use std::io::Write as _;
                    stdin.write_all(line.as_bytes()).unwrap();
                }
                assert!(child.wait_with_output().unwrap().status.success());
            }
        }
        let tree_out = with_index(self, &["write-tree"]);
        assert!(tree_out.status.success());
        let tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();
        let headline = input["message"]["headline"].as_str().unwrap();
        let message = match input["message"]["body"].as_str() {
            Some(body) if !body.is_empty() => format!("{headline}\n\n{body}"),
            _ => headline.to_owned(),
        };
        let commit_out = self.git_output(&["commit-tree", &tree, "-p", expected, "-F", "-"], message.as_bytes());
        assert!(commit_out.status.success());
        let oid = String::from_utf8_lossy(&commit_out.stdout).trim().to_owned();
        assert!(self.git(&["update-ref", &ref_name, &oid, expected]));
        let answer = json!({"data": {"createCommitOnBranch": {"commit": {"oid": oid}}}});
        (200, answer.to_string().into_bytes())
    }

    fn answer(&mut self, base: &str, method: &Method, url: &str, body: &[u8]) -> (u16, Vec<u8>) {
        if *method != Method::Get {
            self.changes.push(format!("{method} {url}"));
        } else {
            self.reads.push(url.to_owned());
        }
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let sent: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        if *method == Method::Post && path == "/graphql" {
            return self.graphql(&sent);
        }
        if let Some(id) = path.strip_prefix("/uploads/") {
            return self.upload(id.parse().unwrap(), query.strip_prefix("name=").unwrap(), body);
        }
        let ok = |value: Value| (200, value.to_string().into_bytes());
        let missing = (404, json!({"message": "Not Found"}).to_string().into_bytes());
        let Some(path) = path.strip_prefix("/repos/o/demo") else {
            let release = path.strip_prefix("/repos/").unwrap().replace("/releases/tags/", " ");
            if let Some(release) = self.published.get(&release) {
                return ok(release.clone());
            }
            let (status, answer) = self.forks.answer(method, path.strip_prefix("/repos/").unwrap(), query, &sent);
            return (status, answer.to_string().into_bytes());
        };
        let parts: Vec<&str> = path.split('/').skip(1).collect();
        match (method, parts.as_slice()) {
            (Method::Get, []) => ok(json!({"permissions": {"push": true}})),
            // A list is behind what each release says by itself.
            (Method::Get, ["releases"]) => {
                let is_late = self.late > 0;
                self.late = self.late.saturating_sub(1);
                let mut listed: Vec<Value> = self.releases.iter().skip(usize::from(is_late)).cloned().collect();
                for release in &mut listed {
                    release["assets"] = json!([]);
                }
                ok(json!(listed))
            }
            (Method::Get, ["releases", "assets", id]) => match self.files.iter().find(|(file, _)| file.to_string() == *id) {
                Some((_, content)) => (200, content.clone()),
                None => missing,
            },
            (Method::Get, ["releases", "latest"]) => match self.releases.iter().find(|release| release["id"].as_u64() == self.latest) {
                Some(release) => ok(release.clone()),
                None => missing,
            },
            (Method::Get, ["releases", id]) => match self.releases.iter().find(|release| is(release, "id", id)) {
                Some(release) => ok(release.clone()),
                None => missing,
            },
            (Method::Post, ["releases"]) => {
                let id = self.id();
                let tag = sent["tag_name"].as_str().unwrap();
                let mut release = json!({
                    "id": id,
                    "html_url": format!("{base}/o/demo/releases/tag/{tag}"),
                    "upload_url": format!("{base}/uploads/{id}{{?name,label}}"),
                    "assets": [],
                });
                merge(&mut release, &sent);
                self.releases.insert(0, release.clone());
                self.call_latest(&release, &sent);
                ok(release)
            }
            (Method::Patch, ["releases", id]) => {
                let release = self.releases.iter_mut().find(|release| is(release, "id", id)).unwrap();
                merge(release, &sent);
                let release = release.clone();
                self.call_latest(&release, &sent);
                if release["draft"] == false {
                    let tag = format!("refs/tags/{}", release["tag_name"].as_str().unwrap());
                    if !self.git(&["show-ref", "--quiet", "--verify", &tag]) {
                        assert!(self.git(&["update-ref", &tag, release["target_commitish"].as_str().unwrap()]));
                    }
                }
                ok(release)
            }
            (Method::Delete, ["releases", id]) => {
                self.releases.retain(|release| !is(release, "id", id));
                (204, Vec::new())
            }
            (Method::Get, ["git", "ref", "heads", rest @ ..]) => {
                let branch = rest.join("/");
                let output = self.git_output(&["rev-parse", "--verify", &format!("refs/heads/{branch}")], &[]);
                if output.status.success() {
                    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    ok(json!({"ref": format!("refs/heads/{branch}"), "object": {"sha": sha}}))
                } else {
                    missing
                }
            }
            (Method::Post, ["git", "refs"]) => {
                let reference = sent["ref"].as_str().unwrap();
                let sha = sent["sha"].as_str().unwrap();
                assert!(self.git(&["update-ref", reference, sha]));
                (201, json!({"ref": reference, "object": {"sha": sha}}).to_string().into_bytes())
            }
            (Method::Patch, ["git", "refs", "heads", rest @ ..]) => {
                let branch = rest.join("/");
                let reference = format!("refs/heads/{branch}");
                let sha = sent["sha"].as_str().unwrap();
                assert!(self.git(&["update-ref", &reference, sha]));
                ok(json!({"ref": reference, "object": {"sha": sha}}))
            }
            (Method::Delete, ["git", "refs", "tags", tag]) => {
                assert!(self.git(&["update-ref", "-d", &format!("refs/tags/{tag}")]));
                (204, Vec::new())
            }
            (Method::Get, ["milestones"]) => {
                assert!(query.contains("state=all"));
                ok(json!(self.milestones))
            }
            (Method::Patch, ["milestones", number]) => {
                let milestone = self.milestones.iter_mut().find(|milestone| is(milestone, "number", number)).unwrap();
                merge(milestone, &sent);
                ok(milestone.clone())
            }
            (Method::Delete, ["releases", "assets", id]) => {
                for release in &mut self.releases {
                    release["assets"].as_array_mut().unwrap().retain(|asset| !is(asset, "id", id));
                }
                (204, Vec::new())
            }
            (Method::Post, ["attestations"]) => {
                self.attestations.push(sent["bundle"].clone());
                (201, json!({"id": self.attestations.len()}).to_string().into_bytes())
            }
            (Method::Get, ["attestations", digest]) => {
                let statement = |bundle: &Value| -> Value {
                    let payload = bundle["dsseEnvelope"]["payload"].as_str().unwrap();
                    serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(payload).unwrap()).unwrap()
                };
                let kind = query.strip_prefix("predicate_type=").unwrap().replace("%3A", ":").replace("%2F", "/");
                let fits = |bundle: &&Value| {
                    let statement = statement(bundle);
                    let digest = digest.strip_prefix("sha256:").unwrap();
                    let about = |subject: &Value| subject["digest"]["sha256"] == digest;
                    statement["predicateType"] == kind.as_str() && statement["subject"].as_array().unwrap().iter().any(about)
                };
                let found: Vec<Value> = self.attestations.iter().filter(fits).map(|bundle| json!({"bundle": bundle})).collect();
                ok(json!({"attestations": found}))
            }
            (Method::Get, ["issues"]) => {
                let label = query.split('&').find_map(|pair| pair.strip_prefix("labels=")).unwrap_or_default();
                let has = |issue: &Value| label.is_empty() || issue["labels"].as_array().unwrap().iter().any(|own| own["name"] == label);
                ok(json!(self.issues.iter().filter(|issue| issue["state"] == "open" && has(issue)).collect::<Vec<_>>()))
            }
            (Method::Post, ["issues"]) => {
                let number = 100 + self.id();
                let mut issue = json!({"number": number, "html_url": format!("https://github.com/o/demo/issues/{number}"), "state": "open", "comments": [], "labels": []});
                merge(&mut issue, &sent);
                self.issues.push(issue.clone());
                ok(issue)
            }
            (_, ["issues", number, rest @ ..]) => {
                let item = self
                    .issues
                    .iter_mut()
                    .find(|issue| is(issue, "number", number))
                    .or_else(|| self.pulls.iter_mut().find(|pull| is(pull, "number", number)));
                let Some(issue) = item else { return missing };
                if issue["state"] == "gone" {
                    return (410, json!({"message": "This issue was deleted"}).to_string().into_bytes());
                }
                match (method, rest) {
                    (Method::Get, ["comments"]) => ok(issue["comments"].clone()),
                    (Method::Post, ["comments"]) => {
                        issue["comments"].as_array_mut().unwrap().push(sent.clone());
                        ok(sent)
                    }
                    (Method::Post, ["labels"]) => {
                        let labels = sent["labels"].as_array().unwrap().iter().map(|name| json!({ "name": name })).collect::<Vec<_>>();
                        if issue.get("labels").is_none() {
                            issue["labels"] = json!([]);
                        }
                        issue["labels"].as_array_mut().unwrap().extend(labels);
                        ok(json!([]))
                    }
                    (Method::Delete, ["labels", name]) => {
                        issue["labels"].as_array_mut().unwrap().retain(|label| label["name"] != name.replace("%20", " "));
                        ok(json!([]))
                    }
                    (Method::Get, []) => ok(issue.clone()),
                    (Method::Patch, []) => {
                        merge(issue, &sent);
                        ok(issue.clone())
                    }
                    _ => panic!("{method} {url}"),
                }
            }
            (Method::Get, ["commits", sha, "pulls"]) => match self.commit_authors.get(*sha) {
                Some(login) => ok(json!([{ "user": { "login": login } }])),
                None => ok(json!([])),
            },
            (Method::Get, ["commits", sha]) => match self.commit_authors.get(*sha) {
                Some(login) => ok(json!({ "author": { "login": login } })),
                None => missing,
            },
            (Method::Get, ["pulls", number]) => match self.pulls.iter().find(|pull| is(pull, "number", number)) {
                Some(pull) => ok(pull.clone()),
                None => missing,
            },
            (Method::Get, ["pulls"]) => {
                let wanted = |name: &str| query.split('&').find_map(|field| field.strip_prefix(name)?.strip_prefix('='));
                let head = wanted("head").map(|head| head.strip_prefix("o:").unwrap().to_owned());
                let found = self.pulls.iter().filter(|pull| Some(pull["state"].as_str().unwrap()) == wanted("state"));
                let found = found.filter(|pull| head.as_ref().is_none_or(|head| pull["head"] == head.as_str())).map(|pull| {
                    let mut pull = pull.clone();
                    pull["head"] = json!({"ref": pull["head"], "repo": {"url": format!("{base}/repos/o/demo")}});
                    pull
                });
                ok(found.collect())
            }
            (Method::Post, ["pulls"]) => {
                let number = 200 + self.id();
                let mut pull = json!({"number": number, "html_url": format!("https://github.com/o/demo/pull/{number}"), "state": "open", "merged_at": null, "comments": [], "labels": []});
                merge(&mut pull, &sent);
                self.pulls.push(pull.clone());
                ok(pull)
            }
            (Method::Patch, ["pulls", number]) => {
                let pull = self.pulls.iter_mut().find(|pull| is(pull, "number", number)).unwrap();
                merge(pull, &sent);
                ok(pull.clone())
            }
            _ => panic!("{method} {url}"),
        }
    }

    /// Follows `make_latest`, whose default is documented to be `true`. A draft or a prerelease is never the latest.
    fn call_latest(&mut self, release: &Value, sent: &Value) {
        let can_be = release["draft"] != true && release["prerelease"] != true;
        let id = release["id"].as_u64();
        if sent["make_latest"].as_str().unwrap_or("true") == "true" && can_be {
            self.latest = id;
        } else if self.latest == id {
            self.latest = None;
        }
    }

    fn upload(&mut self, release: u64, name: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let id = self.id();
        let digest: String = Sha256::digest(body).iter().map(|byte| format!("{byte:02x}")).collect();
        let asset = json!({"id": id, "name": name, "size": body.len(), "state": "uploaded", "digest": format!("sha256:{digest}")});
        let release = self.releases.iter_mut().find(|found| found["id"] == release).unwrap();
        release["assets"].as_array_mut().unwrap().push(asset.clone());
        self.files.push((id, body.to_vec()));
        (201, asset.to_string().into_bytes())
    }
}

/// Puts the fields of `change` into `target`.
fn merge(target: &mut Value, change: &Value) {
    let target = target.as_object_mut().unwrap();
    target.extend(change.as_object().unwrap().clone());
}

/// Whether `field` of `value` is the number that a part of the address gives.
fn is(value: &Value, field: &str, part: &str) -> bool {
    value[field].as_u64() == part.parse().ok()
}
