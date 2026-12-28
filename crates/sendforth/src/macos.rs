//! Signed macOS programs, installer packages and disk images, made with Apple's own tools.

use crate::building::tool;
use crate::credentials::{self, APPLE_CERTIFICATE, APPLE_INSTALLER};
use crate::notary::Notary;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth_core::build::Prepared;
use sendforth_core::config::{MacFormat, MacPackages, MacSignature};
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// A keychain of this process alone, which holds the signing certificates until it is dropped.
struct Keychain {
    directory: TempDir,
    /// The keychains that the user's programs look in, as they were.
    listed: Vec<String>,
}

/// Everything that signing needs, looked up before anything is compiled.
pub(crate) struct Signer {
    keychain: Option<Keychain>,
    /// The certificate for programs and disk images, as `codesign` takes it.
    application: Option<String>,
    /// The certificate for installer packages.
    installer: Option<String>,
    notary: Option<Notary>,
}

/// A word in a command to `security -i`, which reads commands as a shell does.
fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Runs commands of Apple's `security` tool. They go through its standard input, because every user of the machine can read the arguments of a process. It reports no failure, so the callers look at what it did.
fn security(commands: &[Vec<&str>]) -> Result<()> {
    let mut child = Command::new("security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("`security` cannot start; macOS files are signed on a Mac")?;
    let mut input = child.stdin.take().context("`security` takes no input")?;
    for command in commands {
        let words: Vec<String> = command.iter().map(|word| quoted(word)).collect();
        writeln!(input, "{}", words.join(" "))?;
    }
    drop(input);
    child.wait()?;
    Ok(())
}

impl Keychain {
    fn path(&self) -> String {
        self.directory.path().join("sendforth.keychain-db").display().to_string()
    }

    /// Makes a keychain with these certificates, each a file and its password.
    fn new(certificates: &[(Vec<u8>, String)]) -> Result<Self> {
        let listed = String::from_utf8(tool(Command::new("security").args(["list-keychains", "-d", "user"]))?)?;
        let listed = listed.lines().map(|line| line.trim().trim_matches('"').to_owned()).filter(|path| !path.is_empty()).collect();
        let keychain = Self { directory: tempfile::tempdir()?, listed };
        let path = keychain.path();
        // It protects a file that lives as long as this process and that only this user can read.
        let mut random = [0; 32];
        aws_lc_rs::rand::fill(&mut random).map_err(|_| anyhow::anyhow!("the system gives no random numbers"))?;
        let password = crate::digest::hex(&random);
        security(&[
            vec!["create-keychain", "-p", &password, &path],
            vec!["set-keychain-settings", &path],
            vec!["unlock-keychain", "-p", &password, &path],
        ])?;
        for (index, (certificate, secret)) in certificates.iter().enumerate() {
            let file = keychain.directory.path().join(format!("{index}.p12"));
            std::fs::write(&file, certificate)?;
            let name = file.display().to_string();
            let mut command = vec!["import", &name, "-k", &path, "-f", "pkcs12", "-P", secret];
            for program in ["/usr/bin/codesign", "/usr/bin/pkgbuild", "/usr/bin/productbuild", "/usr/bin/productsign"] {
                command.extend(["-T", program]);
            }
            security(&[command])?;
            std::fs::remove_file(&file)?;
        }
        // Without this, macOS asks a person whether a tool may use the key.
        security(&[vec!["set-key-partition-list", "-S", "apple-tool:,apple:", "-s", "-k", &password, &path]])?;
        // `codesign` finds the chain of a certificate only in the keychains of this list.
        let mut command = Command::new("security");
        tool(command.args(["list-keychains", "-d", "user", "-s", &path]).args(&keychain.listed))?;
        Ok(keychain)
    }

    /// The certificate with a key whose name holds `kind`, or else the first that is good for signing programs when `any` is set.
    fn identity(&self, kind: &str, any: bool) -> Result<Option<String>> {
        let find = |arguments: &[&str]| -> Result<Vec<(String, String)>> {
            let output = tool(Command::new("security").arg("find-identity").args(arguments).arg(self.path()))?;
            // Each line is `  1) <fingerprint> "<name>"`, and one that nothing trusts yet has the reason after it.
            Ok(String::from_utf8_lossy(&output)
                .lines()
                .filter_map(|line| {
                    let (fingerprint, name) = line.split_once(") ")?.1.split_once(' ')?;
                    (fingerprint.len() == 40).then(|| (fingerprint.to_owned(), name.to_owned()))
                })
                .collect())
        };
        let named = find(&[])?.into_iter().find(|(_, name)| name.contains(kind));
        let found = match named {
            None if any => find(&["-p", "codesigning"])?.into_iter().next(),
            named => named,
        };
        Ok(found.map(|(fingerprint, _)| fingerprint))
    }
}

impl Drop for Keychain {
    fn drop(&mut self) {
        // Nothing can be done about a failure here, and the file goes with its directory.
        Command::new("security").args(["list-keychains", "-d", "user", "-s"]).args(&self.listed).status().ok();
        Command::new("security").args(["delete-keychain", &self.path()]).stderr(Stdio::null()).status().ok();
    }
}

impl Signer {
    /// Looks up what `settings` needs.
    ///
    /// # Errors
    ///
    /// Fails when a secret is missing, or does not hold what it should.
    pub fn open(settings: &MacPackages) -> Result<Self> {
        let mut signer = Self { keychain: None, application: None, installer: None, notary: None };
        if settings.notarise {
            signer.notary = Some(Notary::open()?);
        }
        if settings.signature != MacSignature::DeveloperId {
            return Ok(signer);
        }
        credentials::require(&APPLE_CERTIFICATE, "a Developer ID signature")?;
        let mut certificates = Vec::new();
        for [file, password] in [APPLE_CERTIFICATE, APPLE_INSTALLER] {
            if let Some(file) = credentials::variable(file) {
                certificates.push((credentials::file(&file), credentials::variable(password).unwrap_or_default()));
            }
        }
        let keychain = Keychain::new(&certificates)?;
        let [file, password] = APPLE_CERTIFICATE;
        signer.application = keychain.identity("Developer ID Application", true)?;
        ensure!(
            signer.application.is_some(),
            "{file} holds no certificate with a key for signing programs, or {password} does not open it"
        );
        if settings.formats.contains(&MacFormat::Pkg) {
            signer.installer = keychain.identity("Developer ID Installer", false)?;
            let [file, _] = APPLE_INSTALLER;
            ensure!(
                signer.installer.is_some(),
                "a signed `pkg` needs a Developer ID Installer certificate, and {file} holds none that opens"
            );
        }
        signer.keychain = Some(keychain);
        Ok(signer)
    }

    /// The arguments that name a certificate.
    fn certificate(&self, identity: Option<&String>) -> Vec<String> {
        match (identity, &self.keychain) {
            (Some(identity), Some(keychain)) => {
                vec!["--sign".to_owned(), identity.clone(), "--keychain".to_owned(), keychain.path(), "--timestamp".to_owned()]
            }
            _ => Vec::new(),
        }
    }

    /// Signs one program in place.
    pub fn sign(&self, settings: &MacPackages, root: &Path, name: &str, program: &Path) -> Result<()> {
        let mut command = Command::new("codesign");
        command.arg("--force");
        match settings.signature {
            MacSignature::None => return Ok(()),
            MacSignature::AdHoc => command.args(["--sign", "-", "--timestamp=none"]),
            // Apple notarises only programs that have the hardened runtime.
            MacSignature::DeveloperId => command.args(self.certificate(self.application.as_ref())).args(["--options", "runtime"]),
        };
        if let Some(file) = settings.entitlements.get(name) {
            command.arg("--entitlements").arg(root.join(file));
        }
        tool(command.arg(program))?;
        tool(Command::new("codesign").args(["--verify", "--strict"]).arg(program))?;
        Ok(())
    }
}

/// Makes the installers of a job from its signed programs, and returns them.
pub(crate) fn package(
    job: &Prepared<'_>,
    settings: &MacPackages,
    signer: &Signer,
    root: &Path,
    programs: &[PathBuf],
    output: &Path,
) -> Result<Vec<PathBuf>> {
    let mut made = Vec::new();
    for (format, name) in job.mac_packages() {
        let path = output.join(name);
        match format {
            MacFormat::Pkg => pkg(job, settings, signer, root, programs, &path)?,
            MacFormat::Dmg => dmg(job, signer, root, programs, &path)?,
        }
        made.push(path);
    }
    let Some(notary) = &signer.notary else { return Ok(made) };
    if made.is_empty() {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join(format!("{}.zip", job.stem));
        let mut archive = zip::ZipWriter::new(File::create(&path)?);
        for (program, name) in programs.iter().zip(job.programs()) {
            archive.start_file(name, zip::write::SimpleFileOptions::default().unix_permissions(0o755))?;
            archive.write_all(&std::fs::read(program)?)?;
        }
        archive.finish()?;
        // A program has no place for the ticket, so macOS asks Apple for it.
        notary.notarise(&path)?;
    }
    // Apple looks at the programs inside too, and the archive holds the same ones.
    for path in &made {
        notary.notarise(path)?;
        tool(Command::new("xcrun").args(["stapler", "staple"]).arg(path))?;
    }
    Ok(made)
}

fn pkg(job: &Prepared<'_>, settings: &MacPackages, signer: &Signer, root: &Path, programs: &[PathBuf], path: &Path) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let (tree, scripts) = (scratch.path().join("root"), scratch.path().join("scripts"));
    let place = |source: &Path, destination: &str, mode: u32| -> Result<()> {
        let relative =
            destination.strip_prefix('/').with_context(|| format!("build.{}.macos: `{destination}` does not start with /", job.name))?;
        let file = tree.join(relative);
        std::fs::create_dir_all(file.parent().context("a file has no directory")?)?;
        copy(source, &file, mode)
    };
    let location = settings.install_location.trim_end_matches('/');
    for (program, name) in programs.iter().zip(job.programs()) {
        place(program, &format!("{location}/{name}"), 0o755)?;
    }
    for file in &settings.files {
        let mode = u32::from_str_radix(&file.mode, 8).with_context(|| format!("`{}` is not a mode", file.mode))?;
        place(&root.join(&file.source), &file.destination, mode)?;
    }
    let identifier = settings.identifier.as_deref().context("a `pkg` needs `macos.identifier`")?;
    let mut command = Command::new("pkgbuild");
    command.arg("--root").arg(&tree).args(["--identifier", identifier, "--version", &job.release.version.to_string()]);
    command.args(["--install-location", "/"]).args(signer.certificate(signer.installer.as_ref()));
    if settings.pre_install.is_some() || settings.post_install.is_some() {
        std::fs::create_dir(&scripts)?;
        for (script, name) in [(&settings.pre_install, "preinstall"), (&settings.post_install, "postinstall")] {
            if let Some(script) = script {
                copy(&root.join(script), &scripts.join(name), 0o755)?;
            }
        }
        command.arg("--scripts").arg(&scripts);
    }
    tool(command.arg(path)).map(|_| ())
}

fn dmg(job: &Prepared<'_>, signer: &Signer, root: &Path, programs: &[PathBuf], path: &Path) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    for (program, name) in programs.iter().zip(job.programs()) {
        copy(program, &scratch.path().join(name), 0o755)?;
    }
    for file in &job.build.archive.files {
        let name = Path::new(file).file_name().context("a file has no name")?;
        copy(&root.join(file), &scratch.path().join(name), 0o644)?;
    }
    let title = format!("{} {}", job.name, job.release.version);
    let mut command = Command::new("hdiutil");
    command.args(["create", "-quiet", "-ov", "-format", "UDZO", "-volname", &title, "-srcfolder"]);
    tool(command.arg(scratch.path()).arg(path))?;
    let certificate = signer.certificate(signer.application.as_ref());
    if !certificate.is_empty() {
        tool(Command::new("codesign").arg("--force").args(certificate).arg(path))?;
    }
    Ok(())
}

/// Copies a file and gives it these permissions.
fn copy(from: &Path, to: &Path, mode: u32) -> Result<()> {
    std::fs::copy(from, to).with_context(|| format!("{} cannot be read", from.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode))?;
    }
    if cfg!(not(unix)) {
        bail!("a file for macOS needs the mode {mode:o}, which this system cannot give it");
    }
    Ok(())
}
