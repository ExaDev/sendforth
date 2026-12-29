//! The operation that signs what the builds made, and states where it was built.

use crate::assets::{collect, read_record};
use crate::credentials::{self, GPG, MINISIGN};
use crate::digest;
use crate::forge::place::service;
use crate::forge::{self, Forge};
use crate::images::Pushed;
use crate::oci::Repository;
use crate::operation::{Context, Effect, Operation};
use crate::registry::attestation::{self, Keyless, PROVENANCE, Subject};
use crate::steps::{Report, read_plan};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Args;
use minisign::{SecretKey, SecretKeyBox};
use schemars::JsonSchema;
use sendforth_core::build::{Prepared, RECORD};
use sendforth_core::changelog::timestamp;
use sendforth_core::config::{ForgeKind, Gpg, SbomFormat, Sigstore, SigstoreServices};
use sendforth_core::install::InstallScript;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

/// The kind of statement that is itself the signature of an image.
pub(crate) const IMAGE_SIGNATURE: &str = "https://sigstore.dev/cosign/sign/v1";

/// How many files one statement is about at most, which is GitHub's limit.
const SUBJECTS: usize = 1024;

/// Signs.
#[derive(Debug)]
pub struct Sign;

/// What `sign` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// The file that `image --output` wrote, to sign those images too.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    images: Option<PathBuf>,
    /// The files that `build` made, or directories that hold them. Each signature goes beside its file.
    #[arg(value_name = "FILES", default_value = "dist")]
    #[serde(default = "files")]
    files: Vec<PathBuf>,
}

fn files() -> Vec<PathBuf> {
    vec!["dist".into()]
}

impl Operation for Sign {
    const NAME: &'static str = "sign";
    const ABOUT: &'static str = "Sign the files and images of the builds, and attest where they were built";
    const EFFECT: Effect = Effect::Remote;
    type Input = SignInput;
    type Output = Report;

    fn run(input: SignInput, context: &Context) -> Result<Report> {
        // There is no checkout where the credentials are, so this reads the plan and the files and nothing else.
        let directory = context.directory.clone().unwrap_or_default();
        let plan = read_plan(&directory.join(&input.plan))?;
        ensure!(plan.purpose != Purpose::Snapshot, "a snapshot is only built, and a signature of it could stay in a public log");
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        let settings = &plan.config.sign;
        if plan.releases.is_empty() || plan.proposed {
            return Ok(report);
        }
        if settings.extensions().is_empty() && !settings.attestations {
            report.notes.push("the configuration has nothing under `sign`".to_owned());
            return Ok(report);
        }
        let paths: Vec<PathBuf> = input.files.iter().map(|path| directory.join(path)).collect();
        let mut files = collect(&paths)?;
        check_complete(&plan, &files)?;
        files.retain(|name, _| !name.ends_with(".sha256") && !name.ends_with(RECORD) && settings.signed(name).is_none());
        let images: Vec<Pushed> = match &input.images {
            Some(file) => {
                let text = std::fs::read(directory.join(file)).with_context(|| format!("{} cannot be read", file.display()))?;
                serde_json::from_slice(&text).with_context(|| format!("{} is not what `image --output` writes", file.display()))?
            }
            None => Vec::new(),
        };
        // Every credential is looked at before the first signature, which a public log would keep.
        let signers = if report.dry_run { Vec::new() } else { Signer::all(&plan)? };
        let attester = if settings.attestations { Some(Attester::open(&plan, report.dry_run)?) } else { None };
        let mut places = Vec::new();
        for image in images {
            let used = !report.dry_run && (settings.sigstore.is_some() || settings.attestations);
            let repository = if used { Some(Repository::open(&image.name, true)?) } else { None };
            places.push((image, repository));
        }
        for (name, path) in &files {
            for extension in settings.extensions() {
                report.act(format!("write {name}{extension}"), || {
                    let signer = signers.iter().find(|signer| signer.extension == extension).context("nothing makes this signature")?;
                    let output = path.with_file_name(format!("{name}{extension}"));
                    signer.method.sign(&plan, path, &output)
                })?;
            }
        }
        if let Some(sigstore) = &settings.sigstore {
            for (image, repository) in &places {
                sign_image(&mut report, &plan, sigstore, image, repository.as_ref(), &signers)?;
            }
        }
        if let Some(attester) = &attester {
            attest(&mut report, &plan, attester, &files, &places)?;
        }
        Ok(report)
    }
}

/// Fails unless every file that the plan's builds make is there with the install scripts, since `finalise` waits for the signature of each.
fn check_complete(plan: &Plan, files: &BTreeMap<String, PathBuf>) -> Result<()> {
    let mut missing = Vec::new();
    for job in plan.jobs.iter().filter(|job| job.commit.is_none()) {
        let expected = Prepared::new(plan, &job.build, &job.target)?.assets();
        missing.extend(expected.into_iter().filter(|name| !name.ends_with(".sha256") && !files.contains_key(name)));
    }
    // The files of a tool or a plugin that names them itself are in its record.
    for (_, path) in files.iter().filter(|(name, _)| name.ends_with(RECORD)) {
        let made = read_record(&std::fs::read(path)?).with_context(|| format!("{} cannot be read", path.display()))?.files;
        missing.extend(made.into_iter().filter(|name| !name.ends_with(".sha256") && !files.contains_key(name)));
    }
    missing.sort();
    missing.dedup();
    ensure!(missing.is_empty(), "{} is not among the files; `sendforth build` makes it", missing.join(", "));
    let scripts: Vec<String> =
        InstallScript::all(plan)?.into_iter().map(|script| script.file).filter(|name| !files.contains_key(name)).collect();
    ensure!(scripts.is_empty(), "{} is not among the files; `sendforth install-scripts` makes it", scripts.join(", "));
    Ok(())
}

/// One way to sign a file.
struct Signer {
    /// The end of the signature's name.
    extension: &'static str,
    method: Method,
}

enum Method {
    Keyless(Box<Keyless>),
    Cosign(Cosign),
    Gpg(GpgHome),
    Minisign(Box<SecretKey>),
}

/// What is wrong in a job that has no identity.
const NO_IDENTITY: &str =
    "nothing vouches for this job: in GitHub Actions it needs the permission `id-token: write`, and elsewhere a token in SIGSTORE_ID_TOKEN";

impl Signer {
    /// Every signer that the configuration asks for, in the order of its extensions.
    fn all(plan: &Plan) -> Result<Vec<Self>> {
        let settings = &plan.config.sign;
        let mut methods = Vec::new();
        if let Some(sigstore) = &settings.sigstore {
            methods.push(match &sigstore.key {
                Some(key) => Method::Cosign(Cosign::open(key, sigstore, settings.services.as_ref())?),
                None => {
                    let keyless = Keyless::open(settings.services.as_ref())?.context(NO_IDENTITY)?;
                    ensure!(
                        keyless.public || settings.services.is_some(),
                        "the public log shows the name of the repository, and this job's identity does not say that it is public; set `sign.sigstore.key`, or `sign.services` to services of your own"
                    );
                    Method::Keyless(Box::new(keyless))
                }
            });
        }
        if let Some(gpg) = &settings.gpg {
            methods.push(Method::Gpg(GpgHome::open(gpg)?));
        }
        if settings.minisign {
            methods.push(Method::Minisign(Box::new(minisign_key()?)));
        }
        Ok(settings.extensions().into_iter().zip(methods).map(|(extension, method)| Self { extension, method }).collect())
    }
}

impl Method {
    /// Writes the signature of `file` to `output`.
    fn sign(&self, plan: &Plan, file: &Path, output: &Path) -> Result<()> {
        match self {
            Self::Keyless(signer) => std::fs::write(output, signer.sign(file)?)?,
            Self::Cosign(cosign) => cosign.run("sign-blob", |command| command.arg("--bundle").arg(output).arg(file))?,
            Self::Gpg(home) => home.sign(file, output)?,
            Self::Minisign(key) => {
                let name = file.file_name().context("a file has no name")?.to_string_lossy();
                // The key signs this comment too, so that a file cannot be passed off under another's name.
                let comment = format!("timestamp:{}\tfile:{name}", plan.time);
                let signature = minisign::sign(None, key, File::open(file)?, Some(&comment), None)
                    .map_err(|error| anyhow!("minisign cannot sign {name}: {error}"))?;
                std::fs::write(output, signature.to_string())?;
            }
        }
        Ok(())
    }
}

/// The `cosign` command with a key.
struct Cosign {
    key: String,
    arguments: Vec<String>,
}

impl Cosign {
    fn open(key: &str, settings: &Sigstore, services: Option<&SigstoreServices>) -> Result<Self> {
        if let Some(name) = key.strip_prefix("env://") {
            credentials::require(&[name], "a signature with a cosign key")?;
        }
        let found = Command::new("cosign").arg("version").stdout(Stdio::null()).stderr(Stdio::null()).status();
        ensure!(found.is_ok_and(|status| status.success()), "`cosign` signs with a key and is not here; install it first");
        let own = services.and_then(|services| services.rekor.as_deref());
        // What the public services are is in a file that cosign fetches, and it takes no other choice beside that file.
        let arguments = match (settings.log, own) {
            (true, None) => Vec::new(),
            (true, Some(log)) => vec!["--use-signing-config=false".to_owned(), format!("--rekor-url={log}")],
            (false, _) => vec!["--use-signing-config=false".to_owned(), "--tlog-upload=false".to_owned()],
        };
        Ok(Self { key: key.to_owned(), arguments })
    }

    fn run(&self, subcommand: &str, finish: impl FnOnce(&mut Command) -> &mut Command) -> Result<()> {
        let mut command = Command::new("cosign");
        command.args([subcommand, "--yes", "--key", &self.key]).args(&self.arguments);
        // Without the variable cosign asks a person, and there is none.
        command.env("COSIGN_PASSWORD", credentials::variable("COSIGN_PASSWORD").unwrap_or_default());
        let status = finish(&mut command).stdin(Stdio::null()).stdout(Stdio::null()).status()?;
        ensure!(status.success(), "`cosign {subcommand}` failed ({status})");
        Ok(())
    }
}

/// Where `gpg` finds the key: a directory of this process alone, or the user's own.
pub(crate) struct GpgHome {
    directory: Option<TempDir>,
    key: Option<String>,
    armor: bool,
}

impl GpgHome {
    pub(crate) fn open(settings: &Gpg) -> Result<Self> {
        let [key, _] = GPG;
        let directory = credentials::variable(key).map(|_| tempfile::tempdir()).transpose()?;
        let home = Self { directory, key: settings.key.clone(), armor: settings.armor };
        if let Some(secret) = credentials::variable(key) {
            home.run(&["--import"], &credentials::file(&secret), |command| command)
                .with_context(|| format!("{key} is not an OpenPGP secret key"))?;
        }
        let wanted: Vec<&str> = ["--with-colons", "--list-secret-keys"].into_iter().chain(settings.key.as_deref()).collect();
        let listed = home.run(&wanted, b"", |command| command).unwrap_or_default();
        ensure!(
            listed.starts_with(b"sec") || listed.windows(5).any(|line| line == b"\nsec:"),
            "gpg has no secret key{}; set {key}",
            settings.key.as_ref().map(|key| format!(" `{key}`")).unwrap_or_default()
        );
        Ok(home)
    }

    /// Runs `gpg` with `input`, and returns what it prints.
    fn run(&self, arguments: &[&str], input: &[u8], finish: impl FnOnce(&mut Command) -> &mut Command) -> Result<Vec<u8>> {
        let mut command = Command::new("gpg");
        command.args(["--batch", "--yes", "--quiet", "--no-tty"]);
        if let Some(directory) = &self.directory {
            command.env("GNUPGHOME", directory.path());
        }
        let mut child = finish(command.args(arguments))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("`gpg` cannot start; is it installed?")?;
        // It can end before it reads everything, and then its status says why.
        child.stdin.take().context("`gpg` takes no input")?.write_all(input).ok();
        let output = child.wait_with_output()?;
        ensure!(output.status.success(), "`gpg` failed ({})", output.status);
        Ok(output.stdout)
    }

    /// Writes the detached signature of `file` to `output`.
    pub(crate) fn sign(&self, file: &Path, output: &Path) -> Result<()> {
        let [_, passphrase] = GPG;
        // The passphrase goes through a pipe, because every user of the machine can read the arguments of a process.
        let mut arguments = vec!["--pinentry-mode", "loopback", "--passphrase-fd", "0"];
        if self.armor {
            arguments.push("--armor");
        }
        if let Some(key) = &self.key {
            arguments.extend(["--local-user", key]);
        }
        let secret = credentials::variable(passphrase).unwrap_or_default();
        self.run(&arguments, secret.as_bytes(), |command| command.arg("--output").arg(output).arg("--detach-sign").arg(file)).map(|_| ())
    }
}

impl Drop for GpgHome {
    fn drop(&mut self) {
        // The agent holds the key in memory and would outlive this process.
        if let Some(directory) = &self.directory {
            Command::new("gpgconf").args(["--kill", "gpg-agent"]).env("GNUPGHOME", directory.path()).status().ok();
        }
    }
}

fn minisign_key() -> Result<SecretKey> {
    let [key, password] = MINISIGN;
    credentials::require(&[key], "a minisign signature")?;
    let text = String::from_utf8(credentials::file(&credentials::variable(key).unwrap_or_default()))
        .with_context(|| format!("{key} is not a minisign secret key"))?;
    let locked = SecretKeyBox::from_string(&text).map_err(|error| anyhow!("{key} is not a minisign secret key: {error}"))?;
    match credentials::variable(password) {
        Some(secret) => locked.into_secret_key(Some(secret)).map_err(|error| anyhow!("{password} does not open {key}: {error}")),
        None => locked.into_unencrypted_secret_key().map_err(|error| anyhow!("{key} has a password, which goes in {password}: {error}")),
    }
}

/// The digest of an image without the name of its algorithm.
fn hexadecimal(image: &Pushed) -> Result<String> {
    image.digest.strip_prefix("sha256:").map(str::to_owned).with_context(|| format!("`{}` is not a SHA-256 digest", image.digest))
}

/// Signs an image, in its registry.
fn sign_image(
    report: &mut Report,
    plan: &Plan,
    settings: &Sigstore,
    image: &Pushed,
    repository: Option<&Repository>,
    signers: &[Signer],
) -> Result<()> {
    let action = format!("sign {}@{}", image.name, image.digest);
    let Some(repository) = repository else { return report.act(action, || Ok(())).map(|_| ()) };
    if repository.is_attested(&image.digest, IMAGE_SIGNATURE)? {
        report.already(action);
        return Ok(());
    }
    let signer = signers.first().context("nothing signs images")?;
    report.act(action, || match &signer.method {
        Method::Cosign(cosign) => {
            // cosign reads the credential from Docker's file and knows no other.
            let login = tempfile::tempdir()?;
            let own = repository.login();
            if let Some(own) = &own {
                std::fs::write(login.path().join("config.json"), own.to_string())?;
            }
            cosign.run("sign", |command| {
                if own.is_some() {
                    command.env("DOCKER_CONFIG", login.path());
                }
                command.arg(format!("{}@{}", image.name, image.digest))
            })
        }
        Method::Keyless(keyless) => {
            let subject = Subject { name: image.name.clone(), algorithm: "sha256", digest: hexadecimal(image)? };
            place(repository, plan, image, &keyless.state(&[subject], IMAGE_SIGNATURE, &json!({}))?, IMAGE_SIGNATURE)
        }
        Method::Gpg(_) | Method::Minisign(_) => bail!("`sign.sigstore` is {settings:?}, and another signer came first"),
    })?;
    Ok(())
}

/// Puts a statement about an image beside it.
fn place(repository: &Repository, plan: &Plan, image: &Pushed, bundle: &Value, kind: &str) -> Result<()> {
    let document = repository.document(&image.digest)?.with_context(|| format!("{} does not have {}", image.name, image.digest))?;
    repository.attest(&document.descriptor, bundle, kind, &timestamp(plan.time))
}

/// What makes and keeps statements: the forge, and the job's identity unless this is a dry run.
struct Attester {
    forge: Box<dyn Forge>,
    keyless: Option<Keyless>,
}

impl Attester {
    fn open(plan: &Plan, dry_run: bool) -> Result<Self> {
        let url = plan.url.as_deref().context("the repository has no remote named `origin` on a forge")?;
        ensure!(plan.forge == ForgeKind::Github, "only GitHub keeps statements of where files were built; leave `sign.attestations` out");
        let forge = forge::open(plan.forge, url, &plan.config.forge)?;
        if dry_run {
            return Ok(Self { forge, keyless: None });
        }
        ensure!(service() == Some(ForgeKind::Github), "only a GitHub Actions job can attest where files were built");
        forge.check_access()?;
        let keyless = Keyless::open(plan.config.sign.services.as_ref())?.context(NO_IDENTITY)?;
        Ok(Self { forge, keyless: Some(keyless) })
    }

    /// Whether the forge has a statement of this kind for every subject.
    fn knows(&self, subjects: &[Subject], kind: &str) -> Result<bool> {
        for subject in subjects {
            if !self.forge.is_attested(&subject.digest, kind)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Signs one statement about files and gives it to the forge, unless the forge has it.
    fn state(
        &self,
        report: &mut Report,
        action: String,
        subjects: &[Subject],
        kind: &str,
        predicate: impl Fn() -> Result<Value>,
    ) -> Result<()> {
        if let Some(keyless) = &self.keyless {
            if self.knows(subjects, kind)? {
                report.already(action);
                return Ok(());
            }
            report.act(action, || self.forge.attest(&keyless.state(subjects, kind, &predicate()?)?))?;
            return Ok(());
        }
        report.act(action, || Ok(())).map(|_| ())
    }
}

/// Gives the forge statements of where the files and images were built, and of what the builds hold.
fn attest(
    report: &mut Report,
    plan: &Plan,
    attester: &Attester,
    files: &BTreeMap<String, PathBuf>,
    images: &[(Pushed, Option<Repository>)],
) -> Result<()> {
    let mut subjects = BTreeMap::new();
    for (name, path) in files {
        subjects.insert(name.as_str(), Subject { name: name.clone(), algorithm: "sha256", digest: digest::of(File::open(path)?)? });
    }
    let every: Vec<Subject> = subjects.values().cloned().collect();
    for part in every.chunks(SUBJECTS) {
        let action = format!("attest where {} were built", part.iter().map(|subject| subject.name.as_str()).collect::<Vec<_>>().join(", "));
        attester.state(report, action, part, PROVENANCE, attestation::built)?;
    }
    for job in plan.jobs.iter().filter(|job| job.commit.is_none()) {
        let job = Prepared::new(plan, &job.build, &job.target)?;
        let about: Vec<Subject> = job.installable().iter().filter_map(|name| subjects.get(name.as_str()).cloned()).collect();
        // Nobody knows which files came from a wheel's build, so its list is attested as a file only.
        for (format, name) in job.sboms().into_iter().filter(|_| !about.is_empty()) {
            let kind = match format {
                SbomFormat::Spdx => "https://spdx.dev/Document/v2.3",
                SbomFormat::Cyclonedx => "https://cyclonedx.org/bom",
            };
            let path = files.get(&name).with_context(|| format!("{name} is not among the files"))?;
            let read = || -> Result<Value> { Ok(serde_json::from_slice(&std::fs::read(path)?)?) };
            attester.state(report, format!("attest what {} holds with {name}", job.stem), &about, kind, read)?;
        }
    }
    for (image, repository) in images {
        let action = format!("attest where {}@{} was built", image.name, image.digest);
        let subjects = [Subject { name: image.name.clone(), algorithm: "sha256", digest: hexadecimal(image)? }];
        let (Some(repository), Some(keyless)) = (repository, &attester.keyless) else {
            report.act(action, || Ok(()))?;
            continue;
        };
        // A run can end between the two, so both are asked.
        if attester.knows(&subjects, PROVENANCE)? && repository.is_attested(&image.digest, PROVENANCE)? {
            report.already(action);
            continue;
        }
        report.act(action, || {
            let bundle = keyless.state(&subjects, PROVENANCE, &attestation::built()?)?;
            place(repository, plan, image, &bundle, PROVENANCE)?;
            attester.forge.attest(&bundle)
        })?;
    }
    Ok(())
}
