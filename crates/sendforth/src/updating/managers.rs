//! Changes manifests, and has each package manager bring its own lockfile up to date. None of them gets a credential or runs a script of a package.

use super::sources::{RegistryAuth, Sources};
use super::survey::{current, versions};
use crate::building::tool;
use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use jiff::Timestamp;
use semver::Version;
use sendforth_core::config::{Ecosystem, RangePolicy};
use sendforth_core::update::locks::{Locked, locked};
use sendforth_core::update::manifests::{Project, Requirement, replaced, requirements};
use sendforth_core::update::{Rules, Update};
use sendforth_core::version;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Variables that hold a credential of the run. A package manager needs none of them.
pub(super) const CREDENTIALS: [&str; 6] =
    [super::TOKEN, "GITHUB_TOKEN", "GH_TOKEN", "ACTIONS_ID_TOKEN_REQUEST_TOKEN", "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_RUNTIME_TOKEN"];

/// How often uv is told of versions that are too new, before the update is given up.
const ATTEMPTS: u32 = 10;

/// Versions that stand in the way of an update until they are older. Nothing is wrong, and a later run makes the update.
#[derive(Debug, thiserror::Error)]
#[error("it waits for {versions}, published less than {days} days ago")]
pub(super) struct TooYoung {
    versions: String,
    days: u32,
}

/// A temporary credential file removed once the package manager exits.
struct SecretFile(PathBuf);

impl SecretFile {
    fn write(text: &str) -> Result<Self> {
        let file = tempfile::NamedTempFile::new()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::write(file.path(), text)?;
        let (_, path) = file.keep().map_err(|error| error.error)?;
        Ok(Self(path))
    }
}

impl Drop for SecretFile {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

fn npmrc_text(auth: &RegistryAuth) -> String {
    let scoped = auth.registry.split_once("://").map_or(auth.registry.as_str(), |(_, rest)| rest).trim_end_matches('/');
    let line = match &auth.username {
        Some(username) => format!("//{scoped}/:_auth={}", STANDARD.encode(format!("{username}:{}", auth.token))),
        None => format!("//{scoped}/:_authToken={}", auth.token),
    };
    format!("registry={}/\n{line}\n", auth.registry.trim_end_matches('/'))
}

fn netrc_text(auth: &RegistryAuth) -> String {
    let user = auth.username.as_deref().unwrap_or("__token__");
    format!("machine {}\nlogin {user}\npassword {}\n", auth.host, auth.token)
}

/// One lockfile's package manager, about to work in a checkout.
pub(super) struct Manager<'a> {
    pub root: &'a Path,
    pub project: &'a Project,
    pub rules: Rules<'a>,
    pub auth: Option<&'a RegistryAuth>,
    pub now: i64,
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Manager<'_> {
    fn directory(&self) -> PathBuf {
        self.root.join(&self.project.directory)
    }

    fn command(&self, program: &str) -> Command {
        // On Windows all but these are scripts, which have to be named in full.
        let native = matches!(program, "cargo" | "go" | "uv" | "bun" | "poetry");
        let mut command = Command::new(if cfg!(windows) && !native { format!("{program}.cmd") } else { program.to_owned() });
        command.current_dir(self.directory());
        CREDENTIALS.iter().for_each(|name| {
            command.env_remove(name);
        });
        command
    }

    fn run(&self, command: &mut Command) -> Result<String> {
        let _secret: Option<SecretFile> = match self.auth {
            Some(auth) => match self.project.ecosystem {
                Ecosystem::Cargo if auth.host == "index.crates.io" => {
                    command.env("CARGO_REGISTRY_TOKEN", &auth.token);
                    None
                }
                Ecosystem::Npm => {
                    let file = SecretFile::write(&npmrc_text(auth))?;
                    command.env("NPM_CONFIG_USERCONFIG", &file.0);
                    if auth.username.is_none() {
                        command.env("YARN_NPM_AUTH_TOKEN", &auth.token);
                    }
                    Some(file)
                }
                Ecosystem::Python => {
                    let file = SecretFile::write(&netrc_text(auth))?;
                    command.env("NETRC", &file.0).env("UV_DEFAULT_INDEX", &auth.registry);
                    Some(file)
                }
                Ecosystem::Go => {
                    let file = SecretFile::write(&netrc_text(auth))?;
                    command.env("NETRC", &file.0);
                    Some(file)
                }
                _ => None,
            },
            None => None,
        };
        String::from_utf8(tool(command)?).context("a package manager printed text that is not UTF-8")
    }

    fn lock(&self) -> Result<Locked> {
        let Some(lockfile) = &self.project.lockfile else { return Ok(Locked::new()) };
        Ok(locked(lockfile, &std::fs::read_to_string(self.root.join(lockfile))?)?)
    }

    /// The moment before which a version must have been published.
    fn cutoff(&self) -> Result<Timestamp> {
        Ok(Timestamp::from_second(self.now - i64::from(self.rules.age()) * 24 * 60 * 60)?)
    }

    /// Makes `updates` in the manifests and the lockfile.
    pub fn update(&self, updates: &[&Update], sources: &mut Sources) -> Result<()> {
        let before = self.lock()?;
        let held = versions(&before);
        // The newest version that this one may have come from, since an update made just before may have moved it already.
        let target = |requirement: &Requirement| {
            let from = current(requirement, &held)?;
            let own = updates.iter().filter(|update| update.name == requirement.name && update.from <= from && from < update.to);
            own.max_by_key(|update| &update.from).map(|update| &update.to)
        };
        let mut manifests = Vec::new();
        for path in &self.project.manifests {
            let text = std::fs::read_to_string(self.root.join(path))?;
            let asked = requirements(path, &text)?;
            let new = replaced(&text, &asked, &|requirement| {
                let to = target(requirement)?;
                let stays = self.rules.settings.ranges != RangePolicy::Always && requirement.allows(to) == Some(true);
                if stays { None } else { requirement.moved(to) }
            });
            let exact = replaced(&text, &asked, &|requirement| Some(requirement.exact(target(requirement)?)));
            manifests.push((self.root.join(path), new, exact));
        }
        let write = |exactly: bool| -> Result<()> {
            for (path, new, exact) in &manifests {
                std::fs::write(path, if exactly { exact } else { new })?;
            }
            Ok(())
        };
        let Some(lockfile) = &self.project.lockfile else { return write(false) };
        match name_of(lockfile) {
            "Cargo.lock" => {
                write(false)?;
                self.cargo(updates, &before)?;
            }
            "uv.lock" => {
                write(false)?;
                self.uv(updates, &before, sources)?;
            }
            "go.mod" => {
                // `go get` writes the manifest itself, with what the new versions need.
                let wanted = updates.iter().map(|update| format!("{}@v{}", update.name, update.to));
                self.run(self.go().arg("get").args(wanted))?;
                self.run(self.go().args(["mod", "tidy"]))?;
                if self.directory().join("vendor/modules.txt").is_file() {
                    self.run(self.go().args(["mod", "vendor"]))?;
                }
            }
            _ => {
                // The manager takes the exact version into its lockfile, and keeps it there when the manifest has its range back.
                write(true)?;
                self.resolve()?;
                write(false)?;
                self.resolve()?;
            }
        }
        let after = self.lock()?;
        let now_held = versions(&after);
        for update in updates {
            let has = now_held.get(update.name.as_str()).is_some_and(|versions| versions.contains(&update.to));
            ensure!(
                has,
                "{} did not take {} {}; something else in the repository keeps it back",
                name_of(lockfile),
                update.name,
                update.to
            );
        }
        self.check_ages(&before, &after, sources)
    }

    /// Renews everything that the lockfile holds, within the ranges of the manifests.
    pub fn refresh(&self, sources: &mut Sources) -> Result<()> {
        let before = self.lock()?;
        let lockfile = self.project.lockfile.as_ref().context("there is no lockfile to renew")?;
        let path = self.root.join(lockfile);
        let renewed = match name_of(lockfile) {
            "Cargo.lock" => self.run(self.cargo_command().arg("update")).map(|_| ()),
            "uv.lock" => self.renew_uv(&path),
            "poetry.lock" => self.run(self.poetry().args(["lock", "--regenerate"])).map(|_| ()),
            _ => std::fs::remove_file(&path).map_err(Into::into).and_then(|()| self.resolve()),
        };
        if let Err(error) = renewed {
            // A manifest can need a version that is too young for a lockfile made afresh, although this one holds it.
            let young = self.young(&Locked::new(), &before, sources)?;
            if young.is_empty() {
                return Err(error);
            }
            if name_of(lockfile) != "Cargo.lock" {
                return Err(self.too_young(&young).into());
            }
            // Cargo can renew the others and keep these.
            let mut command = self.cargo_command();
            command.arg("update");
            for (name, version) in before.iter().filter(|held| !young.contains(held)) {
                command.args(["--package", &format!("{name}@{version}")]);
            }
            self.run(&mut command)?;
        }
        self.check_ages(&before, &self.lock()?, sources)
    }

    fn renew_uv(&self, path: &Path) -> Result<()> {
        let old = std::fs::read_to_string(path)?;
        self.run(self.uv_command().args(["lock", "--upgrade", "--exclude-newer", &self.cutoff()?.to_string()]))?;
        if !old.contains("\nexclude-newer") {
            std::fs::write(path, without_cutoff(&std::fs::read_to_string(path)?))?;
        }
        Ok(())
    }

    fn too_young(&self, versions: &[(String, String)]) -> TooYoung {
        let versions = versions.iter().map(|(name, version)| format!("{name} {version}")).collect::<Vec<_>>().join(", ");
        TooYoung { versions, days: self.rules.age() }
    }

    /// Checks that nothing new in the lockfile is too young, whichever package asked for it.
    fn check_ages(&self, before: &Locked, after: &Locked, sources: &mut Sources) -> Result<()> {
        let young = self.young(before, after, sources)?;
        if young.is_empty() { Ok(()) } else { Err(self.too_young(&young).into()) }
    }

    fn young(&self, before: &Locked, after: &Locked, sources: &mut Sources) -> Result<Vec<(String, String)>> {
        let mut young = Vec::new();
        for (name, written) in after.difference(before) {
            let published = sources.published(self.project.ecosystem, self.rules.settings.registry.as_deref(), self.auth, name, written)?;
            if !self.rules.is_old_enough(name, published, self.now)? {
                young.push((name.clone(), written.clone()));
            }
        }
        Ok(young)
    }

    fn cargo_command(&self) -> Command {
        let mut command = self.command("cargo");
        // Cargo has no list of exceptions, so with trusted names only the check afterwards looks at the age.
        if self.rules.settings.trusted.is_empty() {
            command.env("CARGO_REGISTRY_GLOBAL_MIN_PUBLISH_AGE", format!("{} days", self.rules.age()));
        }
        command
    }

    fn cargo(&self, updates: &[&Update], before: &Locked) -> Result<()> {
        for update in updates {
            let locked = self.lock()?;
            let held = versions(&locked).remove(update.name.as_str()).unwrap_or_default();
            if held.contains(&update.to) {
                continue;
            }
            // A changed range made Cargo choose a version by itself, together with an earlier update.
            let old = versions(before).remove(update.name.as_str()).unwrap_or_default();
            let from = if held.contains(&update.from) { Some(&update.from) } else { held.iter().find(|version| !old.contains(version)) };
            let from = from.with_context(|| format!("Cargo.lock does not hold {}", update.name))?;
            self.run(self.cargo_command().args([
                "update",
                "--package",
                &format!("{}@{from}", update.name),
                "--precise",
                &update.to.to_string(),
            ]))?;
        }
        Ok(())
    }

    fn uv_command(&self) -> Command {
        let mut command = self.command("uv");
        // Reading what a source distribution needs would run its code.
        command.env("UV_NO_BUILD", "1");
        command
    }

    /// uv would write a cutoff into the lockfile, so it is told instead which versions are too new.
    fn uv(&self, updates: &[&Update], before: &Locked, sources: &mut Sources) -> Result<()> {
        let mut wanted: Vec<String> = updates.iter().map(|update| format!("{}=={}", update.name, version::python(&update.to))).collect();
        for _ in 0..ATTEMPTS {
            let mut command = self.uv_command();
            command.arg("lock");
            for package in &wanted {
                command.args(["--upgrade-package", package]);
            }
            self.run(&mut command)?;
            let young = self.young(before, &self.lock()?, sources)?;
            if young.is_empty() {
                return Ok(());
            }
            wanted.extend(young.iter().map(|(name, version)| format!("{name}<{version}")));
        }
        Ok(())
    }

    fn go(&self) -> Command {
        let mut command = self.command("go");
        // Another toolchain is an update of its own, which nobody asked for here.
        command.env("GOTOOLCHAIN", "local").env("GOFLAGS", "-mod=mod");
        command
    }

    fn poetry(&self) -> Command {
        let mut command = self.command("poetry");
        command.env("POETRY_SOLVER_MIN_RELEASE_AGE", self.rules.age().to_string()).env("POETRY_NO_INTERACTION", "1");
        if !self.rules.settings.trusted.is_empty() {
            command.env("POETRY_SOLVER_MIN_RELEASE_AGE_EXCLUDE", self.rules.settings.trusted.join(","));
        }
        command
    }

    /// Has the package manager write its lockfile from the manifests, and change nothing that they still allow.
    fn resolve(&self) -> Result<()> {
        let lockfile = self.project.lockfile.as_deref().map(name_of).unwrap_or_default();
        let trusted = &self.rules.settings.trusted;
        let minutes = u64::from(self.rules.age()) * 24 * 60;
        let mut command = match lockfile {
            "poetry.lock" => {
                let mut command = self.poetry();
                command.arg("lock");
                command
            }
            "package-lock.json" | "npm-shrinkwrap.json" => {
                let mut command = self.command("npm");
                command.args(["install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund"]);
                command.arg(format!("--before={}", self.cutoff()?));
                command.args(trusted.iter().map(|name| format!("--min-release-age-exclude={name}")));
                command
            }
            "pnpm-lock.yaml" => {
                let mut command = self.command("pnpm");
                command.args(["install", "--lockfile-only", "--ignore-scripts", "--no-frozen-lockfile"]);
                command.arg(format!("--config.minimum-release-age={minutes}"));
                command.args(trusted.iter().map(|name| format!("--config.minimum-release-age-exclude={name}")));
                command
            }
            "bun.lock" => {
                let mut command = self.command("bun");
                command.args(["install", "--lockfile-only", "--ignore-scripts"]);
                command.arg(format!("--minimum-release-age={}", minutes * 60));
                if !trusted.is_empty() {
                    command.arg(format!("--minimum-release-age-excludes={}", trusted.join(",")));
                }
                command
            }
            "yarn.lock" => {
                let release = self.run(self.command("yarn").arg("--version"))?;
                let release = Version::parse(release.trim()).with_context(|| format!("Yarn says its version is `{}`", release.trim()))?;
                let mut command = self.command("yarn");
                command.arg("install");
                if release.major == 1 {
                    command.args(["--ignore-scripts", "--non-interactive", "--no-progress"]);
                } else {
                    command
                        .arg("--mode=update-lockfile")
                        .env("YARN_ENABLE_SCRIPTS", "false")
                        .env("YARN_ENABLE_IMMUTABLE_INSTALLS", "false");
                }
                // An older Yarn stops at a setting that it does not know.
                if release >= Version::new(4, 10, 0) {
                    command.env("YARN_NPM_MINIMAL_AGE_GATE", minutes.to_string());
                }
                command
            }
            other => bail!("{other} is not a lockfile that sendforth can update"),
        };
        self.run(&mut command).map(|_| ())
    }

    /// The files besides the manifests that a package manager may have made.
    pub fn made(&self) -> Option<String> {
        let sum = sendforth_core::manifest::join(&self.project.directory, "go.sum")?;
        (self.project.ecosystem == Ecosystem::Go && self.root.join(&sum).is_file()).then_some(sum)
    }
}

/// The text of a `uv.lock` without the cutoff it was made with, which would keep everyone else from using it without the same one.
fn without_cutoff(text: &str) -> String {
    let kept: Vec<&str> = text.split_inclusive('\n').filter(|line| !line.starts_with("exclude-newer")).collect();
    let text = kept.concat();
    // The table is left empty when the cutoff was all it held.
    text.replace("[options]\n\n", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lockfile_does_not_keep_the_cutoff_it_was_made_with() {
        let text = "version = 1\n\n[options]\nexclude-newer = \"2020-01-01T00:00:00Z\"\n\n[[package]]\nname = \"a\"\n";
        assert_eq!(without_cutoff(text), "version = 1\n\n[[package]]\nname = \"a\"\n");
        let more = "[options]\nresolution-mode = \"lowest\"\nexclude-newer = \"x\"\n\n[[package]]\n";
        assert_eq!(without_cutoff(more), "[options]\nresolution-mode = \"lowest\"\n\n[[package]]\n");
    }

    #[test]
    fn private_registry_credential_files_scope_to_their_host() {
        let bearer = RegistryAuth {
            registry: "https://pkg.example.com/npm".to_owned(),
            host: "pkg.example.com".to_owned(),
            username: None,
            token: "tok".to_owned(),
        };
        assert_eq!(npmrc_text(&bearer), "registry=https://pkg.example.com/npm/\n//pkg.example.com/npm/:_authToken=tok\n");
        assert_eq!(netrc_text(&bearer), "machine pkg.example.com\nlogin __token__\npassword tok\n");
        let basic = RegistryAuth { username: Some("bot".to_owned()), ..bearer };
        assert_eq!(npmrc_text(&basic), "registry=https://pkg.example.com/npm/\n//pkg.example.com/npm/:_auth=Ym90OnRvaw==\n");
        assert_eq!(netrc_text(&basic), "machine pkg.example.com\nlogin bot\npassword tok\n");
    }
}
