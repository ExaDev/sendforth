//! pub.dev and other repositories with its interface, which <https://github.com/dart-lang/pub/blob/master/doc/repository-spec-v2.md> describes.

use super::{First, Presence, Registry, Wanted, check_content, check_trusted, field, identity, only, packed_manifest, token};
use crate::http::{Http, check_private, read};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, Url};
use semver::Version;
use sendforth_core::config::DartRepository;
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The repository that everybody uses, which takes an identity only from a workflow that runs for a tag.
const OFFICIAL: &str = "pub.dev";

/// Where the credential is looked for.
const TOKENS: &[&str] = &["PUB_TOKEN"];

/// The media type of the interface's answers.
const ANSWER: &str = "application/vnd.pub.v2+json";

/// A repository of Dart packages.
pub struct Pub {
    address: String,
    host: String,
    http: Http,
}

#[derive(Deserialize)]
struct Known {
    versions: Vec<KnownVersion>,
}

#[derive(Deserialize)]
struct KnownVersion {
    version: Version,
}

/// Where a package is to be uploaded, which is another server than the repository's.
#[derive(Deserialize)]
struct Upload {
    url: String,
    fields: BTreeMap<String, String>,
}

impl Pub {
    pub fn new(settings: &DartRepository) -> Result<Self> {
        let address = settings.server.trim_end_matches('/').to_owned();
        let host = Url::parse(&address)?.host_str().unwrap_or_default().to_owned();
        Ok(Self { address, host, http: Http::new(None)? })
    }

    /// The token to publish with, which is the identity itself where there is one.
    fn credential(&self) -> Result<String> {
        if let Some(token) = token(TOKENS) {
            return Ok(token);
        }
        let Some(identity) = identity::token(&self.address, "PUB_ID_TOKEN")? else {
            bail!("nothing says who publishes to {}: {} PUB_TOKEN", self.host, identity::NO_CREDENTIAL);
        };
        let reference = identity::claim(&identity, "ref").unwrap_or_default();
        ensure!(
            self.host != OFFICIAL || reference.is_empty() || reference.starts_with("refs/tags/"),
            "pub.dev takes a package only from a workflow that runs for its tag, and this one runs for `{reference}`; publish from a workflow with `on: workflow_dispatch`, and start it after the release with `gh workflow run <file> --ref <tag>`"
        );
        Ok(identity)
    }

    fn send(&self, name: &str, package: &[u8]) -> Result<()> {
        let own = Http::new(Some(format!("Bearer {}", self.credential()?)))?.impatient();
        let accept = |request: reqwest::blocking::RequestBuilder| Ok(request.header("accept", ANSWER));
        let begin = own.send(&Method::GET, &format!("{}/api/packages/versions/new", self.address), &accept);
        let upload: Upload = read(begin.with_context(|| format!("{} does not know this publisher of {name}", self.host))?)?;
        check_private(&upload.url)?;
        // The other server says where to finish by leading there, and must not see the credential.
        let sent = Http::direct()?.send(&Method::POST, &upload.url, &|request| {
            let form = upload.fields.iter().fold(Form::new(), |form, (field, value)| form.text(field.clone(), value.clone()));
            Ok(request.multipart(form.part("file", Part::bytes(package.to_vec()).file_name("package.tar.gz"))))
        })?;
        let finish = sent.headers().get("location").and_then(|address| address.to_str().ok()).map(str::to_owned);
        let finish = finish.with_context(|| format!("{} did not say where to finish the upload", upload.url))?;
        ensure!(
            finish.starts_with(&format!("{}/", self.address)),
            "{} wants to finish the upload at `{finish}`, which is no address of its own",
            self.host
        );
        own.send(&Method::GET, &finish, &accept).map(|_| ())
    }
}

impl Registry for Pub {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.address, &[OFFICIAL])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let address = format!("{}/api/packages/{}", self.address, wanted.package.published_name);
        let known: Option<Known> = self.http.get_as(&address, ANSWER)?;
        Ok(match known {
            None => Presence::Nothing,
            Some(known) if known.versions.iter().any(|known| known.version == *wanted.version) => Presence::Version,
            Some(_) => Presence::Package,
        })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        only(files, &format!("{}-{}.pub.tar.gz", wanted.package.published_name, wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let manifest = packed_manifest(file, "pubspec.yaml")?;
        check_content(file, field(&manifest, "name"), field(&manifest, "version"), wanted)
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        let action = format!("publish {name} {version} to {}", self.host);
        let wanted = Wanted { package: &release.package, version, wheels: 0 };
        if self.presence(&wanted)? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        let package = std::fs::read(file)?;
        report.act(action, || match self.send(name, &package) {
            // An answer can be lost after the upload arrived.
            Err(_) if self.presence(&wanted).is_ok_and(|presence| presence == Presence::Version) => Ok(()),
            sent => sent,
        })?;
        Ok(())
    }

    fn has_credential(&self) -> bool {
        token(TOKENS).is_some()
    }

    fn first(&self, name: &str) -> Option<First> {
        let official = self.host == OFFICIAL;
        Some(First {
            before: None,
            token: if official {
                "run `dart pub publish` in the package, which gets one for you and publishes it".to_owned()
            } else {
                "set it in PUB_TOKEN".to_owned()
            },
            instead: None,
            afterwards: official.then(|| format!("https://pub.dev/packages/{name}/admin")),
        })
    }
}
