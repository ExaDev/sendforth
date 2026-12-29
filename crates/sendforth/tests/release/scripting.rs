//! The scripts that install a release, run by the shells that people have, against a server that has the release's files.

use crate::Demo;
use crate::announcing::Inbox;
use flate2::Compression;
use flate2::write::GzEncoder;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Response, Server};

const LINUX: [&str; 2] = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"];
const MACOS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
const WINDOWS: [&str; 2] = ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"];

fn every() -> Vec<&'static str> {
    [LINUX, MACOS, WINDOWS].concat()
}

/// The configuration of a build with two programs for these targets.
fn build(targets: &[&str]) -> String {
    let targets: Vec<String> = targets.iter().map(|target| format!("'{target}'")).collect();
    format!("[build.demo]\ntargets = [{}]\nbinaries = ['demo', 'helper']\n[build.demo.install_scripts]\n", targets.join(", "))
}

/// What a program for a target is in these archives: on every system but Windows, a script that says so.
fn program(name: &str, target: &str) -> Vec<u8> {
    let start = if target.contains("windows") { "" } else { "#!/bin/sh\necho " };
    format!("{start}{name} for {target}\n").into_bytes()
}

/// Writes the archive of a target as `build` does.
fn pack(dist: &Path, target: &str, program: &dyn Fn(&str) -> Vec<u8>) {
    std::fs::create_dir_all(dist).unwrap();
    let stem = format!("demo-v1.3.0-{target}");
    if target.contains("windows") {
        let mut archive = zip::ZipWriter::new(std::fs::File::create(dist.join(format!("{stem}.zip"))).unwrap());
        for name in ["demo", "helper"] {
            archive.start_file(format!("{stem}/{name}.exe"), zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(&program(name)).unwrap();
        }
        archive.finish().unwrap();
        return;
    }
    let file = std::fs::File::create(dist.join(format!("{stem}.tar.gz"))).unwrap();
    let mut archive = tar::Builder::new(GzEncoder::new(file, Compression::fast()));
    for name in ["demo", "helper"] {
        let content = program(name);
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(content.len()).unwrap());
        header.set_mode(0o755);
        archive.append_data(&mut header, format!("{stem}/{name}"), content.as_slice()).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap();
}

/// A forge that has the files of one release, which is also the latest one.
struct Site {
    url: String,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    /// The addresses that were asked for.
    asked: Arc<Mutex<Vec<String>>>,
}

impl Site {
    fn open() -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (shared, log) = (Arc::clone(&files), Arc::clone(&asked));
        std::thread::spawn(move || {
            for request in server.incoming_requests() {
                log.lock().unwrap().push(request.url().to_owned());
                let place = request.url().strip_prefix("/o/demo/releases/").unwrap_or_default();
                let name = place.strip_prefix("download/v1.3.0/").or_else(|| place.strip_prefix("latest/download/"));
                let file = name.and_then(|name| shared.lock().unwrap().get(name).cloned());
                let status = if file.is_some() { 200 } else { 404 };
                // GitHub says of every file of a release that it is this.
                let kind = Header::from_bytes("content-type", "application/octet-stream").unwrap();
                request.respond(Response::from_data(file.unwrap_or_default()).with_status_code(status).with_header(kind)).ok();
            }
        });
        Self { url, files, asked }
    }

    fn script(&self, name: &str) -> String {
        String::from_utf8(self.files.lock().unwrap()[name].clone()).unwrap()
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

/// A release for these targets whose files are on a server.
fn released(targets: &[&str]) -> (Demo, Site) {
    let site = Site::open();
    let forge = format!("forge = {{kind = 'github', url = '{}'}}\n", site.url);
    let demo = Demo::on(&site.url, "o/demo").start(&format!("{forge}{}", build(targets)));
    demo.plan();
    let dist = demo.path().join("dist");
    targets.iter().for_each(|target| pack(&dist, target, &|name| program(name, target)));
    demo.step("install-scripts");
    for entry in std::fs::read_dir(dist).unwrap() {
        let path = entry.unwrap().path();
        site.files.lock().unwrap().insert(path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(path).unwrap());
    }
    (demo, site)
}

/// Everything below a directory.
fn below(directory: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten() {
        let path = entry.unwrap().path();
        found.push(path.file_name().unwrap().to_string_lossy().into_owned());
        found.extend(below(&path));
    }
    found.sort();
    found
}

#[cfg(unix)]
mod posix {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::process::{Command, Output, Stdio};
    use tempfile::TempDir;

    /// The shells that `sh` is on one system or another.
    const SHELLS: &[&str] = if cfg!(target_os = "macos") { &["dash", "bash", "zsh"] } else { &["dash", "bash"] };

    /// A user who has nothing yet.
    struct Person {
        directory: TempDir,
        /// More variables, of which the last of a name counts.
        variables: Vec<(&'static str, String)>,
    }

    impl Person {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            for name in ["home", "temporary", "bin"] {
                std::fs::create_dir(directory.path().join(name)).unwrap();
            }
            Self { directory, variables: Vec::new() }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.directory.path().join(name)
        }

        /// Puts a program in front of the one that the system has.
        fn fake(&self, name: &str, script: &str) {
            let path = self.path("bin").join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// A machine that says this of itself.
        fn on(system: &str, machine: &str) -> Self {
            let person = Self::new();
            person.fake("uname", &format!("if [ \"$1\" = -s ]; then echo {system}; else echo {machine}; fi"));
            person
        }

        fn command(&self, program: &str) -> Command {
            let mut command = Command::new(program);
            let path = format!("{}:{}", self.path("bin").display(), std::env::var("PATH").unwrap());
            command.env_clear().env("HOME", self.path("home")).env("TMPDIR", self.path("temporary")).env("PATH", path);
            command.envs(self.variables.iter().cloned());
            command
        }

        /// Does what the script's first lines and the README say.
        fn install(&self, site: &Site, shell: &str) -> Output {
            let line = "curl -fsSL \"$1/o/demo/releases/latest/download/install.sh\" | \"$2\"";
            self.command("sh").args(["-c", line, "sh", &site.url, shell]).output().unwrap()
        }

        /// Feeds a shell this text.
        fn feed(&self, shell: &str, text: &str) -> Output {
            let mut child = self.command(shell).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            // It can end before it has read everything.
            child.stdin.take().unwrap().write_all(text.as_bytes()).ok();
            child.wait_with_output().unwrap()
        }

        fn installed(&self, name: &str) -> String {
            std::fs::read_to_string(self.path("home/.local/bin").join(name)).unwrap()
        }

        /// Fails unless nothing was left anywhere.
        fn has_nothing(&self) {
            assert_eq!((below(&self.path("home")), below(&self.path("temporary"))), (Vec::new(), Vec::new()));
        }
    }

    fn said(output: &Output) -> (bool, String) {
        (output.status.success(), [output.stdout.as_slice(), &output.stderr].concat().iter().map(|byte| char::from(*byte)).collect())
    }

    fn text(name: &str, target: &str) -> String {
        String::from_utf8(program(name, target)).unwrap()
    }

    #[test]
    fn a_script_installs_every_program_in_each_shell() {
        let (_demo, site) = released(&every());
        let own = every().into_iter().find(|target| {
            let system = if cfg!(target_os = "macos") { "-darwin" } else { "-linux-musl" };
            target.starts_with(std::env::consts::ARCH) && target.ends_with(system)
        });
        let own = own.unwrap();
        for shell in SHELLS {
            let mut person = Person::new();
            let (worked, words) = said(&person.install(&site, shell));
            let place = person.path("home/.local/bin");
            assert!(worked && words.contains(&format!("demo 1.3.0 is installed in {}\n", place.display())), "{shell}: {words}");
            assert!(words.contains("is not on your PATH"), "{words}");
            // No profile of a shell is among them, and nothing is left behind.
            assert_eq!(below(&person.path("home")), [".local", "bin", "demo", "helper"]);
            assert_eq!(below(&person.path("temporary")), Vec::<String>::new());
            for name in ["demo", "helper"] {
                let run = Command::new(place.join(name)).output().unwrap();
                assert_eq!(String::from_utf8(run.stdout).unwrap(), format!("{name} for {own}\n"));
            }

            person.variables.push(("PATH", format!("{}:{}", place.display(), std::env::var("PATH").unwrap())));
            let (worked, words) = said(&person.install(&site, shell));
            assert!(worked && !words.contains("PATH"), "{words}");
            let other = person.path("my programs");
            person.variables.push(("DEMO_INSTALL_DIR", other.display().to_string()));
            assert!(said(&person.install(&site, shell)).0);
            assert_eq!(below(&other), ["demo", "helper"]);
        }
    }

    #[test]
    fn a_script_takes_the_archive_for_the_machine() {
        let (_demo, site) = released(&every());
        let check = |person: &Person, site: &Site, target: &str| {
            let (worked, words) = said(&person.install(site, "sh"));
            assert!(worked, "{target}: {words}");
            assert_eq!(person.installed("demo"), text("demo", target));
        };
        for (system, machine, target) in [
            ("Linux", "x86_64", LINUX[0]),
            ("Linux", "aarch64", LINUX[1]),
            ("Linux", "arm64", LINUX[1]),
            ("Darwin", "arm64", MACOS[0]),
            ("Darwin", "x86_64", MACOS[1]),
        ] {
            let person = Person::on(system, machine);
            person.fake("sysctl", "echo 0");
            check(&person, &site, target);
        }
        // A shell that Rosetta translates.
        let person = Person::on("Darwin", "x86_64");
        person.fake("sysctl", "[ \"$2\" = sysctl.proc_translated ] && echo 1");
        check(&person, &site, MACOS[0]);

        // Without a program for Apple silicon, Rosetta runs the other one.
        let (_demo, site) = released(&[MACOS[1]]);
        let person = Person::on("Darwin", "arm64");
        person.fake("arch", "exit 1");
        let (worked, words) = said(&person.install(&site, "sh"));
        assert!(!worked && words.contains("demo 1.3.0 has no archive for Darwin arm64"), "{words}");
        person.fake("arch", "exit 0");
        check(&person, &site, MACOS[1]);

        let glibc = "x86_64-unknown-linux-gnu";
        let (_demo, site) = released(&[glibc, LINUX[0]]);
        let person = Person::on("Linux", "x86_64");
        person.fake("ldd", "echo 'musl libc (x86_64)' >&2; exit 1");
        check(&person, &site, LINUX[0]);
        person.fake("ldd", "echo 'ldd (GNU libc) 2.43'");
        check(&person, &site, glibc);
    }

    #[test]
    fn a_script_that_cannot_install_says_why_and_leaves_nothing() {
        let (_demo, site) = released(&["x86_64-unknown-linux-gnu", LINUX[1]]);
        let refused = |person: &Person, reason: &str| {
            let (worked, words) = said(&person.install(&site, "sh"));
            assert!(!worked && words.contains(reason), "{reason}: {words}");
            person.has_nothing();
        };
        for (system, machine) in [("Linux", "riscv64"), ("SunOS", "i86pc")] {
            let person = Person::on(system, machine);
            person.fake("ldd", "echo 'ldd (GNU libc) 2.43'");
            site.asked();
            refused(&person, &format!("demo 1.3.0 has no archive for {system} {machine}"));
            assert_eq!(site.asked(), ["/o/demo/releases/latest/download/install.sh"]);
        }
        // A program for glibc would not start here.
        let person = Person::on("Linux", "x86_64");
        person.fake("ldd", "echo 'musl libc (x86_64)' >&2; exit 1");
        refused(&person, "demo 1.3.0 has no archive for Linux x86_64 musl");

        let person = Person::on("Linux", "aarch64");
        let archive = format!("demo-v1.3.0-{}.tar.gz", LINUX[1]);
        let real = site.files.lock().unwrap().insert(archive.clone(), b"another file".to_vec()).unwrap();
        refused(&person, &format!("{archive} is not the file that this script is for, so nothing was installed"));
        site.files.lock().unwrap().remove(&archive);
        refused(&person, "404");
        site.files.lock().unwrap().insert(archive, real);
        assert!(said(&person.install(&site, "sh")).0);
    }

    #[test]
    fn a_script_that_arrived_in_part_does_nothing() {
        let (_demo, site) = released(&every());
        let script = site.script("install.sh");
        let whole = script.strip_suffix("main\n").unwrap();
        // The end of each line, and the middle of the one after it.
        let ends: Vec<usize> = whole.match_indices('\n').map(|(at, _)| at + 1).collect();
        let middles = ends.windows(2).map(|pair| (pair[0] + pair[1]) / 2);
        let person = Person::new();
        site.asked();
        for shell in SHELLS {
            for end in ends.iter().copied().chain(middles.clone()) {
                person.feed(shell, &script[..end]);
                person.has_nothing();
            }
        }
        assert_eq!(site.asked(), Vec::<String>::new());
        assert!(said(&person.feed("sh", &script)).0 && !site.asked().is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_script_uses_wget_where_there_is_no_curl() {
        let (_demo, site) = released(&every());
        let mut person = Person::new();
        let tools = person.path("tools");
        std::fs::create_dir(&tools).unwrap();
        for tool in ["sh", "uname", "mktemp", "sha256sum", "tar", "gzip", "mkdir", "cp", "chmod", "mv", "rm"] {
            let found = Command::new("sh").args(["-c", &format!("command -v {tool}")]).output().unwrap();
            std::os::unix::fs::symlink(String::from_utf8(found.stdout).unwrap().trim(), tools.join(tool)).unwrap();
        }
        person.variables.push(("PATH", tools.display().to_string()));
        let script = site.script("install.sh");
        let (worked, words) = said(&person.feed("/bin/sh", &script));
        assert!(!worked && words.contains("curl or wget has to be installed"), "{words}");
        person.has_nothing();
        std::os::unix::fs::symlink("/usr/bin/wget", tools.join("wget")).unwrap();
        let (worked, words) = said(&person.feed("/bin/sh", &script));
        assert!(worked, "{words}");
        assert_eq!(below(&person.path("home")), [".local", "bin", "demo", "helper"]);
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    /// Windows PowerShell, which every Windows has, and PowerShell 7.
    const SHELLS: [&str; 2] = ["powershell", "pwsh"];

    const ARM: bool = cfg!(target_arch = "aarch64");

    fn own() -> &'static str {
        WINDOWS[usize::from(ARM)]
    }

    /// Runs a line in a shell for a user whose programs go below `local`.
    fn run(shell: &str, line: &str, local: &Path, more: &[(&str, &str)]) -> (bool, String) {
        let mut command = Command::new(shell);
        // PowerShell 7 sets the variable, and the older one then loads modules that it cannot use.
        command.env_remove("PSModulePath").env("NO_COLOR", "1").env("LOCALAPPDATA", local).envs(more.iter().copied());
        let output = command.args(["-NoProfile", "-NonInteractive", "-Command", line]).output().unwrap();
        (output.status.success(), [output.stdout, output.stderr].concat().iter().map(|byte| char::from(*byte)).collect())
    }

    /// Whether PowerShell said this. It breaks an error into lines at the width of a window that is not there, and draws a line beside them.
    fn says(words: &str, phrase: &str) -> bool {
        let bare = |text: &str| text.chars().filter(|sign| !sign.is_whitespace() && *sign != '|').collect::<String>();
        bare(words).contains(&bare(phrase))
    }

    fn line(site: &Site) -> String {
        format!("irm {}/o/demo/releases/latest/download/install.ps1 | iex", site.url)
    }

    fn place(local: &TempDir) -> std::path::PathBuf {
        local.path().join("Programs").join("demo")
    }

    #[test]
    fn a_script_installs_every_program_in_each_powershell() {
        let (_demo, site) = released(&every());
        for shell in SHELLS {
            let local = tempfile::tempdir().unwrap();
            let (worked, words) = run(shell, &line(&site), local.path(), &[]);
            assert!(worked && says(&words, "demo 1.3.0 is installed in") && says(&words, "is not on your PATH"), "{shell}: {words}");
            assert_eq!(below(&place(&local)), ["demo.exe", "helper.exe"]);
            assert_eq!(std::fs::read(place(&local).join("demo.exe")).unwrap(), program("demo", own()));
            let path = format!("{};{}", place(&local).display(), std::env::var("PATH").unwrap());
            let (worked, words) = run(shell, &line(&site), local.path(), &[("PATH", &path)]);
            assert!(worked && !says(&words, "PATH"), "{words}");
            let other = local.path().join("my programs");
            assert!(run(shell, &line(&site), local.path(), &[("DEMO_INSTALL_DIR", other.to_str().unwrap())]).0);
            assert_eq!(below(&other), ["demo.exe", "helper.exe"]);
        }
    }

    #[test]
    fn a_script_replaces_a_program_that_is_running() {
        let (demo, site) = released(&every());
        // Any program that takes a while.
        let ping = std::fs::read(r"C:\Windows\System32\PING.EXE").unwrap();
        let dist = demo.path().join("dist");
        pack(&dist, own(), &|_| ping.clone());
        demo.step("install-scripts");
        for name in ["install.ps1".to_owned(), format!("demo-v1.3.0-{}.zip", own())] {
            site.files.lock().unwrap().insert(name.clone(), std::fs::read(dist.join(&name)).unwrap());
        }
        for shell in SHELLS {
            let local = tempfile::tempdir().unwrap();
            assert!(run(shell, &line(&site), local.path(), &[]).0);
            let program = place(&local).join("demo.exe");
            let mut running = Command::new(&program).args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
            let (worked, words) = run(shell, &line(&site), local.path(), &[]);
            assert!(running.try_wait().unwrap().is_none(), "it ended by itself");
            running.kill().unwrap();
            running.wait().unwrap();
            assert!(worked && program.is_file(), "{shell}: {words}");
        }
    }

    #[test]
    fn a_script_that_cannot_install_says_why_and_leaves_nothing() {
        let (_demo, site) = released(&every());
        let archive = format!("demo-v1.3.0-{}.zip", own());
        site.files.lock().unwrap().insert(archive.clone(), b"another file".to_vec());
        for shell in SHELLS {
            let (local, temporary) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let own = [("TEMP", temporary.path().to_str().unwrap()), ("TMP", temporary.path().to_str().unwrap())];
            let (worked, words) = run(shell, &line(&site), local.path(), &own);
            assert!(!worked && says(&words, "is not the file that this script is for"), "{shell}: {words}");
            assert!(!place(&local).exists());
            let left = below(temporary.path()).into_iter().filter(|name| name.contains("demo")).collect::<Vec<_>>();
            assert_eq!(left, Vec::<String>::new());
        }
        // Only for the other processor. Windows 11 on an Arm processor runs programs for x86-64, and nothing runs those for Arm elsewhere.
        let (_demo, site) = released(&[WINDOWS[usize::from(!ARM)]]);
        for shell in SHELLS {
            let local = tempfile::tempdir().unwrap();
            let (worked, words) = run(shell, &line(&site), local.path(), &[]);
            assert_eq!((worked, place(&local).exists()), (ARM, ARM), "{words}");
            assert!(ARM || says(&words, "demo 1.3.0 has no archive for Windows on AMD64"), "{words}");
        }
    }

    #[test]
    fn a_script_that_arrived_in_part_does_nothing() {
        let (_demo, site) = released(&every());
        let script = site.script("install.ps1");
        let ends: Vec<usize> = script.match_indices('\n').map(|(at, _)| at + 1).collect();
        // Each start of Windows PowerShell takes long, so these stand for the rest: one place in ten, and the last one before the end.
        let parts: Vec<&str> = ends.iter().step_by(10).chain(&ends[ends.len() - 2..ends.len() - 1]).map(|end| &script[..*end]).collect();
        let local = tempfile::tempdir().unwrap();
        site.asked();
        for shell in SHELLS {
            for part in &parts {
                let file = local.path().join("part.txt");
                std::fs::write(&file, part).unwrap();
                run(shell, &format!("Get-Content -Raw '{}' | iex", file.display()), local.path(), &[]);
                assert!(!place(&local).exists());
            }
        }
        assert_eq!(site.asked(), Vec::<String>::new());
    }
}

/// A release on the stand-in for GitHub that has everything these settings add.
fn on_github(more: &str) -> Demo {
    let demo = Demo::released(&format!("{more}[notes]\ndownloads = true\n{}", build(&every())));
    demo.plan();
    every().iter().for_each(|target| pack(&demo.path().join("dist"), target, &|name| program(name, target)));
    demo
}

#[test]
fn a_release_waits_for_its_scripts_and_lists_its_downloads() {
    let mut demo = on_github("[changelog]\n[commit]\nmode = 'commit'\n[announce.channels]\nhook = {kind = 'webhook'}\n");
    let inbox = Inbox::open();
    demo.environment.push(("SENDFORTH_ANNOUNCE_HOOK", inbox.url.clone()));
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("lacks install.ps1, install.sh"));
    assert!(demo.ok(&["install-scripts", "--plan", "plan.json", "--dry-run"]).contains("would write install.ps1"));
    assert!(!demo.path().join("dist/install.sh").exists());
    demo.step("install-scripts");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    let sums = String::from_utf8(demo.github.file("v1.3.0", "SHA256SUMS")).unwrap();
    assert!(sums.contains("  install.sh\n") && sums.contains("  install.ps1\n"), "{sums}");

    let notes = demo.github.release("v1.3.0")["body"].as_str().unwrap().to_owned();
    let list = notes.split_once("\n## Downloads\n").unwrap().1;
    let start = "https://github.com/o/demo/releases/download/v1.3.0/";
    let mut linked: Vec<&str> = list.split(start).skip(1).map(|rest| rest.split(')').next().unwrap()).collect();
    linked.sort_unstable();
    // Every file of the release, and nothing that is not there.
    assert_eq!(linked, demo.github.assets("v1.3.0"));
    let changelog = demo.there(&["show", "main:CHANGELOG.md"]);
    assert!(changelog.contains("add a thing") && !changelog.contains("Downloads"), "{changelog}");
    demo.step("announce");
    let told: String = inbox.take().iter().map(|letter| String::from_utf8(letter.body.clone()).unwrap()).collect();
    assert!(told.contains("add a thing") && !told.contains("Downloads"), "{told}");
}

#[test]
fn a_script_of_another_build_does_not_go_public() {
    let demo = on_github("");
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    // The run starts again from the builds, and the draft keeps the archives that it has.
    pack(&demo.path().join("dist"), LINUX[0], &|_| b"built again".to_vec());
    demo.step("install-scripts");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    let refused = demo.error(&["finalise", "--plan", "plan.json"]);
    assert!(refused.contains("`install.sh` of the release v1.3.0 is not for the archives that the release has"), "{refused}");
    assert_eq!(demo.github.release("v1.3.0")["draft"], true);
}

#[test]
fn signatures_cover_the_scripts() {
    let demo = on_github("[sign]\nminisign = true\n");
    let refused = demo.error(&["sign", "--plan", "plan.json"]);
    assert!(refused.contains("install.sh, install.ps1 is not among the files; `sendforth install-scripts` makes it"), "{refused}");
    demo.step("install-scripts");
    let planned = demo.ok(&["sign", "--plan", "plan.json", "--dry-run"]);
    assert!(planned.contains("would write install.sh.minisig"), "{planned}");
}

#[test]
fn a_missing_archive_stops_the_scripts() {
    let demo = on_github("");
    let archive = format!("demo-v1.3.0-{}.tar.gz", LINUX[1]);
    std::fs::remove_file(demo.path().join("dist").join(&archive)).unwrap();
    assert!(demo.error(&["install-scripts", "--plan", "plan.json"]).contains(&format!("{archive} is not among the files")));
    let none = Demo::released("");
    none.plan();
    assert!(none.step("install-scripts").contains("no build in the configuration has `install_scripts`"));
}

#[test]
fn a_check_finds_what_would_stop_the_scripts() {
    let wrong = |configuration: &str| {
        let output = Demo::released(configuration).run(&["check"]);
        (output.status.success(), String::from_utf8(output.stdout).unwrap())
    };
    assert!(wrong(&build(&every())).0);
    for (configuration, reason) in [
        (format!("{}variable = 'MY-DIR'\n", build(&every())), "`MY-DIR`, which is not the name of a variable"),
        (format!("{}name = 'get-{{version}}'\n", build(&every())), "`{version}`, which has no value here"),
        (format!("{}[build.demo.archive]\nformat = 'none'\n", build(&every())), "this build makes none"),
        (format!("[release]\nenabled = false\n{}", build(&every())), "this repository has none"),
        (
            format!(
                "{}[build.other]\npackage = 'demo'\nbinaries = ['demo']\ntargets = ['{}']\n[build.other.install_scripts]\n",
                build(&every()),
                LINUX[0]
            ),
            "has an install script called `install.sh` too",
        ),
    ] {
        let (passed, text) = wrong(&configuration);
        assert!(!passed && text.contains(reason), "{reason}: {text}");
    }
}
