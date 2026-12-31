//! The kinds of build besides Cargo, Go and maturin, each made with its own tool.

use super::{made_at, taken, tool};
use crate::hooks::shell;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth_core::build::Prepared;
use sendforth_core::config::{BuildKind, JvmPackage};
use sendforth_core::pattern::Pattern;
use sendforth_core::target::{Arch, Os, Target, compiled_targets};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One build, about to run a tool.
pub(super) struct Work<'a> {
    pub job: &'a Prepared<'a>,
    pub root: &'a Path,
    /// The directory to build in.
    pub directory: &'a Path,
    /// The directory for what the tool makes.
    pub scratch: &'a Path,
    /// The directory for what is released.
    pub output: &'a Path,
    /// Adds the build's own arguments and environment to a command, and sets its directory.
    pub prepare: &'a dyn Fn(&mut Command),
}

/// Resolves `program` on `PATH`, accepting `.exe`, `.cmd` and `.bat` on Windows.
fn resolve(program: &str) -> OsString {
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            for extension in ["exe", "cmd", "bat"] {
                let candidate = directory.join(format!("{program}.{extension}"));
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
    }
    OsString::from(program)
}

/// Bun's name for a platform. See <https://bun.sh/docs/bundler/executables>.
fn bun_target(target: &Target) -> String {
    let system = match target.os {
        Os::Macos => "darwin",
        Os::Linux => "linux",
        Os::Windows => "windows",
    };
    let arch = if target.arch == Arch::Arm64 { "arm64" } else { "x64" };
    let library = if target.triple.ends_with("-musl") { "-musl" } else { "" };
    format!("bun-{system}-{arch}{library}")
}

/// Zig's name for a platform.
fn zig_target(target: &Target) -> String {
    let arch = if target.arch == Arch::Arm64 { "aarch64" } else { "x86_64" };
    let ending = target.triple.rsplit('-').next().unwrap_or_default();
    match target.os {
        Os::Macos => format!("{arch}-macos"),
        Os::Linux => format!("{arch}-linux-{ending}"),
        Os::Windows => format!("{arch}-windows-{ending}"),
    }
}

impl Work<'_> {
    fn render(&self, pattern: &Pattern) -> Result<String> {
        Ok(self.job.render(pattern)?)
    }

    /// The file that the program `name` starts from.
    fn entry(&self, name: &str, usual: &str) -> Result<String> {
        let entry = match &self.job.build.entry {
            Some(entry) => self.job.render_as(name, entry)?,
            None => usual.to_owned(),
        };
        ensure!(self.directory.join(&entry).exists(), "build.{}: there is no {entry}; name the file to build with `entry`", self.job.name);
        Ok(entry)
    }

    /// Checks that this machine is of the kind that the build is for, since the tool makes nothing for another.
    fn check_host(&self, tool: &str) -> Result<()> {
        let (os, arch) = (self.job.target.os, self.job.target.arch);
        let own = match std::env::consts::OS {
            "macos" => Os::Macos,
            "windows" => Os::Windows,
            _ => Os::Linux,
        };
        let same = os == own && (arch == Arch::Arm64) == (std::env::consts::ARCH == "aarch64") && arch != Arch::Universal;
        ensure!(same, "{tool} makes something only for the machine it runs on, and this one is not {}", self.job.target.triple);
        Ok(())
    }

    /// One program for each binary, made with a runtime for JavaScript that ends up inside it.
    pub fn script(&self) -> Result<Vec<PathBuf>> {
        let target = &self.job.target;
        let is_bun = self.job.build.kind == BuildKind::Bun;
        // The program reads the script from its own end, where a universal binary has the other architecture.
        ensure!(
            target.arch != Arch::Universal,
            "a program with a script inside cannot be a universal binary; name both macOS targets instead"
        );
        ensure!(is_bun || !target.triple.ends_with("-musl"), "Deno has no runtime for musl; build {} for `gnu` instead", self.job.name);
        let mut programs = Vec::new();
        for name in self.job.programs() {
            let entry = self.entry(name, if is_bun { "index.ts" } else { "main.ts" })?;
            let file = self.scratch.join(target.program(name));
            let mut command = Command::new(resolve(if is_bun { "bun" } else { "deno" }));
            if is_bun {
                command.args(["build", "--compile", &format!("--target={}", bun_target(target)), "--outfile"]).arg(&file);
            } else {
                command.args(["compile", "--target", &target.triple, "--output"]).arg(&file);
            }
            (self.prepare)(&mut command);
            tool(command.arg(entry))?;
            ensure!(file.is_file(), "nothing was made at {}", file.display());
            programs.push(file);
        }
        Ok(programs)
    }

    /// The programs that a project's `build.zig` installs, for each architecture.
    pub fn zig(&self) -> Result<Vec<Vec<PathBuf>>> {
        let mut slices = Vec::new();
        for triple in compiled_targets(&self.job.target.triple) {
            let target = Target::parse(triple)?;
            let prefix = self.scratch.join(target.arch_name());
            let mut command = Command::new("zig");
            command.args(["build", &format!("-Dtarget={}", zig_target(&target)), "--prefix"]).arg(&prefix);
            let own = |argument: &Pattern| ["--release", "-Doptimize"].iter().any(|start| argument.as_str().starts_with(start));
            if !self.job.build.arguments.iter().any(own) {
                command.arg("--release=safe");
            }
            (self.prepare)(&mut command);
            tool(&mut command)?;
            let find = |name: &str| {
                let file = prefix.join("bin").join(target.program(name));
                if file.is_file() { Ok(file) } else { bail!("build.zig installs no program named `{name}`") }
            };
            slices.push(self.job.programs().into_iter().map(find).collect::<Result<Vec<_>>>()?);
        }
        Ok(slices)
    }

    /// A wheel and a source distribution.
    pub fn poetry(&self) -> Result<Vec<PathBuf>> {
        let mut command = Command::new("poetry");
        command.args(["build", "--no-interaction", "--output"]).arg(self.scratch);
        (self.prepare)(&mut command);
        tool(&mut command)?;
        taken(self.scratch, self.output)
    }

    /// The program of a build that makes something out of one.
    fn only_program(&self) -> Result<String> {
        match self.job.programs().as_slice() {
            [only] => Ok((*only).to_owned()),
            _ => bail!("build.{}: this kind of build takes one program, and `binaries` names several", self.job.name),
        }
    }

    /// The path of the one file that the build makes.
    fn only_file(&self) -> Result<PathBuf> {
        Ok(self.output.join(self.job.file().context("this kind of build makes more than one file")?))
    }

    /// An image of a Go program, as a file that `docker load` reads.
    pub fn ko(&self) -> Result<Vec<PathBuf>> {
        ensure!(
            self.job.target.os == Os::Linux,
            "build.{}: ko makes images for Linux, and {} is not",
            self.job.name,
            self.job.target.triple
        );
        let (name, file) = (self.only_program()?, self.only_file()?);
        let mut command = Command::new("ko");
        command.args(["build", "--push=false", "--bare", "--sbom=none"]);
        command.arg(format!("--platform=linux/{}", self.job.target.arch_name()));
        // A tag has no place for the `+` of build metadata.
        command.arg(format!("--tags={}", self.job.release.version).replace('+', "-")).arg("--tarball").arg(&file);
        // The name that the image has once it is loaded. A registry's name can take its place.
        command.env("KO_DOCKER_REPO", self.job.name.to_lowercase()).env("SOURCE_DATE_EPOCH", made_at(self.root)?.to_string());
        (self.prepare)(&mut command);
        if !self.job.build.features.is_empty() {
            command.env("GOFLAGS", format!("-tags={}", self.job.build.features.join(",")));
        }
        tool(command.arg(super::go_package(self.directory, &name)))?;
        ensure!(file.is_file(), "ko made no image");
        Ok(vec![file])
    }

    /// A package with the repository's files and the description of how to build them.
    pub fn source_rpm(&self) -> Result<Vec<PathBuf>> {
        let entry = self.entry(self.job.name, &format!("{}.spec", self.job.name))?;
        let spec = self.directory.join(&entry);
        let sources = self.scratch.join("SOURCES");
        std::fs::create_dir_all(&sources)?;
        // Patches and other sources lie beside the spec file.
        if let Some(beside) = spec.parent() {
            for file in std::fs::read_dir(beside)? {
                let file = file?;
                if file.file_type()?.is_file() {
                    std::fs::copy(file.path(), sources.join(file.file_name()))?;
                }
            }
        }
        let stem = format!("{}-{}", self.job.name, self.job.release.version);
        super::source_archive(self.root, &stem, made_at(self.root)?, &sources.join(format!("{stem}.tar.gz")))?;
        let made = self.scratch.join("made");
        let mut command = Command::new("rpmbuild");
        command.arg("-bs");
        for (name, value) in [("_sourcedir", &sources), ("_srcrpmdir", &made), ("_topdir", &self.scratch.to_owned())] {
            command.arg("--define").arg(format!("{name} {}", value.display()));
        }
        // The programs that a build needs are the business of whoever builds it.
        command.arg("--nodeps").env("SOURCE_DATE_EPOCH", made_at(self.root)?.to_string());
        (self.prepare)(&mut command);
        tool(command.arg(&spec)).with_context(|| {
            format!("the spec file has to name `{stem}.tar.gz` as its source and {} as its version", self.job.release.version)
        })?;
        taken(&made, self.output)
    }

    /// Runs the commands that make the application's modules or jar.
    fn before_jvm(&self) -> Result<()> {
        for line in &self.job.build.run {
            let mut command = shell(self.directory, line);
            command.env("SENDFORTH_VERSION", self.job.release.version.to_string());
            let status = command.stdout(std::io::stderr()).status()?;
            ensure!(status.success(), "`{line}` failed ({status})");
        }
        Ok(())
    }

    fn module_path(&self) -> Result<Option<OsString>> {
        let paths = self.job.build.jvm.module_path.iter().map(|path| self.render(path)).collect::<Result<Vec<_>>>()?;
        Ok(if paths.is_empty() { None } else { Some(std::env::join_paths(paths)?) })
    }

    /// `module/class` for the modules that name a class.
    fn main_module(&self) -> Option<String> {
        let jvm = &self.job.build.jvm;
        let class = jvm.main_class.as_ref().map(|class| format!("/{class}")).unwrap_or_default();
        Some(format!("{}{class}", jvm.module.as_ref()?))
    }

    /// A program of the JDK that `JAVA_HOME` names, or of the one on the path.
    fn jdk(name: &str) -> Command {
        if let Some(home) = std::env::var_os("JAVA_HOME").filter(|home| !home.is_empty()) {
            let bin = Path::new(&home).join("bin");
            #[cfg(windows)]
            for extension in ["exe", "cmd", "bat"] {
                let candidate = bin.join(format!("{name}.{extension}"));
                if candidate.is_file() {
                    return Command::new(candidate);
                }
            }
            #[cfg(not(windows))]
            {
                let candidate = bin.join(name);
                if candidate.is_file() {
                    return Command::new(candidate);
                }
            }
        }
        Command::new(resolve(name))
    }

    /// The directory of a runtime with the application's modules in it, and one launcher.
    pub fn jlink(&self) -> Result<PathBuf> {
        self.check_host("jlink")?;
        self.before_jvm()?;
        let jvm = &self.job.build.jvm;
        let module = jvm.module.as_ref().with_context(|| format!("build.{}: set `jvm.module` to the module to start", self.job.name))?;
        let main = self.main_module().context("the application has no module")?;
        let place = self.scratch.join(self.job.name);
        let modules = [std::slice::from_ref(module), &jvm.modules].concat().join(",");
        let mut command = Self::jdk("jlink");
        command.args(["--add-modules", &modules, "--launcher", &format!("{}={main}", self.job.name)]);
        command.args(["--strip-debug", "--no-header-files", "--no-man-pages", "--output"]).arg(&place);
        if let Some(path) = self.module_path()? {
            command.arg("--module-path").arg(path);
        }
        (self.prepare)(&mut command);
        tool(&mut command)?;
        Ok(place)
    }

    /// What `jpackage` makes: the directory of an application, or the installer, moved to its place in the output.
    pub fn jpackage(&self) -> Result<PathBuf> {
        self.check_host("jpackage")?;
        self.before_jvm()?;
        let jvm = &self.job.build.jvm;
        let version = &self.job.release.version;
        let made = self.scratch.join("made");
        let mut command = Self::jdk("jpackage");
        command.args(["--type", jvm.package.as_str(), "--name", self.job.name, "--dest"]).arg(&made);
        // Installers know only numbers, so a prerelease has the number of the version it leads to.
        command.arg("--app-version").arg(format!("{}.{}.{}", version.major, version.minor, version.patch));
        if let Some(description) = &self.job.release.package.description {
            command.args(["--description", description]);
        }
        if !jvm.modules.is_empty() {
            command.args(["--add-modules", &jvm.modules.join(",")]);
        }
        if let Some(path) = self.module_path()? {
            command.arg("--module-path").arg(path);
        }
        match (&jvm.jar, self.main_module()) {
            (Some(jar), _) => {
                let jar = self.directory.join(self.render(jar)?);
                let (beside, name) = jar.parent().zip(jar.file_name()).context("`jvm.jar` names no file")?;
                command.arg("--input").arg(beside).arg("--main-jar").arg(name);
                if let Some(class) = &jvm.main_class {
                    command.args(["--main-class", class]);
                }
            }
            (None, Some(module)) => {
                command.args(["--module", &module]);
            }
            (None, None) => bail!("build.{}: set `jvm.module` or `jvm.jar` to what to start", self.job.name),
        }
        (self.prepare)(&mut command);
        tool(&mut command)?;
        let mut files = std::fs::read_dir(&made)?.collect::<Result<Vec<_>, _>>()?;
        let (Some(only), true) = (files.pop(), files.is_empty()) else { bail!("jpackage made more than one thing") };
        if jvm.package == JvmPackage::AppImage {
            return Ok(only.path());
        }
        let file = self.only_file()?;
        std::fs::copy(only.path(), &file)?;
        Ok(file)
    }

    /// A program compiled ahead of time.
    pub fn native_image(&self) -> Result<Vec<PathBuf>> {
        self.check_host("native-image")?;
        self.before_jvm()?;
        let jvm = &self.job.build.jvm;
        let name = self.only_program()?;
        let file = self.scratch.join(self.job.target.program(&name));
        let mut command = Self::jdk("native-image");
        (self.prepare)(&mut command);
        // The tool adds the extension by itself.
        command.arg("-o").arg(self.scratch.join(&name));
        if let Some(path) = self.module_path()? {
            command.arg("--module-path").arg(path);
        }
        if !jvm.modules.is_empty() {
            command.args(["--add-modules", &jvm.modules.join(",")]);
        }
        match (&jvm.jar, self.main_module(), &jvm.main_class) {
            (Some(jar), _, Some(class)) => command.arg("--class-path").arg(self.render(jar)?).arg(class),
            (Some(jar), _, None) => command.arg("-jar").arg(self.render(jar)?),
            (None, Some(module), _) => command.args(["--module", &module]),
            (None, None, _) => bail!("build.{}: set `jvm.module` or `jvm.jar` to what to compile", self.job.name),
        };
        tool(&mut command)?;
        ensure!(file.is_file(), "native-image made no {}", file.display());
        Ok(vec![file])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_has_its_own_names_for_a_platform() {
        for (triple, bun, zig) in [
            ("x86_64-unknown-linux-gnu", "bun-linux-x64", "x86_64-linux-gnu"),
            ("aarch64-unknown-linux-musl", "bun-linux-arm64-musl", "aarch64-linux-musl"),
            ("aarch64-apple-darwin", "bun-darwin-arm64", "aarch64-macos"),
            ("x86_64-pc-windows-msvc", "bun-windows-x64", "x86_64-windows-msvc"),
        ] {
            let target = Target::parse(triple).unwrap();
            assert_eq!((bun_target(&target).as_str(), zig_target(&target).as_str()), (bun, zig));
        }
    }
}
