//! The operation that makes the files that registries take.

use crate::building::{Content, Member, tool, write_zip};
use crate::git::Git;
use crate::operation::{Context, Effect, Operation};
use crate::registry::{self, Kind};
use crate::releasing::write_manifests;
use crate::steps::{Report, Session};
use anyhow::{Context as _, Result, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::config::Ecosystem;
use sendforth_core::filter;
use sendforth_core::manifest::parse;
use sendforth_core::packages::Package;
use sendforth_core::plan::{Plan, Release};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Packs packages.
#[derive(Debug)]
pub struct Pack;

/// What `pack` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PackInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The directory to put the packages in.
    #[arg(long, value_name = "DIRECTORY", default_value = "packages")]
    #[serde(default = "output")]
    output: PathBuf,
    /// The registries to pack for, so that each job needs only the tools of its languages. All of them when left out.
    #[arg(value_enum, value_name = "REGISTRY")]
    #[serde(default)]
    only: Vec<Kind>,
}

fn output() -> PathBuf {
    "packages".into()
}

impl Operation for Pack {
    const NAME: &'static str = "pack";
    const ABOUT: &'static str = "Make the packages for the registries, with each language's own tool";
    const EFFECT: Effect = Effect::Local;
    type Input = PackInput;
    type Output = Report;

    fn run(input: PackInput, context: &Context) -> Result<Report> {
        let mut session = Session::open(context, &input.plan, Self::NAME)?;
        session.check_head()?;
        let output = std::path::absolute(&input.output)?;
        let earlier: BTreeSet<String> = session.plan.unpublished.iter().map(|entry| entry.commit.clone()).collect();
        for commit in earlier {
            session.at(&commit, |session| pack(session, &input.only, &output))?;
        }
        pack(&mut session, &input.only, &output)?;
        Ok(session.report)
    }
}

/// Packs the releases of the session's plan from its working tree, or `only` those for some registries.
fn pack(session: &mut Session, only: &[Kind], output: &Path) -> Result<()> {
    let plan = session.plan.clone();
    let is_wanted = |package: &Package| package.published && (only.is_empty() || only.iter().any(|kind| kind.takes(package)));
    let of = |ecosystem| -> Vec<&Release> {
        plan.releases.iter().filter(|release| release.package.ecosystem == ecosystem && is_wanted(&release.package)).collect()
    };
    let (crates, npm, mut python, galaxy) = (of(Ecosystem::Cargo), of(Ecosystem::Npm), of(Ecosystem::Python), of(Ecosystem::Galaxy));
    // A build makes the wheels of one without a manifest, and it has no source to pack.
    python.retain(|release| release.package.manifest.is_some());
    let (maven, dart, pods, jsr) = (of(Ecosystem::Maven), of(Ecosystem::Dart), of(Ecosystem::Cocoapods), of(Ecosystem::Jsr));
    if [&crates, &npm, &python, &galaxy, &maven, &dart, &pods, &jsr].iter().all(|releases| releases.is_empty()) {
        return Ok(());
    }
    let written = write_manifests(session)?;
    let root = session.git.directory().to_owned();
    let named = |release: &Release| format!("pack {} {}", release.package.id, release.version);
    if !session.report.dry_run {
        std::fs::create_dir_all(output).with_context(|| format!("{} cannot be made", output.display()))?;
    }
    if !crates.is_empty() {
        let names: Vec<&str> = crates.iter().map(|release| release.package.published_name.as_str()).collect();
        session.report.act(format!("pack the crates {}", names.join(", ")), || pack_crates(&root, &crates, output))?;
    }
    for release in npm {
        session.report.act(named(release), || pack_npm(&root, release, output))?;
    }
    for release in python {
        session.report.act(named(release), || pack_python(&root, release, output))?;
    }
    for release in galaxy {
        let git = session.git.clone();
        session.report.act(named(release), || pack_collection(&git, &plan, &written, release, output))?;
    }
    if let (Some(settings), false) = (&plan.config.publish.maven, maven.is_empty()) {
        let names: Vec<&str> = maven.iter().map(|release| release.package.published_name.as_str()).collect();
        session.report.act(format!("pack {}", names.join(", ")), || pack_maven(&root, &maven, &settings.arguments, output))?;
    }
    for release in dart {
        session.report.act(named(release), || pack_dart(&root, release, output))?;
    }
    for release in pods {
        session.report.act(named(release), || pack_pod(&root, release, output))?;
    }
    for release in jsr {
        let settings = plan.config.publish.jsr.clone().unwrap_or_default();
        session.report.act(named(release), || registry::pack_jsr(&settings, &root.join(&release.package.directory), release, output))?;
    }
    Ok(())
}

/// Packs an Ansible collection from a copy of what the repository holds of it and what the release has `written`. Ansible's own tool takes every file it finds, and the working tree has the plan and the packages in it.
fn pack_collection(git: &Git, plan: &Plan, written: &BTreeSet<String>, release: &Release, output: &Path) -> Result<()> {
    let copy = tempfile::tempdir()?;
    let extra = filter::globs(plan.config.commit.files.iter().map(String::as_str))?;
    let listed = |arguments: &[&str]| -> Result<Vec<String>> {
        let listing = git.run(arguments, &[])?;
        Ok(listing
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    };
    let mut paths = listed(&["ls-files", "-z"])?;
    paths.extend(
        listed(&["ls-files", "--others", "--exclude-standard", "-z"])?
            .into_iter()
            .filter(|path| extra.is_match(path) || written.contains(path)),
    );
    let directory = &release.package.directory;
    for path in paths {
        let inside =
            if directory.is_empty() { Some(path.as_str()) } else { path.strip_prefix(directory).and_then(|rest| rest.strip_prefix('/')) };
        let (Some(inside), source) = (inside, git.directory().join(&path)) else { continue };
        let target = copy.path().join(inside);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        copy_entry(&source, &target).with_context(|| format!("{path} cannot be copied"))?;
    }
    let mut command = Command::new("ansible-galaxy");
    command.args(["collection", "build", "--force", "--output-path"]).arg(output).arg(copy.path()).current_dir(copy.path());
    tool(&mut command)?;
    let file = format!("{}-{}.tar.gz", release.package.published_name.replace('.', "-"), release.version);
    ensure!(output.join(&file).is_file(), "`ansible-galaxy` did not make {file}");
    Ok(())
}

/// Copies a file, or a symbolic link as one, which Ansible keeps when it leads to a file of the collection.
fn copy_entry(source: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    if std::fs::symlink_metadata(source)?.is_symlink() {
        return Ok(std::os::unix::fs::symlink(std::fs::read_link(source)?, target)?);
    }
    std::fs::copy(source, target)?;
    Ok(())
}

/// Packs crates in one run, because one that needs another of them compiles against that one's new version, which no registry has yet.
fn pack_crates(root: &Path, releases: &[&Release], output: &Path) -> Result<()> {
    let manifest = |release: &Release| root.join(&release.package.directory).join("Cargo.toml");
    // Crates of different workspaces have different lockfiles and target directories, so each workspace is a run of its own.
    let mut workspaces: Vec<(PathBuf, PathBuf, Vec<&Release>)> = Vec::new();
    let mut elsewhere = false;
    for release in releases {
        let mut command = Command::new("cargo");
        command.args(["metadata", "--no-deps", "--format-version=1", "--manifest-path"]).arg(manifest(release));
        let metadata: Value = serde_json::from_slice(&tool(&mut command)?).context("cargo described the workspace in an unknown way")?;
        let directory =
            |name: &str| metadata.get(name).and_then(Value::as_str).map(PathBuf::from).with_context(|| format!("cargo named no {name}"));
        let (workspace, target) = (directory("workspace_root")?, directory("target_directory")?);
        // `publish` names the registries of a crate that is not for crates.io.
        let packages = metadata.get("packages").and_then(Value::as_array).into_iter().flatten();
        elsewhere |= packages
            .filter(|package| package.get("name").and_then(Value::as_str) == Some(&release.package.published_name))
            .any(|package| package.get("publish").is_some_and(Value::is_array));
        match workspaces.iter_mut().find(|(known, ..)| *known == workspace) {
            Some((.., members)) => members.push(release),
            None => workspaces.push((workspace, target, vec![release])),
        }
    }
    for (workspace, target, members) in workspaces {
        let mut command = Command::new("cargo");
        // The new versions are in the working tree and in no commit.
        command.args(["package", "--allow-dirty", "--manifest-path"]).arg(workspace.join("Cargo.toml"));
        if !elsewhere {
            // Cargo works this out by itself, except on a machine whose configuration puts a mirror in the place of crates.io.
            command.args(["--registry", "crates-io"]);
        }
        for release in &members {
            command.args(["--package", &release.package.published_name]);
        }
        tool(&mut command)?;
        for release in members {
            let file = format!("{}-{}.crate", release.package.published_name, release.version);
            let made = target.join("package").join(&file);
            std::fs::copy(&made, output.join(&file)).with_context(|| format!("cargo did not make {}", made.display()))?;
        }
    }
    Ok(())
}

/// Packs an npm package with the package manager that the repository uses, since only that one knows its `workspace:` ranges.
fn pack_npm(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let has = |file: &str| root.join(file).is_file();
    let directory = root.join(&release.package.directory);
    ensure!(
        directory.join("package.json").is_file(),
        "{} has no package.json; put the package together there, with what its build made, before this step",
        release.package.directory
    );
    let (program, arguments): (&str, &[&str]) = if has("pnpm-lock.yaml") {
        ("pnpm", &["pack", "--pack-destination"])
    } else if has("bun.lock") || has("bun.lockb") {
        ("bun", &["pm", "pack", "--destination"])
    } else if has("yarn.lock") {
        ("yarn", &["pack", "--out"])
    } else {
        ("npm", &["pack", "--pack-destination"])
    };
    // On Windows all but Bun are scripts, which have to be named in full.
    let mut command = Command::new(if cfg!(windows) && program != "bun" { format!("{program}.cmd") } else { program.to_owned() });
    command.args(arguments).current_dir(directory);
    let file = format!("{}-{}.tgz", release.package.published_name.trim_start_matches('@').replace('/', "-"), release.version);
    // Yarn wants the file's name where the others want its directory.
    command.arg(if program == "yarn" { output.join(&file) } else { output.to_owned() });
    tool(&mut command)?;
    let packed = std::fs::read(output.join(&file)).with_context(|| format!("`{program}` did not make {file}"))?;
    let missing = registry::missing_files(&packed)?;
    ensure!(missing.is_empty(), "{file} does not hold {}, which its package.json names", missing.join(", "));
    Ok(())
}

/// Packs a Python package's source, and a wheel too unless it needs one for each platform, which `build` makes.
fn pack_python(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let directory = root.join(&release.package.directory);
    let text = std::fs::read_to_string(directory.join("pyproject.toml"))?;
    let manifest = parse("pyproject.toml", &text).map_err(anyhow::Error::msg)?;
    let backend = manifest.pointer("/build-system/build-backend").and_then(Value::as_str).unwrap_or_default();
    let mut command;
    if backend == "maturin" {
        command = Command::new("maturin");
        command.args(["sdist", "--out"]);
    } else if Command::new("uv").arg("--version").output().is_ok_and(|output| output.status.success()) {
        command = Command::new("uv");
        command.args(["build", "--package", &release.package.published_name, "--out-dir"]);
    } else {
        command = Command::new(if cfg!(windows) { "python" } else { "python3" });
        command.args(["-m", "build", "--outdir"]);
    }
    tool(command.arg(output).current_dir(&directory)).map(|_| ())
}

/// A program of the repository itself, such as `mvnw`, or the one of the machine. On Windows both are scripts, which have to be named in full.
fn wrapped(directory: &Path, wrapper: &str, program: &str, extensions: (&str, &str)) -> Command {
    let (theirs, ours) = if cfg!(windows) { extensions } else { ("", "") };
    let wrapper = directory.join(format!("{wrapper}{theirs}"));
    if wrapper.is_file() { Command::new(wrapper) } else { Command::new(format!("{program}{ours}")) }
}

/// The highest directory above `directory`, or itself, that holds one of these files.
fn highest(root: &Path, directory: &str, files: &[&str]) -> PathBuf {
    let above = Path::new(directory).ancestors().map(|above| root.join(above));
    let holding = above.filter(|above| files.iter().any(|file| above.join(file).is_file()));
    holding.last().unwrap_or_else(|| root.join(directory))
}

/// Has Maven or Gradle put the packages into a repository of files, and packs the files of each version from there.
fn pack_maven(root: &Path, releases: &[&Release], arguments: &[String], output: &Path) -> Result<()> {
    let staging = tempfile::tempdir()?;
    let mut builds: BTreeSet<(bool, PathBuf)> = BTreeSet::new();
    for release in releases {
        let gradle = release.package.manifest.as_deref().is_some_and(|manifest| manifest.contains("build.gradle"));
        let files: &[&str] = if gradle { &["settings.gradle.kts", "settings.gradle"] } else { &["pom.xml"] };
        builds.insert((gradle, highest(root, &release.package.directory, files)));
    }
    for (gradle, directory) in builds {
        let mut command;
        if gradle {
            command = wrapped(&directory, "gradlew", "gradle", (".bat", ".bat"));
            command.arg("publishToMavenLocal").arg(format!("-Dmaven.repo.local={}", staging.path().display()));
        } else {
            command = wrapped(&directory, "mvnw", "mvn", (".cmd", ".cmd"));
            // The goal is named in full, because a project can have another plugin in the place of `deploy`, which would publish at once.
            command.args([
                "--batch-mode",
                "-DskipTests",
                "-Dgpg.skip",
                "verify",
                "org.apache.maven.plugins:maven-deploy-plugin:3.1.4:deploy",
            ]);
            command.arg(format!("-DaltDeploymentRepository=here::{}", file_address(staging.path())));
        }
        // What they print is no result of this step.
        std::io::stderr().write_all(&tool(command.args(arguments).current_dir(&directory))?)?;
    }
    for release in releases {
        let (name, version) = (&release.package.published_name, release.version.to_string());
        let (group, artifact) = name.split_once(':').with_context(|| format!("`{name}` has no group"))?;
        let place = format!("{}/{artifact}/{version}", group.replace('.', "/"));
        let made = staging.path().join(&place);
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&made).with_context(|| format!("neither Maven nor Gradle made {name} {version}"))? {
            let entry = entry?;
            let file = entry.file_name().to_string_lossy().into_owned();
            let is_derived = [".md5", ".sha1", ".sha256", ".sha512", ".asc"].iter().any(|end| file.ends_with(end));
            if file.starts_with(&format!("{artifact}-{version}")) && !is_derived {
                files.push(Member { name: format!("{place}/{file}"), content: Content::File(std::fs::read(entry.path())?, 0o644) });
            }
        }
        files.sort_by(|one, other| one.name.cmp(&other.name));
        let has = |end: &str| files.iter().any(|file| file.name == format!("{place}/{artifact}-{version}{end}"));
        ensure!(has(".pom"), "neither Maven nor Gradle made a POM of {name} {version}");
        for (what, end) in [("sources", "-sources.jar"), ("documentation", "-javadoc.jar")] {
            ensure!(
                !has(".jar") || has(end),
                "{name} has no jar of its {what}, and Maven Central refuses it; have the build make one, with `publish.maven.arguments` if it takes a profile"
            );
        }
        write_zip(File::create(output.join(registry::bundle_name(name, &release.version)))?, &files, "")?;
    }
    Ok(())
}

/// A directory as an address.
fn file_address(path: &Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" })
}

/// Packs a Dart package with its own tool, which leaves out what `.pubignore` names.
fn pack_dart(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let directory = root.join(&release.package.directory);
    let manifest = parse("pubspec.yaml", &std::fs::read_to_string(directory.join("pubspec.yaml"))?).map_err(anyhow::Error::msg)?;
    // Only Flutter's copy of the tool knows the packages that come with Flutter.
    let flutter = manifest.pointer("/environment/flutter").or_else(|| manifest.pointer("/dependencies/flutter")).is_some();
    let program = if flutter { "flutter" } else { "dart" };
    let mut command = Command::new(if cfg!(windows) { format!("{program}.bat") } else { program.to_owned() });
    let file = output.join(format!("{}-{}.pub.tar.gz", release.package.published_name, release.version));
    command.args(["pub", "publish", "--to-archive"]).arg(&file).current_dir(directory);
    std::io::stderr().write_all(&tool(&mut command)?)?;
    ensure!(file.is_file(), "`{program}` did not make {}", file.display());
    Ok(())
}

/// Writes a podspec as JSON, which a repository of podspecs can hold without anybody running it as Ruby.
fn pack_pod(root: &Path, release: &Release, output: &Path) -> Result<()> {
    let manifest = root.join(release.package.manifest.as_deref().context("the package has no podspec")?);
    let text = if manifest.extension().is_some_and(|extension| extension == "json") {
        std::fs::read(&manifest)?
    } else {
        tool(Command::new("pod").args(["ipc", "spec"]).arg(&manifest))?
    };
    let specification: Value = serde_json::from_slice(&text).context("`pod ipc spec` printed no JSON")?;
    let version = specification.get("version").and_then(Value::as_str).unwrap_or_default();
    ensure!(
        version == release.version.to_string(),
        "{} has the version `{version}`, and the plan has {}",
        manifest.display(),
        release.version
    );
    let file = output.join(format!("{}-{}.podspec.json", release.package.published_name, release.version));
    std::fs::write(file, serde_json::to_vec_pretty(&specification)?)?;
    Ok(())
}
