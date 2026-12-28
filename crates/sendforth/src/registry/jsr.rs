//! JSR and other registries with its interface.

use super::{First, Presence, Registry, Wanted, attestation, check_content, check_trusted, field, identity, only, packed_manifest, token};
use crate::building::tool;
use crate::digest;
use crate::http::{Http, read};
use crate::steps::Report;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use reqwest::{Method, Url};
use semver::Version;
use sendforth_core::config::JsrRegistry;
use sendforth_core::packages::Package;
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tiny_http::{Header, Response, Server};

/// The version of <https://github.com/jsr-io/cli> that packs a package.
const TOOL: &str = "jsr@0.16.1";

/// Where a token is looked for, and where the job's identity.
const CREDENTIALS: (&[&str], &str) = (&["JSR_TOKEN"], "JSR_ID_TOKEN");

/// How often and how long apart JSR is asked what became of an upload.
const LOOKS: (u32, Duration) = (300, Duration::from_secs(2));

/// A registry with the interface of JSR.
pub struct Jsr {
    address: String,
    host: String,
    attestations: bool,
    http: Http,
}

#[derive(Deserialize)]
struct Known {
    versions: Map<String, Value>,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    status: String,
    #[serde(default)]
    error: Option<Value>,
}

/// The scope and the name of a package such as `@demo/text`.
fn parts(name: &str) -> Result<(&str, &str)> {
    name.strip_prefix('@').and_then(|name| name.split_once('/')).with_context(|| format!("`{name}` is not a name that JSR takes"))
}

/// The name of a package's manifest, which JSR reads the version from.
fn manifest(package: &Package) -> Result<&str> {
    package.manifest.as_deref().and_then(|path| path.rsplit('/').next()).context("the package has no manifest")
}

/// The name of the file that `pack` makes.
fn file_name(name: &str, version: &Version) -> String {
    format!("{}-{version}.jsr.tar.gz", name.trim_start_matches('@').replace('/', "-"))
}

impl Jsr {
    pub fn new(settings: &JsrRegistry) -> Result<Self> {
        let address = settings.registry.trim_end_matches('/').to_owned();
        let host = Url::parse(&address)?.host_str().unwrap_or_default().to_owned();
        Ok(Self { address, host, attestations: settings.attestations, http: Http::new(None)? })
    }

    /// The value of the `authorization` header for one package, and whether it is the job's identity.
    fn credential(&self, scope: &str, name: &str, version: &Version, sha256: &str) -> Result<(String, bool)> {
        if let Some(token) = token(CREDENTIALS.0) {
            return Ok((format!("Bearer {token}"), false));
        }
        // JSR reads from the audience what the identity may be used for.
        let permission = json!({
            "permission": "package/publish",
            "scope": scope,
            "package": name,
            "version": version.to_string(),
            "tarballHash": format!("sha256-{sha256}"),
        });
        let Some(identity) = identity::token(&json!({ "permissions": [permission] }).to_string(), CREDENTIALS.1)? else {
            bail!("nothing says who publishes to {}: {} JSR_TOKEN", self.host, identity::NO_CREDENTIAL);
        };
        Ok((format!("githuboidc {identity}"), true))
    }

    fn send(&self, release: &Release, package: &[u8], notes: &mut Vec<String>) -> Result<()> {
        let version = &release.version;
        let (scope, name) = parts(&release.package.published_name)?;
        let (authorization, identified) = self.credential(scope, name, version, &digest::of(package)?)?;
        let http = Http::new(Some(authorization))?;
        let page = format!("{}/api/scopes/{scope}/packages/{name}/versions/{version}", self.address);
        let sent = http.clone().impatient().send(&Method::POST, &format!("{page}?config=/{}", manifest(&release.package)?), &|request| {
            Ok(request.header("content-encoding", "gzip").header("content-type", "application/x-tar").body(package.to_vec()))
        });
        let mut task: Task = read(sent.with_context(|| {
            format!("{} does not take the package; make it at {}/new and link it to this repository first", self.host, self.address)
        })?)?;
        for _ in 0..LOOKS.0 {
            if matches!(task.status.as_str(), "success" | "failure") {
                break;
            }
            std::thread::sleep(LOOKS.1);
            let status: Option<Task> = self.http.get(&format!("{}/api/publish_status/{}", self.address, task.id))?;
            task = status.with_context(|| format!("{} forgot the upload", self.host))?;
        }
        let reason = task.error.as_ref().and_then(|error| error.get("message")).and_then(Value::as_str).unwrap_or("it gave no reason");
        ensure!(task.status == "success", "{} did not publish it ({}): {reason}", self.host, task.status);
        // The version is out, and nothing can add the statement later, so a failure here is told and does not stop the rest.
        if self.attestations
            && identified
            && let Err(error) = self.vouch(&http, &page, &release.package.published_name, version)
        {
            notes.push(format!("{} {version} has no statement of where it was built: {error:#}", release.package.published_name));
        }
        Ok(())
    }

    /// Adds the statement of where the package was built, which is about the list of files that JSR made of it.
    fn vouch(&self, http: &Http, page: &str, name: &str, version: &Version) -> Result<()> {
        let list = self.http.send(&Method::GET, &format!("{}/{name}/{version}_meta.json", self.address), &Ok)?.bytes()?;
        let subject = format!("pkg:jsr/{name}@{version}");
        if let Some(bundle) = attestation::provenance(&subject, "sha256", &digest::of(list.as_ref())?)? {
            http.tell(&Method::POST, &format!("{page}/provenance"), Some(&json!({ "bundle": bundle })))?;
        }
        Ok(())
    }
}

impl Registry for Jsr {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.address, &["jsr.io"])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let known: Option<Known> = self.http.get(&format!("{}/{}/meta.json", self.address, wanted.package.published_name))?;
        Ok(match known {
            None => Presence::Nothing,
            Some(known) if known.versions.contains_key(&wanted.version.to_string()) => Presence::Version,
            Some(_) => Presence::Package,
        })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        only(files, &file_name(&wanted.package.published_name, wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let manifest = packed_manifest(file, manifest(wanted.package)?)?;
        check_content(file, field(&manifest, "name"), field(&manifest, "version"), wanted)
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        let action = format!("publish {name} {version} to {}", self.host);
        if self.presence(&Wanted { package: &release.package, version, wheels: 0 })? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        let package = std::fs::read(file)?;
        let mut notes = Vec::new();
        report.act(action, || self.send(release, &package, &mut notes))?;
        report.notes.extend(notes);
        Ok(())
    }

    fn has_credential(&self) -> bool {
        token(CREDENTIALS.0).is_some() || identity::is_available(CREDENTIALS.1)
    }

    fn first(&self, _: &str) -> Option<First> {
        Some(First {
            before: Some(format!("make it at {}/new", self.address)),
            token: format!("make one at {}/account/tokens/create and set it in JSR_TOKEN", self.address),
            instead: Some("a link to this repository in the package's settings, which needs no token".to_owned()),
            afterwards: None,
        })
    }
}

/// Packs a package with JSR's own tool. Only that one knows how to write out the imports that a package's configuration shortens, and it has no command that keeps the result, so it publishes to a server here that does.
pub fn pack(settings: &JsrRegistry, directory: &Path, release: &Release, output: &Path) -> Result<()> {
    let server = Server::http("127.0.0.1:0").map_err(|error| anyhow!("no local port is free: {error}"))?;
    let address = server.server_addr().to_ip().context("the local server has no address")?;
    let server = Arc::new(server);
    let kept: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
    let (listener, keeper, registry) = (Arc::clone(&server), Arc::clone(&kept), settings.registry.trim_end_matches('/').to_owned());
    let answering = std::thread::spawn(move || listener.incoming_requests().for_each(|request| answer(request, &registry, &keeper)));
    // On Windows `npx` is a script, which has to be named in full.
    let mut command = Command::new(if cfg!(windows) { "npx.cmd" } else { "npx" });
    command.args(["--yes", TOOL, "publish", "--allow-dirty", "--no-provenance"]);
    if settings.allow_slow_types {
        command.arg("--allow-slow-types");
    }
    // The server here asks for no credential, and the tool refuses to go without one.
    command.env("JSR_URL", format!("http://{address}/")).env("JSR_TOKEN", "none").current_dir(directory);
    let published = tool(&mut command);
    server.unblock();
    answering.join().map_err(|_| anyhow!("the local server stopped"))?;
    published?;
    let package = kept.lock().unwrap_or_else(PoisonError::into_inner).take();
    std::fs::write(output.join(file_name(&release.package.published_name, &release.version)), package.context("`jsr` uploaded nothing")?)?;
    Ok(())
}

/// Answers JSR's tool: keeps what it uploads, and passes its questions about other packages on to the registry.
fn answer(mut request: tiny_http::Request, registry: &str, kept: &Mutex<Option<Vec<u8>>>) {
    let respond = |request: tiny_http::Request, status: u16, body: Vec<u8>| {
        let json = Header::from_bytes("content-type", "application/json").into_iter();
        let response = json.fold(Response::from_data(body).with_status_code(status), Response::with_header);
        // The tool says what it missed.
        request.respond(response).ok();
    };
    if *request.method() == tiny_http::Method::Post {
        let mut body = Vec::new();
        let whole = std::io::Read::read_to_end(request.as_reader(), &mut body).is_ok();
        *kept.lock().unwrap_or_else(PoisonError::into_inner) = whole.then_some(body);
        return respond(request, 200, json!({ "id": "kept", "status": "success", "error": null }).to_string().into_bytes());
    }
    if request.url().starts_with("/api/") {
        // The package is there, and the version is not.
        let status = if request.url().contains("/versions/") { 404 } else { 200 };
        return respond(request, status, json!({ "code": "notFound", "message": "it is not published yet" }).to_string().into_bytes());
    }
    let found =
        Http::new(None).and_then(|http| Ok(http.send(&Method::GET, &format!("{registry}{}", request.url()), &Ok)?.bytes()?.to_vec()));
    match found {
        Ok(body) => respond(request, 200, body),
        Err(error) => respond(request, 404, json!({ "code": "notFound", "message": format!("{error:#}") }).to_string().into_bytes()),
    }
}
