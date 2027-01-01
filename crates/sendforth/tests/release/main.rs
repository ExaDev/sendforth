//! Whole releases, made by the program on real repositories with a stand-in for GitHub.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "a failed step in a fixture is a failed test"
)]

mod announcing;
mod backfilling;
mod building;
mod channels;
mod containers;
mod delivering;
mod forges;
mod forks;
mod galaxy;
mod github;
mod gitlab;
mod imaging;
mod installing;
mod libraries;
mod listing;
mod plugins;
mod publishing;
mod registries;
mod scripting;
mod signing;
mod stores;
mod tapping;
mod templates;
mod tracking;
mod updating;
mod versioning;

use base64::Engine as _;
use github::GitHub;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// A repository cloned from `o/demo`, which git finds in a directory while it believes to talk to github.com.
struct Demo {
    directory: TempDir,
    /// The path of the remote on its server.
    remote: String,
    github: GitHub,
    /// More variables for the commands.
    environment: Vec<(&'static str, String)>,
}

const LOCK: &str = "version = 4\n\n[[package]]\nname = \"demo\"\nversion = \"1.2.0\"\n";
const MANIFEST: &str =
    "[package]\nname = \"demo\"\nversion = \"1.2.0\"\nedition = \"2021\"\ndescription = \"A demo.\"\nlicense = \"MIT\"\n";

impl Demo {
    fn new() -> Self {
        Self::on("https://github.com", "o/demo")
    }

    /// A clone of `remote` on `server`, whose repositories git finds in a directory.
    fn on(server: &str, remote: &str) -> Self {
        let demo = Self::cloned(server, remote);
        let bare = demo.bare(remote);
        demo.github.state().repository = Some(bare);
        demo
    }

    /// A clone of `remote` on a server that runs, and which takes this token.
    fn on_server(server: &str, remote: &str, token: &str) -> Self {
        let mut demo = Self::cloned("https://unused.example.com", remote);
        demo.git(&["remote", "set-url", "origin", &format!("{server}/{remote}.git")]);
        let credential = base64::engine::general_purpose::STANDARD.encode(format!("o:{token}"));
        let header = format!("authorization: basic {credential}");
        demo.git_in(demo.directory.path(), &["config", "--global", &format!("http.{server}/.extraheader"), &header]);
        // Where `there` looks, which for these is the server itself.
        demo.remote = format!("{server}/{remote}.git");
        demo
    }

    fn cloned(server: &str, remote: &str) -> Self {
        let demo =
            Self { directory: tempfile::tempdir().unwrap(), remote: remote.to_owned(), github: GitHub::start(), environment: Vec::new() };
        let remotes = demo.directory.path().join("remotes").display().to_string().replace('\\', "/");
        let settings = [
            "[user]\nname = T\nemail = t@example.com\n",
            "[init]\ndefaultBranch = main\n[core]\nautocrlf = false\n[commit]\ngpgSign = false\n[tag]\ngpgSign = false\n",
            &format!("[url \"file://{}{remotes}/\"]\ninsteadOf = {server}/\n", if remotes.starts_with('/') { "" } else { "/" }),
        ];
        std::fs::write(demo.directory.path().join("gitconfig"), settings.concat()).unwrap();
        std::fs::create_dir(demo.path()).unwrap();
        demo.git(&["init", "--quiet"]);
        demo.git(&["remote", "add", "origin", &format!("{server}/{remote}.git")]);
        demo
    }

    /// A crate released at 1.2.0, with a feature since that closes issue 3.
    fn released(configuration: &str) -> Self {
        Self::new().start(configuration)
    }

    /// The same history in this repository.
    fn start(self, configuration: &str) -> Self {
        let demo = self;
        demo.commit(
            "feat: start",
            &[
                ("Cargo.toml", MANIFEST),
                ("Cargo.lock", LOCK),
                ("src/main.rs", "fn main() {\n    println!(\"demo {}\", env!(\"CARGO_PKG_VERSION\"));\n}\n"),
                ("LICENSE", "MIT\n"),
                (".gitignore", "/target\n/dist\n/plan.json\n"),
                ("sendforth.toml", configuration),
            ],
        );
        demo.git(&["tag", "v1.2.0"]);
        demo.commit("feat: add a thing (#3)", &[("src/thing.rs", "")]);
        demo.git(&["push", "--quiet", "origin", "main", "v1.2.0"]);
        demo.github
            .state()
            .issues
            .push(json!({"number": 3, "title": "A thing", "html_url": "", "state": "closed", "comments": [], "labels": []}));
        demo
    }

    /// Makes an empty repository on the stand-in for github.com, and returns its directory.
    fn remote(&self, name: &str) -> PathBuf {
        self.bare(&format!("o/{name}"))
    }

    fn bare(&self, remote: &str) -> PathBuf {
        let path = self.directory.path().join("remotes").join(format!("{remote}.git"));
        std::fs::create_dir_all(&path).unwrap();
        self.git_in(&path, &["init", "--quiet", "--bare"]);
        path
    }

    fn path(&self) -> PathBuf {
        self.directory.path().join("demo")
    }

    fn command(&self, program: &str, directory: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(directory).env("GIT_CONFIG_GLOBAL", self.directory.path().join("gitconfig")).env("GIT_CONFIG_NOSYSTEM", "1");
        // The job that runs the tests has a branch, a server and an identity of its own, which are not those of the job under test.
        let of_the_job =
            |name: &OsStr| name.to_str().is_some_and(|name| ["GITHUB_", "GITLAB_", "CI_"].iter().any(|prefix| name.starts_with(prefix)));
        for name in std::env::vars_os().map(|(name, _)| name).filter(|name| of_the_job(name)) {
            command.env_remove(name);
        }
        // PowerShell 7 sets `PSModulePath`, and the older one then loads modules that it cannot use.
        for name in ["CI", "GH_TOKEN", "SENDFORTH_TAP_TOKEN", "SIGSTORE_ID_TOKEN", "PSModulePath"] {
            command.env_remove(name);
        }
        command.env("GITHUB_API_URL", &self.github.url).env("GITHUB_TOKEN", "t0ken").envs(self.environment.iter().cloned());
        command
    }

    fn git_in(&self, directory: &Path, arguments: &[&str]) -> String {
        let output = self.command("git", directory).args(arguments).output().unwrap();
        assert!(output.status.success(), "git {arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn git(&self, arguments: &[&str]) -> String {
        self.git_in(&self.path(), arguments)
    }

    /// Runs git in the remote repository.
    fn there(&self, arguments: &[&str]) -> String {
        self.git_in(&self.directory.path().join("remotes").join(format!("{}.git", self.remote)), arguments)
    }

    fn commit(&self, message: &str, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = self.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            self.git(&["add", "--", name]);
        }
        self.git(&["commit", "--quiet", "--allow-empty", "--message", message]);
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_sendforth"), &self.path()).args(arguments).output().unwrap()
    }

    fn ok(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert!(output.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn error(&self, arguments: &[&str]) -> String {
        let output = self.run(arguments);
        assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stdout));
        String::from_utf8(output.stderr).unwrap()
    }

    /// Runs a step of the plan.
    fn step(&self, name: &str) -> String {
        self.ok(&[name, "--plan", "plan.json"])
    }

    fn plan(&self) -> Value {
        self.ok(&["plan", "--output", "plan.json"]);
        serde_json::from_str(&std::fs::read_to_string(self.path().join("plan.json")).unwrap()).unwrap()
    }

    /// Puts another text in the place of one in the plan file.
    fn replace_in_plan(&self, old: &str, new: &str) {
        let file = self.path().join("plan.json");
        let plan = std::fs::read_to_string(&file).unwrap();
        assert!(plan.contains(old));
        std::fs::write(file, plan.replace(old, new)).unwrap();
    }

    /// A clean checkout of the remote's branch, as the next CI job has it. The plan stays.
    fn sync(&self) {
        self.git(&["fetch", "--quiet", "--tags", "--force", "origin"]);
        self.git(&["reset", "--quiet", "--hard", "origin/main"]);
    }
}

/// Runs a command that has to succeed, and returns what it prints.
fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The target this test runs on.
fn host() -> String {
    let output = Command::new("rustc").arg("-vV").output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().find_map(|line| line.strip_prefix("host: ")).unwrap().to_owned()
}

#[test]
fn a_release_goes_from_plan_to_tap_and_a_second_run_changes_nothing() {
    let target = host();
    let (tap, tap_file) = if cfg!(windows) { ("scoop", "bucket/demo.json") } else { ("formula", "Formula/demo.rb") };
    let demo = Demo::released(&format!(
        "[build.demo]\ntargets = ['{target}']\n[build.demo.archive]\nfiles = ['LICENSE']\n[release]\nchecksums = 'both'\ncomment = true\nlabels = ['released']\nfailure_issue = true\n[taps.{tap}.demo]\n[taps.{tap}.demo.listing]\nrepository = 'o/tap'\n"
    ));
    let tap = demo.remote("tap");
    let seed = demo.git_in(&tap, &["commit-tree", "-m", "start", "4b825dc642cb6eb9a060e54bf8d69288fbee4904"]);
    demo.git_in(&tap, &["update-ref", "refs/heads/main", &seed]);
    let plan = demo.plan();
    assert_eq!(plan["jobs"][0]["target"], target.as_str());

    let archive = format!("demo-v1.3.0-{target}.{}", if cfg!(windows) { "zip" } else { "tar.gz" });
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    assert!(demo.path().join("dist").join(&archive).is_file());
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    assert_eq!(demo.there(&["rev-parse", "v1.3.0^{commit}"]), plan["head"].as_str().unwrap());
    assert_eq!(demo.github.release("v1.3.0")["draft"], true);
    // Without its files the release stays a draft, and nothing points users at it.
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains(&archive));
    assert!(demo.error(&["tap", "--plan", "plan.json"]).contains("is not public"));
    assert_eq!(demo.github.state().issues.iter().filter(|issue| issue["state"] == "open").count(), 1);

    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    demo.step("tap");
    let release = demo.github.release("v1.3.0");
    assert_eq!((&release["draft"], &release["make_latest"]), (&json!(false), &json!("true")));
    assert!(release["body"].as_str().unwrap().contains("add a thing"));
    assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS".to_owned(), archive.clone(), format!("{archive}.sha256")]);
    let sums = String::from_utf8(demo.github.file("v1.3.0", "SHA256SUMS")).unwrap();
    assert_eq!(sums.as_bytes(), demo.github.file("v1.3.0", &format!("{archive}.sha256")));
    let digest = sums.split(' ').next().unwrap();
    let written = demo.git_in(&tap, &["show", &format!("main:{tap_file}")]);
    assert!(written.contains(digest) && written.contains(&format!("releases/download/v1.3.0/{archive}")), "{written}");
    {
        let state = demo.github.state();
        assert_eq!(
            (state.issues[0]["comments"].as_array().unwrap().len(), &state.issues[0]["labels"]),
            (1, &json!([{"name": "released"}]))
        );
        assert!(state.issues.iter().all(|issue| issue["state"] == "closed"), "the failure issue is closed by the release that works");
    }

    // The program in the archive has the new version.
    let unpacked = demo.directory.path().join("unpacked");
    std::fs::create_dir(&unpacked).unwrap();
    std::fs::write(unpacked.join(&archive), demo.github.file("v1.3.0", &archive)).unwrap();
    // The bsdtar of macOS and Windows reads zip files too.
    assert!(Command::new("tar").current_dir(&unpacked).args(["-xf", &archive]).status().unwrap().success());
    let inside = unpacked.join(format!("demo-v1.3.0-{target}"));
    assert!(inside.join("LICENSE").is_file());
    assert_eq!(Command::new(inside.join("demo")).output().unwrap().stdout.trim_ascii(), b"demo 1.3.0");

    let before = (demo.there(&["for-each-ref"]), demo.git_in(&tap, &["for-each-ref"]), demo.github.release("v1.3.0"));
    demo.github.state().changes.clear();
    for arguments in [
        &["release", "--plan", "plan.json"][..],
        &["upload", "--plan", "plan.json", "dist"],
        &["finalise", "--plan", "plan.json"],
        &["tap", "--plan", "plan.json"],
    ] {
        demo.ok(arguments);
    }
    assert_eq!(before, (demo.there(&["for-each-ref"]), demo.git_in(&tap, &["for-each-ref"]), demo.github.release("v1.3.0")));
    let labelled = "POST /repos/o/demo/issues/3/labels";
    assert!(demo.github.state().changes.iter().all(|change| change == labelled), "{:?}", demo.github.state().changes);
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn a_target_can_have_programs_of_its_own_from_any_package_of_the_workspace() {
    let target = host();
    let demo = Demo::new();
    let manifest = |name: &str| MANIFEST.replace("\"demo\"", &format!("\"{name}\""));
    let lock = format!("{LOCK}\n[[package]]\nname = \"demo-helper\"\nversion = \"1.2.0\"\n");
    let configuration = format!(
        "[groups.all]\nmode = 'fixed'\nmembers = ['*']\ntag = 'v{{version}}'\n[build.demo]\ntargets = [{{target = '{target}', binaries = ['demo', 'demo-helper']}}, 'aarch64-pc-windows-msvc']\n[build.demo.linux]\nformats = ['deb']\nmaintainer = 'T <t@example.com>'\nlocations = {{demo-helper = '/usr/libexec/demo-helper'}}\n"
    );
    demo.commit(
        "feat: start",
        &[
            ("Cargo.toml", "[workspace]\nresolver = '2'\nmembers = ['demo', 'helper']\n"),
            ("Cargo.lock", &lock),
            ("demo/Cargo.toml", &manifest("demo")),
            ("demo/src/main.rs", "fn main() {}\n"),
            ("helper/Cargo.toml", &manifest("demo-helper")),
            ("helper/src/main.rs", "fn main() {\n    println!(\"helps\");\n}\n"),
            ("sendforth.toml", &configuration),
        ],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    let dist = demo.path().join("dist");
    let stem = format!("demo-v1.2.0-{target}");
    let archive = format!("{stem}.{}", if cfg!(windows) { "zip" } else { "tar.gz" });
    // A later run of the same commit packs the same programs into the same file.
    let first = std::fs::read(dist.join(&archive)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    assert!(std::fs::read(dist.join(&archive)).unwrap() == first, "{archive} differs");
    assert!(Command::new("tar").current_dir(&dist).args(["-xf", &archive]).status().unwrap().success());
    assert_eq!(Command::new(dist.join(stem).join("demo-helper")).output().unwrap().stdout.trim_ascii(), b"helps");
    if cfg!(target_os = "linux") {
        let package = std::fs::read_dir(&dist).unwrap().map(|entry| entry.unwrap().path());
        let package = package.into_iter().find(|path| path.extension().is_some_and(|kind| kind == "deb")).unwrap();
        let output = Command::new("dpkg-deb").arg("--contents").arg(package).output().unwrap();
        let listed = String::from_utf8(output.stdout).unwrap();
        assert!(listed.contains(" usr/bin/demo\n") && listed.contains(" usr/libexec/demo-helper\n"), "{listed}");
    }
}

#[test]
fn go_programs_are_built_from_the_same_list_of_targets() {
    let target = host();
    let demo = Demo::new();
    let program = |name: &str| {
        format!("package main\n\nimport \"fmt\"\n\nvar version = \"none\"\n\nfunc main() {{ fmt.Println(\"{name} \" + version) }}\n")
    };
    demo.commit(
        "feat: start",
        &[
            ("go.mod", "module example.com/o/demo\n\ngo 1.21\n"),
            ("cmd/demo/main.go", &program("demo")),
            ("cmd/democtl/main.go", &program("democtl")),
            (
                "sendforth.toml",
                &format!(
                    "[build.demo]\nkind = 'go'\nbinaries = ['demo', 'democtl']\ntargets = ['{target}', 'universal-apple-darwin']\narguments = ['-ldflags=-X main.version={{version}}']\n"
                ),
            ),
        ],
    );
    demo.git(&["push", "--quiet", "origin", "main"]);
    assert_eq!(demo.plan()["releases"][0]["tag"], "v0.1.0");
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.ok(&["build", "--plan", "plan.json", "--target", "universal-apple-darwin"]);
    let dist = demo.path().join("dist");
    for built in ["universal-apple-darwin", &target] {
        let archive = format!("demo-v0.1.0-{built}.{}", if built.contains("windows") { "zip" } else { "tar.gz" });
        assert!(Command::new("tar").current_dir(&dist).args(["-xf", &archive]).status().unwrap().success());
    }
    for name in ["demo", "democtl"] {
        let run = Command::new(dist.join(format!("demo-v0.1.0-{target}")).join(name)).output().unwrap();
        assert_eq!(run.stdout.trim_ascii(), format!("{name} 0.1.0").as_bytes());
        // The first bytes of a file that holds a program for each of two processors.
        let universal = std::fs::read(dist.join("demo-v0.1.0-universal-apple-darwin").join(name)).unwrap();
        assert_eq!(universal[..8], [0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2]);
    }
}

#[test]
fn a_dry_run_of_every_step_changes_nothing() {
    let target = host();
    let demo = Demo::released(&format!("[build.demo]\ntargets = ['{target}']\n[commit]\nmode = 'commit'\n[changelog]\n"));
    demo.plan();
    let before = (demo.there(&["for-each-ref"]), demo.git(&["status", "--porcelain"]));
    assert!(demo.ok(&["prepare", "--plan", "plan.json", "--dry-run"]).contains("would write the new versions into Cargo.toml"));
    assert!(demo.ok(&["build", "--plan", "plan.json", "--target", &target, "--dry-run"]).contains("would compile"));
    assert!(demo.ok(&["release", "--plan", "plan.json", "--dry-run"]).contains("would push the tags v1.3.0"));
    demo.ok(&["finalise", "--plan", "plan.json", "--dry-run"]);
    demo.ok(&["tap", "--plan", "plan.json", "--dry-run"]);
    assert_eq!(before, (demo.there(&["for-each-ref"]), demo.git(&["status", "--porcelain"])));
    assert_eq!(demo.github.state().changes, Vec::<String>::new());
    assert!(!demo.path().join("dist").exists());
}

#[test]
fn the_release_commit_and_its_tag_arrive_together() {
    let demo = Demo::released(
        "[commit]\nmode = 'commit'\nfiles = ['bundle.js']\n[changelog]\n[hooks]\nprepared = ['echo built > bundle.js']\nbefore_commit = ['echo formatted >> CHANGELOG.md']\n",
    );
    demo.plan();
    demo.step("prepare");
    demo.step("release");
    let tip = demo.there(&["rev-parse", "main"]);
    assert_eq!(demo.there(&["rev-parse", "v1.3.0^{commit}"]), tip);
    assert_eq!(demo.there(&["log", "-1", "--format=%s", "main"]), "chore(release): 1.3.0 [skip ci]");
    assert_eq!(demo.there(&["diff", "--name-only", "main~1", "main"]), "CHANGELOG.md\nCargo.lock\nCargo.toml\nbundle.js");
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    assert!(changelog.starts_with("# Changelog\n") && changelog.contains("add a thing") && changelog.contains("formatted"), "{changelog}");
    // The same plan again finds its tag, which is on a commit made from the planned one.
    assert!(demo.step("release").contains("already done: push the tag v1.3.0"));
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
}

#[test]
fn a_branch_that_moved_stops_the_release_before_and_during_the_push() {
    for mode in ["tag-only", "commit"] {
        // The hook runs after the first check, so the push itself has to notice.
        let demo = Demo::released(&format!("[commit]\nmode = '{mode}'\n[hooks]\nbefore_tag = ['git push --quiet origin newer:main']\n"));
        demo.plan();
        demo.git(&["switch", "--quiet", "--create", "newer"]);
        demo.commit("fix: meanwhile", &[("src/meanwhile.rs", "")]);
        demo.git(&["switch", "--quiet", "main"]);
        demo.error(&["release", "--plan", "plan.json"]);
        assert_eq!(demo.there(&["tag", "--list"]), "v1.2.0", "{mode}");
        assert_eq!(demo.there(&["log", "-1", "--format=%s", "main"]), "fix: meanwhile");
        demo.git(&["reset", "--quiet", "--hard"]);
        assert!(demo.error(&["release", "--plan", "plan.json"]).contains("the branch main has moved"));
        assert_eq!(demo.github.state().releases, Vec::<Value>::new());
    }
}

#[test]
fn a_tag_that_is_not_this_release_is_never_taken_for_it() {
    let demo = Demo::released("");
    demo.plan();
    demo.git(&["push", "--quiet", "origin", "v1.2.0^{commit}:refs/tags/v1.3.0"]);
    assert!(demo.error(&["release", "--plan", "plan.json"]).contains("the tag v1.3.0 exists and is not this release"));
}

/// Two packages, both with a change since their release.
fn two(configuration: &str) -> Demo {
    let demo = Demo::new();
    let manifest = |name: &str| format!("{{\n  \"name\": \"{name}\",\n  \"version\": \"1.0.0\"\n}}\n");
    demo.commit(
        "feat: start",
        &[
            ("a/package.json", &manifest("a")),
            ("b/package.json", &manifest("b")),
            ("sendforth.toml", configuration),
            (".gitignore", "/plan.json\n"),
        ],
    );
    demo.git(&["tag", "a-v1.0.0"]);
    demo.git(&["tag", "b-v1.0.0"]);
    demo.commit("feat: one", &[("a/x.js", "")]);
    demo.commit("fix: two", &[("b/x.js", "")]);
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    demo
}

#[test]
fn a_run_can_make_one_commit_for_each_package() {
    let demo = two("[commit]\nmode = 'commit'\nper = 'package'\n[changelog]\n");
    demo.plan();
    demo.step("release");
    assert_eq!(demo.there(&["log", "-2", "--format=%s", "main"]), "chore(release): b 1.0.1 [skip ci]\nchore(release): a 1.1.0 [skip ci]");
    assert_eq!(demo.there(&["diff", "--name-only", "main~1", "main"]), "b/CHANGELOG.md\nb/package.json");
    assert_eq!(demo.there(&["rev-parse", "a-v1.1.0^{commit}"]), demo.there(&["rev-parse", "main~1"]));
    assert_eq!(demo.there(&["rev-parse", "b-v1.0.1^{commit}"]), demo.there(&["rev-parse", "main"]));
    let latest: Vec<Value> = demo.github.state().releases.iter().map(|release| release["tag_name"].clone()).collect();
    assert_eq!(latest, [json!("b-v1.0.1"), json!("a-v1.1.0")]);
}

#[test]
fn a_plan_whose_tags_exist_in_part_is_made_again() {
    let demo = two("");
    demo.plan();
    demo.git(&["push", "--quiet", "origin", "main:refs/tags/a-v1.1.0"]);
    assert!(demo.error(&["release", "--plan", "plan.json"]).contains("run `sendforth plan` again"));
    demo.sync();
    let plan = demo.plan();
    assert_eq!((plan["releases"].as_array().unwrap().len(), &plan["releases"][0]["tag"]), (1, &json!("b-v1.0.1")));
}

#[test]
fn a_detached_release_leaves_the_branch_alone() {
    let demo = Demo::released("[commit]\nmode = 'detached'\n");
    let head = demo.plan()["head"].clone();
    demo.step("release");
    assert_eq!(demo.there(&["rev-parse", "main"]), head.as_str().unwrap());
    assert_eq!(demo.there(&["rev-parse", "v1.3.0~1"]), head.as_str().unwrap());
    assert!(demo.there(&["show", "v1.3.0:Cargo.toml"]).contains("1.3.0"));
    demo.commit("fix: next", &[("src/next.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    assert_eq!(demo.plan()["releases"][0]["version"], "1.3.1");
}

#[test]
fn a_release_can_wait_for_its_pull_request_to_merge() {
    let demo = Demo::released("[commit]\nmode = 'pull-request'\nlabels = ['release']\n[changelog]\n[taps.formula.demo]\n");
    let before = demo.there(&["rev-parse", "main"]);
    assert_eq!(demo.plan()["proposed"], true);
    demo.step("release");
    assert_eq!((demo.there(&["rev-parse", "main"]), demo.there(&["tag", "--list"])), (before, "v1.2.0".to_owned()));
    // The workflow goes on with the other steps, and nothing is there for them to do yet.
    let changes = demo.github.state().changes.len();
    demo.ok(&["upload", "--plan", "plan.json", "LICENSE"]);
    demo.step("finalise");
    demo.step("tap");
    assert_eq!(demo.github.state().changes.len(), changes);
    {
        let state = demo.github.state();
        assert_eq!(
            (state.pulls.len(), &state.pulls[0]["title"], &state.pulls[0]["head"]),
            (1, &json!("chore(release): 1.3.0"), &json!("sendforth/release"))
        );
        assert!(state.pulls[0]["body"].as_str().unwrap().contains("add a thing"));
        assert_eq!(state.releases.len(), 0);
    }
    // More work arrives, and the same pull request follows it.
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.commit("feat!: change it", &[("src/more.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    assert_eq!(demo.github.state().pulls.iter().map(|pull| pull["title"].clone()).collect::<Vec<_>>(), [json!("chore(release): 2.0.0")]);
    // It merges, and the next run tags the merged commit.
    demo.there(&["update-ref", "refs/heads/main", "refs/heads/sendforth/release"]);
    demo.sync();
    let plan = demo.plan();
    assert_eq!(plan["proposed"], Value::Null);
    demo.step("release");
    assert_eq!(demo.there(&["rev-parse", "v2.0.0^{commit}"]), plan["head"].as_str().unwrap());
    assert_eq!(demo.github.state().releases.len(), 1);
}

#[test]
fn a_human_commit_on_the_release_pull_request_branch_is_preserved() {
    let demo = Demo::released("[commit]\nmode = 'pull-request'\ndraft = true\n[changelog]\n");
    demo.plan();
    demo.step("release");
    assert_eq!(demo.github.state().pulls[0]["draft"], json!(true));
    let original_tip = demo.there(&["rev-parse", "refs/heads/sendforth/release"]);
    // Simulate a human committing directly on top of the open release PR branch.
    let tree = demo.there(&["rev-parse", "refs/heads/sendforth/release^{tree}"]);
    let human = demo.there(&["commit-tree", &tree, "-p", &original_tip, "-m", "docs: tweak release notes"]);
    demo.there(&["update-ref", "refs/heads/sendforth/release", &human]);

    demo.git(&["reset", "--quiet", "--hard"]);
    demo.commit("feat!: breaking change", &[("src/breaking.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let plan = demo.plan();
    let short = &plan["head"].as_str().unwrap()[..7];
    let fresh = format!("sendforth/release-{short}");
    demo.step("release");

    assert_eq!(demo.there(&["rev-parse", "refs/heads/sendforth/release"]), human);
    let state = demo.github.state();
    assert_eq!(state.pulls.len(), 2);
    assert_eq!((&state.pulls[0]["state"], &state.pulls[0]["head"]), (&json!("closed"), &json!("sendforth/release")));
    let comment = state.pulls[0]["comments"][0]["body"].as_str().unwrap();
    assert!(comment.contains("sendforth/release") && comment.contains(&fresh), "{comment}");
    assert_eq!(
        (&state.pulls[1]["state"], &state.pulls[1]["head"], &state.pulls[1]["title"], &state.pulls[1]["draft"]),
        (&json!("open"), &json!(fresh), &json!("chore(release): 2.0.0"), &json!(true))
    );
}

#[test]
fn a_failure_runs_its_hooks_and_is_reported_once_per_cause() {
    let demo =
        Demo::released("[release]\nfailure_issue = true\n[hooks]\nbefore_tag = ['exit 3']\nfailed = ['git config demo.failed yes']\n");
    demo.plan();
    for _ in 0..2 {
        assert!(demo.error(&["release", "--plan", "plan.json"]).contains("`exit 3` failed"));
    }
    assert_eq!(demo.git(&["config", "demo.failed"]), "yes");
    let state = demo.github.state();
    let open: Vec<&Value> = state.issues.iter().filter(|issue| issue["state"] == "open").collect();
    assert_eq!((open.len(), open[0]["title"].as_str()), (1, Some("The release is failing")));
    assert_eq!((state.releases.len(), demo.there(&["tag", "--list"]).as_str()), (0, "v1.2.0"));
}

#[test]
fn a_release_has_the_title_files_and_hook_that_its_settings_ask_for() {
    let version = if cfg!(windows) { "%SENDFORTH_VERSION%" } else { "$SENDFORTH_VERSION" };
    for draft in [true, false] {
        let demo = Demo::released(&format!(
            "[release]\ndraft = {draft}\ntitle = 'Demo {{version}}'\nassets = ['docs/*.txt']\n[hooks]\nreleased = ['git config demo.released {version}']\n"
        ));
        demo.commit("docs: explain", &[("docs/guide.txt", "one"), ("docs/plan.md", "")]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo.plan();
        demo.step("release");
        let release = demo.github.release("v1.3.0");
        assert_eq!((&release["draft"], &release["name"]), (&json!(draft), &json!("Demo 1.3.0")));
        demo.step("finalise");
        assert_eq!(demo.github.release("v1.3.0")["draft"], false);
        assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS", "guide.txt"]);
        assert_eq!(demo.git(&["config", "demo.released"]), "1.3.0");
    }
}

#[test]
fn without_release_pages_no_hook_says_that_a_release_is_out_before_its_tag_is() {
    let demo = Demo::released(
        "[release]\nenabled = false\n[hooks]\nbefore_tag = ['git config --get demo.ready']\nreleased = ['git config demo.released yes']\n",
    );
    let is_told = || !demo.git(&["config", "--default", "", "--get", "demo.released"]).is_empty();
    demo.plan();
    demo.error(&["release", "--plan", "plan.json"]);
    demo.ok(&["finalise", "--plan", "plan.json", "--dry-run"]);
    let error = demo.error(&["finalise", "--plan", "plan.json"]);
    assert!(error.contains("the tag v1.3.0 is not on the remote; `sendforth release` makes it"), "{error}");
    assert!(!is_told());

    // A tag of that name which something else made is no release of this plan.
    demo.git(&["push", "--quiet", "origin", "v1.2.0^{commit}:refs/tags/v1.3.0"]);
    let error = demo.error(&["finalise", "--plan", "plan.json"]);
    assert!(error.contains("the tag v1.3.0 exists and is not this release"), "{error}");
    assert!(!is_told());
    demo.git(&["push", "--quiet", "origin", ":refs/tags/v1.3.0"]);

    demo.git(&["config", "demo.ready", "yes"]);
    demo.step("release");
    demo.step("finalise");
    assert!(is_told() && demo.github.state().releases.is_empty());
}

#[test]
fn an_actions_major_tag_moves_forward_and_never_back() {
    let demo = Demo::new();
    demo.commit(
        "feat: start",
        &[
            ("action.yml", "name: x\nruns: {using: composite, steps: []}\n"),
            ("sendforth.toml", "[release]\nmoving_tags = ['major', 'minor']\n"),
            (".gitignore", "/plan*.json\n"),
        ],
    );
    demo.git(&["tag", "v1.0.0"]);
    demo.git(&["tag", "v1"]);
    demo.commit("feat: more", &[("run.sh", "")]);
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    demo.plan();
    std::fs::copy(demo.path().join("plan.json"), demo.path().join("plan-old.json")).unwrap();
    demo.step("release");
    demo.step("finalise");
    let first = demo.there(&["rev-parse", "v1.1.0^{commit}"]);
    assert_eq!((demo.there(&["rev-parse", "v1^{commit}"]), demo.there(&["rev-parse", "v1.1^{commit}"])), (first.clone(), first.clone()));
    let page = demo.github.release("v1");
    assert_eq!((&page["make_latest"], &page["draft"]), (&json!("false"), &json!(false)));

    demo.commit("feat: yet more", &[("run.sh", "true")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.git(&["fetch", "--quiet", "--tags", "--force", "origin"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    let second = demo.there(&["rev-parse", "v1.2.0^{commit}"]);
    // The older plan is finished again, and its major tag stays where the newer release put it.
    demo.ok(&["finalise", "--plan", "plan-old.json"]);
    assert_eq!((demo.there(&["rev-parse", "v1^{commit}"]), demo.there(&["rev-parse", "v1.1^{commit}"])), (second, first));
    assert!(demo.github.release("v1")["name"].as_str().unwrap().contains("v1.2.0"));
}

#[test]
fn the_plan_sets_the_outputs_of_a_workflow_step() {
    let target = host();
    let demo = Demo::released(&format!("[build.demo]\ntargets = [{{target = '{target}', runner = 'own'}}]\n"));
    let file = demo.directory.path().join("outputs");
    let outputs = |directory: &Path| {
        std::fs::write(&file, "").unwrap();
        let mut command = demo.command(env!("CARGO_BIN_EXE_sendforth"), directory);
        assert!(command.args(["plan", "--github-output"]).env("GITHUB_OUTPUT", &file).output().unwrap().status.success());
        std::fs::read_to_string(&file).unwrap()
    };
    let matrix = json!({"include": [{"build": "demo", "target": target, "runner": "own"}]});
    assert_eq!(
        outputs(&demo.path()),
        format!("release=true\nbuild=true\npublish=false\npromote=false\nmatrix={matrix}\ntag=v1.3.0\nversion=1.3.0\n")
    );
    demo.git(&["tag", "v1.3.0"]);
    assert_eq!(outputs(&demo.path()), "release=false\nbuild=false\npublish=false\npromote=false\nmatrix={\"include\":[]}\n");
}

#[test]
fn the_tap_commit_of_an_earlier_release_does_not_stop_the_next() {
    for mode in ["tag-only", "commit", "detached"] {
        let demo = Demo::released(&format!("[commit]\nmode = '{mode}'\n[taps.formula.demo]\n"));
        demo.plan();
        demo.git(&["switch", "--quiet", "--create", "tap"]);
        demo.commit("chore(tap): demo 1.2.0 [skip ci]", &[("Formula/demo.rb", "class Demo < Formula\nend\n")]);
        demo.git(&["push", "--quiet", "origin", "tap:main"]);
        demo.git(&["switch", "--quiet", "main"]);
        demo.step("release");
        assert!(demo.there(&["show", "main:Formula/demo.rb"]).contains("class Demo"), "{mode}");
        demo.there(&["rev-parse", "v1.3.0"]);
        demo.sync();
        assert_eq!(demo.plan()["releases"], json!([]), "{mode}");
    }
}

#[test]
fn a_run_that_failed_after_its_tags_is_finished_by_the_next() {
    let target = host();
    for mode in ["tag-only", "commit", "detached"] {
        let demo = Demo::released(&format!("[build.demo]\ntargets = ['{target}']\n[commit]\nmode = '{mode}'\n"));
        let first = demo.plan();
        let head = first["head"].as_str().unwrap().to_owned();
        demo.step("release");
        demo.error(&["finalise", "--plan", "plan.json"]);
        // The same job runs again from the start, in a new checkout of the same commit.
        let again = || {
            demo.git(&["fetch", "--quiet", "--tags", "--force", "origin"]);
            demo.git(&["reset", "--quiet", "--hard", &head]);
            demo.plan()
        };
        let second = again();
        assert_eq!((&second["releases"], &second["jobs"]), (&first["releases"], &first["jobs"]), "{mode}");
        demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
        demo.git(&["reset", "--quiet", "--hard"]);
        let tags = demo.there(&["for-each-ref"]);
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
        demo.step("finalise");
        assert_eq!(demo.there(&["for-each-ref"]), tags);
        assert_eq!((&demo.github.release("v1.3.0")["draft"], demo.github.state().releases.len()), (&json!(false), 1));
        assert_eq!(again()["releases"], json!([]), "{mode}");
    }
}

#[test]
fn a_dry_run_leaves_a_drafts_files_alone() {
    let demo = Demo::released("");
    demo.plan();
    demo.step("release");
    let file = demo.directory.path().join("notes.txt");
    let file = file.to_str().unwrap();
    std::fs::write(file, "one").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", file]);
    std::fs::write(file, "two").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", "--dry-run", file]);
    assert_eq!(demo.github.file("v1.3.0", "notes.txt"), b"one");
    demo.ok(&["upload", "--plan", "plan.json", file]);
    assert_eq!(demo.github.file("v1.3.0", "notes.txt"), b"two");
}

#[test]
fn a_draft_keeps_the_archives_that_its_tag_was_made_with() {
    let target = "x86_64-unknown-linux-gnu";
    let demo = Demo::released(&format!("[build.demo]\ntargets = ['{target}']\n[release]\nchecksums = 'each'\n"));
    demo.plan();
    demo.step("release");
    let archive = format!("demo-v1.3.0-{target}.tar.gz");
    let dist = demo.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    std::fs::write(dist.join(&archive), "one").unwrap();
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    // The run starts again, and the compiler makes something else.
    std::fs::write(dist.join(&archive), "two").unwrap();
    std::fs::write(dist.join(format!("{archive}.sha256")), format!("{}  {archive}\n", "2".repeat(64))).unwrap();
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    assert_eq!(demo.github.file("v1.3.0", &archive), b"one");
    let sum = String::from_utf8(demo.github.file("v1.3.0", &format!("{archive}.sha256"))).unwrap();
    assert_eq!(sum, format!("7692c3ad3540bb803c020b3aee66cd8887123234ea0c6e7143c0add73ff431ed  {archive}\n"));
    demo.step("finalise");
}

#[test]
fn a_release_lacks_nothing_that_a_builds_own_command_made() {
    let target = host();
    let (make, copy) = if cfg!(windows) {
        ("echo x> \"%SENDFORTH_OUTPUT%\\data.txt\"", "copy \"%SENDFORTH_CHECKSUMS%\" plan.json.sums")
    } else {
        ("echo x > \"$SENDFORTH_OUTPUT/data.txt\"", "cp \"$SENDFORTH_CHECKSUMS\" plan.json.sums")
    };
    let demo = Demo::released(&format!(
        "[build.demo]\nkind = 'command'\nrun = ['{make}']\ntargets = ['{target}']\n[hooks]\nbefore_public = ['{copy}', 'exit 3']\n"
    ));
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    let record = format!("demo-{target}.files.json");
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains(&record));
    demo.ok(&["upload", "--plan", "plan.json", &format!("dist/{record}")]);
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("lacks data.txt"));
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    // The last hook can still stop it.
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("`exit 3` failed"));
    assert_eq!(demo.github.release("v1.3.0")["draft"], true);
    let listed = std::fs::read_to_string(demo.path().join("plan.json.sums")).unwrap();
    assert!(listed.ends_with("  data.txt\n") && listed.lines().count() == 1, "{listed}");
    let plan = std::fs::read_to_string(demo.path().join("plan.json")).unwrap();
    std::fs::write(demo.path().join("plan.json"), plan.replace("\"exit 3\"", "\"exit 0\"")).unwrap();
    demo.step("finalise");
    assert_eq!(demo.github.release("v1.3.0")["draft"], false);
    assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS", "data.txt"]);
    demo.step("finalise");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS", "data.txt"]);
}

#[test]
fn a_maintenance_branch_goes_on_from_its_own_releases() {
    let demo = Demo::released("[commit]\nmode = 'detached'\n");
    demo.git(&["switch", "--quiet", "--create", "1.2"]);
    demo.git(&["reset", "--quiet", "--hard", "v1.2.0"]);
    demo.commit("fix: old", &[("src/old.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "1.2"]);
    demo.git(&["switch", "--quiet", "main"]);
    demo.commit("feat!: change it", &[("src/new.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.github.release("v2.0.0")["make_latest"], "true");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.git(&["switch", "--quiet", "1.2"]);
    demo.git(&["fetch", "--quiet", "--tags", "origin"]);
    assert_eq!(demo.plan()["releases"][0]["version"], "1.2.1");
    demo.step("release");
    demo.step("finalise");
    // People who look for the newest release find the one from `main`.
    assert_eq!(demo.github.release("v1.2.1")["make_latest"], "false");
}

#[test]
fn a_program_that_no_registry_gets_has_a_release_all_the_same() {
    let demo = Demo::released("");
    demo.commit("chore: keep it off the registry", &[("Cargo.toml", &format!("{MANIFEST}publish = false\n"))]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.github.release("v1.3.0")["draft"], false);
}

#[test]
fn an_old_plan_does_not_take_a_newer_commits_tag_for_its_own() {
    for mode in ["tag-only", "commit", "detached"] {
        let demo = Demo::released(&format!("[commit]\nmode = '{mode}'\n"));
        demo.plan();
        std::fs::copy(demo.path().join("plan.json"), demo.directory.path().join("old.json")).unwrap();
        demo.commit("fix: more", &[("src/more.rs", "")]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo.plan();
        demo.step("release");
        let old = demo.directory.path().join("old.json");
        let error = demo.error(&["release", "--plan", old.to_str().unwrap()]);
        assert!(error.contains("the tag v1.3.0 exists and is not this release"), "{mode}: {error}");
    }
}

#[test]
fn a_deleted_issue_does_not_hold_up_a_release() {
    let demo = Demo::released("[release]\ncomment = true\nlabels = ['released']\n");
    demo.github.state().issues[0]["state"] = json!("gone");
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.github.release("v1.3.0")["draft"], false);
}

#[test]
fn a_release_whose_answer_was_lost_is_not_made_twice() {
    let demo = Demo::released("");
    demo.plan();
    demo.github.state().lose_next_answer = true;
    demo.step("release");
    assert_eq!(demo.github.state().releases.len(), 1);
}

#[test]
fn a_release_that_the_forge_does_not_list_yet_is_waited_for() {
    let demo = Demo::released("");
    demo.plan();
    demo.step("release");
    std::fs::write(demo.path().join("NOTES.txt"), "notes").unwrap();
    demo.github.state().late = 1;
    demo.ok(&["upload", "--plan", "plan.json", "NOTES.txt"]);
    assert_eq!(demo.github.assets("v1.3.0"), ["NOTES.txt"]);
    demo.github.state().late = 1;
    demo.step("finalise");
    assert_eq!(demo.github.release("v1.3.0")["draft"], false);
}

#[test]
fn a_document_in_another_encoding_does_not_stop_a_release() {
    let demo = Demo::released("[commit]\nmode = 'commit'\n");
    std::fs::write(demo.path().join("NOTES.md"), b"caf\xe9\n").unwrap();
    demo.git(&["add", "NOTES.md"]);
    demo.commit("docs: add notes", &[]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.step("release");
    demo.there(&["rev-parse", "v1.3.0"]);
}
