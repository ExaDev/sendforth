//! Change files and issues, from the first to the release.

use crate::Demo;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tiny_http::{Method, Response, Server};

#[test]
fn a_release_commit_takes_its_change_files_along() {
    let demo = Demo::released("[commit]\nmode = 'commit'\n[changelog]\n");
    assert!(
        demo.ok(&["change", "Read empty input", "--bump", "major", "--details", "It was refused."])
            .contains(".changeset/read-empty-input.md")
    );
    // A second file about the same thing has its own name.
    demo.ok(&["change", "Read empty input", "--package", "demo"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    assert!(demo.error(&["change", "x", "--package", "other"]).contains("neither a package nor a group"));

    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.0");
    demo.step("release");
    assert_eq!(
        demo.there(&["diff", "--name-status", "main~1", "main"]),
        "D\t.changeset/read-empty-input-2.md\nD\t.changeset/read-empty-input.md\nA\tCHANGELOG.md\nM\tCargo.lock\nM\tCargo.toml"
    );
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    assert!(changelog.contains("- Read empty input (") && changelog.contains("\n  It was refused.\n"), "{changelog}");
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn a_proposed_release_is_the_same_one_after_the_merge() {
    let demo = Demo::released("[commit]\nmode = 'pull-request'\n");
    demo.ok(&["change", "Drop it", "--bump", "major"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let merge = || {
        demo.step("release");
        demo.there(&["update-ref", "refs/heads/main", "refs/heads/sendforth/release"]);
        demo.sync();
    };
    let before = demo.plan();
    assert_eq!(
        (&before["releases"][0]["version"], &before["proposed"], &before["change_files"]),
        (&json!("2.0.0"), &json!(true), &json!([".changeset/drop-it.md"]))
    );
    merge();
    assert!(!demo.path().join(".changeset/drop-it.md").exists());
    let trailer = demo.there(&["log", "-n", "1", "--format=%(trailers:key=Sendforth-Release,valueonly)", "refs/heads/sendforth/release"]);
    assert_eq!(trailer.trim(), "proposed");
    let after = demo.plan();
    assert_eq!((&after["releases"][0]["version"], &after["proposed"]), (&json!("2.0.0"), &Value::Null));
    assert!(demo.ok(&["notes"]).contains("Drop it"));
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.there(&["rev-parse", "v2.0.0^{commit}"]), demo.git(&["rev-parse", "HEAD"]));
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));

    // The next release starts with `.changeset/` already clean.
    demo.commit("fix: more", &[("src/more.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let next = demo.plan();
    assert_eq!((&next["releases"][0]["version"], &next["change_files"]), (&json!("2.0.1"), &Value::Null));
    merge();
    assert!(!demo.path().join(".changeset/drop-it.md").exists());
    assert_eq!(demo.plan()["releases"][0]["version"], "2.0.1");
    demo.step("release");
    demo.there(&["rev-parse", "v2.0.1"]);
}

#[test]
fn a_change_file_that_stays_releases_once() {
    let demo = Demo::released("");
    demo.ok(&["change", "Something small"]);
    demo.git(&["add", ".changeset"]);
    demo.commit("chore: describe it", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    demo.sync();
    assert!(demo.path().join(".changeset/something-small.md").exists());
    assert_eq!(demo.plan()["releases"], json!([]));
    demo.commit("docs: spell", &[(".changeset/something-small.md", "---\ndemo: major\n---\n\nSomething large\n")]);
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn an_issue_leads_to_a_branch_and_the_branch_to_the_issue() {
    let demo = Demo::released("[issues]\nstates = ['ready', 'in progress', 'done']\nstarted = 'in progress'\n");
    {
        let mut state = demo.github.state();
        state.issues[0]["state"] = json!("open");
        state.issues[0]["labels"] = json!([{"name": "ready"}, {"name": "bug"}]);
        state
            .issues
            .push(json!({"number": 4, "title": "A pull request", "html_url": "", "state": "open", "labels": [], "pull_request": {}}));
    }
    assert_eq!(demo.ok(&["issues", "--state", "ready"]), "3  A thing (ready, bug)\n");
    assert_eq!(demo.ok(&["issues", "--state", "done"]), "No open issue.\n");
    std::fs::write(demo.path().join("LICENSE"), "changed").unwrap();
    assert!(demo.error(&["start", "3"]).contains("not committed"));
    demo.git(&["checkout", "--quiet", "--", "LICENSE"]);
    demo.ok(&["start", "3"]);
    assert_eq!(demo.git(&["branch", "--show-current"]), "3-a-thing");
    let labels = || demo.github.state().issues[0]["labels"].clone();
    assert_eq!(labels(), json!([{"name": "bug"}, {"name": "in progress"}]));

    // The issue has another title now, and the branch is still its own.
    demo.github.state().issues[0]["title"] = json!("Another thing");
    demo.git(&["switch", "--quiet", "main"]);
    demo.github.state().changes.clear();
    let again = demo.ok(&["start", "3"]);
    assert!(again.contains("switch to the branch 3-a-thing") && again.contains("already done: move 3 to in progress"), "{again}");
    assert_eq!(demo.github.state().changes, Vec::<String>::new());

    demo.ok(&["move", "done"]);
    assert_eq!(labels(), json!([{"name": "bug"}, {"name": "done"}]));
    assert!(demo.error(&["move", "elsewhere"]).contains("those are ready, in progress, done"));
    demo.git(&["switch", "--quiet", "main"]);
    assert!(demo.error(&["move", "ready"]).contains("--issue"));
    assert!(demo.ok(&["move", "ready", "--issue", "3", "--dry-run"]).contains("would move 3 to ready"));
}

/// A server that answers as Jira does, with one issue in the project DEMO that can move to `In Progress`. Jira Cloud and a server of one's own have different searches.
fn jira(is_cloud: bool) -> (String, Arc<Mutex<String>>) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let status = Arc::new(Mutex::new("To Do".to_owned()));
    let shared = Arc::clone(&status);
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let credential = if is_cloud { "Basic bWVAZXhhbXBsZS5jb206dDBrZW4=" } else { "Bearer t0ken" };
            assert!(request.headers().iter().any(|header| header.field.equiv("authorization") && header.value == credential));
            let mut status = shared.lock().unwrap();
            let issue = |key: &str| json!({"key": key, "fields": {"summary": "Do: it", "status": {"name": *status}}});
            let (path, query) = request.url().split_once('?').unwrap_or((request.url(), "")).to_owned();
            let (path, query) = (path.to_owned(), percent_encoding::percent_decode_str(query).decode_utf8().unwrap().into_owned());
            let method = request.method().clone();
            let answer = match (&method, path.as_str()) {
                (Method::Get, "/rest/api/2/serverInfo") => json!({"deploymentType": if is_cloud { "Cloud" } else { "Server" }}),
                (Method::Get, "/rest/api/3/search/jql") if is_cloud => {
                    assert!(query.contains("project = \"DEMO\" AND status = \"To \\\"Do\\\"\""), "{query}");
                    if query.contains("nextPageToken=two") {
                        json!({"issues": [issue("DEMO-1")]})
                    } else {
                        json!({"issues": [issue("DEMO-2")], "nextPageToken": "two"})
                    }
                }
                (Method::Get, "/rest/api/2/search") if !is_cloud => {
                    json!({"issues": [issue(if query.contains("startAt=1") { "DEMO-1" } else { "DEMO-2" })], "total": 2})
                }
                (Method::Get, "/rest/api/2/issue/DEMO-2") => issue("DEMO-2"),
                (Method::Get, "/rest/api/2/issue/DEMO-2/transitions") => {
                    json!({"transitions": [{"id": "21", "name": "Begin", "to": {"name": "In Progress"}}]})
                }
                (Method::Post, "/rest/api/2/issue/DEMO-2/transitions") => {
                    let sent: Value = serde_json::from_reader(request.as_reader()).unwrap();
                    assert_eq!(sent, json!({"transition": {"id": "21"}}));
                    "In Progress".clone_into(&mut status);
                    Value::Null
                }
                (method, path) => panic!("{method} {path}"),
            };
            let answer =
                if answer.is_null() { Response::from_string("").with_status_code(204) } else { Response::from_string(answer.to_string()) };
            request.respond(answer).unwrap();
        }
    });
    (url, status)
}

#[test]
fn an_issue_can_be_in_jira() {
    for is_cloud in [true, false] {
        let (url, status) = jira(is_cloud);
        let mut demo = Demo::released(&format!("[issues]\nstarted = 'in progress'\njira = {{url = '{url}', project = 'DEMO'}}\n"));
        demo.environment.push(("JIRA_TOKEN", "t0ken".to_owned()));
        if is_cloud {
            demo.environment.push(("JIRA_EMAIL", "me@example.com".to_owned()));
        }
        assert_eq!(demo.ok(&["issues", "--state", "To \"Do\""]), "DEMO-2  Do: it (To Do)\nDEMO-1  Do: it (To Do)\n");
        demo.ok(&["start", "DEMO-2"]);
        assert_eq!((demo.git(&["branch", "--show-current"]).as_str(), status.lock().unwrap().as_str()), ("DEMO-2-do-it", "In Progress"));
        assert!(demo.error(&["move", "Closed"]).contains("it can move to In Progress"));
        assert!(demo.ok(&["move", "In Progress"]).contains("already done"));
    }
}
