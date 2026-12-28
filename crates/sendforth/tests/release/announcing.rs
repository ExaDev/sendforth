//! Announcements, and milestones.

use crate::Demo;
use crate::containers::{Container, free_port, wait};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tiny_http::{Response, Server};

/// One request that a server got.
#[derive(Clone, Debug)]
pub struct Letter {
    /// The method and the address.
    pub line: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Letter {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// A server that writes down what it gets.
pub struct Inbox {
    pub url: String,
    pub letters: Arc<Mutex<Vec<Letter>>>,
    /// The status of the next answers.
    pub status: Arc<Mutex<u16>>,
}

impl Inbox {
    pub fn open() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let (letters, status) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(200)));
        let (own, answer) = (Arc::clone(&letters), Arc::clone(&status));
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let headers =
                    request.headers().iter().map(|header| (header.field.to_string().to_lowercase(), header.value.to_string())).collect();
                own.lock().unwrap().push(Letter { line: format!("{} {}", request.method(), request.url()), headers, body });
                // What Bluesky answers to a sign-in. The others' answers are not read.
                let text = json!({"accessJwt": "jwt", "did": "did:plc:me"}).to_string();
                request.respond(Response::from_string(text).with_status_code(*answer.lock().unwrap())).ok();
            }
        });
        Self { url, letters, status }
    }

    pub fn take(&self) -> Vec<Letter> {
        std::mem::take(&mut self.letters.lock().unwrap())
    }
}

/// A demo whose release is public.
fn public(configuration: &str, environment: &[(&'static str, String)]) -> Demo {
    let mut demo = Demo::released(configuration);
    demo.environment.extend(environment.iter().cloned());
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    demo
}

#[test]
fn each_channel_gets_what_its_service_reads() {
    let inbox = Inbox::open();
    let url = &inbox.url;
    let configuration = format!(
        r#"[announce.channels]
bluesky = {{kind = "bluesky", username = "demo.example.com", server = "{url}/bsky"}}
chat = {{kind = "google-chat"}}
discord = {{kind = "discord", message = "@everyone {{tag}}"}}
forum = {{kind = "discourse", server = "{url}/forum/", username = "bot", category = 4}}
hook = {{kind = "webhook", url = "{url}/hook", headers = {{x-team = "tools"}}}}
hidden = {{kind = "webhook"}}
mastodon = {{kind = "mastodon", server = "{url}/mastodon"}}
matrix = {{kind = "matrix", server = "{url}/matrix", room = "!a:example.org"}}
mattermost = {{kind = "mattermost"}}
slack = {{kind = "slack", message = "<{{name}}> & co"}}
teams = {{kind = "teams"}}
telegram = {{kind = "telegram", server = "{url}/telegram", chat = "@demo"}}
zulip = {{kind = "zulip", server = "{url}/zulip", username = "bot@example.com", channel = "news"}}
"#
    );
    let mut environment: Vec<(&str, String)> = [
        ("SENDFORTH_ANNOUNCE_BLUESKY", "password"),
        ("SENDFORTH_ANNOUNCE_FORUM", "key"),
        ("SENDFORTH_ANNOUNCE_HOOK", "s3cret"),
        ("SENDFORTH_ANNOUNCE_MASTODON", "token"),
        ("SENDFORTH_ANNOUNCE_MATRIX", "token"),
        ("SENDFORTH_ANNOUNCE_TELEGRAM", "123:token"),
        ("SENDFORTH_ANNOUNCE_ZULIP", "key"),
    ]
    .map(|(name, value)| (name, value.to_owned()))
    .to_vec();
    for name in ["CHAT", "DISCORD", "HIDDEN", "MATTERMOST", "SLACK", "TEAMS"] {
        let variable: &'static str = Box::leak(format!("SENDFORTH_ANNOUNCE_{name}").into_boxed_str());
        environment.push((variable, format!("{url}/{}", name.to_lowercase())));
    }
    let demo = public(&configuration, &environment);
    demo.step("announce");
    let letters = inbox.take();
    let to = |start: &str| letters.iter().find(|letter| letter.line.contains(start)).unwrap_or_else(|| panic!("nothing for {start}"));
    let page = "https://github.com/o/demo/releases/tag/v1.3.0";
    let message = format!("demo 1.3.0 is out: {page}");
    let text = json!({"text": message});
    assert_eq!((to("/chat").json(), to("/mattermost").json()), (text.clone(), text));
    assert_eq!(to("/slack").json(), json!({"text": "&lt;demo&gt; &amp; co"}));
    assert_eq!(to("/discord").json(), json!({"content": "@everyone v1.3.0", "allowed_mentions": {"parse": []}}));
    assert_eq!(to("/telegram/bot123:token/sendMessage").json(), json!({"chat_id": "@demo", "text": message}));
    let card = &to("/teams").json()["attachments"][0]["content"]["body"];
    assert_eq!((&card[0]["text"], &card[1]["text"]), (&json!("demo 1.3.0"), &json!(message)));

    let mastodon = to("/mastodon/api/v1/statuses");
    assert_eq!((mastodon.json(), mastodon.headers["authorization"].as_str()), (json!({"status": message}), "Bearer token"));
    let matrix = to("PUT /matrix/_matrix/client/v3/rooms/%21a%3Aexample.org/send/m.room.message/");
    assert_eq!(matrix.json(), json!({"msgtype": "m.text", "body": message}));
    // A service that can tell a repeated announcement gets the means to.
    for id in [matrix.line.rsplit('/').next().unwrap(), &mastodon.headers["idempotency-key"]] {
        assert_eq!(id.len(), 64, "{id}");
    }

    let zulip = to("/zulip/api/v1/messages");
    assert_eq!(zulip.headers["authorization"], "Basic Ym90QGV4YW1wbGUuY29tOmtleQ==");
    let form = String::from_utf8(zulip.body.clone()).unwrap();
    assert!(form.starts_with("type=stream&to=news&topic=demo&content=demo%201.3.0%20is%20out%3A%20https"), "{form}");
    let forum = to("/forum/posts.json");
    assert_eq!(forum.json(), json!({"title": "demo 1.3.0", "raw": message, "category": 4}));
    assert_eq!((forum.headers["api-key"].as_str(), forum.headers["api-username"].as_str()), ("key", "bot"));

    let post = to("/bsky/xrpc/com.atproto.repo.createRecord").json();
    assert_eq!((&post["repo"], &post["record"]["text"]), (&json!("did:plc:me"), &json!(message)));
    let link = &post["record"]["facets"][0];
    let part = |name: &str| usize::try_from(link["index"][name].as_u64().unwrap()).unwrap();
    assert_eq!((&message[part("byteStart")..part("byteEnd")], &link["features"][0]["uri"]), (page, &json!(page)));

    let hook = to("POST /hook");
    let facts = hook.json();
    assert_eq!(
        (&facts["event"], &facts["tag"], &facts["prerelease"], &facts["url"]),
        (&json!("release"), &json!("v1.3.0"), &json!(false), &json!(page))
    );
    assert!(facts["notes"].as_str().unwrap().contains("add a thing"));
    assert_eq!(hook.headers["x-team"], "tools");
    let signed = hook.headers["x-sendforth-signature-256"].strip_prefix("sha256=").unwrap().to_owned();
    assert_eq!(signed, hmac(b"s3cret", &hook.body));
    assert!(!to("/hidden").headers.contains_key("x-sendforth-signature-256"));

    // The tag says for ever that all of them have heard.
    assert!(demo.step("announce").lines().all(|line| line.starts_with("already done: announce v1.3.0 in ")));
    assert_eq!(inbox.take().len(), 0);
}

/// The HMAC of a body, computed from its definition and not with the library that made the one under test.
fn hmac(key: &[u8], body: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    let pad = |fill: u8| (0..64).map(|at| key.get(at).copied().unwrap_or(0) ^ fill).collect::<Vec<u8>>();
    let inner = Sha256::digest([pad(0x36), body.to_vec()].concat());
    Sha256::digest([pad(0x5c), inner.to_vec()].concat()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A server that leads every request to the same path of `target`, with a status that keeps the request as it is.
fn leading(target: &str) -> String {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let target = target.to_owned();
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let location = tiny_http::Header::from_bytes("location", format!("{target}{}", request.url())).unwrap();
            request.respond(Response::empty(307).with_header(location)).ok();
        }
    });
    url
}

#[test]
fn a_secret_in_any_header_stays_with_the_server_that_it_is_for() {
    let storage = Inbox::open();
    let front = leading(&storage.url);
    let demo = public(
        &format!(
            r#"[uploads.key]
kind = "http"
url = "{front}/key/{{file}}"
headers = {{x-api-key = "{{secret}}"}}
[uploads.password]
kind = "http"
url = "{front}/password/{{file}}"
username = "me"
[uploads.files]
kind = "artifactory"
url = "{front}/artifactory"
[announce.channels]
hook = {{kind = "webhook", url = "{front}/hook", headers = {{x-team = "s3cret"}}}}
forum = {{kind = "discourse", server = "{front}", username = "bot"}}
"#
        ),
        &["UPLOAD_KEY", "UPLOAD_PASSWORD", "UPLOAD_FILES", "ANNOUNCE_HOOK", "ANNOUNCE_FORUM"].map(|name| {
            let variable: &'static str = Box::leak(format!("SENDFORTH_{name}").into_boxed_str());
            (variable, "s3cret".to_owned())
        }),
    );
    let file = demo.directory.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    for (name, method) in [("key", "GET"), ("password", "GET"), ("files", "HEAD")] {
        // What the storage has is another file, or one without a digest, so nothing is sent.
        demo.error(&["deliver", "--plan", "plan.json", "--to", name, file.to_str().unwrap()]);
        let letters = storage.take();
        let [letter] = letters.as_slice() else { panic!("{name}: {letters:?}") };
        assert!(letter.line.starts_with(method), "{name}: {letter:?}");
        assert!(!letter.headers.contains_key("x-api-key") && !letter.headers.contains_key("authorization"), "{name}: {letter:?}");
        assert!(!format!("{letter:?}").contains("s3cret") && !format!("{letter:?}").contains("czNjcmV0"), "{name}: {letter:?}");
    }
    // A request that changes something is not led to another server at all.
    let refused = demo.error(&["announce", "--plan", "plan.json"]);
    assert!(refused.contains("the channel `hook`") && refused.contains("the channel `forum`"), "{refused}");
    assert_eq!(storage.take().len(), 0);
}

#[test]
fn an_announcement_is_made_once_whatever_happens_to_the_run() {
    let inbox = Inbox::open();
    let secret = format!("{}/s3cret", inbox.url);
    let configuration = "[announce.channels]\na = {kind = 'slack'}\nb = {kind = 'webhook'}\n";
    let mut demo = Demo::released(configuration);
    demo.environment.extend([("SENDFORTH_ANNOUNCE_A", secret.clone()), ("SENDFORTH_ANNOUNCE_B", secret)]);
    demo.plan();
    demo.step("release");
    // Nobody is sent to a page that is not there.
    assert!(demo.error(&["announce", "--plan", "plan.json"]).contains("is not public yet"));
    demo.step("finalise");
    assert!(demo.ok(&["announce", "--plan", "plan.json", "--dry-run"]).contains("would announce v1.3.0 in a"));
    assert_eq!(inbox.take().len(), 0);

    // A definite refusal leaves the way open for another run, and does not show the address.
    *inbox.status.lock().unwrap() = 403;
    let refused = demo.error(&["announce", "--plan", "plan.json"]);
    assert!(refused.contains("the channel `a`") && refused.contains("the channel `b`") && !refused.contains("s3cret"), "{refused}");
    assert_eq!((inbox.take().len(), demo.there(&["for-each-ref", "refs/notes"])), (2, String::new()));

    // Nobody knows what a gateway that timed out has passed on, so the next run must not send again.
    *inbox.status.lock().unwrap() = 504;
    let lost = demo.error(&["announce", "--plan", "plan.json"]);
    assert!(
        lost.contains("nobody can tell whether it arrived") && lost.contains("git push origin :refs/notes/sendforth/a/v1.3.0"),
        "{lost}"
    );
    *inbox.status.lock().unwrap() = 200;
    inbox.take();
    demo.step("announce");
    assert_eq!(inbox.take().len(), 0);
    demo.git(&["push", "--quiet", "origin", ":refs/notes/sendforth/a/v1.3.0"]);
    demo.step("announce");
    assert_eq!(inbox.take().len(), 1);
    assert_eq!(
        demo.there(&["for-each-ref", "--format=%(refname)", "refs/notes"]),
        "refs/notes/sendforth/a/v1.3.0\nrefs/notes/sendforth/b/v1.3.0"
    );
    // None of this is a release or a branch.
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn a_version_of_a_channel_is_announced_once_it_is_for_everyone() {
    let inbox = Inbox::open();
    let configuration =
        format!("branches = ['main', 'next']\n[announce.channels]\nhook = {{kind = 'webhook', url = '{}/hook'}}\n", inbox.url);
    let demo = Demo::released(&configuration);
    demo.git(&["switch", "--quiet", "--create", "next"]);
    demo.git(&["push", "--quiet", "origin", "next"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    assert!(demo.step("announce").contains("leave v1.3.0 unannounced, which is not for everyone"));
    assert_eq!(inbox.take().len(), 0);

    // The branches are at one commit, as after a merge that only moves `main` forward.
    demo.git(&["fetch", "--quiet", "--tags", "origin"]);
    demo.git(&["switch", "--quiet", "main"]);
    assert_eq!(demo.plan()["promotions"][0]["tag"], "v1.3.0");
    demo.step("finalise");
    demo.step("announce");
    assert!(demo.step("announce").contains("already done: announce v1.3.0 in hook"));
    let letters = inbox.take();
    let [letter] = letters.as_slice() else { panic!("{letters:?}") };
    let facts = letter.json();
    assert_eq!((&facts["tag"], &facts["prerelease"]), (&json!("v1.3.0"), &json!(false)));
    assert_eq!(facts["notes"], demo.github.release("v1.3.0")["body"]);
}

#[test]
fn a_release_closes_its_milestone() {
    let demo = Demo::released("[release]\nmilestone = '{version}'\n");
    demo.github.state().milestones = vec![
        json!({"number": 1, "title": "1.2.0", "state": "closed"}),
        json!({"number": 2, "title": "1.3.0", "state": "open"}),
        json!({"number": 3, "title": "1.4.0", "state": "open"}),
    ];
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    let states =
        || demo.github.state().milestones.iter().map(|milestone| milestone["state"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(states(), ["closed", "closed", "open"]);
    assert!(demo.step("finalise").contains("already done: close the milestone 1.3.0"));
    demo.github.state().milestones.clear();
    assert!(demo.step("finalise").contains("there is no milestone 1.3.0"));
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn a_mail_server_gets_the_announcement() {
    let (smtp, web) = (free_port(), free_port());
    let ports = [format!("{smtp}:1025"), format!("{web}:8025")];
    let options = [
        "--publish",
        ports[0].as_str(),
        "--publish",
        ports[1].as_str(),
        "--env",
        "MP_SMTP_AUTH=bot:s3cret",
        "--env",
        "MP_SMTP_AUTH_ALLOW_INSECURE=true",
    ];
    let _server = Container::start(&options, "axllent/mailpit:v1.35.1", &[]);
    let messages = || {
        let answer = reqwest::blocking::get(format!("http://localhost:{web}/api/v1/messages")).ok()?;
        serde_json::from_str::<Value>(&answer.text().ok()?).ok()
    };
    wait("mailpit", messages);
    let configuration = format!(
        "[announce.channels.list]\nkind = 'email'\nhost = 'localhost'\nport = {smtp}\nencryption = 'none'\nusername = 'bot'\nsender = 'Demo <demo@example.com>'\nreceivers = ['one@example.com', 'two@example.com']\nmessage = \"{{url}}\\n\\n{{notes}}\"\n"
    );
    let mut demo = public(&configuration, &[("SENDFORTH_ANNOUNCE_LIST", "wrong".to_owned())]);
    // The server is asked before anything is written down.
    demo.error(&["announce", "--plan", "plan.json"]);
    assert_eq!(demo.there(&["for-each-ref", "refs/notes"]), "");
    demo.environment.push(("SENDFORTH_ANNOUNCE_LIST", "s3cret".to_owned()));
    demo.step("announce");
    demo.step("announce");
    let all = messages().unwrap();
    assert_eq!((&all["total"], &all["messages"][0]["Subject"]), (&json!(1), &json!("demo 1.3.0")));
    assert_eq!(all["messages"][0]["To"].as_array().unwrap().len(), 2);
    let id = all["messages"][0]["ID"].as_str().unwrap();
    let message: Value =
        serde_json::from_str(&reqwest::blocking::get(format!("http://localhost:{web}/api/v1/message/{id}")).unwrap().text().unwrap())
            .unwrap();
    assert!(message["Text"].as_str().unwrap().contains("add a thing"), "{message}");
}
