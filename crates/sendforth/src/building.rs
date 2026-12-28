//! The operation that compiles one target and packs it.

use crate::digest;
use crate::git::Git;
use crate::hooks::shell;
use crate::linux::{self, Contents};
use crate::operation::{Context, Effect, Operation};
use crate::releasing::write_manifests;
use crate::steps::{Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use flate2::{Compression, GzBuilder};
use schemars::JsonSchema;
use sendforth_core::build::{Prepared, Record};
use sendforth_core::config::{ArchiveFormat, BuildKind, Checksums};
use sendforth_core::pattern::Pattern;
use sendforth_core::plan::Plan;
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
    write_manifests(session)?;
    let output = std::path::absolute(&input.output)?;
    let root = session.git.directory().to_owned();
    let compiled = tempfile::tempdir()?;
    let Some(files) = session.report.act(format!("compile {name} for {}", input.target), || {
        std::fs::create_dir_all(&output)?;
        compile(&job, &plan, &root, compiled.path(), &output)
    })?
    else {
        for file in job.assets() {
            session.report.act(format!("write {file}"), || Ok(()))?;
        }
        return Ok(());
    };
    let mut made: Vec<PathBuf> = Vec::new();
    match job.build.kind {
        BuildKind::Cargo | BuildKind::Go => {
            made.extend(archive(&job, &root, &files, &output)?);
            if let (Some(settings), Os::Linux) = (&job.build.linux, job.target.os) {
                let contents = Contents::gather(&job, settings, &plan, &root, &files)?;
                for (format, file) in job.linux_packages() {
                    let path = output.join(file);
                    linux::write(format, &contents, &path)?;
                    made.push(path);
                }
            }
        }
        BuildKind::Maturin | BuildKind::Command => made.extend(files),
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

/// Runs a tool that shows its progress on standard error, and returns what it prints on standard output.
pub(crate) fn tool(command: &mut Command) -> Result<Vec<u8>> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("`{name}` cannot start; is it installed?"))?;
    ensure!(output.status.success(), "`{name}` failed ({})", output.status);
    Ok(output.stdout)
}

/// Compiles the job and returns its files: the programs, or what the tool itself packed.
fn compile(job: &Prepared<'_>, plan: &Plan, root: &Path, scratch: &Path, output: &Path) -> Result<Vec<PathBuf>> {
    let build = job.build;
    let directory = root.join(build.directory.as_deref().unwrap_or(&job.release.package.directory));
    let fill = |pattern: &Pattern| job.render(pattern).map_err(anyhow::Error::from);
    let arguments = build.arguments.iter().map(fill).collect::<Result<Vec<_>>>()?;
    let environment = build.environment.iter().map(|(name, value)| Ok((name, fill(value)?))).collect::<Result<Vec<_>>>()?;
    let prepare = |command: &mut Command| {
        command.current_dir(&directory).args(&arguments).envs(environment.iter().map(|(name, value)| (name, value)));
    };
    match build.kind {
        BuildKind::Cargo => {
            let mut slices = Vec::new();
            for target in compiled_targets(&job.target.triple) {
                slices.push(cargo(job, target, &directory, &prepare)?);
            }
            join(job, slices, scratch)
        }
        BuildKind::Go => {
            let mut slices = Vec::new();
            for target in compiled_targets(&job.target.triple) {
                let target = sendforth_core::target::Target::parse(target)?;
                let mut programs = Vec::new();
                for program in job.programs() {
                    // Go's own layout for a module with several programs. A module of one program has it at the root.
                    let own = directory.join("cmd").join(program).is_dir();
                    let package = if own { format!("./cmd/{program}") } else { ".".to_owned() };
                    let file = scratch.join(target.arch_name()).join(target.program(program));
                    let mut command = Command::new("go");
                    command.args(["build", "-trimpath", "-ldflags=-s -w", "-o"]).arg(&file);
                    command.env("CGO_ENABLED", "0").env("GOOS", target.os_name()).env("GOARCH", target.arch_name());
                    prepare(&mut command);
                    if !build.features.is_empty() {
                        command.arg(format!("-tags={}", build.features.join(",")));
                    }
                    tool(command.arg(package))?;
                    programs.push(file);
                }
                slices.push(programs);
            }
            join(job, slices, scratch)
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
            taken(scratch, output)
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
            taken(scratch, output)
        }
    }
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

/// Packs the programs and the configured files, and returns what it wrote.
fn archive(job: &Prepared<'_>, root: &Path, programs: &[PathBuf], output: &Path) -> Result<Vec<PathBuf>> {
    let mut members: Vec<(String, Vec<u8>, u32)> = Vec::new();
    let read = |path: &Path| std::fs::read(path).with_context(|| format!("{} cannot be read", path.display()));
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned()).context("a file has no name");
    for program in programs {
        members.push((name(program)?, read(program)?, 0o755));
    }
    for file in &job.build.archive.files {
        members.push((name(Path::new(file))?, read(&root.join(file))?, 0o644));
    }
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
        ArchiveFormat::TarGz => {
            // Neither the compressed file nor its members say when or by whom they were made, except for the time of the commit, so that building it again makes the same file.
            let made = made_at(root)?;
            let mut archive = tar::Builder::new(GzBuilder::new().write(file, Compression::best()));
            for (name, content, mode) in &members {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(u64::try_from(content.len())?);
                header.set_mode(*mode);
                header.set_mtime(made);
                archive.append_data(&mut header, format!("{directory}{name}"), content.as_slice())?;
            }
            archive.into_inner()?.finish()?;
        }
        ArchiveFormat::Zip => {
            let mut archive = zip::ZipWriter::new(file);
            for (name, content, mode) in &members {
                let options = zip::write::SimpleFileOptions::default().unix_permissions(*mode).large_file(false);
                archive.start_file(format!("{directory}{name}"), options)?;
                archive.write_all(content)?;
            }
            archive.finish()?;
        }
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
