//! Scripts that install the programs of a release without a package manager: one for the shells of Linux and macOS, and one for PowerShell on Windows.
//!
//! Each holds the digest of every archive that it can fetch, so whoever has the right script gets the right programs.

use crate::build::{BuildError, Prepared};
use crate::config::{ArchiveFormat, Checksums, InstallScripts};
use crate::links::Links;
use crate::pattern::UnknownPlaceholder;
use crate::plan::Plan;
use crate::tap::code::{Language, Statement, Value, code, text, texts};
use crate::target::{Arch, Os};
use std::collections::BTreeMap;

/// The first version of Windows that runs programs for x86-64 on an Arm processor, by its build number.
const EMULATES_X64: u32 = 22_000;

/// Where Windows says which processor the machine has. A process that is emulated sees another one in its environment.
const PROCESSOR: &str = r"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

/// What runs a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    /// `sh`, on Linux and macOS.
    Posix,
    /// PowerShell, on Windows.
    PowerShell,
}

/// One script of a release.
#[derive(Clone, Debug)]
pub struct InstallScript<'a> {
    /// Its file name.
    pub file: String,
    /// The tag of the release that it belongs to, and whose programs it installs.
    pub tag: &'a str,
    /// What runs it.
    pub shell: Shell,
    /// The build whose programs it installs.
    pub build: &'a str,
    settings: &'a InstallScripts,
    checksums: Checksums,
    jobs: Vec<(Prepared<'a>, String)>,
}

/// Why a script cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    /// The builds cannot be worked out.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// An archive is not there yet.
    #[error("{0} is not among the files; `sendforth build` makes it")]
    Missing(String),
    /// There is no page to fetch anything from.
    #[error("this repository has no release pages, so an install script would find no archive")]
    NoPages,
}

/// The file names of a build's scripts, for the shell and for PowerShell.
///
/// # Errors
///
/// Fails when the name holds an unknown placeholder.
pub fn names(build: &str, settings: &InstallScripts) -> Result<[String; 2], UnknownPlaceholder> {
    let stem = settings.name.render(&[("name", build)])?;
    Ok([format!("{stem}.sh"), format!("{stem}.ps1")])
}

/// The variable that names another directory to install a build's programs into.
#[must_use]
pub fn variable(build: &str, settings: &InstallScripts) -> String {
    settings.variable.clone().unwrap_or_else(|| {
        let name: String =
            build.chars().map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_uppercase() } else { '_' }).collect();
        // No variable starts with a digit.
        let start = if name.starts_with(|first: char| first.is_ascii_digit()) { "_" } else { "" };
        format!("{start}{name}_INSTALL_DIR")
    })
}

fn assign(name: &str, value: Value) -> Statement {
    Statement::Assign(name.to_owned(), value)
}

fn run(line: impl Into<String>) -> Statement {
    Statement::Call(line.into(), Vec::new())
}

fn comment(text: impl Into<String>) -> Statement {
    Statement::Comment(text.into())
}

fn block(open: impl Into<String>, statements: Vec<Statement>, close: &'static str) -> Statement {
    Statement::Block(open.into(), statements, close)
}

/// Prints a line, to the standard error when it says that something is wrong.
fn say(parts: Vec<Value>, wrong: bool) -> Statement {
    let mut arguments = vec![code("'%s\\n'"), Value::Joined(parts)];
    arguments.extend(wrong.then(|| code(">&2")));
    Statement::Call("printf".to_owned(), arguments)
}

/// Says what is wrong and ends the script.
fn fail(parts: Vec<Value>) -> Vec<Statement> {
    vec![say(parts, true), run("exit 1")]
}

fn throw(parts: Vec<Value>) -> Statement {
    Statement::Call("throw".to_owned(), vec![code(format!("({})", Language::PowerShell.expression(&Value::Joined(parts))))])
}

impl<'a> InstallScript<'a> {
    /// The scripts that the releases of `plan` get, which are none unless the configuration asks for them.
    ///
    /// # Errors
    ///
    /// Fails when a name in the configuration cannot be written.
    pub fn all(plan: &'a Plan) -> Result<Vec<Self>, BuildError> {
        let mut scripts = Vec::new();
        for (build, settings) in plan.config.build.iter().filter_map(|(name, build)| Some((name, build.install_scripts.as_ref()?))) {
            let mut jobs = Vec::new();
            for job in plan.jobs.iter().filter(|job| job.build == *build && job.commit.is_none()) {
                let job = Prepared::new(plan, &job.build, &job.target)?;
                jobs.extend(job.archive().map(|archive| (job, archive)));
            }
            let files = names(build, settings).map_err(|source| BuildError::Name { build: build.clone(), source })?;
            let (windows, others): (Vec<_>, Vec<_>) = jobs.into_iter().partition(|(job, _)| job.target.os == Os::Windows);
            for ((file, jobs), shell) in files.into_iter().zip([others, windows]).zip([Shell::Posix, Shell::PowerShell]) {
                let Some(tag) = jobs.first().map(|(job, _)| job.release.tag.as_str()) else { continue };
                scripts.push(Self { file, tag, shell, build, settings, checksums: plan.config.release.checksums, jobs });
            }
        }
        Ok(scripts)
    }

    /// The names of the files that it adds to the release.
    #[must_use]
    pub fn assets(&self) -> Vec<String> {
        let sum = (self.checksums != Checksums::One).then(|| format!("{}.sha256", self.file));
        std::iter::once(self.file.clone()).chain(sum).collect()
    }

    /// The archives whose digests it holds.
    pub fn archives(&self) -> impl Iterator<Item = &str> {
        self.jobs.iter().map(|(_, archive)| archive.as_str())
    }

    /// The systems that it installs on.
    #[must_use]
    pub fn systems(&self) -> Vec<Os> {
        [Os::Linux, Os::Macos, Os::Windows].into_iter().filter(|os| self.jobs.iter().any(|(job, _)| job.target.os == *os)).collect()
    }

    /// The text of the script, where `digests` has the SHA-256 digest of each archive.
    ///
    /// # Errors
    ///
    /// Fails when the digest of an archive is missing, or the repository has no release pages.
    pub fn write(&self, plan: &Plan, digests: &BTreeMap<String, String>) -> Result<String, InstallError> {
        let links = plan.links().filter(|_| plan.has_release_pages()).ok_or(InstallError::NoPages)?;
        if let Some(missing) = self.archives().find(|archive| !digests.contains_key(*archive)) {
            return Err(InstallError::Missing(missing.to_owned()));
        }
        Ok(match self.shell {
            Shell::Posix => Language::Shell.write(&self.posix(links, digests)),
            Shell::PowerShell => Language::PowerShell.write(&self.powershell(links, digests)),
        })
    }

    /// The name and version of what it installs.
    fn what(&self) -> String {
        let version = self.jobs.first().map(|(job, _)| job.release.version.to_string()).unwrap_or_default();
        format!("{} {version}", self.build)
    }

    fn has(&self, os: Os, archs: &[Arch]) -> bool {
        self.jobs.iter().any(|(job, _)| job.target.os == os && archs.contains(&job.target.arch))
    }

    fn format(&self) -> ArchiveFormat {
        self.jobs.first().map_or(ArchiveFormat::TarGz, |(job, _)| job.format())
    }

    /// What the script has to know about one archive.
    fn facts(job: &Prepared<'_>, archive: &str, links: Links<'_>, digests: &BTreeMap<String, String>) -> Vec<Statement> {
        let digest = digests.get(archive).map(String::as_str).unwrap_or_default();
        let url = links.download(&job.release.tag, archive);
        let directory = if job.build.archive.directory { job.stem.as_str() } else { "." };
        [("archive", archive), ("url", url.as_str()), ("digest", digest), ("directory", directory)]
            .into_iter()
            .map(|(name, value)| assign(name, text(value)))
            .collect()
    }

    /// The machines, as the script names them, that an archive is for.
    fn machines(&self, job: &Prepared<'_>) -> String {
        let machines: &[&str] = match (job.target.os, job.target.arch) {
            (Os::Macos, Arch::Arm64) => &["Darwin arm64"],
            (Os::Macos, Arch::X64) => &["Darwin x86_64"],
            (Os::Macos, Arch::Universal) => &["Darwin arm64", "Darwin x86_64"],
            (_, Arch::Arm64) => &["Linux aarch64", "Linux arm64"],
            _ => &["Linux x86_64"],
        };
        // A program for musl holds its C library and runs with any other. One for glibc runs only where that is.
        let is_musl = job.target.triple.ends_with("-musl");
        let twin = self.jobs.iter().any(|(other, _)| {
            other.target.os == Os::Linux && other.target.arch == job.target.arch && other.target.triple.ends_with("-musl") != is_musl
        });
        let end = match (job.target.os, self.knows_libc(), is_musl) {
            (Os::Linux, true, true) if twin => "' musl'",
            (Os::Linux, true, true) => "*",
            (Os::Linux, true, false) => "' glibc'",
            _ => "",
        };
        machines.iter().map(|machine| format!("{}{end}", Language::Shell.expression(&text(*machine)))).collect::<Vec<_>>().join(" | ")
    }

    /// Whether the C library of a Linux system decides which archive fits, or whether any does.
    fn knows_libc(&self) -> bool {
        self.jobs.iter().any(|(job, _)| job.target.os == Os::Linux && !job.target.triple.ends_with("-musl"))
    }

    fn posix(&self, links: Links<'_>, digests: &BTreeMap<String, String>) -> Vec<Statement> {
        let (what, variable) = (self.what(), variable(self.build, self.settings));
        let mut main = vec![run("set -eu"), run("system=$(uname -s)"), run("machine=\"$system $(uname -m)\"")];
        if self.has(Os::Macos, &[Arch::Arm64, Arch::Universal]) {
            main.extend([
                comment("A shell that Rosetta translates says that it runs on an Intel processor."),
                block(
                    "if [ \"$system\" = Darwin ] && [ \"$(sysctl -n sysctl.proc_translated 2>/dev/null)\" = 1 ]; then",
                    vec![run("machine='Darwin arm64'")],
                    "fi",
                ),
            ]);
        } else if self.has(Os::Macos, &[Arch::X64]) {
            main.extend([
                comment("Rosetta runs the program for Intel processors, where it is installed."),
                block(
                    "if [ \"$machine\" = 'Darwin arm64' ] && arch -x86_64 /usr/bin/true 2>/dev/null; then",
                    vec![run("machine='Darwin x86_64'")],
                    "fi",
                ),
            ]);
        }
        if self.knows_libc() {
            main.push(block(
                "if [ \"$system\" = Linux ]; then",
                vec![Statement::Chain(
                    vec![
                        ("if ldd --version 2>&1 | grep -q musl; then".to_owned(), vec![run("machine=\"$machine musl\"")]),
                        ("else".to_owned(), vec![run("machine=\"$machine glibc\"")]),
                    ],
                    "fi",
                )],
                "fi",
            ));
        }
        let mut arms: Vec<Statement> = Vec::new();
        for (job, archive) in &self.jobs {
            let mut facts = Self::facts(job, archive, links, digests);
            let programs = job.programs().into_iter().map(|program| text(job.target.program(program)));
            facts.push(Statement::Call("set --".to_owned(), programs.collect()));
            arms.push(block(format!("{})", self.machines(job)), facts, ";;"));
        }
        arms.push(block("*)", fail(vec![text(format!("{what} has no archive for ")), code("\"$machine\"")]), ";;"));
        main.push(block("case \"$machine\" in", arms, "esac"));

        let file = "\"$temporary/$archive\"";
        main.extend([
            Statement::Gap,
            run(format!("place=${{{variable}:-\"$HOME/.local/bin\"}}")),
            run("temporary=$(mktemp -d)"),
            run("trap 'rm -rf \"$temporary\"' EXIT"),
            run("trap 'exit 1' HUP INT TERM"),
            Statement::Chain(
                vec![
                    (
                        "if command -v curl >/dev/null 2>&1; then".to_owned(),
                        vec![run(format!("curl --fail --silent --show-error --location --retry 3 --output {file} \"$url\""))],
                    ),
                    ("elif command -v wget >/dev/null 2>&1; then".to_owned(), vec![run(format!("wget -q -O {file} \"$url\""))]),
                    ("else".to_owned(), fail(vec![text("curl or wget has to be installed, to fetch the archive")])),
                ],
                "fi",
            ),
            Statement::Chain(
                vec![
                    ("if command -v sha256sum >/dev/null 2>&1; then".to_owned(), vec![run(format!("found=$(sha256sum <{file})"))]),
                    ("else".to_owned(), vec![run(format!("found=$(shasum -a 256 <{file})"))]),
                ],
                "fi",
            ),
            block(
                "if [ \"${found%% *}\" != \"$digest\" ]; then",
                fail(vec![code("\"$url\""), text(" is not the file that this script is for, so nothing was installed")]),
                "fi",
            ),
            run(match self.format() {
                ArchiveFormat::Zip => format!("unzip -q {file} -d \"$temporary\""),
                _ => format!("tar -xzf {file} -C \"$temporary\""),
            }),
            run("mkdir -p \"$place\""),
            block(
                "for program in \"$@\"; do",
                vec![
                    comment("A program that is running can be replaced by another file, and not written over."),
                    run("cp \"$temporary/$directory/$program\" \"$place/.$program.new\""),
                    run("chmod 755 \"$place/.$program.new\""),
                    run("mv -f \"$place/.$program.new\" \"$place/$program\""),
                ],
                "done",
            ),
            say(vec![text(format!("{what} is installed in ")), code("\"$place\"")], false),
            block(
                "case \":$PATH:\" in",
                vec![
                    run("*\":$place:\"*) ;;"),
                    block(
                        "*)",
                        vec![say(
                            vec![code("\"$place\""), text(" is not on your PATH; add it there to run the program by its name")],
                            false,
                        )],
                        ";;",
                    ),
                ],
                "esac",
            ),
        ]);
        vec![
            run("#!/bin/sh"),
            comment(format!(
                "Installs {what} on {}:\n  curl -fsSL {} | sh",
                self.systems().iter().map(|os| os.title()).collect::<Vec<_>>().join(" and "),
                links.latest_download(&self.file)
            )),
            comment(format!("The variable {variable} names another directory than ~/.local/bin.")),
            Statement::Gap,
            comment("Only the last line runs anything, so a script that arrived in part does nothing."),
            block("main() {", main, "}"),
            Statement::Gap,
            run("main"),
        ]
    }

    fn powershell(&self, links: Links<'_>, digests: &BTreeMap<String, String>) -> Vec<Statement> {
        let (what, variable) = (self.what(), variable(self.build, self.settings));
        let mut main = vec![
            assign("ErrorActionPreference", text("Stop")),
            comment("Windows PowerShell spends most of a download on drawing its progress."),
            assign("ProgressPreference", text("SilentlyContinue")),
            block("if ($env:OS -ne 'Windows_NT') {", vec![throw(vec![text(format!("{} is only for Windows", self.file))])], "}"),
            assign(
                "processor",
                code(format!(
                    "[Microsoft.Win32.Registry]::GetValue({}, 'PROCESSOR_ARCHITECTURE', $null)",
                    Language::PowerShell.expression(&text(PROCESSOR))
                )),
            ),
        ];
        if !self.has(Os::Windows, &[Arch::Arm64]) {
            main.extend([
                comment("Windows 11 runs programs for x86-64 on an Arm processor."),
                block(
                    format!("if ($processor -eq 'ARM64' -and [Environment]::OSVersion.Version.Build -ge {EMULATES_X64}) {{"),
                    vec![assign("processor", text("AMD64"))],
                    "}",
                ),
            ]);
        }
        let mut arms = Vec::new();
        for (job, archive) in &self.jobs {
            let mut facts = Self::facts(job, archive, links, digests);
            facts.push(assign("programs", texts(job.programs().into_iter().map(|program| job.target.program(program)))));
            arms.push(block(if job.target.arch == Arch::Arm64 { "'ARM64' {" } else { "'AMD64' {" }, facts, "}"));
        }
        arms.push(block("default {", vec![throw(vec![text(format!("{what} has no archive for Windows on ")), code("$processor")])], "}"));
        let unpack = match self.format() {
            ArchiveFormat::Zip => vec![run("Expand-Archive -LiteralPath $file -DestinationPath $temporary")],
            _ => vec![
                run("& \"$env:SystemRoot\\System32\\tar.exe\" -xf $file -C $temporary"),
                block("if ($LASTEXITCODE -ne 0) {", vec![throw(vec![code("$archive"), text(" cannot be unpacked")])], "}"),
            ],
        };
        let mut install = vec![
            assign("file", code("Join-Path $temporary $archive")),
            comment("Windows PowerShell may leave this out, and no forge takes anything older."),
            run(
                "[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12",
            ),
            run("Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $file"),
            block(
                "if ((Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash -ne $digest) {",
                vec![throw(vec![code("$url"), text(" is not the file that this script is for, so nothing was installed")])],
                "}",
            ),
        ];
        install.extend(unpack);
        install.extend([
            run("New-Item -ItemType Directory -Force -Path $place | Out-Null"),
            block(
                "foreach ($program in $programs) {",
                vec![
                    assign("target", code("Join-Path $place $program")),
                    comment("A program that is running can be moved out of the way, and not written over."),
                    block(
                        "if (Test-Path -LiteralPath $target) {",
                        vec![run("Move-Item -Force -LiteralPath $target -Destination \"$target.old\"")],
                        "}",
                    ),
                    run("Move-Item -LiteralPath (Join-Path (Join-Path $temporary $directory) $program) -Destination $target"),
                    run("Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath \"$target.old\""),
                ],
                "}",
            ),
        ]);
        let name = Language::PowerShell.expression(&text(format!("Programs\\{}", self.build)));
        main.extend([
            block("switch ($processor) {", arms, "}"),
            Statement::Gap,
            assign("place", code(format!("if ($env:{variable}) {{ $env:{variable} }} else {{ Join-Path $env:LOCALAPPDATA {name} }}"))),
            assign("temporary", code("Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())")),
            run("New-Item -ItemType Directory -Path $temporary | Out-Null"),
            Statement::Chain(
                vec![
                    ("try {".to_owned(), install),
                    ("} finally {".to_owned(), vec![run("Remove-Item -Recurse -Force -LiteralPath $temporary")]),
                ],
                "}",
            ),
            Statement::Call(
                "Write-Host".to_owned(),
                vec![code(format!(
                    "({})",
                    Language::PowerShell.expression(&Value::Joined(vec![text(format!("{what} is installed in ")), code("$place")]))
                ))],
            ),
            block(
                "if (($env:PATH -split ';') -notcontains $place) {",
                vec![run("Write-Host ($place + ' is not on your PATH; add it there to run the program by its name')")],
                "}",
            ),
        ]);
        vec![
            comment(format!("Installs {what} on Windows:\n  irm {} | iex", links.latest_download(&self.file))),
            comment(format!("The variable {variable} names another directory than %LOCALAPPDATA%\\Programs\\{}.", self.build)),
            Statement::Gap,
            comment("All of it is one block, so a script that arrived in part does nothing."),
            block("& {", main, "}"),
        ]
    }
}
