//! The packages for other languages, installed and called as their users do.
//!
//! These tests need a release's files and the languages themselves, so a workflow runs them, on machines that have built nothing. `SENDFORTH_PACKAGES` is the directory with the files. Before a release is out, the files that its tag will hold are in `tag` there; when `SENDFORTH_RELEASED` is set, Go and Swift fetch the public ones.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failed step in a fixture is a failed test"
)]

mod conformance;
mod node;

use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Plans, plans again with the configuration that came back, and expects the same releases and a readable error.
const PYTHON: &str = r#"
import json, sys, sendforth
plan = sendforth.plan(sys.argv[1])
release = plan.releases[0]
assert (release.package.id, str(release.version), release.tag) == ("demo", "1.3.0", "v1.3.0"), release
assert release.commits[0].message.description == "add café", release.commits
assert plan.config.commits.breaking_keywords[0] == "BREAKING CHANGE", plan.config
again = sendforth.plan_with(sys.argv[1], plan.config)
assert again.releases == plan.releases, again
assert json.loads(sendforth.call("next", json.dumps({"directory": sys.argv[1]})))["versions"][0]["version"] == "1.3.0"
assert "1.3.0" in sendforth.command(["--directory", sys.argv[1], "plan"])
try:
    sendforth.plan(sys.argv[1] + "/absent")
except Exception as error:
    assert "absent" in repr(error), repr(error)
else:
    raise SystemExit("no error for a directory that does not exist")
"#;

const JAVA: &str = r#"
import io.exadev.sendforth.*;
public class Call {
    public static void main(String[] arguments) throws Exception {
        var plan = Sendforth.plan(arguments[0]);
        var release = plan.releases().get(0);
        if (!release.tag().equals("v1.3.0") || !release.commits().get(0).message().description().equals("add café")) throw new Error(release.toString());
        var again = Sendforth.planWith(arguments[0], plan.config());
        if (!again.releases().equals(plan.releases())) throw new Error(again.toString());
        try { Sendforth.plan(arguments[0] + "/absent"); } catch (Exception error) {
            if (error.toString().contains("absent")) return;
            throw error;
        }
        throw new Error("no error for a directory that does not exist");
    }
}
"#;

const KOTLIN: &str = r#"
import io.exadev.sendforth.Sendforth

fun main(arguments: Array<String>) {
    val plan = Sendforth.plan(arguments[0])
    val release = plan.releases[0]
    check(release.tag == "v1.3.0" && release.commits[0].message.description == "add café") { release }
    check(Sendforth.planWith(arguments[0], plan.config).releases == plan.releases)
    val error = runCatching { Sendforth.plan(arguments[0] + "/absent") }.exceptionOrNull()
    check(error.toString().contains("absent")) { "$error" }
}
"#;

const CSHARP: &str = r#"
using System;
using ExaDev.Sendforth;

var plan = Sendforth.Plan(args[0]);
var release = plan.Releases[0];
if (release.Tag != "v1.3.0" || release.Commits[0].Message.Description != "add café") throw new Exception(release.ToString());
if (Sendforth.PlanWith(args[0], plan.Config).Releases[0].Tag != release.Tag) throw new Exception("another plan");
try { Sendforth.Plan(args[0] + "/absent"); }
catch (Exception error) when (error.ToString().Contains("absent")) { return; }
throw new Exception("no error for a directory that does not exist");
"#;

const SWIFT: &str = r#"
import Foundation
import Sendforth

let directory = CommandLine.arguments[1]
// Called `plan`, the constant would refer to itself here and not to the function.
let made = try plan(directory: directory)
let release = made.releases[0]
guard release.tag == "v1.3.0", release.commits[0].message.description == "add café" else { fatalError("\(release)") }
guard try planWith(directory: directory, config: made.config).releases[0].tag == release.tag else { fatalError("another plan") }
do {
    _ = try Sendforth.plan(directory: directory + "/absent")
} catch {
    guard "\(error)".contains("absent") else { fatalError("\(error)") }
    exit(0)
}
fatalError("no error for a directory that does not exist")
"#;

const RUBY: &str = r##"
require "sendforth"
repository = Sendforth::Repository.new(directory: ARGV[0])
plan = repository.plan
release = plan.releases.first
raise release.inspect unless release.is_a?(Sendforth::Release) && release.tag == "v1.3.0"
raise release.inspect unless release.commits.first.message.description == "add café"
raise "no version" unless repository.next.versions.first.version == "1.3.0"
raise "problems" unless repository.check_message(message: "feat: add this").problems.empty?
begin
  Sendforth::Repository.new(directory: "#{ARGV[0]}/absent").plan
rescue Sendforth::Error => error
  raise unless error.message.include?("absent")
else
  raise "no error for a directory that does not exist"
end
"##;

const GO: &str = r#"
package main

import (
	"fmt"
	"os"
	"strings"

	"MODULE"
)

func main() {
	plan, err := sendforth.Repository{Directory: os.Args[1]}.Plan(sendforth.PlanInput{})
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	release := plan.Releases[0]
	if release.Tag != "v1.3.0" || release.Commits[0].Message.Description != "add café" {
		panic(fmt.Sprintf("%+v", release))
	}
	found, err := sendforth.Repository{Directory: os.Args[1]}.CheckMessage(sendforth.MessageInput{Message: "no type"})
	if err != nil || len(found.Problems) == 0 {
		panic(fmt.Sprintf("%+v %v", found, err))
	}
	_, err = sendforth.Repository{Directory: os.Args[1] + "/absent"}.Plan(sendforth.PlanInput{})
	if err == nil || !strings.Contains(err.Error(), "absent") {
		panic(err)
	}
}
"#;

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(status.success(), "{command:?}: {status}");
}

/// A tool whose command is a script on Windows, with this extension.
fn script(name: &str, extension: &str) -> Command {
    Command::new(if cfg!(windows) { format!("{name}.{extension}") } else { name.to_owned() })
}

fn write(directory: &Path, name: &str, content: &str) {
    let path = directory.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Makes a git repository of what is in `directory`, with a tag.
fn commit(directory: &Path, tag: &str) {
    let git = |arguments: &[&str]| {
        run(Command::new("git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "tag.gpgSign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(arguments))
    };
    if !directory.join(".git").exists() {
        git(&["init", "--quiet"]);
    }
    git(&["add", "--all"]);
    git(&["commit", "--quiet", "--message=feat: start"]);
    git(&["tag", tag]);
}

/// A repository whose next version is 1.3.0.
fn repository() -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    write(directory.path(), "Cargo.toml", "[package]\nname='demo'\nversion='1.2.0'");
    commit(directory.path(), "v1.2.0");
    run(Command::new("git").arg("-C").arg(directory.path()).args([
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.com",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--quiet",
        "--allow-empty",
        "--message=feat: add café",
    ]));
    directory
}

fn packages() -> PathBuf {
    std::path::absolute(std::env::var("SENDFORTH_PACKAGES").expect("SENDFORTH_PACKAGES names the directory with the release's files"))
        .unwrap()
}

/// Whether the release is public.
fn released() -> bool {
    std::env::var_os("SENDFORTH_RELEASED").is_some()
}

/// The release's file whose name starts and ends like this.
fn package(start: &str, end: &str) -> PathBuf {
    let named = |path: &PathBuf| path.file_name().unwrap().to_str().is_some_and(|name| name.starts_with(start) && name.ends_with(end));
    let found = std::fs::read_dir(packages()).unwrap().map(|entry| entry.unwrap().path()).find(named);
    found.unwrap_or_else(|| panic!("the release has no {start}*{end}"))
}

/// The version of the release, which the jar's name holds.
fn version() -> String {
    let jar = package("sendforth-", ".jar");
    jar.file_stem().unwrap().to_str().unwrap().strip_prefix("sendforth-").unwrap().to_owned()
}

#[test]
#[ignore = "needs a release's files and Python; a workflow has both"]
fn python_calls_plan() {
    let environment = tempfile::tempdir().unwrap();
    run(Command::new(if cfg!(windows) { "python" } else { "python3" }).args(["-m", "venv"]).arg(environment.path()));
    let python = environment.path().join(if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" });
    run(Command::new(&python).args(["-m", "pip", "install", "--quiet", "--no-index", "--find-links"]).arg(packages()).arg("sendforth"));
    run(Command::new(&python).args(["-X", "utf8", "-c", PYTHON]).arg(repository().path()));
}

#[test]
#[ignore = "needs a release's files and a JDK; a workflow has both"]
fn java_calls_plan() {
    let scratch = tempfile::tempdir().unwrap();
    write(scratch.path(), "Call.java", JAVA);
    run(Command::new("java").arg("-cp").arg(package("sendforth-", ".jar")).arg(scratch.path().join("Call.java")).arg(repository().path()));
}

#[test]
#[ignore = "needs a release's files and Kotlin; a workflow has both"]
fn kotlin_calls_plan() {
    let scratch = tempfile::tempdir().unwrap();
    write(scratch.path(), "Call.kt", KOTLIN);
    let (jar, call) = (package("sendforth-", ".jar"), scratch.path().join("call.jar"));
    run(script("kotlinc", "bat").arg(scratch.path().join("Call.kt")).arg("-cp").arg(&jar).args(["-include-runtime", "-d"]).arg(&call));
    run(Command::new("java").arg("-cp").arg(std::env::join_paths([call, jar]).unwrap()).arg("CallKt").arg(repository().path()));
}

/// Expects the plan that a build tool wrote into the repository.
fn expect_plan(repository: &Path) {
    let plan: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(repository.join("plan.json")).unwrap()).unwrap();
    assert_eq!(plan["releases"][0]["tag"], "v1.3.0");
}

#[test]
#[ignore = "needs a release's files and Gradle; a workflow has both"]
fn gradle_calls_plan() {
    let repository = repository();
    write(repository.path(), "settings.gradle", "rootProject.name = 'demo'");
    let jar = package("sendforth-", ".jar");
    let build = format!(
        "buildscript {{ dependencies {{ classpath files('{}') }} }}\napply plugin: 'io.exadev.sendforth'\n",
        // A backslash starts an escape in Groovy, and Java takes the other separator on every system.
        jar.display().to_string().replace('\\', "/")
    );
    write(repository.path(), "build.gradle", &build);
    run(Command::new("gradle")
        .args(["--no-daemon", "--quiet", "sendforthPlan", "--arguments=--output", "--arguments=plan.json"])
        .current_dir(repository.path()));
    expect_plan(repository.path());
}

#[test]
#[ignore = "needs a release's files and Maven; a workflow has both"]
fn maven_calls_plan() {
    let (repository, local) = (repository(), tempfile::tempdir().unwrap());
    let maven = || {
        let mut command = script("mvn", "cmd");
        command
            .args(["--batch-mode", "--quiet"])
            .arg(format!("-Dmaven.repo.local={}", local.path().display()))
            .current_dir(repository.path());
        command
    };
    // The coordinates are in the jar.
    run(maven().arg("install:install-file").arg(format!("-Dfile={}", package("sendforth-", ".jar").display())));
    run(maven().arg(format!("io.exadev:sendforth:{}:plan", version())).arg("-Dsendforth.arguments=--output,plan.json"));
    expect_plan(repository.path());
}

#[test]
#[ignore = "needs a release's files and .NET; a workflow has both"]
fn csharp_calls_plan() {
    let scratch = tempfile::tempdir().unwrap();
    let project = format!(
        r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <RestoreSources>{}</RestoreSources>
    <RestorePackagesPath>packages</RestorePackagesPath>
  </PropertyGroup>
  <ItemGroup><PackageReference Include="ExaDev.Sendforth" Version="{}" /></ItemGroup>
</Project>"#,
        packages().display(),
        version()
    );
    write(scratch.path(), "demo.csproj", &project);
    write(scratch.path(), "Program.cs", CSHARP);
    run(Command::new("dotnet").args(["run", "--"]).arg(repository().path()).current_dir(scratch.path()));
}

#[test]
#[ignore = "needs a release's files and Ruby; a workflow has both"]
fn ruby_calls_plan() {
    let scratch = tempfile::tempdir().unwrap();
    write(scratch.path(), "call.rb", RUBY);
    let gems = scratch.path().join("gems");
    // The gems that come with Ruby stay in reach, which they do not with `--install-dir`.
    run(script("gem", "cmd").args(["install", "--local", "--no-document"]).arg(package("sendforth-", ".gem")).env("GEM_HOME", &gems));
    run(Command::new("ruby").args(["-w", "-Eutf-8"]).arg(scratch.path().join("call.rb")).arg(repository().path()).env("GEM_HOME", &gems));
}

/// Copies the files that the release's tag will hold.
fn tagged(to: &Path) {
    let from = packages().join("tag");
    for file in packaging::making::files(&from).unwrap() {
        let place = to.join(file.strip_prefix(&from).unwrap());
        std::fs::create_dir_all(place.parent().unwrap()).unwrap();
        std::fs::copy(file, place).unwrap();
    }
}

/// Makes git read `address` from a directory, for the command and what it starts.
fn redirect(command: &mut Command, address: &str, directory: &Path) {
    let directory = directory.display().to_string().replace('\\', "/");
    command.env("GIT_CONFIG_COUNT", "1").env("GIT_CONFIG_KEY_0", format!("url.{directory}.insteadOf")).env("GIT_CONFIG_VALUE_0", address);
}

/// A Go program that uses the module, with directories of its own for everything that Go keeps.
struct GoProgram {
    scratch: TempDir,
    module: String,
}

impl GoProgram {
    fn new(module: &str) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        write(scratch.path(), "main.go", GO.replace("MODULE", module).trim_start());
        write(scratch.path(), "go.mod", "module demo\n\ngo 1.25.0\n");
        Self { scratch, module: module.to_owned() }
    }

    fn command(&self) -> Command {
        let own = |name: &str| self.scratch.path().join(name);
        let mut command = Command::new("go");
        command.current_dir(self.scratch.path());
        command.env("GOMODCACHE", own("modules")).env("GOFLAGS", "-modcacherw").env("CGO_ENABLED", "0").env("GOTOOLCHAIN", "auto");
        // Where Go looks for the cache of a user: on Linux, macOS and Windows.
        command.env("GOCACHE", own("build")).env("XDG_CACHE_HOME", self.cache()).env("LocalAppData", self.cache());
        if cfg!(target_os = "macos") {
            command.env("HOME", self.scratch.path());
        }
        command
    }

    fn cache(&self) -> PathBuf {
        self.scratch.path().join(if cfg!(target_os = "macos") { "Library/Caches" } else { "cache" })
    }

    fn call(&self) -> bool {
        self.command().arg("run").arg(".").arg(repository().path()).status().unwrap().success()
    }
}

/// The path of the module in `go.mod`.
fn module() -> String {
    let manifest = std::fs::read_to_string(packages().join("tag/go.mod")).unwrap();
    manifest.lines().next().unwrap().strip_prefix("module ").unwrap().to_owned()
}

/// The name of the shared library for this platform.
fn library() -> PathBuf {
    let system = if cfg!(target_os = "macos") {
        "apple-darwin.dylib"
    } else if cfg!(windows) {
        "pc-windows-msvc.dll"
    } else {
        "unknown-linux-gnu.so"
    };
    package("libsendforth-", &format!("{}-{system}", std::env::consts::ARCH))
}

#[test]
#[ignore = "needs a release's files and Go; a workflow has both"]
fn go_calls_plan() {
    if released() {
        let program = GoProgram::new("github.com/ExaDev/sendforth");
        run(program.command().args(["get", &format!("{}@v{}", program.module, version())]));
        assert!(program.call());
        return;
    }
    let (program, origin) = (GoProgram::new(&module()), tempfile::tempdir().unwrap());
    tagged(origin.path());
    commit(origin.path(), &format!("v{}", version()));
    let mut get = program.command();
    redirect(&mut get, &format!("https://{}", program.module), origin.path());
    run(get.env("GOPRIVATE", &program.module).args(["get", &format!("{}@v{}", program.module, version())]));
    // The release is not out, so its library is where the package would have put it.
    let place = program.cache().join("sendforth").join(version());
    std::fs::create_dir_all(&place).unwrap();
    std::fs::copy(library(), place.join(library().file_name().unwrap())).unwrap();
    assert!(program.call());
}

#[test]
#[ignore = "needs a release's files and Go; a workflow has both"]
fn go_fetches_the_library_once_and_refuses_another() {
    if released() {
        return;
    }
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", server.server_addr());
    let origin = tempfile::tempdir().unwrap();
    tagged(origin.path());
    let source = std::fs::read_to_string(origin.path().join("library.go")).unwrap();
    let line = source.lines().find(|line| line.starts_with("const releases = ")).unwrap().to_owned();
    assert!(line.ends_with(&format!("/releases/download/v{}/\"", version())), "{line}");
    write(origin.path(), "library.go", &source.replace(&line, &format!("const releases = \"{address}\"")));
    let program = GoProgram::new(&module());
    run(program.command().args(["mod", "edit", &format!("-replace={}={}", program.module, origin.path().display())]));
    run(program.command().args(["mod", "tidy"]));

    let content = std::fs::read(library()).unwrap();
    let requests = std::thread::scope(|scope| {
        let served = scope.spawn(|| {
            let mut requests = Vec::new();
            // The first answer is another file, and the second the right one.
            while let Ok(request) = server.recv() {
                requests.push(request.url().to_owned());
                let body = if requests.len() == 1 { b"another".to_vec() } else { content.clone() };
                request.respond(tiny_http::Response::from_data(body)).unwrap();
            }
            requests
        });
        let results = [program.call(), program.call(), program.call()];
        server.unblock();
        let requests = served.join().unwrap();
        assert_eq!(results, [false, true, true]);
        requests
    });
    assert_eq!(requests, vec![format!("/{}", library().file_name().unwrap().to_str().unwrap()); 2]);
}

#[test]
#[ignore = "needs a release's files and Go; a workflow has both"]
fn the_go_module_is_laid_out_as_gofmt_does() {
    if released() {
        return;
    }
    let origin = tempfile::tempdir().unwrap();
    tagged(origin.path());
    let output = Command::new("gofmt").args(["-l", "."]).current_dir(origin.path()).output().unwrap();
    assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    run(Command::new("go").args(["vet", "."]).current_dir(origin.path()));
}

#[test]
#[ignore = "needs a release's files and Swift; a workflow has both"]
fn swift_calls_plan() {
    let (scratch, origin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let address = if released() { "https://github.com/ExaDev/sendforth".to_owned() } else { format!("https://{}", module()) };
    let manifest = format!(
        r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(
    name: "demo",
    platforms: [.macOS(.v13)],
    dependencies: [.package(url: "{address}", exact: "{}")],
    targets: [.executableTarget(name: "demo", dependencies: [.product(name: "Sendforth", package: "sendforth")])]
)
"#,
        version()
    );
    write(scratch.path(), "Package.swift", &manifest);
    write(scratch.path(), "Sources/demo/main.swift", SWIFT);
    let mut swift = Command::new("swift");
    if !released() {
        tagged(origin.path());
        let archive = package("Sendforth", ".xcframework.zip");
        let checksum =
            Command::new("swift").args(["package", "compute-checksum"]).arg(&archive).current_dir(scratch.path()).output().unwrap();
        let checksum = String::from_utf8(checksum.stdout).unwrap();
        let place =
            format!("url: \"{address}/releases/download/v{}/Sendforth.xcframework.zip\", checksum: \"{}\"", version(), checksum.trim());
        let manifest = std::fs::read_to_string(origin.path().join("Package.swift")).unwrap();
        assert!(manifest.contains(&place), "{manifest}\ndoes not hold\n{place}");
        // The release is not out, so the framework is in the package.
        write(origin.path(), "Package.swift", &manifest.replace(&place, "path: \"Sendforth.xcframework\""));
        run(Command::new("unzip").arg("-q").arg(&archive).arg("-d").arg(origin.path()));
        commit(origin.path(), &format!("v{}", version()));
        redirect(&mut swift, &address, origin.path());
    }
    // Build and run in separate invocations: on macOS 15 with Swift 6.1, `swift run` calls `execv` inside `swift-package` right after `URLSession` downloads a remote binary target, and the kernel terminates `swift-package` with SIGKILL before `demo` starts.
    let mut build = Command::new("swift");
    if !released() {
        redirect(&mut build, &address, origin.path());
    }
    let built = build.arg("build").current_dir(scratch.path()).output().unwrap();
    let said = [built.stdout, built.stderr].map(|text| String::from_utf8_lossy(&text).into_owned()).concat();
    assert!(built.status.success(), "{said}");
    assert!(!said.contains("built for newer"), "the library needs a newer macOS than the package says: {said}");
    let repository = repository();
    let output = swift.args(["run", "--skip-build", "demo"]).arg(repository.path()).current_dir(scratch.path()).output().unwrap();
    let ran = [output.stdout, output.stderr].map(|text| String::from_utf8_lossy(&text).into_owned()).concat();
    assert!(output.status.success(), "{ran}");
}
