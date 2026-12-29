//! The steps that make the packages. They run in the root of the repository.
//!
//! Each platform's runner makes the parts that only it can make, with [`library`]. One runner then puts them together, with [`packages`]. The files that people fetch by the release's tag come last, from [`tag`], because they hold the digests of others.

use crate::release::{self, FRAMEWORK, Release, built};
use crate::{action, go, jvm, model, node, python, ruby, swift};
use anyhow::{Context as _, Result, ensure};
use sendforth_core::build::{RECORD, Record};
use sendforth_core::plan::Plan;
use sendforth_core::target::{Arch, Os, Target};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The crate that the packages are made from.
const CRATE: &str = "crates/sendforth";
/// Where the parts for the packages go. A workflow carries it from one runner to the next.
const PARTS: &str = "library";
/// Where the release's files go.
const FILES: &str = "dist";

/// Runs a command, and fails when it does.
fn run(command: &mut Command) -> Result<()> {
    let status = command.status().with_context(|| format!("{command:?} cannot start; is it installed?"))?;
    ensure!(status.success(), "{command:?} failed ({status})");
    Ok(())
}

/// The oldest macOS that the packages run on, which is the first for Arm.
const OLDEST_MACOS: &str = "11.0";

/// BoltFFI's command that packs the crate for one language. A type that the language cannot have is a failure and not a gap.
fn boltffi(language: &str) -> Command {
    let mut command = Command::new("boltffi");
    // Without it, the C code in the library is compiled for the macOS of the machine that builds it.
    command.args(["pack", "--deny-skipped", language, "--release"]).env("MACOSX_DEPLOYMENT_TARGET", OLDEST_MACOS).current_dir(CRATE);
    command
}

/// Packs the crate for one language, and returns the directory with the result.
fn pack(language: &str, arguments: &[&str]) -> Result<PathBuf> {
    run(boltffi(language).args(arguments))?;
    Ok(Path::new(CRATE).join("dist").join(language))
}

/// Every file below a directory, sorted.
///
/// # Errors
///
/// Fails when a directory cannot be read.
pub fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(directory).with_context(|| format!("{} cannot be read", directory.display()))? {
        let path = entry?.path();
        if path.is_dir() { found.extend(files(&path)?) } else { found.push(path) }
    }
    found.sort();
    Ok(found)
}

/// Copies a file, and makes the directory that it goes to.
fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(directory) = to.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::copy(from, to).with_context(|| format!("{} cannot be copied to {}", from.display(), to.display()))?;
    Ok(())
}

/// Copies every file below one directory to the same place below another.
fn copy_all(from: &Path, to: &Path) -> Result<()> {
    files(from)?.iter().try_for_each(|file| copy(file, &to.join(file.strip_prefix(from)?)))
}

/// Writes a file, and makes the directory that it goes to.
fn write(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::write(path, content).with_context(|| format!("{} cannot be written", path.display()))
}

/// The path of a file with one extension below a directory.
fn only(directory: &Path, extension: &str) -> Result<PathBuf> {
    let found = files(directory)?.into_iter().find(|path| path.extension().is_some_and(|other| other == extension));
    found.with_context(|| format!("{} holds no .{extension} file", directory.display()))
}

/// Makes what only a runner of this platform can: the shared library and the wheel, which the release carries, and the parts of the packages that hold every platform.
///
/// # Errors
///
/// Fails when a tool does, or is not installed.
pub fn library(target: &str, tag: &str, output: &Path) -> Result<()> {
    let target = Target::parse(target)?;
    let parts = Path::new(PARTS);

    // The .NET package is made again later, with every platform's library. Here it shows that this platform's one works.
    let csharp = pack("csharp", &[])?;
    let shared = files(&csharp.join("runtimes"))?.into_iter().find(|path| path.ends_with(built(&target)));
    let shared = shared.context("BoltFFI made no shared library")?;
    copy(&shared, &output.join(release::library(tag, &target)))?;
    copy(&shared, &parts.join("native").join(&target.triple).join(built(&target)))?;

    wheel(&target, output)?;
    java(&target, &shared, &parts.join("java"))?;
    // It links the crate itself again, because Node.js loads the library as an addon too.
    copy_all(&pack("node", &["--experimental"])?, &parts.join("node"))?;

    // One runner makes the framework for both of a Mac's architectures.
    if (target.os, target.arch) == (Os::Macos, Arch::Arm64) {
        let apple = pack("apple", &["--layout", "bundled"])?;
        let archive = format!("{FRAMEWORK}.xcframework.zip");
        copy(&apple.join(&archive), &output.join(&archive))?;
        copy_all(&apple.join("Sources"), &parts.join("swift/Sources"))?;
        copy_all(&apple.join("FFI"), &parts.join("swift/FFI"))?;
    }
    Ok(())
}

/// Makes the wheel of this platform, for each Python that `SENDFORTH_PYTHONS` names or for the one on the path.
fn wheel(target: &Target, output: &Path) -> Result<()> {
    let pythons = std::env::var_os("SENDFORTH_PYTHONS");
    let pythons: Vec<PathBuf> = pythons.as_deref().map(std::env::split_paths).into_iter().flatten().collect();
    let mut command = boltffi("python");
    for python in &pythons {
        command.arg("--python").arg(python);
    }
    run(&mut command)?;
    let mut made = BTreeMap::new();
    for path in files(&Path::new(CRATE).join("dist/python/wheelhouse"))? {
        let name = path.file_name().and_then(|name| name.to_str()).context("a wheel has no usable name")?;
        made.insert(name.to_owned(), std::fs::read(&path)?);
    }
    let (name, content) = python::merge(&made, target, &std::fs::read("LICENSE")?)?;
    write(&output.join(name), content)
}

/// Where the Java bindings look for the libraries of a platform in the jar.
const fn java_directory(target: &Target) -> &'static str {
    match (target.os, target.arch) {
        (Os::Macos, Arch::Arm64) => "native/darwin-arm64",
        (Os::Macos, _) => "native/darwin-x86_64",
        (Os::Linux, Arch::Arm64) => "native/linux-aarch64",
        (Os::Linux, _) => "native/linux-x86_64",
        (Os::Windows, Arch::Arm64) => "native/windows-aarch64",
        (Os::Windows, _) => "native/windows-x86_64",
    }
}

/// The name of the library that joins the Java bindings to the shared library.
fn joining(target: &Target) -> String {
    built(target).replace("sendforth", "sendforth_jni")
}

/// Makes the Java bindings, and the library that joins them to the shared library `shared`.
///
/// BoltFFI would put a copy of the whole program into that library. This one is small and finds the shared library beside itself, which is where the bindings put both.
fn java(target: &Target, shared: &Path, parts: &Path) -> Result<()> {
    let sources = std::path::absolute(parts)?.join("sources");
    run(Command::new("boltffi").args(["generate", "java", "--deny-skipped", "--output"]).arg(&sources).current_dir(CRATE))?;
    let glue = sources.join("jni/jni_glue.c");
    ensure!(glue.is_file(), "BoltFFI wrote no {}", glue.display());
    let home = PathBuf::from(home("JAVA_HOME")?).join("include");
    let native = parts.join("natives").join(java_directory(target));
    copy(shared, &native.join(built(target)))?;
    let joined = native.join(joining(target));
    let scratch = tempfile::tempdir()?;
    let include = |directory: &str| {
        let mut argument = std::ffi::OsString::from("-I");
        argument.push(home.join(directory));
        argument
    };
    let mut compiler;
    if target.os == Os::Windows {
        // The linker takes the names of the shared library's functions from the file that Cargo writes beside it.
        let names = Path::new("target").join(&target.triple).join("release/sendforth.dll.lib");
        compiler = Command::new("clang-cl");
        compiler
            .arg(format!("--target={}", target.triple))
            .args(["/LD", "/O2", "/std:c11"])
            .arg(include(""))
            .arg(include("win32"))
            .arg(&glue);
        let mut output = std::ffi::OsString::from("/OUT:");
        output.push(std::path::absolute(&joined)?);
        compiler.arg("/link").arg(std::path::absolute(names)?).arg(output).current_dir(scratch.path());
    } else {
        let (system, origin) = if target.os == Os::Macos { ("darwin", "@loader_path") } else { ("linux", "$ORIGIN") };
        compiler = Command::new("cc");
        compiler.args(["-shared", "-fPIC", "-O2", "-s", "-o"]).arg(&joined).arg(&glue).arg(include("")).arg(include(system));
        compiler.arg(native.join(built(target))).arg(format!("-Wl,-rpath,{origin}"));
    }
    run(&mut compiler)
}

/// Puts the parts of every platform together: the jar, the .NET package and the gem, which are files of the release, and the npm package, which `sendforth pack` packs.
///
/// # Errors
///
/// Fails when a part is missing, or a tool fails or is not installed.
pub fn packages(release: &Release) -> Result<()> {
    std::fs::create_dir_all(FILES)?;
    let mut made = jar(release)?;
    made.push(nuget(release)?);
    made.push(gem(release)?);
    npm(release)?;
    // With this, a repeated release keeps the files that it has, as it does for those of a build.
    let record = Record { tag: release.tag.clone(), files: made };
    write(&Path::new(FILES).join(format!("packages{RECORD}")), serde_json::to_string_pretty(&record)?)
}

/// The jars in a directory, for a class path.
fn jars(directory: &str) -> Result<Vec<PathBuf>> {
    let found = files(Path::new(directory))?;
    Ok(found.into_iter().filter(|path| path.extension().is_some_and(|extension| extension == "jar")).collect())
}

/// The directory of a tool that a variable names.
fn home(variable: &str) -> Result<String> {
    std::env::var(variable).with_context(|| format!("{variable} is not set; it names the directory of the tool whose plugin is compiled"))
}

/// Compiles the bindings and the plugins, and packs them with the libraries and descriptions. Kotlin uses the same classes. Returns the names of the files.
fn jar(release: &Release) -> Result<Vec<String>> {
    let parts = Path::new(PARTS);
    let scratch = tempfile::tempdir()?;
    let (sources, classes) = (scratch.path().join("sources"), scratch.path().join("classes"));
    for (path, source) in jvm::sources() {
        write(&sources.join(path), source)?;
    }
    let mut tools = jars(&format!("{}/lib", home("GRADLE_HOME")?))?;
    tools.extend(jars(&format!("{}/lib", home("MAVEN_HOME")?))?);
    let java = |directory: &Path| -> Result<Vec<PathBuf>> {
        Ok(files(directory)?.into_iter().filter(|path| path.extension().is_some_and(|extension| extension == "java")).collect())
    };
    run(Command::new("javac")
        .args(["-encoding", "UTF-8", "--release", jvm::JAVA_VERSION, "-parameters", "--class-path"])
        .arg(std::env::join_paths(&tools)?)
        .arg("-d")
        .arg(&classes)
        .args(java(&parts.join("java/sources"))?)
        .args(java(&sources)?))?;

    let name = format!("{}-{}", jvm::ARTIFACT, release.version);
    let mut archive = zip::ZipWriter::new(File::create(Path::new(FILES).join(format!("{name}.jar")))?);
    let options = zip::write::SimpleFileOptions::default();
    let mut add = |path: &str, content: &[u8]| -> Result<()> {
        archive.start_file(path, options)?;
        Ok(archive.write_all(content)?)
    };
    for (path, content) in jvm::descriptions(release)? {
        add(&path, content.as_bytes())?;
    }
    add("META-INF/LICENSE", &std::fs::read("LICENSE")?)?;
    let natives = parts.join("java/natives");
    for target in &release.targets {
        for library in [built(target), joining(target)] {
            let path = natives.join(java_directory(target)).join(library);
            ensure!(path.is_file(), "{} is missing; the jar would not work on {}", path.display(), target.triple);
        }
    }
    for directory in [classes, natives] {
        for file in files(&directory)? {
            let path = file.strip_prefix(&directory)?.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/");
            add(&path, &std::fs::read(&file)?)?;
        }
    }
    archive.finish()?;
    write(&Path::new(FILES).join(format!("{name}.pom")), jvm::project(release)?)?;
    Ok(vec![format!("{name}.jar"), format!("{name}.pom")])
}

/// Makes the .NET package from the library of every platform, and returns its name.
fn nuget(release: &Release) -> Result<String> {
    let mut platforms = Vec::new();
    for target in &release.targets {
        let library = built(target);
        // Where Cargo would have put it, had it been built here.
        copy(
            &Path::new(PARTS).join("native").join(&target.triple).join(&library),
            &Path::new("target").join(&target.triple).join("release").join(&library),
        )?;
        let system = match target.os {
            Os::Macos => "osx",
            Os::Linux => "linux",
            Os::Windows => "win",
        };
        platforms.push(format!("{system}-{}", if target.arch == Arch::Arm64 { "arm64" } else { "x64" }));
    }
    let settings = serde_json::json!({ "targets": { "csharp": { "runtime_identifiers": platforms } } });
    let scratch = tempfile::tempdir()?;
    let overlay = scratch.path().join("platforms.toml");
    write(&overlay, toml::to_string(&settings)?)?;
    let overlay = overlay.to_str().context("the temporary directory has a name that is not text")?;
    let made = pack("csharp", &["--no-build", "--overlay", overlay])?;
    let package = only(&made.join("packages"), "nupkg")?;
    let name = package.file_name().and_then(|name| name.to_str()).context("the package has no usable name")?;
    copy(&package, &Path::new(FILES).join(name))?;
    Ok(name.to_owned())
}

/// Makes the gem, and returns its name.
fn gem(release: &Release) -> Result<String> {
    let scratch = tempfile::tempdir()?;
    let mut held = vec!["lib/sendforth.rb".to_owned(), "LICENSE".to_owned()];
    write(&scratch.path().join("lib/sendforth.rb"), ruby::code(release, &model::model()?))?;
    copy(Path::new("LICENSE"), &scratch.path().join("LICENSE"))?;
    for target in &release.targets {
        let path = format!("lib/{}", ruby::library(target));
        copy(&Path::new(PARTS).join("native").join(&target.triple).join(built(target)), &scratch.path().join(&path))?;
        held.push(path);
    }
    write(&scratch.path().join("sendforth.gemspec"), ruby::specification(release, held))?;
    let name = format!("sendforth-{}.gem", release.version);
    let output = std::path::absolute(FILES)?.join(&name);
    run(Command::new("gem").args(["build", "--strict", "sendforth.gemspec", "--output"]).arg(output).current_dir(scratch.path()))?;
    Ok(name)
}

/// Puts the npm package together in the directory that sendforth's configuration names for it.
fn npm(release: &Release) -> Result<()> {
    let package = Path::new(PARTS).join("npm");
    copy_all(&Path::new(PARTS).join("node"), &package)?;
    for target in &release.targets {
        let path = package.join(node::library(target));
        ensure!(path.is_file(), "{} is missing; the npm package would not work on {}", path.display(), target.triple);
    }
    copy(Path::new("LICENSE"), &package.join("LICENSE"))?;
    node::files(release)?.into_iter().try_for_each(|(name, content)| write(&package.join(name), content))
}

/// Writes the files that people fetch by the release's tag: the GitHub action, the Go module and the Swift package. All three look for them at the root of the repository, at a tag that is `v` and the version.
///
/// # Errors
///
/// Fails when a file whose digest they hold is missing.
pub fn tag(plan: &Plan, release: &Release) -> Result<()> {
    let files = Path::new(FILES);
    std::fs::write("action.yml", action::file(plan, files)?)?;
    for (name, content) in go::files(release, &model::model()?, files)? {
        std::fs::write(name, content)?;
    }
    std::fs::write("Package.swift", swift::manifest(release, files)?)?;
    let swift = Path::new(PARTS).join("swift");
    copy_all(&swift.join("Sources"), Path::new("Sources"))?;
    copy_all(&swift.join("FFI"), Path::new("FFI"))
}

/// Checks that the files at the release's tag name the files that the release has, whose checksums `listed` has in the form that `sha256sum --check` reads.
///
/// # Errors
///
/// Fails when they name others. The tag has them already, so that release can only be deleted along with its tag and made again.
pub fn check(release: &Release, listed: &str) -> Result<()> {
    let tagged = |name: &str| -> Result<String> {
        let output = Command::new("git").args(["show", &format!("{}:{name}", release.tag)]).output()?;
        ensure!(output.status.success(), "{} holds no {name}: {}", release.tag, String::from_utf8_lossy(&output.stderr));
        Ok(String::from_utf8(output.stdout)?)
    };
    action::check(&tagged("action.yml")?, listed)?;
    let libraries: Vec<String> = release.targets.iter().map(|target| release::library(&release.tag, target)).collect();
    holds("library.go", &tagged("library.go")?, &libraries, listed)?;
    holds("Package.swift", &tagged("Package.swift")?, &[release.framework()], listed)
}

/// Checks that the text of `file` holds the digest that `listed` has for each of these names.
fn holds(file: &str, text: &str, names: &[String], listed: &str) -> Result<()> {
    for name in names {
        let digest = listed.lines().find_map(|line| line.strip_suffix(name.as_str())?.strip_suffix("  "));
        let digest = digest.with_context(|| format!("the release has no {name}, and the tagged {file} fetches it"))?;
        ensure!(
            text.contains(&format!("\"{digest}\"")),
            "the tagged {file} fetches another {name} than the release has; delete the draft and its tag, and run the workflow again"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tagged_file_must_hold_the_digest_of_each_file_that_it_fetches() {
        let names = ["a.so".to_owned(), "b.so".to_owned()];
        let text = "\"a.so\": \"11\", \"b.so\": \"22\"";
        let check = |listed: &str| holds("x", text, &names, listed).map_err(|error| error.to_string());
        assert_eq!(check("11  a.so\n22  b.so\n33  other-a.so\n"), Ok(()));
        assert!(check("11  a.so\n23  b.so\n").is_err_and(|error| error.contains("another b.so")));
        assert!(check("11  a.so\n").is_err_and(|error| error.contains("has no b.so")));
    }
}
