//! The operation that compiles one target and packs it.

mod kinds;

use crate::bundling;
use crate::credentials;
use crate::digest;
use crate::git::Git;
use crate::hooks::shell;
use crate::linux::{self, Contents};
use crate::operation::{Context, Effect, Operation};
use crate::releasing::write_manifests;
use crate::steps::{Report, Session};
use crate::{macos, sbom, windows};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use flate2::{Compression, GzBuilder};
use schemars::JsonSchema;
use sendforth_core::build::{Prepared, Record};
use sendforth_core::buildable;
use sendforth_core::config::{
    ArchiveFormat, BuildKind, Checksums, MacPackages, SelfExtracting, SelfExtractingCompression, Upx, WindowsPackages,
};
use sendforth_core::pattern::Pattern;
use sendforth_core::plan::Plan;
use sendforth_core::plugin::{Call, PluginStep};
use sendforth_core::target::{Arch, Os, compiled_targets};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Compiles.
#[derive(Debug)]
pub struct MakeBuild;

/// What `build` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The build's name in the configuration. Needed only when there are several.
    #[arg(long)]
    #[serde(default)]
    build: Option<String>,
    /// The Rust target triple to build for.
    #[arg(long)]
    target: String,
    /// The directory to put the files in.
    #[arg(long, value_name = "DIRECTORY", default_value = "dist")]
    #[serde(default = "output")]
    output: PathBuf,
}

fn output() -> PathBuf {
    "dist".into()
}

impl Operation for MakeBuild {
    const NAME: &'static str = "build";
    const ABOUT: &'static str = "Compile one target at the planned version, and pack it";
    const EFFECT: Effect = Effect::Local;
    type Input = BuildInput;
    type Output = Report;

    fn run(input: BuildInput, context: &Context) -> Result<Report> {
        let mut session = Session::open(context, &input.plan, Self::NAME)?;
        session.check_head()?;
        let earlier =
            session.plan.jobs.iter().find(|job| {
                job.target == input.target && input.build.as_ref().is_none_or(|name| *name == job.build) && job.commit.is_some()
            });
        match earlier.and_then(|job| job.commit.clone()) {
            Some(commit) => session.at(&commit, |session| make(session, &input))?,
            None => make(&mut session, &input)?,
        }
        Ok(session.report)
    }
}

/// Does what `input` asks for in the session's working tree.
fn make(session: &mut Session, input: &BuildInput) -> Result<()> {
    let plan = session.plan.clone();
    let name = match (&input.build, plan.config.build.keys().collect::<Vec<_>>().as_slice()) {
        (Some(name), _) => name.clone(),
        (None, [only]) => (*only).clone(),
        (None, []) => bail!("the configuration has no `build`"),
        (None, all) => {
            bail!("say with `--build` which one to make: {}", all.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", "))
        }
    };
    let job = Prepared::new(&plan, &name, &input.target)?;
    let problems = buildable::installers(&name, job.build);
    ensure!(problems.is_empty(), "build.{name}: {}", problems.join("; "));
    // A secret or a tool that is missing is found here, and not after an hour of compiling.
    let platform = if session.report.dry_run { None } else { Platform::open(&job)? };
    write_manifests(session)?;
    let output = std::path::absolute(&input.output)?;
    let call = |plan| Call::Build { plan, build: name.clone(), target: input.target.clone(), output: output.display().to_string() };
    let root = session.git.directory().to_owned();
    let compiled = tempfile::tempdir()?;
    let Some(made) = session.report.act(format!("compile {name} for {}", input.target), || {
        std::fs::create_dir_all(&output)?;
        compile(&job, &plan, &root, compiled.path(), &output)
    })?
    else {
        for file in job.assets().into_iter().chain(session.plugins(PluginStep::Build, call)?) {
            session.report.act(format!("write {file}"), || Ok(()))?;
        }
        return Ok(());
    };
    // The programs as the compiler left them, which say what they are made of.
    let linked = if let Made::Programs(programs) = &made { programs.clone() } else { Vec::new() };
    let mut made = match made {
        Made::Programs(mut programs) => {
            if let Some(settings) = job.build.upx.as_ref().filter(|_| job.is_compressed()) {
                let place = compiled.path().join("upx");
                programs = session.report.act("compress the programs with UPX", || upx(settings, &programs, &place))?.unwrap_or(programs);
            }
            // A signature is of the program as people get it.
            if let Some(platform) = &platform {
                let place = compiled.path().join("signed");
                let signed = session.report.act("sign the programs", || platform.sign(&job, &root, &programs, &place))?;
                programs = signed.unwrap_or(programs);
            }
            let members = of_programs(&job, &root, &programs)?;
            let mut made = archive(&job, &root, &members, &programs, &output)?;
            if let Some(settings) = &job.build.linux {
                for (format, file) in job.linux_packages() {
                    let path = output.join(file);
                    linux::write(format, &Contents::gather(&job, settings, &plan, &root, &programs)?, &path)?;
                    made.push(path);
                }
            }
            if let Some(platform) = &platform {
                made.extend(platform.package(&job, &root, &programs, &output)?);
            }
            for (bundle, name, file) in job.bundles() {
                let path = output.join(file);
                bundling::write(*bundle, name, &job, &plan, &root, &programs, &path)?;
                made.push(path);
            }
            made.extend(self_extracting(&job, &root, &members, compiled.path(), &output)?);
            made
        }
        Made::Tree(directory) => {
            let mut members = of_tree(&directory)?;
            members.extend(more_files(&job, &root)?);
            ensure!(job.archive().is_some(), "build.{name}: a directory has to go into an archive, so `archive.format` cannot be `none`");
            let mut made = archive(&job, &root, &members, &[], &output)?;
            made.extend(self_extracting(&job, &root, &members, compiled.path(), &output)?);
            made
        }
        Made::Files(files) => files,
    };
    made.extend(sbom::write(&job, &plan, &root, &linked, &output)?);
    for file in session.plugins(PluginStep::Build, call)? {
        let path = output.join(&file);
        ensure!(path.is_file(), "a plugin says that it wrote {}, which does not exist", path.display());
        made.push(path);
    }
    let mut names = Vec::new();
    for path in made {
        let file = path.file_name().context("a file has no name")?.to_string_lossy().into_owned();
        session.report.act(format!("write {file}"), || Ok(()))?;
        if matches!(plan.config.release.checksums, Checksums::Each | Checksums::Both) {
            let sha256 = digest::of(File::open(&path)?)?;
            std::fs::write(output.join(format!("{file}.sha256")), format!("{sha256}  {file}\n"))?;
            session.report.act(format!("write {file}.sha256"), || Ok(()))?;
            names.push(format!("{file}.sha256"));
        }
        names.push(file);
    }
    // The files of a version that was tagged before go to its registry and to no release.
    let is_new = plan.jobs.iter().any(|entry| entry.build == name && entry.target == input.target && entry.commit.is_none());
    if let Some(record) = job.record().filter(|_| is_new) {
        let made = Record { tag: job.release.tag.clone(), files: names };
        session
            .report
            .act(format!("write {record}"), || Ok(std::fs::write(output.join(&record), serde_json::to_string_pretty(&made)?)?))?;
    }
    Ok(())
}

/// What only a target's own system can do with its programs, ready to be done.
enum Platform<'a> {
    Macos(&'a MacPackages, Box<macos::Signer>),
    Windows(&'a WindowsPackages),
}

impl<'a> Platform<'a> {
    /// What the job is to do, or `None` when nothing is configured for its system.
    fn open(job: &Prepared<'a>) -> Result<Option<Self>> {
        Ok(match (job.target.os, &job.build.macos, &job.build.windows) {
            (Os::Macos, Some(settings), _) => Some(Self::Macos(settings, Box::new(macos::Signer::open(settings)?))),
            (Os::Windows, _, Some(settings)) => {
                windows::preflight(settings)?;
                Some(Self::Windows(settings))
            }
            _ => None,
        })
    }

    /// Signs copies of the programs, so that the compiler finds its own files as it left them, and returns the copies.
    fn sign(&self, job: &Prepared<'_>, root: &Path, programs: &[PathBuf], directory: &Path) -> Result<Vec<PathBuf>> {
        std::fs::create_dir(directory)?;
        let mut signed = Vec::new();
        for (program, name) in programs.iter().zip(job.programs()) {
            let file = directory.join(job.target.program(name));
            std::fs::copy(program, &file)?;
            match self {
                Self::Macos(settings, signer) => signer.sign(settings, root, name, &file)?,
                Self::Windows(settings) => windows::sign(settings, root, &file)?,
            }
            signed.push(file);
        }
        Ok(signed)
    }

    /// Makes the installers.
    fn package(&self, job: &Prepared<'_>, root: &Path, programs: &[PathBuf], output: &Path) -> Result<Vec<PathBuf>> {
        match self {
            Self::Macos(settings, signer) => macos::package(job, settings, signer, root, programs, output),
            Self::Windows(settings) => {
                let Some((msi, name)) = settings.msi.as_ref().zip(job.msi()) else { return Ok(Vec::new()) };
                let path = output.join(name);
                windows::msi(job, msi, root, programs, &path)?;
                windows::sign(settings, root, &path)?;
                Ok(vec![path])
            }
        }
    }
}

/// The directory that a job is built in.
pub(crate) fn directory(job: &Prepared<'_>, root: &Path) -> PathBuf {
    root.join(job.build.directory.as_deref().unwrap_or(&job.release.package.directory))
}

/// Runs a tool that shows its progress on standard error, and returns what it prints on standard output.
pub(crate) fn tool(command: &mut Command) -> Result<Vec<u8>> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("`{name}` cannot start; install it, or put it on the path"))?;
    ensure!(output.status.success(), "`{name}` failed ({})", output.status);
    Ok(output.stdout)
}

/// What a tool made.
enum Made {
    /// Programs, still to be packed.
    Programs(Vec<PathBuf>),
    /// A directory, still to be packed.
    Tree(PathBuf),
    /// Files that are ready, in the output directory.
    Files(Vec<PathBuf>),
}

/// The Go package of the program `name`, in Go's own layout for a module with several programs. A module of one program has it at the root.
fn go_package(directory: &Path, name: &str) -> String {
    if directory.join("cmd").join(name).is_dir() { format!("./cmd/{name}") } else { ".".to_owned() }
}

/// Compiles the job.
fn compile(job: &Prepared<'_>, plan: &Plan, root: &Path, scratch: &Path, output: &Path) -> Result<Made> {
    let build = job.build;
    let has_features = matches!(build.kind, BuildKind::Cargo | BuildKind::Go | BuildKind::Maturin | BuildKind::Ko);
    ensure!(
        has_features || build.features.is_empty(),
        "build.{}: only the kinds `cargo`, `go`, `maturin` and `ko` have `features`",
        job.name
    );
    let directory = directory(job, root);
    let fill = |pattern: &Pattern| job.render(pattern).map_err(anyhow::Error::from);
    let arguments = build.arguments.iter().map(fill).collect::<Result<Vec<_>>>()?;
    let environment = build.environment.iter().map(|(name, value)| Ok((name, fill(value)?))).collect::<Result<Vec<_>>>()?;
    let prepare = |command: &mut Command| {
        credentials::withhold(command);
        command.current_dir(&directory).args(&arguments).envs(environment.iter().map(|(name, value)| (name, value)));
    };
    let work = kinds::Work { job, root, directory: &directory, scratch, output, prepare: &prepare };
    Ok(match build.kind {
        BuildKind::Bun | BuildKind::Deno => Made::Programs(work.script()?),
        BuildKind::Zig => Made::Programs(join(job, work.zig()?, scratch)?),
        BuildKind::NativeImage => Made::Programs(work.native_image()?),
        BuildKind::Jlink => Made::Tree(work.jlink()?),
        BuildKind::Jpackage if job.file().is_none() => Made::Tree(work.jpackage()?),
        BuildKind::Jpackage => Made::Files(vec![work.jpackage()?]),
        BuildKind::Poetry => Made::Files(work.poetry()?),
        BuildKind::Ko => Made::Files(work.ko()?),
        BuildKind::SourceRpm => Made::Files(work.source_rpm()?),
        BuildKind::Cargo => {
            let mut slices = Vec::new();
            for target in compiled_targets(&job.target.triple) {
                slices.push(cargo(job, target, &directory, &prepare)?);
            }
            Made::Programs(join(job, slices, scratch)?)
        }
        BuildKind::Go => {
            let mut slices = Vec::new();
            for target in compiled_targets(&job.target.triple) {
                let target = sendforth_core::target::Target::parse(target)?;
                let mut programs = Vec::new();
                for program in job.programs() {
                    let file = scratch.join(target.arch_name()).join(target.program(program));
                    let mut command = Command::new("go");
                    command.args(["build", "-trimpath", "-ldflags=-s -w", "-o"]).arg(&file);
                    command.env("CGO_ENABLED", "0").env("GOOS", target.os_name()).env("GOARCH", target.arch_name());
                    prepare(&mut command);
                    if !build.features.is_empty() {
                        command.arg(format!("-tags={}", build.features.join(",")));
                    }
                    tool(command.arg(go_package(&directory, program)))?;
                    programs.push(file);
                }
                slices.push(programs);
            }
            Made::Programs(join(job, slices, scratch)?)
        }
        BuildKind::Maturin => {
            let mut command = Command::new("maturin");
            let target = if job.target.arch == Arch::Universal { "universal2-apple-darwin" } else { &job.target.triple };
            command.args(["build", "--release", "--locked", "--target", target, "--out"]).arg(scratch);
            if !build.features.is_empty() {
                command.args(["--features", &build.features.join(",")]);
            }
            prepare(&mut command);
            tool(&mut command)?;
            Made::Files(taken(scratch, output)?)
        }
        BuildKind::Command => {
            ensure!(!build.run.is_empty(), "build.{} is of the kind `command` and has no `run`", job.name);
            for line in &build.run {
                let mut command = shell(&directory, line);
                command.env("SENDFORTH_OUTPUT", scratch).env("SENDFORTH_TARGET", &job.target.triple);
                command.env("SENDFORTH_VERSION", job.release.version.to_string()).env("SENDFORTH_TAG", &job.release.tag);
                command.env("SENDFORTH_REPOSITORY", &plan.repository).envs(environment.iter().map(|(name, value)| (name, value)));
                let status = command.stdout(std::io::stderr()).status()?;
                ensure!(status.success(), "`{line}` failed ({status})");
            }
            Made::Files(taken(scratch, output)?)
        }
    })
}

/// Moves the files that a tool made into the output directory.
fn taken(from: &Path, output: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            let path = output.join(entry.file_name());
            // Copied, because the two directories can be on different disks.
            std::fs::copy(entry.path(), &path)?;
            files.push(path);
        }
    }
    ensure!(!files.is_empty(), "the build made no file");
    files.sort();
    Ok(files)
}

/// The ids of the workspace's packages that make `programs`. Cargo looks for a program only in the packages it is told to build, which are otherwise those of the directory it runs in.
fn packages_of(programs: &[&str], directory: &Path) -> Result<BTreeSet<String>> {
    #[derive(Deserialize)]
    struct Metadata {
        packages: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        id: String,
        targets: Vec<Made>,
    }
    #[derive(Deserialize)]
    struct Made {
        kind: Vec<String>,
        name: String,
    }
    let text = tool(Command::new("cargo").args(["metadata", "--no-deps", "--format-version=1"]).current_dir(directory))?;
    let metadata: Metadata = serde_json::from_slice(&text).context("cargo described the workspace in an unknown way")?;
    let makes = |package: &Package| {
        package.targets.iter().any(|made| made.kind.iter().any(|kind| kind == "bin") && programs.contains(&made.name.as_str()))
    };
    Ok(metadata.packages.into_iter().filter(makes).map(|package| package.id).collect())
}

/// Compiles the job's programs with Cargo for one target.
fn cargo(job: &Prepared<'_>, target: &str, directory: &Path, prepare: &dyn Fn(&mut Command)) -> Result<Vec<PathBuf>> {
    // Without rustup, the toolchain either has the target or Cargo says that it does not.
    if Command::new("rustup").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success()) {
        tool(Command::new("rustup").args(["target", "add", target]).current_dir(directory))?;
    }
    let mut command = Command::new("cargo");
    command.args(["build", "--release", "--locked", "--message-format=json-render-diagnostics", "--target", target]);
    for package in packages_of(&job.programs(), directory)? {
        command.args(["--package", &package]);
    }
    for program in job.programs() {
        command.args(["--bin", program]);
    }
    if !job.build.features.is_empty() {
        command.args(["--features", &job.build.features.join(",")]);
    }
    prepare(&mut command);
    let messages = String::from_utf8(tool(&mut command)?).context("cargo printed text that is not UTF-8")?;
    let made: Vec<(String, PathBuf)> = messages
        .lines()
        .filter_map(|line| {
            let message: serde_json::Value = serde_json::from_str(line).ok()?;
            let executable = message.get("executable")?.as_str()?;
            Some((message.pointer("/target/name")?.as_str()?.to_owned(), PathBuf::from(executable)))
        })
        .collect();
    let find = |program: &str| {
        let file = made.iter().find(|(name, _)| name == program).map(|(_, path)| path.clone());
        file.with_context(|| format!("cargo made no program named `{program}`"))
    };
    job.programs().into_iter().map(find).collect()
}

/// One set of programs, from those of each architecture.
fn join(job: &Prepared<'_>, mut slices: Vec<Vec<PathBuf>>, scratch: &Path) -> Result<Vec<PathBuf>> {
    if job.target.arch != Arch::Universal {
        return slices.pop().context("nothing was compiled");
    }
    let mut joined = Vec::new();
    for (index, program) in job.programs().into_iter().enumerate() {
        let parts = slices.iter().filter_map(|programs| programs.get(index)).map(std::fs::read).collect::<Result<Vec<_>, _>>()?;
        let file = scratch.join(program);
        std::fs::write(&file, universal(&parts)?)?;
        joined.push(file);
    }
    Ok(joined)
}

/// A macOS universal binary that holds these programs, each for one architecture.
///
/// # Errors
///
/// Fails when a part is not a 64-bit Mach-O file.
pub fn universal(parts: &[Vec<u8>]) -> Result<Vec<u8>> {
    /// The first bytes of a universal binary.
    const FAT: u32 = 0xCAFE_BABE;
    /// The first bytes of a 64-bit program for a little-endian processor.
    const PROGRAM: [u8; 4] = [0xCF, 0xFA, 0xED, 0xFE];
    /// Each program starts at a multiple of two to this power, the page size of Apple silicon.
    const ALIGNMENT: u32 = 14;
    let page = 1_usize << ALIGNMENT;
    let mut header = [FAT.to_be_bytes(), u32::try_from(parts.len())?.to_be_bytes()].concat();
    let mut body: Vec<u8> = Vec::new();
    for part in parts {
        ensure!(part.starts_with(&PROGRAM), "a part of the universal binary is not a 64-bit macOS program");
        // The processor's type and subtype follow, in the file's byte order. The universal header has them the other way round.
        let processor = part.get(4..12).context("a part of the universal binary is cut short")?;
        let number = |bytes: &[u8]| bytes.iter().rev().copied().collect::<Vec<u8>>();
        let (kind, subtype) = processor.split_at(4);
        body.resize(body.len().next_multiple_of(page), 0);
        // The header fits in the first page.
        let offset = u32::try_from(page + body.len()).context("the universal binary is larger than 4 GiB")?;
        let size = u32::try_from(part.len()).context("the universal binary is larger than 4 GiB")?;
        header.extend(number(kind));
        header.extend(number(subtype));
        header.extend([offset.to_be_bytes(), size.to_be_bytes(), ALIGNMENT.to_be_bytes()].concat());
        body.extend(part);
    }
    header.resize(page, 0);
    header.extend(body);
    Ok(header)
}

/// When the commit that is checked out at `root` was made, in seconds since the Unix epoch.
pub(crate) fn made_at(root: &Path) -> Result<u64> {
    let time = Git::open(root)?.text(["show", "--no-patch", "--format=%ct", "HEAD"])?;
    time.parse().context("the commit has no date")
}

/// One thing in an archive.
pub(crate) struct Member {
    /// Its path in the archive's directory.
    pub name: String,
    pub content: Content,
}

pub(crate) enum Content {
    /// A file with these permissions.
    File(Vec<u8>, u32),
    /// A symbolic link to this path.
    Link(String),
}

pub(crate) fn name_of(path: &Path) -> Result<String> {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).context("a file has no name")
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("{} cannot be read", path.display()))
}

/// The files that the configuration adds to an archive.
pub(crate) fn more_files(job: &Prepared<'_>, root: &Path) -> Result<Vec<Member>> {
    let member = |file: &String| Ok(Member { name: name_of(Path::new(file))?, content: Content::File(read(&root.join(file))?, 0o644) });
    job.build.archive.files.iter().map(member).collect()
}

/// The programs and the configured files.
fn of_programs(job: &Prepared<'_>, root: &Path, programs: &[PathBuf]) -> Result<Vec<Member>> {
    let member = |program: &PathBuf| Ok(Member { name: name_of(program)?, content: Content::File(read(program)?, 0o755) });
    let mut members = programs.iter().map(member).collect::<Result<Vec<_>>>()?;
    members.extend(more_files(job, root)?);
    Ok(members)
}

#[cfg(unix)]
fn permissions(details: &std::fs::Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&details.permissions()) & 0o777
}

/// Windows knows no permission to run a file, so every one gets it.
#[cfg(not(unix))]
const fn permissions(_: &std::fs::Metadata) -> u32 {
    0o755
}

/// Everything in a directory, in the order of the paths.
fn of_tree(directory: &Path) -> Result<Vec<Member>> {
    let mut members = Vec::new();
    let mut pending = vec![directory.to_owned()];
    while let Some(at) = pending.pop() {
        for entry in std::fs::read_dir(&at)? {
            let path = entry?.path();
            let details = std::fs::symlink_metadata(&path)?;
            let written = |path: &Path| path.to_string_lossy().replace('\\', "/");
            let name = written(path.strip_prefix(directory)?);
            if details.is_symlink() {
                members.push(Member { name, content: Content::Link(written(&std::fs::read_link(&path)?)) });
            } else if details.is_dir() {
                pending.push(path);
            } else {
                members.push(Member { name, content: Content::File(read(&path)?, permissions(&details)) });
            }
        }
    }
    members.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(members)
}

/// Compresses copies of the programs, since the originals are in a cache that the next build compares them with.
fn upx(settings: &Upx, programs: &[PathBuf], place: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(place)?;
    let mut compressed = Vec::new();
    for program in programs {
        let copy = place.join(name_of(program)?);
        std::fs::copy(program, &copy)?;
        let mut command = Command::new("upx");
        command.args(["--quiet", "--no-progress"]).arg(settings.level.map_or_else(|| "--best".to_owned(), |level| format!("-{level}")));
        command.args(settings.lzma.then_some("--lzma")).args(settings.brute.then_some("--brute"));
        tool(command.arg(&copy))?;
        compressed.push(copy);
    }
    Ok(compressed)
}

/// Makes the archive that unpacks itself, when the build has one for its target.
fn self_extracting(job: &Prepared<'_>, root: &Path, members: &[Member], scratch: &Path, output: &Path) -> Result<Option<PathBuf>> {
    let (Some(file), Some(settings)) = (job.self_extracting(), &job.build.self_extracting) else { return Ok(None) };
    let SelfExtracting { script, label, compression, arguments } = settings;
    let place = scratch.join("self-extracting");
    write_members(members, &place)?;
    let start = name_of(Path::new(script))?;
    ensure!(!place.join(&start).exists(), "build.{}: the archive holds another file named {start}", job.name);
    write_members(&[Member { name: start.clone(), content: Content::File(read(&root.join(script))?, 0o755) }], &place)?;
    let label = label.clone().or_else(|| job.release.package.description.clone()).unwrap_or_else(|| job.name.to_owned());
    let path = output.join(file);
    let mut command = Command::new("makeself");
    command.arg("--quiet").arg(match compression {
        SelfExtractingCompression::Gzip => "--gzip",
        SelfExtractingCompression::Bzip2 => "--bzip2",
        SelfExtractingCompression::Xz => "--xz",
        SelfExtractingCompression::Zstd => "--zstd",
        SelfExtractingCompression::None => "--nocomp",
    });
    // The date would make every build different.
    command.args(["--packaging-date", &made_at(root)?.to_string()]).args(arguments);
    tool(command.arg(&place).arg(&path).arg(label).arg(format!("./{start}")))?;
    ensure!(path.is_file(), "makeself made no archive");
    Ok(Some(path))
}

/// Writes the members of an archive into a directory.
fn write_members(members: &[Member], directory: &Path) -> Result<()> {
    for member in members {
        let path = directory.join(&member.name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match &member.content {
            Content::File(content, mode) => {
                std::fs::write(&path, content)?;
                allow(&path, *mode)?;
            }
            Content::Link(target) => link(target, &path)?,
        }
    }
    Ok(())
}

#[cfg(unix)]
fn allow(path: &Path, mode: u32) -> Result<()> {
    Ok(std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))?)
}

#[cfg(unix)]
fn link(target: &str, path: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(target, path)?)
}

#[cfg(not(unix))]
fn allow(_: &Path, _: u32) -> Result<()> {
    bail!("makeself runs only on Linux and macOS")
}

#[cfg(not(unix))]
fn link(_: &str, _: &Path) -> Result<()> {
    bail!("makeself runs only on Linux and macOS")
}

/// An archive of the repository's files as they are in the working tree, which has the new versions, in a directory named `stem`.
fn source_archive(root: &Path, stem: &str, time: u64, path: &Path) -> Result<()> {
    let listing = Git::open(root)?.run(["ls-files", "-z"], &[])?;
    let mut members = Vec::new();
    for name in listing.split(|byte| *byte == 0).filter(|name| !name.is_empty()) {
        let name = String::from_utf8_lossy(name).into_owned();
        let place = root.join(&name);
        let details = std::fs::symlink_metadata(&place).with_context(|| format!("{name} cannot be read"))?;
        let content = if details.is_symlink() {
            Content::Link(std::fs::read_link(&place)?.to_string_lossy().into_owned())
        } else if details.is_file() {
            Content::File(read(&place)?, permissions(&details))
        } else {
            // A submodule is a directory, whose files belong to another repository.
            continue;
        };
        members.push(Member { name, content });
    }
    write_tar(File::create(path)?, &members, &format!("{stem}/"), time)
}

/// Writes a compressed tar file. Neither it nor its members say when or by whom they were made, except for `time`, which is the commit's, so that building it again makes the same file.
fn write_tar(file: File, members: &[Member], directory: &str, time: u64) -> Result<()> {
    let mut archive = tar::Builder::new(GzBuilder::new().write(file, Compression::best()));
    for Member { name, content } in members {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(time);
        match content {
            Content::File(content, mode) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(u64::try_from(content.len())?);
                header.set_mode(*mode);
                archive.append_data(&mut header, format!("{directory}{name}"), content.as_slice())?;
            }
            Content::Link(target) => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                header.set_mode(0o777);
                archive.append_link(&mut header, format!("{directory}{name}"), target)?;
            }
        }
    }
    archive.into_inner()?.finish()?;
    Ok(())
}

/// Writes a zip file.
pub(crate) fn write_zip(file: File, members: &[Member], directory: &str) -> Result<()> {
    let mut archive = zip::ZipWriter::new(file);
    for Member { name, content } in members {
        let options = zip::write::SimpleFileOptions::default().large_file(false);
        let name = format!("{directory}{name}");
        match content {
            Content::File(content, mode) => {
                archive.start_file(name, options.unix_permissions(*mode))?;
                archive.write_all(content)?;
            }
            Content::Link(target) => archive.add_symlink(name, target, options)?,
        }
    }
    archive.finish()?;
    Ok(())
}

/// Packs the members, and returns what it wrote. Without an archive, the programs themselves are what is released.
fn archive(job: &Prepared<'_>, root: &Path, members: &[Member], programs: &[PathBuf], output: &Path) -> Result<Vec<PathBuf>> {
    let directory = if job.build.archive.directory { format!("{}/", job.stem) } else { String::new() };
    let Some(archive) = job.archive() else {
        return programs
            .iter()
            .zip(job.programs())
            .map(|(program, name)| {
                let path = output.join(job.bare(name)?);
                std::fs::copy(program, &path)?;
                Ok(path)
            })
            .collect();
    };
    let path = output.join(archive);
    let file = File::create(&path).with_context(|| format!("{} cannot be written", path.display()))?;
    match job.format() {
        ArchiveFormat::TarGz => write_tar(file, members, &directory, made_at(root)?)?,
        ArchiveFormat::Zip => write_zip(file, members, &directory)?,
        ArchiveFormat::None => {}
    }
    Ok(vec![path])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_universal_binary_holds_each_program_at_its_own_page() {
        let program = |kind: u32, fill: u8| {
            [vec![0xCF, 0xFA, 0xED, 0xFE], kind.to_le_bytes().to_vec(), 3_u32.to_le_bytes().to_vec(), vec![fill; 20_000]].concat()
        };
        let (arm, intel) = (program(0x0100_000C, 1), program(0x0100_0007, 2));
        let joined = universal(&[arm.clone(), intel.clone()]).unwrap();
        let number = |at: usize| usize::try_from(u32::from_be_bytes(joined[at..at + 4].try_into().unwrap())).unwrap();
        assert_eq!((number(0), number(4)), (0xCAFE_BABE, 2));
        for (entry, program) in [(8, &arm), (28, &intel)] {
            let (offset, size) = (number(entry + 8), number(entry + 12));
            assert_eq!((offset % 16_384, &joined[offset..offset + size]), (0, program.as_slice()));
        }
        assert_eq!((number(8), number(28)), (0x0100_000C, 0x0100_0007));
        assert!(universal(&[b"#!/bin/sh".to_vec()]).is_err());
    }
}
