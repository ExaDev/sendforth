//! What this repository's workflows may do. A pull request can change any workflow file, so these rules are what keeps a fork's code away from credentials.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failure to read a workflow is a failed test")]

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

/// Whether the text names the `secrets` context or passes secrets on, in any of the ways an expression can.
fn reads_secrets(text: &str) -> bool {
    text.split(|character: char| !(character.is_ascii_alphanumeric() || matches!(character, '_' | '-')))
        .any(|word| word.eq_ignore_ascii_case("secrets"))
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
    if from_pull_request && reads_secrets(text) {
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
        let planned = ["${{ fromJSON(needs.plan.outputs.matrix) }}", "${{ fromJSON(inputs.matrix) }}"]
            .iter()
            .any(|plan| job["strategy"]["matrix"] == *plan);
        let runners: Vec<&str> = match job["runs-on"].as_str() {
            // The plan's matrix comes from the configuration, whose runners another test looks at.
            Some("${{ matrix.runner }}") if planned => Vec::new(),
            // Each caller names these, and the job that calls is looked at below.
            Some("${{ matrix.runner }}") if job["strategy"]["matrix"]["runner"] == "${{ fromJSON(inputs.runners) }}" => Vec::new(),
            Some("${{ matrix.runner }}") if matrix.is_none() => vec!["a matrix that is worked out while the workflow runs"],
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
        let passed: Vec<String> = match job["with"]["runners"].as_str() {
            Some(runners) => {
                serde_json::from_str(runners).unwrap_or_else(|_| vec!["a list that is worked out while the workflow runs".to_owned()])
            }
            None => Vec::new(),
        };
        for runner in runners.into_iter().chain(passed.iter().map(String::as_str)).filter(|runner| !is_github_hosted(runner)) {
            breaks(format!("job {id} runs on {runner}, which GitHub does not host"));
        }
        for step in steps(job) {
            if identity && step["uses"].as_str().is_some_and(|action| action.starts_with("actions/checkout@")) {
                breaks(format!("job {id} has an id-token and checks out the source"));
            }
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

/// Operations that the repository's own workflows do not run, each with the reason.
const NOT_IN_A_WORKFLOW: &[(&str, &str)] = &[
    ("next", "tells a person or a script the version that `plan` holds"),
    ("notes", "shows a person the notes that `release` writes"),
    ("identity", "is for a program that prints its own version, and Cargo gives this one that"),
    ("affected", "chooses the jobs of a repository that tests its packages apart, and one job tests all of this one"),
    ("change", "writes down what a person changed"),
    ("check-changes", "checks pull requests for change files, and this repository releases from commits alone"),
    ("set-version", "rewrites manifests, lockfiles and changelogs directly to a chosen version"),
    ("status", "follows a workflow from outside it"),
    ("deliver", "copies files to servers, and this repository's are on GitHub alone"),
    ("announce", "tells people in channels, and this repository has none"),
    ("backfill", "describes releases that were made before, and sendforth has described each of this repository's"),
    ("issues", "shows a person what there is to work on"),
    ("start", "is where a person starts to work on an issue"),
    ("move", "says how far a person is with an issue"),
    ("init", "ran once, before there was a configuration"),
    ("skill", "writes files for the agent of whoever runs it"),
    ("image", "makes container images, and this repository's program is not a service that people run in one"),
];

/// Every command that a workflow runs.
fn runs() -> Vec<String> {
    workflows()
        .iter()
        .flat_map(|(_, _, workflow)| jobs(workflow).flat_map(|(_, job)| steps(job).cloned().collect::<Vec<_>>()).collect::<Vec<_>>())
        .filter_map(|step| step["run"].as_str().map(str::to_owned))
        .collect()
}

/// The Rust files beneath a directory.
fn sources(directory: &Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path());
    let nested = entries.flat_map(|path| if path.is_dir() { sources(&path) } else { vec![path] });
    nested.filter(|path| path.extension().is_some_and(|extension| extension == "rs")).collect()
}

/// `cargo test` passes over an ignored test and succeeds, so only this shows that one runs nowhere.
#[test]
fn ci_runs_every_ignored_test() {
    let ci = workflows().into_iter().find(|(name, ..)| name == "ci.yml").unwrap().2;
    let runs: Vec<String> = jobs(&ci).flat_map(|(_, job)| steps(job)).filter_map(|step| step["run"].as_str().map(str::to_owned)).collect();
    // The words after `--ignored` choose tests by the modules they are in, and without any all of them run.
    let is_run = |tests: &str, module: &str| {
        runs.iter().flat_map(|run| run.lines()).filter(|line| line.contains(tests)).any(|line| {
            line.split_once(" -- --ignored").is_some_and(|(_, words)| {
                let mut modules = words.split_whitespace().filter(|word| !word.starts_with("--")).peekable();
                modules.peek().is_none() || modules.any(|word| word == module)
            })
        })
    };
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ignored = |path: &std::path::PathBuf| std::fs::read_to_string(path).unwrap().lines().any(|line| line.starts_with("#[ignore"));
    let mut looked_at = 0;
    for path in sources(&directory.join("tests")).into_iter().filter(ignored) {
        let place: Vec<String> =
            path.strip_prefix(directory.join("tests")).unwrap().iter().map(|part| part.to_string_lossy().replace(".rs", "")).collect();
        let module = place.last().unwrap();
        assert!(is_run(&format!("--test {} ", place[0]), module), "no step of ci.yml runs the ignored tests of {}", place.join("/"));
        looked_at += 1;
    }
    assert!(looked_at > 1);
}

/// Registries that the repository's own workflows do not publish to, each with the reason.
const NOT_PUBLISHED_TO: &[(&str, &str)] = &[
    ("npm", "takes npm packages, and first publish awaits approval"),
    ("galaxy", "takes Ansible collections and roles, and this repository has none"),
    ("maven", "takes a jar only with its sources, its documentation and an OpenPGP signature, and this one is a file of the release"),
    ("dart", "takes Dart packages, and none of this repository's libraries is one"),
    ("cocoapods", "takes podspecs, and the Swift package is fetched by its tag"),
    ("jsr", "takes modules of TypeScript and JavaScript, and the npm package is nothing without its native libraries"),
    ("go", "asks the module proxy for a version, and the first `go get` of the Go module's tag does that"),
    ("plugins", "is whatever a plugin publishes to, and this repository's configuration has none"),
];

#[test]
fn the_repository_publishes_to_every_registry_that_takes_its_packages() {
    use clap::ValueEnum as _;
    let runs = runs();
    for kind in sendforth::registry::Kind::value_variants() {
        let name = kind.to_possible_value().unwrap().get_name().to_owned();
        let command = format!("sendforth publish {name} ");
        let used = runs.iter().flat_map(|run| run.lines()).any(|line| line.contains(&command) && !line.contains("--dry-run"));
        let excused = NOT_PUBLISHED_TO.iter().any(|(excused, _)| *excused == name);
        assert!(used != excused, "{name}: used {used}, excused {excused}");
    }
}

#[test]
fn the_repository_releases_itself_with_every_operation_it_offers() {
    let runs = runs();
    for operation in sendforth::operation::ALL {
        let used = runs.iter().any(|run| {
            run.contains(&format!("sendforth {} ", operation.name))
                || run.contains(&format!("sendforth -- {} ", operation.name))
                || run.trim_end().ends_with(&format!("sendforth {}", operation.name))
        });
        let excused = NOT_IN_A_WORKFLOW.iter().any(|(name, _)| *name == operation.name);
        assert!(used != excused, "{}: used {used}, excused {excused}", operation.name);
    }
}

#[test]
fn every_build_runs_on_a_runner_that_github_hosts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = sendforth::configuration::load(&root, &sendforth::configuration::Source::Search).unwrap().config;
    for target in config.build.values().flat_map(|build| &build.targets) {
        let runner = match target {
            sendforth_core::config::BuildTarget::Detailed(detailed) => detailed.runner.clone(),
            sendforth_core::config::BuildTarget::Triple(_) => None,
        };
        let runner = runner.unwrap_or_else(|| sendforth_core::target::Target::parse(target.triple()).unwrap().runner().to_owned());
        assert!(is_github_hosted(&runner), "{runner}");
    }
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
    for secret in ["${{ secrets['B'] }}", "${{ toJSON(secrets) }}"] {
        assert!(on("pull_request", &job(&format!("    env: {{A: \"{secret}\"}}\n"))).contains("secret"), "{secret}");
    }
    assert!(on("pull_request", "permissions: {}\njobs: {a: {uses: ./x.yml, secrets: inherit}}").contains("secret"));
    assert_eq!(on("push", &job("    env: {A: '${{ secrets.B }}'}\n")), "");
    assert!(on("pull_request", &job("    permissions: {id-token: write}\n")).contains("id-token in a pull request"));
    assert!(on("push", &job("    permissions: {id-token: write}\n    steps: [{run: cargo build}]\n")).contains("builds something"));
    let checkout = format!("    permissions: {{id-token: write}}\n    steps: [{{uses: actions/checkout@{}}}]\n", "0".repeat(40));
    assert!(on("push", &job(&checkout)).contains("checks out the source"));
    assert!(on("push", &job("    steps: [{uses: actions/checkout@v7}]\n")).contains("not pinned"));
    assert!(on("push", "permissions: {}\njobs: {a: {runs-on: self-hosted}}").contains("self-hosted"));
    let call = |runners: &str| on("push", &format!("permissions: {{}}\njobs: {{a: {{uses: ./x.yml, with: {{runners: '{runners}'}}}}}}"));
    assert_eq!(call(r#"["ubuntu-24.04"]"#), "");
    assert!(call(r#"["ubuntu-24.04", "big-box"]"#).contains("big-box"));
    assert!(call("${{ needs.a.outputs.b }}").contains("worked out while the workflow runs"));
    assert!(
        on("push", "permissions: {}\njobs: {a: {runs-on: '${{ matrix.runner }}', strategy: {matrix: {runner: [ubuntu-24.04, big-box]}}}}")
            .contains("big-box")
    );
}

/// GitHub gives a step any cache whose name starts with the step's key, and `ubuntu-24.04` starts `ubuntu-24.04-arm`.
#[test]
fn no_runner_takes_the_cache_of_another() {
    let mut keys = 0;
    for (name, _, workflow) in workflows() {
        for step in jobs(&workflow).flat_map(|(_, job)| steps(job)) {
            if step["uses"].as_str().is_some_and(|action| action.starts_with("actions/cache@")) {
                let key = step["with"]["key"].as_str().unwrap();
                let is_whole = key.ends_with(") }}") || key.ends_with("env.BOLTFFI }}");
                assert!(is_whole, "{name}: `{key}` does not end in a digest or a commit");
                keys += 1;
            }
        }
    }
    assert!(keys > 0);
}

#[test]
fn a_published_crate_needs_no_git_repository() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lockfile: Value = toml::from_str(&std::fs::read_to_string(root.join("Cargo.lock")).unwrap()).unwrap();
    let packages = lockfile["package"].as_array().unwrap();
    assert!(packages.len() > 1);
    let git: Vec<&Value> =
        packages.iter().filter(|package| package["source"].as_str().is_some_and(|from| from.starts_with("git+"))).collect();
    assert!(git.is_empty(), "{git:?}");
}

#[test]
fn a_release_builds_and_calls_every_platform() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = sendforth::configuration::load(&root, &sendforth::configuration::Source::Search).unwrap().config;
    let platforms = |name: &str| -> std::collections::BTreeSet<(String, String)> {
        let targets = config.build[name].targets.iter().map(|target| sendforth_core::target::Target::parse(target.triple()).unwrap());
        targets.map(|target| (target.os_name().to_owned(), target.arch_name().to_owned())).collect()
    };
    assert_eq!(platforms("library"), platforms("sendforth"));
    let release = workflows().into_iter().find(|(name, ..)| name == "release.yml").unwrap().2;
    let runners: Vec<String> = serde_json::from_str(release["jobs"]["called"]["with"]["runners"].as_str().unwrap()).unwrap();
    let called = runners.iter().map(|runner| {
        let system = if runner.starts_with("macos") {
            "darwin"
        } else if runner.starts_with("windows") {
            "windows"
        } else {
            "linux"
        };
        let arm = if system == "darwin" { !runner.ends_with("intel") } else { runner.ends_with("arm") };
        (system.to_owned(), if arm { "arm64" } else { "amd64" }.to_owned())
    });
    assert_eq!(called.collect::<std::collections::BTreeSet<_>>(), platforms("library"));
}
