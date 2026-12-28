//! Directories reached with the `ssh` programs of this machine, which know its keys, its agent and the servers it trusts.

use super::{Store, below, directory, secret};
use crate::digest;
use anyhow::{Context as _, Result, bail, ensure};
use sendforth_core::config::{SshProtocol, SshStore};
use sendforth_core::unit::Unit;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// What the exit code of a command on the server says when there is no such file. The program `ssh` itself uses 255.
const ABSENT: i32 = 44;

/// A directory on a server.
pub struct Shell {
    settings: SshStore,
    /// The options that every program gets.
    options: Vec<String>,
    /// Holds the key and the known hosts.
    scratch: TempDir,
}

/// Writes a file that only this user can read.
fn private(path: &Path, text: &str) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // OpenSSH does not read a key without a newline at its end, which a CI service may cut off.
    Ok(file.write_all(format!("{}\n", text.trim_end()).as_bytes())?)
}

impl Shell {
    /// The server in the entry `name` of the configuration.
    pub fn open(name: &str, settings: &SshStore) -> Result<Self> {
        let is_host = !settings.host.is_empty() && !settings.host.starts_with('-');
        ensure!(
            is_host && !settings.username.as_deref().unwrap_or_default().starts_with('-'),
            "`{}` is not the name of a server",
            settings.host
        );
        let scratch = tempfile::tempdir()?;
        // Nobody is there to answer a question. The option `-q` would hide why there is no connection.
        let mut options = vec!["-oBatchMode=yes".to_owned(), "-oLogLevel=ERROR".to_owned()];
        if let Some(port) = settings.port {
            options.push(format!("-oPort={port}"));
        }
        if let Some(key) = secret(name) {
            let path = scratch.path().join("key");
            private(&path, &key)?;
            options.extend([format!("-oIdentityFile={}", path.display()), "-oIdentitiesOnly=yes".to_owned()]);
        }
        if let Some(hosts) = &settings.known_hosts {
            let path = scratch.path().join("known_hosts");
            private(&path, hosts)?;
            options.extend([format!("-oUserKnownHostsFile={}", path.display()), "-oStrictHostKeyChecking=yes".to_owned()]);
        }
        Ok(Self { settings: settings.clone(), options, scratch })
    }

    fn server(&self) -> String {
        self.settings.username.as_ref().map_or_else(|| self.settings.host.clone(), |user| format!("{user}@{}", self.settings.host))
    }

    fn run(&self, program: &str, arguments: &[&str], input: &str) -> Result<Output> {
        let mut command = Command::new(program);
        command.args(&self.options).args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().with_context(|| format!("`{program}` cannot start; is OpenSSH installed?"))?;
        let mut stdin = child.stdin.take().context("the program has no standard input")?;
        let output = std::thread::scope(|scope| {
            // When the program stops reading early, its exit code and message say why.
            scope.spawn(move || stdin.write_all(input.as_bytes()).ok());
            child.wait_with_output()
        })?;
        Ok(output)
    }

    /// Runs commands of `sftp`, which stops at the first that fails.
    fn sftp(&self, commands: &[String]) -> Result<Output> {
        self.run("sftp", &["-b", "-", &self.server()], &format!("{}\n", commands.join("\n")))
    }

    /// Runs a command in the shell of the server.
    fn shell(&self, command: &str) -> Result<Output> {
        self.run("ssh", &["-T", &self.server(), command], "")
    }
}

/// Fails with what the program said, unless it worked.
fn check(output: &Output) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    bail!("{}", String::from_utf8_lossy(&output.stderr).trim())
}

/// Every directory above a path, the outermost first.
pub(super) fn parents(path: &str) -> Vec<&str> {
    let ends = path.char_indices().filter(|(at, character)| *character == '/' && *at > 0).map(|(at, _)| at);
    ends.filter_map(|at| path.get(..at)).collect()
}

/// A path on this machine as `sftp` reads it, for which a backslash is no separator.
fn local(path: &Path) -> Result<String> {
    let text = path.to_str().with_context(|| format!("{} is not a name that sftp can read", path.display()))?;
    ensure!(!text.contains(['"', '\n']), "{text} is not a name that sftp can read");
    Ok(format!("\"{}\"", if cfg!(windows) { text.replace('\\', "/") } else { text.replace('\\', "\\\\") }))
}

impl Store for Shell {
    fn place(&self, unit: &Unit<'_>, name: &str) -> Result<String> {
        let path = below(&directory(&self.settings.path, unit)?, name);
        // The path is part of commands, so it holds nothing that a shell or sftp would read as more than a name.
        let is_plain = path.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | '@' | '=' | ','));
        ensure!(
            is_plain && !path.starts_with('-'),
            "`{path}` cannot be sent; use letters, digits, `/`, `.`, `_`, `-`, `+`, `@`, `=` and `,`"
        );
        Ok(path)
    }

    fn sha256(&self, place: &str) -> Result<Option<String>> {
        match self.settings.protocol {
            SshProtocol::Sftp => {
                let copy: PathBuf = self.scratch.path().join("copy");
                let output = self.sftp(&[format!("get {place} {}", local(&copy)?)])?;
                let said = String::from_utf8_lossy(&output.stderr);
                if !output.status.success() && (said.contains("not found") || said.contains("No such file")) {
                    return Ok(None);
                }
                check(&output)?;
                let sha256 = digest::of(File::open(&copy)?)?;
                std::fs::remove_file(copy)?;
                Ok(Some(sha256))
            }
            SshProtocol::Scp => {
                let output = self.shell(&format!("if test -e {place}; then cat {place}; else exit {ABSENT}; fi"))?;
                if output.status.code() == Some(ABSENT) {
                    return Ok(None);
                }
                check(&output)?;
                digest::of(output.stdout.as_slice()).map(Some)
            }
        }
    }

    fn put(&self, place: &str, file: &Path, _: &str) -> Result<()> {
        let part = format!("{place}.part");
        match self.settings.protocol {
            SshProtocol::Sftp => {
                // The hyphen lets a command fail, as this one does for a directory that exists.
                let mut commands: Vec<String> = parents(place).into_iter().map(|directory| format!("-mkdir {directory}")).collect();
                commands.push(format!("put {} {part}", local(file)?));
                commands.push(format!("rename {part} {place}"));
                check(&self.sftp(&commands)?)
            }
            SshProtocol::Scp => {
                if let Some(directory) = parents(place).last() {
                    check(&self.shell(&format!("mkdir -p {directory}"))?)?;
                }
                let source = file.to_str().with_context(|| format!("{} is not a name that scp can read", file.display()))?;
                check(&self.run("scp", &["-O", "--", source, &format!("{}:{part}", self.server())], "")?)?;
                check(&self.shell(&format!("mv -f {part} {place}"))?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parents;

    #[test]
    fn directories_are_made_from_the_outside_in() {
        assert_eq!(parents("/srv/a/b.txt"), ["/srv", "/srv/a"]);
        assert_eq!(parents("a/b/c"), ["a", "a/b"]);
        assert_eq!(parents("a"), [""; 0]);
    }
}
