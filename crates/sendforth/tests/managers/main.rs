//! The files that sendforth writes for package managers, read and installed by those package managers.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

mod install;
mod pack;

use sendforth_core::plan::Plan;
use sendforth_core::tap::{Asset, Destination, File, assumed_assets, deliveries};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;
use tiny_http::{Response, Server};

/// A small program whose archives, snaps and other files `sendforth build` made for the machine of the test, on a server that has them as a forge would.
struct Built {
    directory: TempDir,
    plan: Plan,
    assets: Vec<Asset>,
}

/// Runs a command and returns what it prints. A failure shows everything.
fn run(command: &mut Command) -> String {
    let output = command.output().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    let (text, errors) = (String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned());
    assert!(output.status.success(), "{command:?} failed ({}):\n{text}\n{errors}", output.status);
    println!("{command:?}:\n{text}\n{errors}");
    text
}

fn git(directory: &Path, arguments: &[&str]) {
    let settings = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "init.defaultBranch=main", "-c", "commit.gpgSign=false"];
    run(Command::new("git").current_dir(directory).args(settings).args(arguments));
}

/// A repository with these files, tagged `v1.0.0`, and a feature since.
fn repository(files: &[(&str, &str)]) -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(root, &["init", "--quiet"]);
    git(root, &["remote", "add", "origin", "https://github.com/o/demo.git"]);
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "--message", "feat: start"]);
    git(root, &["tag", "v1.0.0"]);
    git(root, &["commit", "--quiet", "--allow-empty", "--message", "feat: more"]);
    directory
}

fn sendforth(directory: &Path, arguments: &[&str]) -> String {
    run(Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory).args(arguments))
}

/// The target this test runs on.
fn host() -> String {
    let text = run(Command::new("rustc").arg("-vV"));
    text.lines().find_map(|line| line.strip_prefix("host: ")).unwrap().to_owned()
}

/// A picture of one white point.
const ICON: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89\0\0\0\rIDATx\x9cc\xf8\xff\xff\xff\x7f\0\t\xfb\x03\xfd\x05CE\xca\0\0\0\0IEND\xaeB`\x82";

impl Built {
    /// Builds the program for this machine with these entries for package managers.
    fn new(taps: &str) -> Self {
        let configuration = format!(
            "[build.demo]\ntargets = ['{}']\n[build.demo.archive]\nfiles = ['LICENSE']\n[commit]\nauthor_name = 'T'\nauthor_email = 't@example.com'\n{taps}",
            host()
        );
        let manifest = "[package]\nname = \"demo\"\nversion = \"1.0.0\"\nedition = \"2021\"\ndescription = \"Says which version it is.\"\nlicense = \"MIT\"\n";
        let directory = repository(&[
            ("Cargo.toml", manifest),
            ("Cargo.lock", "version = 4\n\n[[package]]\nname = \"demo\"\nversion = \"1.0.0\"\n"),
            ("src/main.rs", "fn main() {\n    println!(\"demo {}\", env!(\"CARGO_PKG_VERSION\"));\n}\n"),
            ("LICENSE", "MIT\n"),
            (".gitignore", "/target\n/dist\n/plan.json\n/icon.png\n"),
            ("sendforth.toml", &configuration),
        ]);
        let root = directory.path();
        std::fs::write(root.join("icon.png"), ICON).unwrap();
        sendforth(root, &["plan", "--output", "plan.json"]);
        sendforth(root, &["build", "--plan", "plan.json", "--target", &host()]);
        let plan: Plan = serde_json::from_str(&std::fs::read_to_string(root.join("plan.json")).unwrap()).unwrap();
        std::fs::write(
            root.join("dist/Demo.java"),
            "class Demo {\n    public static void main(String[] arguments) {\n        System.out.println(\"java 1.1.0\");\n    }\n}\n",
        )
        .unwrap();
        let url = serve(root.join("dist"));
        let assumed = assumed_assets(&plan, "v1.1.0").unwrap();
        let there = assumed.into_iter().map(|asset| {
            let path = root.join("dist").join(&asset.name);
            let sha256 = sendforth::digest::of(std::fs::File::open(&path).unwrap()).unwrap();
            Asset { url: format!("{url}/v1.1.0/{}", asset.name), sha256, size: path.metadata().unwrap().len(), ..asset }
        });
        let assets = there.collect();
        Self { directory, plan, assets }
    }

    /// The file in `dist` whose name ends like this.
    #[cfg(target_os = "linux")]
    fn made(&self, end: &str) -> PathBuf {
        let asset = self.assets.iter().find(|asset| asset.name.ends_with(end)).unwrap();
        self.directory.path().join("dist").join(&asset.name)
    }

    /// What the only entry gives its package manager.
    fn delivered(&self) -> Destination {
        let mut all = deliveries(&self.plan, &|_| self.assets.clone()).unwrap();
        assert_eq!(all.len(), 1);
        all.remove(0).to
    }

    /// Writes the files of the only entry into a new directory, and returns it.
    fn written(&self) -> PathBuf {
        let files = match self.delivered() {
            Destination::Repository { files, .. } | Destination::Aur { files, .. } | Destination::Chocolatey { files, .. } => files,
            other => panic!("{other:?}"),
        };
        let place = self.directory.path().join("written");
        for file in &files {
            write(&place, file);
        }
        place
    }
}

fn write(place: &Path, file: &File) {
    let path = place.join(&file.path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &file.text).unwrap();
    println!("--- {}\n{}", file.path, file.text);
    #[cfg(unix)]
    if file.executable {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Serves the files of a directory by their names, whatever directories stand before them in the address.
fn serve(directory: PathBuf) -> String {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let name = request.url().rsplit('/').next().unwrap().to_owned();
            match std::fs::read(directory.join(&name)) {
                Ok(content) => request.respond(Response::from_data(content)).ok(),
                Err(_) => request.respond(Response::from_string("no such file").with_status_code(404)).ok(),
            };
        }
    });
    url
}
