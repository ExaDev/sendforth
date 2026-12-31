//! Updates of what a repository depends on, from registries that stand in for the real ones, and with the real package managers.

use crate::Demo;
use crate::registries::Registries;
use semver::Version;
use sendforth_core::config::Ecosystem;
use sendforth_core::update::{Update, units};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// A moment this many days ago, as registries write it.
fn ago(days: u64) -> String {
    let time = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    // An index of crates may not hold parts of a second.
    jiff::Timestamp::try_from(time).unwrap().round(jiff::Unit::Second).unwrap().to_string()
}

/// Gives the repository `o/act` a new commit with these tags, which is `days` old like its release on GitHub, and returns the commit.
fn release_action(demo: &Demo, tags: &[&str], days: u64) -> String {
    let path = demo.directory.path().join("act");
    if !path.exists() {
        demo.remote("act");
        std::fs::create_dir(&path).unwrap();
        demo.git_in(&path, &["init", "--quiet"]);
        demo.git_in(&path, &["remote", "add", "origin", "https://github.com/o/act.git"]);
    }
    commit_action(demo, tags[0], days);
    for tag in tags {
        demo.git_in(&path, &["tag", "--force", "--annotate", "--message=x", tag]);
        demo.github.state().published.insert(format!("o/act {tag}"), json!({"published_at": ago(days), "immutable": false}));
    }
    demo.git_in(&path, &["push", "--quiet", "--force", "origin", "main", "--tags"]);
    demo.git_in(&path, &["rev-parse", "HEAD"])
}

/// Makes a commit in the repository `o/act` that is `days` old.
fn commit_action(demo: &Demo, message: &str, days: u64) {
    let mut command = demo.command("git", &demo.directory.path().join("act"));
    command.args(["commit", "--quiet", "--allow-empty", "--message", message]).env("GIT_COMMITTER_DATE", ago(days));
    assert!(command.status().unwrap().success());
}

const WORKFLOW: &str = ".github/workflows/ci.yml";

fn workflow(reference: &str) -> String {
    format!("on: push\njobs:\n  a:\n    runs-on: x\n    steps:\n      - uses: o/act@{reference}\n      - uses: o/act/sub@{reference}\n")
}

/// A repository whose workflow uses `o/act` at `v1`.
fn user(configuration: &str) -> (Demo, String) {
    let demo = Demo::new();
    let first = release_action(&demo, &["v1.0.0", "v1"], 100);
    demo.commit("feat: start", &[(WORKFLOW, &workflow("v1")), ("sendforth.toml", configuration), ("README.md", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    (demo, first)
}

const BRANCH: &str = "sendforth/update/action-o-act";

#[test]
fn an_action_is_pinned_to_the_commit_of_its_newest_version_that_is_old_enough() {
    let (demo, _) = user("[update.action]\n");
    let second = release_action(&demo, &["v2.0.0", "v2"], 8);
    release_action(&demo, &["v3.0.0", "v3"], 6);
    assert!(demo.ok(&["update", "--dry-run"]).contains("action o/act: 1.0.0 -> 2.0.0"));
    assert_eq!((demo.github.state().changes.len(), demo.there(&["branch", "--list", "sendforth/*"])), (0, String::new()));

    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", &format!("{BRANCH}:{WORKFLOW}")]) + "\n", workflow(&format!("{second} # v2.0.0")));
    assert_eq!(demo.there(&["log", "-1", "--format=%s", BRANCH]), "chore(deps): update o/act from 1.0.0 to 2.0.0");
    let pull = demo.github.state().pulls[0].clone();
    assert_eq!((&pull["title"], &pull["base"]), (&json!("chore(deps): update o/act from 1.0.0 to 2.0.0"), &json!("main")));
    // The commits pass the repository's own check.
    demo.git(&["fetch", "--quiet", "origin", BRANCH]);
    demo.ok(&["check-message", "--range", "main..FETCH_HEAD"]);

    // Nothing is new, so nothing changes, although the branch has moved.
    demo.commit("docs: more", &[("README.md", "more")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let before = demo.there(&["rev-parse", BRANCH]);
    demo.github.state().changes.clear();
    assert!(demo.ok(&["update"]).contains("already done"));
    assert_eq!((demo.there(&["rev-parse", BRANCH]), demo.github.state().changes.len()), (before, 0));

    // A newer version takes the place of the one that waits.
    let fourth = release_action(&demo, &["v4.0.0"], 30);
    demo.ok(&["update"]);
    assert!(demo.there(&["show", &format!("{BRANCH}:{WORKFLOW}")]).contains(&format!("o/act@{fourth} # v4.0.0")));
    assert_eq!(demo.github.state().pulls.len(), 1);

    // Once it is merged there is nothing left to do.
    demo.there(&["update-ref", "refs/heads/main", &format!("refs/heads/{BRANCH}")]);
    demo.sync();
    demo.github.state().pulls[0]["state"] = json!("closed");
    demo.github.state().pulls[0]["merged_at"] = json!(ago(0));
    assert!(demo.ok(&["update"]).contains("Nothing to do."));
}

/// Moves these tags of `o/act` to a new commit. Its releases look as they did before.
fn move_tags(demo: &Demo, tags: &[&str]) -> String {
    let path = demo.directory.path().join("act");
    commit_action(demo, "not what was released", 1);
    for tag in tags {
        demo.git_in(&path, &["tag", "--force", "--annotate", "--message=x", tag]);
    }
    demo.git_in(&path, &["push", "--quiet", "--force", "origin", "--tags"]);
    demo.git_in(&path, &["rev-parse", "HEAD"])
}

#[test]
fn an_old_release_whose_tag_leads_to_a_new_commit_is_not_old() {
    let (demo, first) = user("[update.action]\n");
    release_action(&demo, &["v2.0.0", "v2"], 100);
    let moved = move_tags(&demo, &["v2.0.0", "v2"]);
    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", &format!("{BRANCH}:{WORKFLOW}")]) + "\n", workflow(&format!("{first} # v1.0.0")));
    // GitHub does not let the tag of an immutable release move, so this commit has been there since.
    demo.github.state().published.insert("o/act v2.0.0".to_owned(), json!({"published_at": ago(100), "immutable": true}));
    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", &format!("{BRANCH}:{WORKFLOW}")]) + "\n", workflow(&format!("{moved} # v2.0.0")));
}

#[test]
fn a_tag_that_has_just_moved_is_not_pinned() {
    let (demo, _) = user("[update.action]\n");
    move_tags(&demo, &["v1.0.0", "v1"]);
    assert!(demo.ok(&["update"]).contains("Nothing to do."));
}

#[test]
fn a_pull_request_that_someone_closed_or_changed_is_left_alone() {
    let (demo, _) = user("[update.action]\n");
    release_action(&demo, &["v2.0.0"], 30);
    demo.ok(&["update"]);
    // Someone adds a commit to the branch.
    let theirs = {
        demo.git(&["fetch", "--quiet", "origin", BRANCH]);
        demo.git(&["switch", "--quiet", "--create", "theirs", "FETCH_HEAD"]);
        demo.commit("fix: adapt to it", &[("adapted", "")]);
        demo.git(&["push", "--quiet", "origin", &format!("theirs:{BRANCH}")]);
        demo.git(&["switch", "--quiet", "main"]);
        demo.there(&["rev-parse", BRANCH])
    };
    release_action(&demo, &["v3.0.0"], 30);
    assert!(demo.ok(&["update"]).contains("has a commit that sendforth did not make"));
    assert_eq!(demo.there(&["rev-parse", BRANCH]), theirs);

    // Someone closes it, and only another version is proposed again.
    demo.there(&["update-ref", "-d", &format!("refs/heads/{BRANCH}")]);
    demo.github.state().pulls[0]["state"] = json!("closed");
    demo.ok(&["update"]);
    assert_eq!(demo.github.state().pulls.len(), 2);
    demo.there(&["update-ref", "-d", &format!("refs/heads/{BRANCH}")]);
    demo.github.state().pulls[1]["state"] = json!("closed");
    assert!(demo.ok(&["update"]).contains("was closed without being merged"));
    assert_eq!((demo.github.state().pulls.len(), demo.there(&["branch", "--list", "sendforth/*"])), (2, String::new()));
}

#[test]
fn a_pull_request_that_nothing_needs_any_more_is_closed() {
    let (demo, _) = user("[update.action]\n");
    let second = release_action(&demo, &["v2.0.0"], 30);
    demo.ok(&["update"]);
    demo.commit("ci: do it by hand", &[(WORKFLOW, &workflow(&format!("{second} # v2.0.0")))]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.ok(&["update"]);
    assert_eq!(
        (&demo.github.state().pulls[0]["state"], demo.there(&["branch", "--list", "sendforth/*"])),
        (&json!("closed"), String::new())
    );
}

#[test]
fn updates_can_go_straight_to_the_branch_and_keep_their_tags() {
    let (demo, _) = user("[update]\ndelivery = 'commit'\ncommit_type = 'ci'\ncommit_scope = ''\n[update.action]\npin = false\n");
    release_action(&demo, &["v2.0.0", "v2"], 30);
    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", &format!("main:{WORKFLOW}")]) + "\n", workflow("v2"));
    assert_eq!(demo.there(&["log", "-1", "--format=%s", "main"]), "ci: update o/act from 1.0.0 to 2.0.0");
    assert!(demo.error(&["update"]).contains("is not at the newest commit of main"));
    demo.sync();
    assert!(demo.ok(&["update"]).contains("Nothing to do."));
    assert_eq!(demo.github.state().pulls.len(), 0);
}

#[test]
fn the_limit_holds_back_further_pull_requests_and_a_pin_is_a_dependency_too() {
    let configuration = "[update]\nlimit = 1\n[update.action]\n[[update.pins]]\nfile = 'tool'\npattern = 'act (?<version>\\S+)'\necosystem = 'action'\nname = 'o/act'\n";
    let (demo, _) = user(configuration);
    demo.commit("chore: use a tool", &[("tool", "act 1.0.0\n"), (WORKFLOW, "on: push\njobs: {}\n")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    release_action(&demo, &["v1.1.0"], 30);
    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", &format!("{BRANCH}:tool")]), "act 1.1.0");
    // Another pull request holds the only place.
    demo.github.state().pulls[0]["head"] = json!("sendforth/update/other");
    demo.git(&["push", "--quiet", "origin", "main:refs/heads/sendforth/update/other"]);
    assert!(demo.ok(&["update"]).contains("1 pull requests are open, which is the limit"));
}

/// Runs a command that exits 1 with its problems printed in the report on standard output.
fn reported_problem(demo: &Demo, arguments: &[&str]) -> String {
    let output = demo.run(arguments);
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_pin_with_a_url_rewrites_its_digest_together_with_its_version() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr().to_ip().unwrap());
    let payload = b"new-release-archive";
    let expected = crate::registries::sha256(payload);
    let served = std::thread::spawn(move || {
        for request in server.incoming_requests().take(2) {
            assert_eq!(request.url(), "/o/act/1.1.0.tar.gz");
            request.respond(tiny_http::Response::from_data(payload.as_slice())).unwrap();
        }
    });
    let configuration = format!(
        "[update]\ndelivery = 'commit'\n[update.action]\n[[update.pins]]\nfile = 'inline'\npattern = 'act (?<version>\\S+) (?<digest>[0-9a-f]{{64}})'\necosystem = 'action'\nname = 'o/act'\nurl = '{base}/{{name}}/{{version}}.tar.gz'\n[[update.pins]]\nfile = 'split'\npattern = 'VERSION=(?<version>\\S+)'\ndigest_pattern = 'SHA256=(?<digest>[0-9a-f]{{64}})'\necosystem = 'action'\nname = 'o/act'\nurl = '{base}/{{name}}/{{version}}.tar.gz'\n"
    );
    let (demo, _) = user(&configuration);
    let old = "0".repeat(64);
    demo.commit(
        "chore: pin tools",
        &[
            ("inline", &format!("act 1.0.0 {old}\n")),
            ("split", &format!("VERSION=1.0.0\nSHA256={old}\n")),
            (WORKFLOW, "on: push\njobs: {}\n"),
        ],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    release_action(&demo, &["v1.1.0"], 30);
    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", "main:inline"]), format!("act 1.1.0 {expected}"));
    assert_eq!(demo.there(&["show", "main:split"]), format!("VERSION=1.1.0\nSHA256={expected}"));
    served.join().unwrap();

    let bad_config = "[update.action]\n[[update.pins]]\nfile = 'split'\npattern = 'VERSION=(?<version>\\S+)'\ndigest_pattern = 'SHA256=(?<digest>[0-9a-f]{64})'\necosystem = 'action'\nname = 'o/act'\n";
    let (bad_demo, _) = user(bad_config);
    bad_demo.commit("chore: pin", &[("split", &format!("VERSION=1.0.0\nSHA256={old}\n")), (WORKFLOW, "on: push\njobs: {}\n")]);
    bad_demo.git(&["push", "--quiet", "origin", "main"]);
    let output = reported_problem(&bad_demo, &["update"]);
    assert!(output.contains("`digest_pattern` needs `url`"), "{output}");
}

#[test]
fn a_private_registry_uses_its_own_credential_only_when_trusted() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr().to_ip().unwrap());
    let line = crate_lines("secret-crate", &[("1.0.0", 90, ""), ("1.1.0", 30, "")])
        .into_iter()
        .map(|entry| format!("{entry}\n"))
        .collect::<String>();
    let saw = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&saw);
    let handle = std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let auth = request
                .headers()
                .iter()
                .find(|header| header.field.equiv("authorization"))
                .map(|header| header.value.to_string())
                .unwrap_or_default();
            recorded.lock().unwrap().push(auth.clone());
            if auth == "private-tok" {
                request.respond(tiny_http::Response::from_string(line.clone())).unwrap();
            } else {
                request.respond(tiny_http::Response::from_string("no").with_status_code(401)).unwrap();
            }
        }
    });
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'\nedition = '2021'\n[dependencies]\nsecret-crate = '=1.0.0'\n";
    let setup = |token_env: &str| {
        let mut demo = Demo::new();
        let config = format!("[update]\ndelivery = 'commit'\n[update.cargo]\nregistry = '{base}/index'\ntoken_env = '{token_env}'\n");
        demo.commit("feat: start", &[("Cargo.toml", manifest), ("src/lib.rs", ""), ("sendforth.toml", &config)]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo
    };
    let forge = setup("GITHUB_TOKEN");
    assert!(reported_problem(&forge, &["update", "--dry-run"]).contains("cannot name `GITHUB_TOKEN`"));

    let untrusted = setup("PRIVATE_REG_TOKEN");
    assert!(reported_problem(&untrusted, &["update", "--dry-run"]).contains("set SENDFORTH_REGISTRIES"));

    let mut missing = setup("PRIVATE_REG_TOKEN");
    missing.environment.push(("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned()));
    assert!(reported_problem(&missing, &["update", "--dry-run"]).contains("`PRIVATE_REG_TOKEN` is not set"));

    let mut ok_demo = setup("PRIVATE_REG_TOKEN");
    ok_demo.environment.push(("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned()));
    ok_demo.environment.push(("PRIVATE_REG_TOKEN", "private-tok".to_owned()));
    let report = ok_demo.ok(&["update", "--dry-run"]);
    assert!(report.contains("cargo secret-crate: 1.0.0 -> 1.1.0"), "{report}");
    assert_eq!(*saw.lock().unwrap(), ["private-tok"]);
    drop(handle);
}

#[test]
fn a_marketplace_takes_the_new_version_of_a_plugin_from_elsewhere() {
    let demo = Demo::new();
    release_action(&demo, &["v1.0.0"], 100);
    let source = |fields: &str| {
        format!(
            "{{\n  \"name\": \"demo\",\n  \"plugins\": [\n    {{\"name\": \"tool\", \"source\": {{\"source\": \"github\", \"repo\": \"o/act\", {fields}}}}}\n  ]\n}}"
        )
    };
    let path = ".claude-plugin/marketplace.json";
    let configuration = "[update]\ndelivery = 'commit'\n[update.claude_plugin]\n";
    demo.commit("feat: start", &[(path, &source("\"ref\": \"v1.0.0\"")), ("sendforth.toml", configuration)]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let second = release_action(&demo, &["v2.0.0"], 30);
    release_action(&demo, &["v3.0.0"], 2);
    demo.ok(&["update"]);
    let expected = source(&format!("\"ref\": \"v2.0.0\", \"sha\": \"{second}\""));
    assert_eq!(demo.there(&["show", &format!("main:{path}")]), expected);
    assert_eq!(demo.there(&["log", "-1", "--format=%s", "main"]), "chore(deps): update tool from 1.0.0 to 2.0.0");
    demo.sync();
    assert!(demo.ok(&["update"]).contains("Nothing to do."));
}

#[test]
fn without_a_table_there_are_no_updates() {
    let (demo, _) = user("");
    assert!(demo.error(&["update"]).contains("the configuration names nothing to update"));
}

/// The lines of an index for a crate: each version, its age in days, and what it needs.
fn crate_lines(name: &str, versions: &[(&str, u64, &str)]) -> Vec<Value> {
    let needs = |text: &str| match text.split_once(' ') {
        Some((name, range)) => {
            json!([{"name": name, "req": range, "features": [], "optional": false, "default_features": true, "target": null, "kind": "normal"}])
        }
        None => json!([]),
    };
    let line = |(version, days, need): &(&str, u64, &str)| json!({"name": name, "vers": version, "deps": needs(need), "cksum": "0".repeat(64), "features": {}, "yanked": false, "pubtime": ago(*days)});
    versions.iter().map(line).collect()
}

#[test]
fn a_crate_is_updated_in_its_manifest_and_lockfile_and_brings_nothing_too_young() {
    let registries = Registries::start();
    let mut demo = Demo::new();
    let home = demo.directory.path().join("cargo");
    std::fs::create_dir(&home).unwrap();
    demo.environment.push(("CARGO_HOME", home.display().to_string()));
    crate::publishing::mirror(&demo, &registries);
    {
        let mut state = registries.state();
        state.crates.insert("inner".to_owned(), crate_lines("inner", &[("1.0.0", 90, ""), ("1.1.0", 1, "")]));
        state.crates.insert("minor".to_owned(), crate_lines("minor", &[("1.0.0", 90, ""), ("1.2.0", 30, "inner ^1"), ("1.3.0", 2, "")]));
        state.crates.insert("major".to_owned(), crate_lines("major", &[("1.0.0", 90, ""), ("2.0.0", 30, "")]));
    }
    let configuration = format!(
        "[update]\ndelivery = 'commit'\n[update.cargo]\nregistry = '{}/index'\n[update.groups.crates]\necosystems = ['cargo']\n",
        registries.url
    );
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'\nedition = '2021'\n[dependencies]\nminor = '=1.0.0'\nmajor = '1' # why\n";
    demo.commit("feat: start", &[("Cargo.toml", manifest), ("src/lib.rs", ""), ("sendforth.toml", &configuration)]);
    let cargo = |arguments: &[&str]| assert!(demo.command("cargo", &demo.path()).args(arguments).status().unwrap().success());
    cargo(&["generate-lockfile"]);
    std::fs::write(demo.path().join("Cargo.toml"), manifest.replace("=1.0.0", "1")).unwrap();
    demo.git(&["add", "Cargo.toml", "Cargo.lock"]);
    demo.commit("chore: lock", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);

    demo.ok(&["update"]);
    assert_eq!(demo.there(&["show", "main:Cargo.toml"]) + "\n", manifest.replace("=1.0.0", "1").replace("major = '1'", "major = '2'"));
    let lock = demo.there(&["show", "main:Cargo.lock"]);
    let held = |name: &str| lock.split(&format!("name = \"{name}\"\nversion = \"")).nth(1).unwrap().split('"').next().unwrap().to_owned();
    assert_eq!([held("inner"), held("minor"), held("major")], ["1.0.0", "1.2.0", "2.0.0"]);
    assert_eq!(demo.there(&["log", "-1", "--format=%s", "main"]), "chore(deps): update the group crates");
    demo.sync();
    assert!(demo.ok(&["update"]).contains("Nothing to do."));
}

#[test]
fn a_lockfile_is_renewed_around_a_version_that_is_too_young() {
    let registries = Registries::start();
    let mut demo = Demo::new();
    let home = demo.directory.path().join("cargo");
    std::fs::create_dir(&home).unwrap();
    demo.environment.push(("CARGO_HOME", home.display().to_string()));
    crate::publishing::mirror(&demo, &registries);
    {
        let mut state = registries.state();
        state.crates.insert("fresh".to_owned(), crate_lines("fresh", &[("1.0.0", 90, ""), ("1.1.0", 2, "")]));
        state.crates.insert("old".to_owned(), crate_lines("old", &[("1.0.0", 90, "")]));
    }
    let configuration = format!(
        "[update]\ndelivery = 'commit'\n[update.cargo]\nregistry = '{}/index'\ninclude = ['nothing']\nrefresh_lockfile = true\n",
        registries.url
    );
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'\nedition = '2021'\n[dependencies]\nfresh = '1.1'\nold = '1'\n";
    demo.commit("feat: start", &[("Cargo.toml", manifest), ("src/lib.rs", ""), ("sendforth.toml", &configuration)]);
    assert!(demo.command("cargo", &demo.path()).arg("generate-lockfile").status().unwrap().success());
    demo.git(&["add", "Cargo.lock"]);
    demo.commit("chore: lock", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    registries.state().crates.insert("old".to_owned(), crate_lines("old", &[("1.0.0", 90, ""), ("1.0.1", 30, ""), ("1.0.2", 1, "")]));

    // The manifest needs `fresh` as it is, and nobody took it just now.
    demo.ok(&["update"]);
    let lock = demo.there(&["show", "main:Cargo.lock"]);
    assert!(lock.contains("name = \"fresh\"\nversion = \"1.1.0\"") && lock.contains("name = \"old\"\nversion = \"1.0.1\""), "{lock}");
}

/// Has a real package manager lock an old version, updates it, and returns the manifest and the lockfile that result.
fn updated(kind: &str, manifest: (&str, &str, &str), more: &[(&str, &str)], lock: &[&str], lockfile: &str) -> (String, String) {
    let demo = Demo::new();
    let configuration = format!("[update]\ndelivery = 'commit'\n[update.{kind}]\n[update.groups.all]\n");
    let (path, first, second) = manifest;
    let files = [&[(path, first), ("sendforth.toml", configuration.as_str())], more].concat();
    demo.commit("feat: start", &files);
    let run = |arguments: &[&str]| {
        let output = demo.command(arguments[0], &demo.path()).args(&arguments[1..]).output().unwrap();
        assert!(
            output.status.success(),
            "{arguments:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    // The lockfile holds the old version, although the range allows the new one.
    run(lock);
    std::fs::write(demo.path().join(path), second).unwrap();
    run(lock);
    demo.git(&["add", "--", path, lockfile]);
    demo.commit("chore: lock", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let marker = demo.path().join("ran");
    std::fs::remove_file(&marker).ok();
    demo.ok(&["update"]);
    assert!(!marker.exists(), "{lockfile}: a script ran");
    let result = (demo.there(&["show", &format!("main:{path}")]), demo.there(&["show", &format!("main:{lockfile}")]));
    demo.sync();
    assert!(demo.ok(&["update"]).contains("Nothing to do."), "{lockfile}");
    result
}

#[test]
#[ignore = "needs npm, pnpm, Yarn and Bun; CI installs them for this test"]
fn each_npm_lockfile_is_updated_by_its_own_package_manager() {
    // Neither package has had a new version for years, and the first asks for another major version of the package that it needs.
    let marker = "node -e \"require('fs').writeFileSync(process.env.INIT_CWD ? process.env.INIT_CWD + '/ran' : 'ran', '')\"";
    let manifest = |range: &str, exact: &str| {
        serde_json::to_string_pretty(&json!({
            "name": "demo", "version": "1.0.0", "private": true,
            "scripts": {"postinstall": marker, "preinstall": marker},
            "dependencies": {"is-odd": range}, "devDependencies": {"is-even": exact},
        }))
        .unwrap()
            + "\n"
    };
    let (first, second) = (manifest("3.0.0", "0.1.2"), manifest("^3.0.0", "0.1.2"));
    for (lockfile, more, lock) in [
        ("package-lock.json", &[][..], &["npm", "install", "--package-lock-only", "--ignore-scripts"][..]),
        ("pnpm-lock.yaml", &[], &["pnpm", "install", "--lockfile-only", "--ignore-scripts", "--no-frozen-lockfile"]),
        ("yarn.lock", &[(".yarnrc.yml", "enableTelemetry: false\n")], &["yarn", "install", "--mode=update-lockfile", "--no-immutable"]),
        ("bun.lock", &[], &["bun", "install", "--lockfile-only", "--ignore-scripts"]),
    ] {
        let (manifest, locked) = updated("npm", ("package.json", &first, &second), more, lock, lockfile);
        let manifest: Value = serde_json::from_str(&manifest).unwrap();
        // The range allows the new version, and the exact one had to change.
        assert_eq!(
            (&manifest["dependencies"]["is-odd"], &manifest["devDependencies"]["is-even"]),
            (&json!("^3.0.0"), &json!("1.0.0")),
            "{lockfile}"
        );
        let held = sendforth_core::update::locks::locked(lockfile, &locked).unwrap();
        for (name, version) in [("is-odd", "3.0.1"), ("is-even", "1.0.0")] {
            assert!(held.contains(&(name.to_owned(), version.to_owned())), "{lockfile}: {held:?}");
        }
    }
}

#[test]
#[ignore = "needs uv and Poetry; CI installs them for this test"]
fn each_python_lockfile_is_updated_by_its_own_package_manager() {
    let manifest = |range: &str| {
        format!(
            "[project]\nname = \"demo\"\nversion = \"1.0.0\"\nrequires-python = \">=3.10\"\ndependencies = [\"toml{range}\", \"appdirs==1.4.3\"]\n[tool.poetry]\npackage-mode = false\n"
        )
    };
    for (lockfile, lock) in [("uv.lock", &["uv", "lock"][..]), ("poetry.lock", &["poetry", "lock"])] {
        let (manifest, locked) = updated("python", ("pyproject.toml", &manifest("==0.10.1"), &manifest(">=0.10")), &[], lock, lockfile);
        assert!(manifest.contains("\"toml>=0.10\", \"appdirs==1.4.4\""), "{lockfile}: {manifest}");
        assert!(
            locked.contains("version = \"0.10.2\"") && locked.contains("version = \"1.4.4\"") && !locked.contains("exclude-newer"),
            "{locked}"
        );
    }
}

#[test]
#[ignore = "needs Go, and asks the public module proxy"]
fn a_go_module_and_its_sums_are_updated_by_go() {
    let module = "module example.com/demo\n\ngo 1.21\n\nrequire github.com/pkg/errors v0.8.0\n";
    let source = "package demo\n\nimport \"github.com/pkg/errors\"\n\nvar Err = errors.New(\"x\")\n";
    let (manifest, sums) = updated("go", ("go.mod", module, module), &[("demo.go", source)], &["go", "mod", "tidy"], "go.sum");
    assert!(manifest.contains("github.com/pkg/errors v0.9.1"), "{manifest}");
    assert!(sums.contains("github.com/pkg/errors v0.9.1 h1:"), "{sums}");
}

/// Without a token of its own, a run may not push a change to a workflow, and that must not hold back a crate.
#[test]
fn no_update_of_this_repository_changes_a_workflow_together_with_a_crate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = sendforth::configuration::load(&root, &sendforth::configuration::Source::Search).unwrap().config;
    let update =
        |ecosystem, name: &str| Update { ecosystem, name: name.to_owned(), from: Version::new(1, 0, 0), to: Version::new(1, 0, 1) };
    let mut updates = vec![update(Ecosystem::Cargo, "serde"), update(Ecosystem::Action, "actions/checkout")];
    updates.extend(config.update.pins.iter().map(|pin| update(pin.ecosystem, &pin.name)));
    let units = units(&config.update, updates).unwrap();
    let own = units.iter().find(|unit| unit.updates.iter().any(|update| update.name == "serde")).unwrap();
    assert_eq!(own.updates.len(), 1, "{:?}", own.updates);
}

#[test]
fn every_pin_of_this_repository_is_where_its_configuration_says() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = sendforth::configuration::load(&root, &sendforth::configuration::Source::Search).unwrap().config;
    for pin in &config.update.pins {
        let text = std::fs::read_to_string(root.join(&pin.file)).unwrap();
        assert!(
            regex::Regex::new(&pin.pattern).unwrap().captures(&text).is_some_and(|found| found.name("version").is_some()),
            "{}",
            pin.name
        );
    }
}
