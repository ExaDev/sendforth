//! Signed Windows programs, and installers made with the WiX Toolset.

use crate::building::tool;
use crate::hooks::shell;
use anyhow::{Context as _, Result, ensure};
use sendforth_core::build::Prepared;
use sendforth_core::config::{Msi, WindowsPackages};
use sendforth_core::target::Arch;
use sendforth_core::wix;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Fails unless the tools that `settings` needs are there.
pub(crate) fn preflight(settings: &WindowsPackages) -> Result<()> {
    if settings.msi.is_some() {
        let found = Command::new("wix").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status();
        ensure!(
            found.is_ok_and(|status| status.success()),
            "the WiX Toolset makes the installer and is not here; install it with `dotnet tool install --global wix --version 5.0.2`"
        );
    }
    Ok(())
}

/// Runs the configured commands on a file, which they sign in place.
pub(crate) fn sign(settings: &WindowsPackages, root: &Path, file: &Path) -> Result<()> {
    for line in &settings.sign {
        let status = shell(root, line).env("SENDFORTH_FILE", file).stdout(std::io::stderr()).status()?;
        ensure!(status.success(), "`{line}` failed ({status})");
    }
    Ok(())
}

/// Makes the installer of a job from its programs.
pub(crate) fn msi(job: &Prepared<'_>, settings: &Msi, root: &Path, programs: &[PathBuf], output: &Path) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let binaries = scratch.path().join("binaries");
    std::fs::create_dir(&binaries)?;
    let mut names = Vec::new();
    for file in programs.iter().cloned().chain(settings.files.iter().map(|file| root.join(file))) {
        let name = file.file_name().context("a file has no name")?.to_string_lossy().into_owned();
        std::fs::copy(&file, binaries.join(&name)).with_context(|| format!("{} cannot be read", file.display()))?;
        names.push(name);
    }
    let release = job.release;
    let source = match &settings.source {
        Some(source) => root.join(source),
        None => {
            let product = wix::Product {
                name: settings.name.as_deref().unwrap_or(job.name),
                manufacturer: &settings.manufacturer,
                description: release.package.description.as_deref(),
                version: &release.version,
                upgrade_code: &settings.upgrade_code,
                path: settings.path,
                files: &names,
            };
            let file = scratch.path().join("product.wxs");
            std::fs::write(&file, wix::source(&product)?)?;
            file
        }
    };
    let first = names.first().context("the build has no program")?;
    let mut command = Command::new("wix");
    command.args(["build", "-arch", if job.target.arch == Arch::Arm64 { "arm64" } else { "x64" }, "-pdbtype", "none"]);
    for (name, value) in [
        ("Version", wix::version(&release.version)),
        ("Binary", binaries.join(first).display().to_string()),
        ("Binaries", binaries.display().to_string()),
    ] {
        command.args(["-d", &format!("{name}={value}")]);
    }
    for extension in &settings.extensions {
        command.args(["-ext", extension]);
    }
    tool(command.arg("-o").arg(output).arg(source).current_dir(root)).map(|_| ())
}
