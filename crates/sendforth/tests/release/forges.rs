//! Whole releases on forges other than GitHub, and on a server that is no forge.

use crate::announcing::Inbox;
use crate::containers::Forge;
use crate::gitlab::GitLab;
use crate::{Demo, host};
use base64::Engine as _;
use reqwest::Method;
use sendforth::forge::open_as;
use sendforth_core::config::{ForgeKind, ForgeSettings};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// The image of each forge and the name of its program.
const GITEA: (&str, &str) = ("gitea/gitea:28.5.0", "gitea");
const FORGEJO: (&str, &str) = ("codeberg.org/forgejo/forgejo:17.0.4", "forgejo");

fn sha256(content: &[u8]) -> String {
    Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A demo whose remote is `path` on a stand-in for GitLab.
pub fn on_gitlab(configuration: &str) -> (Demo, GitLab) {
    let gitlab = GitLab::start();
    let mut demo = Demo::on(&gitlab.url, "g/s/demo");
    demo.environment.push(("GITLAB_TOKEN", "person".to_owned()));
    let configuration = format!("forge = {{kind = 'gitlab', url = '{}'}}\n{configuration}", gitlab.url);
    let demo = demo.start(&configuration);
    gitlab.state().issues.push(json!({"iid": 3, "title": "A thing", "web_url": "", "state": "closed", "labels": [], "notes": []}));
    (demo, gitlab)
}

#[test]
fn a_release_on_gitlab_appears_once_and_with_all_its_files() {
    let target = host();
    let (demo, gitlab) = on_gitlab(&format!(
        "[build.demo]\ntargets = [{{target = '{target}', runner = 'own'}}]\n[release]\ncomment = true\nlabels = ['released']\nfailure_issue = true\n"
    ));
    let plan = demo.plan();
    assert_eq!((&plan["forge"], &plan["url"]), (&json!("gitlab"), &json!(format!("{}/g/s/demo", gitlab.url))));
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.error(&["finalise", "--plan", "plan.json"]);
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    // GitLab has no drafts, so nothing may be there to see before it is complete.
    assert_eq!(gitlab.state().releases, Vec::<Value>::new());
    assert_eq!(gitlab.state().issues.iter().filter(|issue| issue["state"] == "opened").count(), 1);

    demo.step("finalise");
    let archive = plan_archive(&target);
    {
        let state = gitlab.state();
        let [release] = state.releases.as_slice() else { panic!("{:?}", state.releases) };
        assert_eq!((&release["tag_name"], &release["name"]), (&json!("v1.3.0"), &json!("v1.3.0")));
        let notes = release["description"].as_str().unwrap();
        assert!(notes.contains("/g/s/demo/-/commit/") && notes.contains("/-/compare/v1.2.0...v1.3.0"), "{notes}");
        let links: Vec<(&Value, &Value)> =
            release["assets"]["links"].as_array().unwrap().iter().map(|link| (&link["name"], &link["direct_asset_path"])).collect();
        assert_eq!(links, [(&json!("SHA256SUMS"), &json!("/SHA256SUMS")), (&json!(archive), &json!(format!("/{archive}")))]);
        let file = |name: &str| state.files.iter().find(|(.., file, _)| file == name).map(|(.., content)| content.clone()).unwrap();
        assert_eq!(String::from_utf8(file("SHA256SUMS")).unwrap(), format!("{}  {archive}\n", sha256(&file(&archive))));
        assert_eq!(state.files.len(), 2, "the description of the draft is gone");
        let note = state.issues[0]["notes"][0]["body"].as_str().unwrap();
        assert!(note.contains("/g/s/demo/-/releases/v1.3.0"), "{note}");
        assert_eq!(state.issues[0]["labels"], json!(["released"]));
        assert!(state.issues.iter().all(|issue| issue["state"] == "closed"));
    }

    gitlab.state().changes.clear();
    for step in ["release", "finalise"] {
        demo.step(step);
    }
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    let changes = gitlab.state().changes.clone();
    assert!(changes.iter().all(|change| change.starts_with("PUT") && change.ends_with("/issues/3")), "{changes:?}");
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
    assert!(demo.ok(&["status"]).contains("passed   check / test\nskipped  last / deploy"));
}

fn plan_archive(target: &str) -> String {
    format!("demo-v1.3.0-{target}.{}", if cfg!(windows) { "zip" } else { "tar.gz" })
}

#[test]
fn a_merge_leaves_nothing_to_change_on_gitlab() {
    let (demo, gitlab) = on_gitlab("branches = ['main', 'next']\n");
    demo.git(&["switch", "--quiet", "--create", "next"]);
    demo.git(&["push", "--quiet", "origin", "next"]);
    let plan = demo.plan();
    assert_eq!((&plan["track"]["channel"], &plan["releases"][0]["tag"]), (&json!("next"), &json!("v1.3.0")));
    demo.step("release");
    demo.step("finalise");
    assert_eq!(gitlab.state().releases.len(), 1);
    demo.git(&["fetch", "--quiet", "--tags", "origin"]);
    demo.git(&["switch", "--quiet", "main"]);
    // GitLab does not say for whom a release is, so the version is for everyone as it is.
    let plan = demo.plan();
    assert_eq!((&plan["track"]["channel"], &plan["releases"], &plan["promotions"]), (&json!("latest"), &json!([]), &Value::Null));
}

#[test]
fn a_gitlab_job_releases_with_its_own_token() {
    let gitlab = GitLab::start();
    let mut demo = Demo::on(&gitlab.url, "g/s/demo");
    let variables = [("GITLAB_CI", "true"), ("CI_SERVER_URL", gitlab.url.as_str()), ("CI_JOB_TOKEN", "job"), ("CI_COMMIT_BRANCH", "main")];
    demo.environment.extend(variables.map(|(name, value)| (name, value.to_owned())));
    // A tag of a package's own holds characters that a package version may not.
    let demo = demo.start("tag = 'group/{name}@{version}'\n");
    demo.git(&["tag", "group/demo@1.2.0", "v1.2.0"]);
    demo.git(&["push", "--quiet", "origin", "group/demo@1.2.0"]);
    let head = demo.git(&["rev-parse", "HEAD"]);
    demo.git(&["checkout", "--quiet", "--detach", &head]);
    demo.plan();
    demo.step("release");
    let file = demo.directory.path().join("notes.txt");
    std::fs::write(&file, "one").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", file.to_str().unwrap()]);
    std::fs::write(&file, "two").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", file.to_str().unwrap()]);
    demo.step("finalise");
    let state = gitlab.state();
    assert_eq!(state.releases[0]["tag_name"], "group/demo@1.3.0");
    let notes: Vec<&[u8]> =
        state.files.iter().filter(|(.., name, _)| name == "notes.txt").map(|(.., content)| content.as_slice()).collect();
    assert_eq!(notes, [b"two"], "GitLab would keep both files of one name");
    drop(state);
    // What a job's token cannot do is said before GitLab refuses it.
    assert!(demo.error(&["status"]).contains("set GITLAB_TOKEN"));
}

#[test]
fn a_plan_becomes_a_gitlab_pipeline() {
    let demo = Demo::on("https://gitlab.com", "g/demo").start("[build.demo]\ntargets = ['x86_64-unknown-linux-gnu']\n");
    let (variables, pipeline) = (demo.directory.path().join("build.env"), demo.directory.path().join("child.yml"));
    let write = || {
        demo.ok(&["plan", "--gitlab-output", variables.to_str().unwrap(), "--gitlab-pipeline", pipeline.to_str().unwrap()]);
        let read: Value = serde_saphyr::from_str(&std::fs::read_to_string(&pipeline).unwrap()).unwrap();
        (std::fs::read_to_string(&variables).unwrap(), read)
    };
    let (facts, jobs) = write();
    let expected = "SENDFORTH_RELEASE=true\nSENDFORTH_BUILD=true\nSENDFORTH_PUBLISH=false\nSENDFORTH_PROMOTE=false\nSENDFORTH_TAG=v1.3.0\nSENDFORTH_VERSION=1.3.0\n";
    assert_eq!(facts, expected);
    assert_eq!(
        jobs["demo x86_64-unknown-linux-gnu"],
        json!({
            "extends": ".sendforth-build",
            "tags": ["saas-linux-small-amd64"],
            "variables": {"SENDFORTH_BUILD": "demo", "SENDFORTH_TARGET": "x86_64-unknown-linux-gnu"},
        })
    );
    demo.git(&["tag", "v1.3.0"]);
    assert_eq!(write().1, json!({"nothing-to-build": {"script": ["true"]}}));
}

#[test]
fn a_server_that_is_no_forge_gets_tags_and_changelogs() {
    let demo = Demo::on("https://git.example.com", "o/demo").start("[commit]\nmode = 'commit'\n[changelog]\n");
    let plan = demo.plan();
    assert_eq!(plan["forge"], "git");
    assert!(plan["warnings"][0].as_str().unwrap().contains("git.example.com is not a forge that sendforth knows"), "{}", plan["warnings"]);
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.there(&["rev-parse", "v1.3.0^{commit}"]), demo.there(&["rev-parse", "main"]));
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    // Nothing is known to be at any address of the server.
    assert!(changelog.contains("add a thing") && !changelog.contains("https://"), "{changelog}");
    assert!(demo.error(&["upload", "--plan", "plan.json", "Cargo.toml"]).contains("no release on a forge"));
    assert!(demo.error(&["status"]).contains("set `forge.kind`"));
    assert_eq!(demo.github.state().changes, Vec::<String>::new());
    let said = Demo::on("https://git.example.com", "o/demo").start("forge.kind = 'git'\n").plan();
    assert_eq!(said["warnings"], json!([]));
}

#[test]
fn a_token_of_another_forges_runner_is_not_taken_for_githubs() {
    let mut demo = Demo::released("");
    demo.environment.push(("FORGEJO_ACTIONS", "true".to_owned()));
    demo.environment.push(("GITHUB_ACTIONS", "true".to_owned()));
    demo.environment.push(("GITHUB_SERVER_URL", "https://git.example.com".to_owned()));
    demo.environment.push(("FORGEJO_TOKEN", "t0ken".to_owned()));
    demo.plan();
    assert!(demo.error(&["release", "--plan", "plan.json"]).contains("no token for GitHub"));
}

/// Releases the demo on a real server, with the settings in the configuration or, as a job has them, in the environment.
fn release_on((image, program): (&str, &str), as_job: bool) {
    let forge = Forge::start(image, program);
    forge.repository("demo");
    let mut demo = Demo::on_server(&forge.url, "o/demo", &forge.token);
    let own = if as_job {
        let variables = [("GITHUB_ACTIONS", "true"), ("GITHUB_SERVER_URL", forge.url.as_str()), ("GITHUB_TOKEN", forge.token.as_str())];
        demo.environment.extend(variables.map(|(name, value)| (name, value.to_owned())));
        demo.environment.push((if program == "gitea" { "GITEA_ACTIONS" } else { "FORGEJO_ACTIONS" }, "true".to_owned()));
        String::new()
    } else {
        demo.environment.push((if program == "gitea" { "GITEA_TOKEN" } else { "FORGEJO_TOKEN" }, forge.token.clone()));
        format!("[forge]\nkind = '{program}'\nurl = '{}'\n", forge.url)
    };
    let target = host();
    let demo = demo.start(&format!(
        "{own}[build.demo]\ntargets = [{{target = '{target}', runner = 'own'}}]\n[build.demo.install_scripts]\n[notes]\ndownloads = true\n[release]\ncomment = true\nlabels = ['released']\nfailure_issue = true\nmilestone = '{{version}}'\n[issues]\nstates = ['doing', 'done']\nstarted = 'doing'\n[announce.channels]\nhook = {{kind = 'webhook'}}\n"
    ));
    forge.notices("demo");
    for title in ["One", "Two", "A thing"] {
        forge.post("/repos/o/demo/issues", json!({"title": title}));
    }
    // More releases than fit on a page of this server. None is one that it could call the latest.
    for number in 0..4 {
        let other = json!({"tag_name": format!("other-{number}"), "target_commitish": "main", "name": "x", "prerelease": true});
        forge.post("/repos/o/demo/releases", other);
    }
    let plan = demo.plan();
    assert_eq!((&plan["forge"], &plan["url"]), (&json!(program), &json!(format!("{}/o/demo", forge.url))));
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.step("install-scripts");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.error(&["finalise", "--plan", "plan.json"]);
    let page = |tag: &str| forge.ask(Method::GET, &format!("/repos/o/demo/releases/tags/{tag}"), None);
    let open = || forge.get("/repos/o/demo/issues?state=open&type=issues");
    // Gitea shows it to those who may write to the repository. A push that the server only takes note of now would make it public.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let draft = page("v1.3.0");
    assert!(draft.0 == 404 || draft.1["draft"] == true, "{draft:?}");
    assert_eq!(open()[0]["title"], "The release is failing");

    let extra = demo.directory.path().join("notes.txt");
    for text in ["one", "two"] {
        std::fs::write(&extra, text).unwrap();
        demo.ok(&["upload", "--plan", "plan.json", "dist", extra.to_str().unwrap()]);
    }
    demo.step("finalise");
    let release = page("v1.3.0").1;
    assert_eq!((&release["draft"], &release["prerelease"]), (&json!(false), &json!(false)));
    let notes = release["body"].as_str().unwrap();
    assert!(notes.contains("add a thing") && notes.contains(&format!("{}/o/demo/compare/v1.2.0...v1.3.0", forge.url)), "{notes}");
    let fetch = |from: &str| {
        let url = format!("{}/o/demo/releases/{from}", forge.url);
        let credential = base64::engine::general_purpose::STANDARD.encode(format!("o:{}", forge.token));
        let client = reqwest::blocking::Client::new();
        let answer = client.get(url).header("authorization", format!("basic {credential}")).send().unwrap();
        answer.error_for_status().unwrap().bytes().unwrap().to_vec()
    };
    let download = |name: &str| fetch(&format!("download/v1.3.0/{name}"));
    // The address that stays the same from one release to the next.
    assert_eq!(forge.get("/repos/o/demo/releases/latest")["tag_name"], "v1.3.0");
    let script = download("install.sh");
    assert_eq!(fetch("download/latest/install.sh"), script);
    let how = format!("#   curl -fsSL {}/o/demo/releases/download/latest/install.sh | sh\n", forge.url);
    assert!(String::from_utf8(script).unwrap().contains(&how), "{how}");
    assert!(notes.contains(&format!("{}/o/demo/releases/download/v1.3.0/install.sh", forge.url)), "{notes}");
    let archive = plan_archive(&target);
    let mut names: Vec<&str> = release["assets"].as_array().unwrap().iter().map(|asset| asset["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ["SHA256SUMS", archive.as_str(), "install.sh", "notes.txt"]);
    let sums = String::from_utf8(download("SHA256SUMS")).unwrap();
    let script = sha256(&download("install.sh"));
    assert_eq!(sums, format!("{}  {archive}\n{script}  install.sh\n{}  notes.txt\n", sha256(&download(&archive)), sha256(b"two")));
    let comments = forge.get("/repos/o/demo/issues/3/comments");
    assert!(comments[0]["body"].as_str().unwrap().contains("/o/demo/releases/tag/v1.3.0"), "{comments}");
    assert_eq!(forge.get("/repos/o/demo/issues/3/labels")[0]["name"], "released");
    demo.ok(&["start", "3"]);
    demo.ok(&["move", "done"]);
    assert_eq!(
        (demo.git(&["branch", "--show-current"]), demo.ok(&["issues", "--state", "done"])),
        ("3-a-thing".to_owned(), "3  A thing (done, released)\n".to_owned())
    );
    demo.git(&["switch", "--quiet", "main"]);
    assert!(open().as_array().unwrap().iter().all(|issue| issue["title"] != "The release is failing"));

    for step in ["release", "finalise"] {
        demo.step(step);
    }
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    let again = page("v1.3.0").1;
    let ids = |release: &Value| release["assets"].as_array().unwrap().iter().map(|asset| asset["id"].clone()).collect::<Vec<_>>();
    assert_eq!((&again["id"], ids(&again)), (&release["id"], ids(&release)));
    assert_eq!(forge.get("/repos/o/demo/issues/3/comments").as_array().unwrap().len(), 1);
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));

    let head = demo.git(&["rev-parse", "HEAD"]);
    for (context, state) in [("CI / test (push)", "success"), ("CI / lint (push)", "failure"), ("a", "success"), ("b", "pending")] {
        forge.post(&format!("/repos/o/demo/statuses/{head}"), json!({"context": context, "state": state, "target_url": "/o/demo/actions"}));
    }
    let output = demo.run(&["status"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!output.status.success() && text.contains("failed   CI / lint (push)") && text.contains("waiting   / b"), "{text}");

    goes_on(&forge, &demo);
    backfills(&forge, &demo);
    proposes(&forge, program);
}

/// Releases two nightlies on a real server, announces, and closes a milestone.
fn goes_on(forge: &Forge, demo: &Demo) {
    let inbox = Inbox::open();
    let announce = |url: &str| {
        let mut command = demo.command(env!("CARGO_BIN_EXE_sendforth"), &demo.path());
        let output = command.args(["announce", "--plan", "plan.json"]).env("SENDFORTH_ANNOUNCE_HOOK", url).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    let nightly = || forge.get("/repos/o/demo/releases/tags/nightly");
    let target = host();
    let mut names = Vec::new();
    for number in 0..2 {
        demo.commit("fix: more", &[("src/more.rs", &format!("// {number}\n"))]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
        std::fs::remove_dir_all(demo.path().join("dist")).ok();
        demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
        demo.step("install-scripts");
        demo.git(&["reset", "--quiet", "--hard"]);
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
        demo.step("finalise");
        demo.step("finalise");
        let head = demo.git(&["rev-parse", "HEAD"]);
        assert!(demo.git(&["ls-remote", "origin", "refs/tags/nightly"]).starts_with(&head));
        let release = nightly();
        assert_eq!((&release["prerelease"], &release["draft"]), (&json!(true), &json!(false)));
        assert_eq!(release["assets"].as_array().unwrap().len(), 3, "{release}");
        names.push(release["name"].clone());
    }
    assert_ne!(names[0], names[1]);
    announce(&inbox.url);
    assert_eq!(inbox.take().len(), 0);

    forge.post("/repos/o/demo/milestones", json!({"title": "1.3.1"}));
    demo.sync();
    assert_eq!(demo.plan()["releases"][0]["version"], "1.3.1");
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.step("install-scripts");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    assert_eq!(forge.get("/repos/o/demo/milestones?state=closed")[0]["title"], "1.3.1");
    // This server too keeps in the repository that it was announced.
    announce(&inbox.url);
    announce(&inbox.url);
    assert_eq!(inbox.take().len(), 1);
}

/// Describes releases that were made before on a real server.
fn backfills(forge: &Forge, demo: &Demo) {
    let page = |tag: &str| forge.get(&format!("/repos/o/demo/releases/tags/{tag}"));
    let latest = || forge.get("/repos/o/demo/releases/latest")["tag_name"].clone();
    let id = page("v1.3.0")["id"].clone();
    let change = json!({"name": "A title", "prerelease": true, "body": format!("{}/o/demo/compare/v1.2.0...v1.3.0", forge.url)});
    assert_eq!(forge.ask(Method::PATCH, &format!("/repos/o/demo/releases/{id}"), Some(change)).0, 200);
    let (before, tags) = (latest(), demo.git(&["ls-remote", "--tags", "origin"]));
    assert_eq!(before, "v1.3.1");
    demo.ok(&["backfill", "--create", "--dry-run"]);
    assert!(!page("v1.3.0")["body"].as_str().unwrap().contains("add a thing"));
    let done = demo.ok(&["backfill", "--create"]);
    assert!(done.contains("make the page of v1.2.0") && done.contains("write the notes of v1.3.0"), "{done}");
    let described = page("v1.3.0");
    assert!(described["body"].as_str().unwrap().contains("add a thing"), "{described}");
    assert_eq!(
        (&described["name"], &described["prerelease"], &described["draft"], &described["id"]),
        (&json!("A title"), &json!(true), &json!(false), &id)
    );
    let made = page("v1.2.0");
    assert!(made["draft"] == false && made["prerelease"] == false && made["body"].as_str().unwrap().contains("- start"), "{made}");
    assert_eq!((latest(), demo.git(&["ls-remote", "--tags", "origin"])), (before, tags));
    let again = demo.ok(&["backfill", "--create"]);
    assert!(again.starts_with("Nothing to do."), "{again}");
}

/// Proposes a release on a real server, and brings the proposal up to date.
fn proposes(forge: &Forge, program: &str) {
    forge.repository("proposed");
    let mut demo = Demo::on_server(&forge.url, "o/proposed", &forge.token);
    demo.environment.push((if program == "gitea" { "GITEA_TOKEN" } else { "FORGEJO_TOKEN" }, forge.token.clone()));
    let demo =
        demo.start(&format!("[forge]\nkind = '{program}'\nurl = '{}'\n[commit]\nmode = 'pull-request'\nlabels = ['release']\n", forge.url));
    forge.notices("proposed");
    // Anyone can give a branch of their fork the name that the release's has.
    forge.stranger("proposed", "sendforth/release");
    for _ in 0..2 {
        demo.plan();
        demo.step("release");
        demo.git(&["reset", "--quiet", "--hard"]);
        demo.commit("fix: more", &[("src/more.rs", "")]);
        demo.git(&["push", "--quiet", "origin", "main"]);
    }
    let pulls = forge.get("/repos/o/proposed/pulls?state=open");
    let (theirs, own): (Vec<&Value>, Vec<&Value>) = pulls.as_array().unwrap().iter().partition(|pull| pull["user"]["login"] == "stranger");
    let ([pull], [stranger]) = (own.as_slice(), theirs.as_slice()) else { panic!("{pulls}") };
    assert_eq!((&stranger["title"], &stranger["labels"]), (&json!("Not yours"), &json!([])));
    assert_eq!((&pull["title"], &pull["labels"][0]["name"]), (&json!("chore(release): 1.3.0"), &json!("release")));
    assert!(pull["body"].as_str().unwrap().contains("more"));
    let kind = if program == "gitea" { ForgeKind::Gitea } else { ForgeKind::Forgejo };
    withdraws(kind, &forge.url, "o/proposed", &forge.token);
}

/// Closes the one proposal of a release, as `update` does with those that nothing asks for any more.
fn withdraws(kind: ForgeKind, server: &str, path: &str, token: &str) {
    let settings = ForgeSettings { kind: Some(kind), url: Some(server.to_owned()) };
    let forge = open_as(kind, &format!("{server}/{path}"), &settings, Some(token.to_owned())).unwrap();
    let open = forge.proposals("sendforth/").unwrap();
    let [proposed] = open.as_slice() else { panic!("{open:?}") };
    assert!(proposed.branch == "sendforth/release" && proposed.body.contains("add a thing"), "{proposed:?}");
    assert_eq!((forge.proposals("other/").unwrap().len(), forge.declined("sendforth/release").unwrap().len()), (0, 0));
    forge.withdraw(proposed.number, "Nothing is left to do here.").unwrap();
    assert_eq!(forge.proposals("sendforth/").unwrap(), []);
    assert_eq!(forge.declined("sendforth/release").unwrap(), std::slice::from_ref(&proposed.body));
}

#[test]
fn a_release_is_proposed_on_gitlab() {
    let (demo, gitlab) = on_gitlab("[commit]\nmode = 'pull-request'\ndraft = true\nlabels = ['release']\n");
    // Anyone can give a branch of their fork the name that the release's has.
    let stranger = json!({
        "iid": 9, "title": "Not yours", "web_url": "", "state": "opened", "source_branch": "sendforth/release", "target_branch": "main",
        "source_project_id": 2, "target_project_id": 1, "description": "", "labels": [],
    });
    gitlab.state().requests.push(stranger.clone());
    demo.plan();
    demo.step("release");
    demo.step("release");
    {
        let state = gitlab.state();
        let [theirs, request] = state.requests.as_slice() else { panic!("{:?}", state.requests) };
        assert_eq!(*theirs, stranger);
        assert_eq!((&request["title"], &request["labels"]), (&json!("Draft: chore(release): 1.3.0"), &json!(["release"])));
        assert_eq!(state.releases, Vec::<Value>::new());
    }
    withdraws(ForgeKind::Gitlab, &gitlab.url, "g/s/demo", "person");
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn gitea_takes_a_whole_release() {
    release_on(GITEA, false);
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn forgejo_takes_a_whole_release_from_one_of_its_own_jobs() {
    release_on(FORGEJO, true);
}
