//! Package managers that get their files in other ways than Homebrew and Scoop.

use crate::Demo;
use crate::stores::Stores;
use sendforth_core::build::Prepared;
use sendforth_core::plan::Plan;
use serde_json::{Value, json};
use std::io::Read as _;

const BUILD: &str = "[build.demo]\ntargets = ['x86_64-unknown-linux-gnu', 'aarch64-apple-darwin', 'x86_64-pc-windows-msvc']\n";

/// A release that is public, with a made-up file for everything that its builds would make.
fn public(configuration: &str) -> Demo {
    let demo = Demo::released(&format!("{BUILD}{configuration}"));
    let plan: Plan = serde_json::from_value(demo.plan()).unwrap();
    demo.step("release");
    let dist = demo.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    for job in &plan.jobs {
        for name in Prepared::new(&plan, &job.build, &job.target).unwrap().assets() {
            std::fs::write(dist.join(&name), &name).unwrap();
        }
    }
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    demo
}

/// Runs `tap` again and checks that it finds everything done, and that the next plan does too.
fn is_settled(demo: &Demo) {
    let again = demo.step("tap");
    assert!(again.lines().all(|line| line.starts_with("already done")), "{again}");
    let file = demo.path().join("plan.json");
    let plan = std::fs::read(&file).unwrap();
    demo.sync();
    assert_eq!(demo.plan()["releases"], json!([]));
    std::fs::write(&file, plan).unwrap();
}

#[test]
fn a_package_index_is_asked_once_from_a_fork_that_follows_it() {
    let mut demo = public(
        "[taps.winget.demo]\nid = 'Example.Demo'\n[taps.winget.demo.listing]\nrepository = 'me/winget-pkgs'\n[taps.winget.demo.listing.pull_request]\nrepository = 'index/winget-pkgs'\nbody = 'Version {version}'\n",
    );
    {
        let forks = &mut demo.github.state().forks;
        forks.commit("me/winget-pkgs", &[("old", "")]);
        forks.commit("index/winget-pkgs", &[("manifests/other", "x")]);
        forks.upstream.insert("me/winget-pkgs".to_owned(), "index/winget-pkgs".to_owned());
    }
    // A workflow's own token can do nothing in another repository.
    assert!(demo.error(&["tap", "--plan", "plan.json"]).contains("set SENDFORTH_TAP_TOKEN"));
    assert!(demo.github.state().forks.pulls.is_empty());
    demo.environment.push(("SENDFORTH_TAP_TOKEN", "t0ken".to_owned()));
    let report = demo.step("tap");
    assert!(report.contains("https://github.com/index/winget-pkgs/pull/1 waits for index/winget-pkgs"), "{report}");
    {
        let state = demo.github.state();
        let pull = &state.forks.pulls[0];
        assert_eq!((&pull["head"], &pull["base"]), (&json!("me:sendforth/winget/demo-1.3.0"), &json!("main")));
        assert_eq!((&pull["title"], &pull["body"]), (&json!("New version: Example.Demo version 1.3.0"), &json!("Version 1.3.0")));
        let (files, message) = state.forks.at("me/winget-pkgs", "sendforth/winget/demo-1.3.0");
        assert_eq!((files.len(), message.as_str()), (4, "New version: Example.Demo version 1.3.0"));
        assert!(files.contains_key("manifests/other") && files.contains_key("manifests/e/Example/Demo/1.3.0/Example.Demo.installer.yaml"));
    }
    is_settled(&demo);
    // The index took the files, and the pull request with its branch is gone.
    {
        let forks = &mut demo.github.state().forks;
        forks.pulls.clear();
        let merged = forks.branches[&("me/winget-pkgs".to_owned(), "sendforth/winget/demo-1.3.0".to_owned())].clone();
        forks.branches.insert(("index/winget-pkgs".to_owned(), "main".to_owned()), merged);
    }
    is_settled(&demo);
    assert!(demo.github.state().forks.pulls.is_empty());
}

#[test]
fn a_new_package_of_the_arch_user_repository_gets_its_first_commit() {
    let demo = public("[taps.aur.demo-bin]\naddress = 'AUR'\n");
    // The server makes a repository when it is first asked for one.
    let repository = demo.directory.path().join("aur/demo-bin.git");
    std::fs::create_dir_all(&repository).unwrap();
    demo.git_in(&repository, &["init", "--quiet", "--bare", "--initial-branch=master"]);
    let address = demo.directory.path().join("aur").display().to_string().replace('\\', "/");
    demo.replace_in_plan("\"AUR\"", &json!(address).to_string());
    demo.step("tap");
    assert_eq!(demo.git_in(&repository, &["ls-tree", "--name-only", "master"]), ".SRCINFO\nPKGBUILD");
    assert_eq!(demo.git_in(&repository, &["log", "--format=%s", "master"]), "Update to 1.3.0");
    assert!(demo.git_in(&repository, &["show", "master:.SRCINFO"]).contains("pkgver = 1.3.0"));
    let again = demo.step("tap");
    assert!(again.starts_with("already done: write PKGBUILD, .SRCINFO"), "{again}");
}

/// A server of this machine that lets one key in, and stops with the test.
#[cfg(target_os = "linux")]
struct Shell(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for Shell {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs an SSH server, which GitHub's Linux runners have"]
fn an_arch_package_is_pushed_over_ssh_with_the_key_of_the_environment() {
    use std::process::Command;
    let mut demo = public("[taps.aur.demo-bin]\naddress = 'AUR'\n");
    let place = demo.directory.path().join("ssh");
    std::fs::create_dir(&place).unwrap();
    let path = |name: &str| place.join(name).display().to_string();
    for key in ["host", "own"] {
        let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f", &path(key)]).status().unwrap();
        assert!(made.success());
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let settings = format!(
        "ListenAddress 127.0.0.1:{port}\nHostKey {}\nAuthorizedKeysFile {}\nPidFile none\nStrictModes no\nUsePAM yes\nPasswordAuthentication no\n",
        path("host"),
        path("own.pub")
    );
    std::fs::write(path("settings"), settings).unwrap();
    let _server = Shell(Command::new("/usr/sbin/sshd").args(["-D", "-e", "-f", &path("settings")]).spawn().unwrap());
    let waited = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    assert!(waited, "the SSH server did not start");
    let repository = place.join("demo-bin.git");
    std::fs::create_dir(&repository).unwrap();
    demo.git_in(&repository, &["init", "--quiet", "--bare", "--initial-branch=master"]);
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    let address = format!("ssh://{}@127.0.0.1:{port}{}", user.trim(), place.display());
    demo.replace_in_plan("\"AUR\"", &json!(address).to_string());
    demo.error(&["tap", "--plan", "plan.json"]);
    // A secret often loses its last line break.
    let key = std::fs::read_to_string(path("own")).unwrap().trim_end().to_owned();
    demo.environment.push(("AUR_SSH_PRIVATE_KEY", key));
    demo.environment.push(("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned()));
    demo.step("tap");
    assert_eq!(demo.git_in(&repository, &["log", "--format=%s", "master"]), "Update to 1.3.0");
}

#[test]
fn a_chocolatey_package_that_waits_for_its_reviewers_is_not_pushed_again() {
    let stores = Stores::start();
    let mut demo = public(&format!(
        "[taps.chocolatey.demo]\nauthors = ['A']\nsource = '{0}/chocolatey'\n[taps.sdkman.demo]\naddress = '{0}/sdkman'\n[taps.formula.demo]\n",
        stores.url
    ));
    // The configuration alone cannot send a key to another host.
    let error = demo.error(&["tap", "--plan", "plan.json"]);
    assert!(error.contains("set SENDFORTH_REGISTRIES") && stores.state().chocolatey.is_empty(), "{error}");
    demo.environment.push(("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned()));
    let error = demo.error(&["tap", "--plan", "plan.json"]);
    assert!(error.contains("CHOCOLATEY_API_KEY is not set") && error.contains("SDKMAN_VENDOR_EMAIL is not set"), "{error}");
    // What needs no store is there all the same.
    assert!(demo.there(&["show", "main:Formula/demo.rb"]).contains("1.3.0"));
    demo.environment.push(("SDKMAN_VENDOR_EMAIL", "a@example.com".to_owned()));
    demo.environment.push(("SDKMAN_VENDOR_PASSWORD", "secret".to_owned()));
    demo.environment.push(("CHOCOLATEY_API_KEY", "key".to_owned()));
    demo.step("tap");
    let mut package = zip::ZipArchive::new(std::io::Cursor::new(stores.state().chocolatey[0].clone())).unwrap();
    let mut script = String::new();
    package.by_name("tools/chocolateyInstall.ps1").unwrap().read_to_string(&mut script).unwrap();
    assert!(script.contains("releases/download/v1.3.0/demo-v1.3.0-x86_64-pc-windows-msvc.zip"), "{script}");
    // The feed refuses the version, because it has it and does not show it.
    demo.step("tap");
    stores.state().reviewed = true;
    is_settled(&demo);
    assert_eq!(stores.state().chocolatey.len(), 1);
}

#[test]
fn sdkman_is_told_of_every_platform_once() {
    let stores = Stores::start();
    let mut demo = public(&format!("[taps.sdkman.demo]\naddress = '{}/sdkman'\n", stores.url));
    demo.environment.push(("SDKMAN_VENDOR_EMAIL", "a@example.com".to_owned()));
    demo.environment.push(("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned()));
    demo.environment.push(("SDKMAN_VENDOR_PASSWORD", "secret".to_owned()));
    demo.step("tap");
    {
        let state = stores.state();
        let platforms: Vec<&str> = state.sdkman.values().map(|version| version["platform"].as_str().unwrap()).collect();
        assert_eq!(platforms, ["LINUX_X64", "MAC_ARM64", "WINDOWS_X64"]);
        let linux = &state.sdkman["demo/1.3.0?platform=LINUX_X64"];
        assert!(linux["url"].as_str().unwrap().ends_with("/releases/download/v1.3.0/demo-1.3.0-linux-amd64-sdkman.zip"), "{linux}");
        assert_eq!((&linux["tags"], linux["sha256sum"].as_str().unwrap().len()), (&json!(["stable", "latest"]), 64));
    }
    is_settled(&demo);
}

/// Uses a stand-in for `snapcraft`, which is a script.
#[test]
#[cfg(unix)]
fn a_snap_of_the_release_goes_to_the_stores_own_tool() {
    use std::os::unix::fs::PermissionsExt as _;
    let stores = Stores::start();
    let mut demo =
        public(&format!("[taps.snap.demo]\nchannels = ['stable', 'edge']\naddress = '{}/snap'\n[taps.formula.demo]\n", stores.url));
    let programs = demo.directory.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    let tool = programs.join("snapcraft");
    std::fs::write(&tool, "#!/bin/sh\necho \"$1 $2 $(cat \"$3\")\" >> \"$SNAP_LOG\"\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = demo.directory.path().join("snap.log");
    demo.environment.push(("PATH", format!("{}:{}", programs.display(), std::env::var("PATH").unwrap())));
    demo.environment.push(("SNAP_LOG", log.display().to_string()));
    demo.environment.push(("SNAPCRAFT_STORE_CREDENTIALS", "x".to_owned()));
    let report = demo.ok(&["tap", "--plan", "plan.json", "snap"]);
    assert_eq!(report, "done: release demo_1.3.0_amd64.snap to stable, edge\n");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "upload --release=stable,edge demo_1.3.0_amd64.snap\n");
    stores.state().snaps = vec![json!({"channel": {"architecture": "amd64", "name": "stable"}, "version": "1.3.0"})];
    // The formula is another job's, and is still to be written.
    assert!(demo.step("tap").contains("done: write Formula/demo.rb in this repository"));
    assert!(demo.error(&["tap", "--plan", "plan.json", "brew"]).contains("`brew` is not a package manager; those are formula,"));
}

#[test]
fn a_catalogue_keeps_its_other_entries_and_a_plugins_scripts_can_run() {
    let demo = Demo::released(&format!(
        "{BUILD}[taps.jbang.demo]\nscript = 'com.example:demo:{{version}}'\n[taps.asdf.demo.listing]\nrepository = 'o/asdf-demo'\n"
    ));
    demo.commit("chore: list another", &[("jbang-catalog.json", "{\"aliases\": {\"other\": {\"script-ref\": \"o\"}}}")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let plugin = demo.remote("asdf-demo");
    let seed = demo.git_in(&plugin, &["commit-tree", "-m", "start", "4b825dc642cb6eb9a060e54bf8d69288fbee4904"]);
    demo.git_in(&plugin, &["update-ref", "refs/heads/main", &seed]);
    let plan: Plan = serde_json::from_value(demo.plan()).unwrap();
    demo.step("release");
    let dist = demo.path().join("dist");
    std::fs::create_dir(&dist).unwrap();
    for job in &plan.jobs {
        let archive = Prepared::new(&plan, &job.build, &job.target).unwrap().archive().unwrap();
        std::fs::write(dist.join(&archive), &archive).unwrap();
    }
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    demo.step("tap");
    let catalogue: Value = serde_json::from_str(&demo.there(&["show", "main:jbang-catalog.json"])).unwrap();
    assert_eq!(catalogue["aliases"]["other"], json!({"script-ref": "o"}));
    assert_eq!(catalogue["aliases"]["demo"]["script-ref"], "com.example:demo:1.3.0");
    let listing = demo.git_in(&plugin, &["ls-tree", "-r", "main"]);
    assert!(listing.lines().count() == 3 && listing.lines().all(|line| line.starts_with("100755 blob")), "{listing}");
    is_settled(&demo);
}

#[test]
fn a_setting_that_a_package_manager_needs_is_missed_before_the_release() {
    let demo = Demo::released(&format!("{BUILD}[taps.winget.demo]\n"));
    let output = demo.run(&["check"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!output.status.success() && text.contains("sendforth.toml: taps.winget.demo: set `id`"), "{text}");
}

#[test]
fn a_release_for_another_channel_or_of_an_older_line_changes_no_default() {
    let stores = Stores::start();
    let settings = format!("[taps.sdkman.demo]\naddress = '{}/sdkman'\n[taps.krew.demo]\n", stores.url);
    let branches = "branches = ['main', {name = 'next', channel = 'next'}, {name = '1.2.x', range = '1.2.x'}]\n";
    for (branch, message, tag) in [("next", "feat: later", "v1.3.0"), ("1.2.x", "fix: older", "v1.2.1")] {
        let demo = Demo::released(&format!("{branches}{BUILD}{settings}"));
        if branch == "1.2.x" {
            demo.git(&["tag", "v1.3.0"]);
            demo.git(&["push", "--quiet", "origin", "v1.3.0"]);
        }
        demo.git(&["switch", "--quiet", "--create", branch, "v1.2.0"]);
        demo.commit(message, &[("src/more.rs", "")]);
        demo.git(&["push", "--quiet", "origin", branch]);
        demo.git(&["fetch", "--quiet", "origin"]);
        assert_eq!(demo.plan()["releases"][0]["tag"], tag);
        let report = demo.ok(&["tap", "--plan", "plan.json", "--dry-run"]);
        assert!(report.lines().count() > 0 && report.lines().all(|line| line.starts_with("already done")), "{branch}: {report}");
    }
}
