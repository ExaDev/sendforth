//! What this repository's workflows may do. A pull request can change any workflow file, so these rules are what keeps a fork's code away from credentials.

use serde_json::Value;
use std::path::Path;

type Workflow = (String, String, Value);

fn workflows() -> Vec<Workflow> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut found: Vec<Workflow> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let parsed = serde_saphyr::from_str(&text).unwrap();
            (path.file_name().unwrap().to_string_lossy().into_owned(), text, parsed)
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!found.is_empty());
    found
}

/// The names of the events that start a workflow.
fn triggers(workflow: &Value) -> Vec<String> {
    match &workflow["on"] {
        Value::String(event) => vec![event.clone()],
        Value::Array(events) => events.iter().map(|event| event.as_str().unwrap().to_owned()).collect(),
        Value::Object(events) => events.keys().cloned().collect(),
        other => panic!("unexpected `on`: {other}"),
    }
}

fn jobs(workflow: &Value) -> impl Iterator<Item = (&String, &Value)> {
    workflow["jobs"].as_object().unwrap().iter()
}

fn steps(job: &Value) -> impl Iterator<Item = &Value> {
    job["steps"].as_array().into_iter().flatten()
}

fn grants_identity(permissions: &Value) -> bool {
    permissions["id-token"] == "write" || permissions == "write-all"
}

fn is_github_hosted(runner: &str) -> bool {
    ["ubuntu-", "macos-", "windows-"].iter().any(|system| runner.starts_with(system))
}

/// Every rule a workflow breaks.
fn violations((name, text, workflow): &Workflow) -> Vec<String> {
    let mut broken = Vec::new();
    let mut breaks = |rule: String| broken.push(format!("{name}: {rule}"));
    let events = triggers(workflow);
    for event in ["pull_request_target", "workflow_run", "issue_comment"] {
        if events.iter().any(|found| found == event) {
            breaks(format!("runs on {event}, which gives a stranger's event this repository's credentials"));
        }
    }
    if workflow["permissions"].is_null() {
        breaks("sets no top-level permissions".to_owned());
    }
    let from_pull_request = events.iter().any(|event| event == "pull_request" || event == "workflow_call");
    if from_pull_request && text.contains("secrets.") {
        breaks("reads a secret in a pull request's run".to_owned());
    }
    if grants_identity(&workflow["permissions"]) {
        breaks("gives every job an id-token".to_owned());
    }
    for (id, job) in jobs(workflow) {
        let identity = grants_identity(&job["permissions"]);
        if identity && from_pull_request {
            breaks(format!("job {id} has an id-token in a pull request's run"));
        }
        let matrix = job["strategy"]["matrix"].as_object();
        let runners: Vec<&str> = match job["runs-on"].as_str() {
            Some("${{ matrix.runner }}") => matrix
                .into_iter()
                .flat_map(|matrix| matrix.get("runner"))
                .flat_map(|runners| runners.as_array().unwrap())
                .map(|runner| runner.as_str().unwrap())
                .collect(),
            Some(runner) => vec![runner],
            None if job["uses"].is_string() => Vec::new(),
            None => vec!["a runner that is not one name"],
        };
        for runner in runners.into_iter().filter(|runner| !is_github_hosted(runner)) {
            breaks(format!("job {id} runs on {runner}, which GitHub does not host"));
        }
        for step in steps(job) {
            if let Some(action) = step["uses"].as_str().filter(|action| !action.starts_with("./")) {
                let pinned = action
                    .split_once('@')
                    .is_some_and(|(_, commit)| commit.len() == 40 && commit.chars().all(|digit| digit.is_ascii_hexdigit()));
                if !pinned {
                    breaks(format!("job {id} uses {action}, which is not pinned to a commit"));
                }
            }
            let command = step["run"].as_str().unwrap_or_default();
            if identity
                && ["cargo build", "cargo test", "cargo run", "npm ci", "npm install", "npm run", "maturin", "go build"]
                    .iter()
                    .any(|build| command.contains(build))
            {
                breaks(format!("job {id} has an id-token and builds something"));
            }
        }
    }
    broken
}

#[test]
fn no_workflow_gives_a_pull_request_credentials() {
    let broken: Vec<String> = workflows().iter().flat_map(violations).collect();
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn each_rule_catches_a_workflow_that_breaks_it() {
    let check = |text: &str| violations(&("x.yml".to_owned(), text.to_owned(), serde_saphyr::from_str(text).unwrap())).join("\n");
    let job = |extra: &str| format!("permissions: {{}}\njobs:\n  a:\n    runs-on: ubuntu-24.04\n{extra}");
    let on = |event: &str, rest: &str| check(&format!("on: {event}\n{rest}"));
    assert_eq!(on("pull_request", &job("")), "");
    assert!(on("pull_request_target", &job("")).contains("pull_request_target"));
    assert!(on("[push, workflow_run]", &job("")).contains("workflow_run"));
    assert!(on("push", "jobs: {}").contains("top-level permissions"));
    assert!(on("push", "permissions: {id-token: write}\njobs: {}").contains("every job"));
    assert!(on("pull_request", &job("    env: {A: '${{ secrets.B }}'}\n")).contains("secret"));
    assert_eq!(on("push", &job("    env: {A: '${{ secrets.B }}'}\n")), "");
    assert!(on("pull_request", &job("    permissions: {id-token: write}\n")).contains("id-token in a pull request"));
    assert!(on("push", &job("    permissions: {id-token: write}\n    steps: [{run: cargo build}]\n")).contains("builds something"));
    assert!(on("push", &job("    steps: [{uses: actions/checkout@v7}]\n")).contains("not pinned"));
    assert!(on("push", "permissions: {}\njobs: {a: {runs-on: self-hosted}}").contains("self-hosted"));
    assert!(
        on("push", "permissions: {}\njobs: {a: {runs-on: '${{ matrix.runner }}', strategy: {matrix: {runner: [ubuntu-24.04, big-box]}}}}")
            .contains("big-box")
    );
}
