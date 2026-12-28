//! Maven Central, through its Publisher Portal, which <https://central.sonatype.org/publish/publish-portal-api/> describes.

use super::{First, Presence, Registry, Wanted, check_trusted, only, token};
use crate::credentials::MAVEN_CENTRAL;
use crate::digest;
use crate::http::{Http, is_refused, read};
use crate::signing::GpgHome;
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use md5::Md5;
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, StatusCode, Url};
use semver::Version;
use sendforth_core::config::{Gpg, MavenCentral};
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest as _, Sha256, Sha512};
use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often and how long apart the portal is asked what became of an upload. Its checks and the copying to every server take minutes.
const LOOKS: (u32, Duration) = (360, Duration::from_secs(10));

/// Maven Central.
pub struct Central {
    portal: String,
    repository: String,
    http: Http,
}

/// The name of the file that `pack` makes of a package: its files as a Maven repository has them, without signatures and checksums.
pub fn bundle_name(coordinates: &str, version: &Version) -> String {
    format!("{}-{version}.maven.zip", coordinates.replace(':', "."))
}

/// The directory of a package in a Maven repository.
fn directory(coordinates: &str) -> String {
    let (group, artifact) = coordinates.split_once(':').unwrap_or(("", coordinates));
    format!("{}/{artifact}", group.replace('.', "/"))
}

/// Checks that a bundle holds files of this version and no others.
fn check_bundle(file: &Path, name: &str, version: &Version) -> Result<()> {
    let packed = zip::ZipArchive::new(std::fs::File::open(file)?).with_context(|| format!("{} is not a zip file", file.display()))?;
    let artifact = name.rsplit(':').next().unwrap_or(name);
    let place = format!("{}/{version}/{artifact}-{version}", directory(name));
    ensure!(!packed.is_empty(), "{} is empty; run `sendforth pack` again", file.display());
    for path in packed.file_names() {
        let path = path?;
        ensure!(path.starts_with(&place), "{} holds {path}, and the plan has {name} {version}; run `sendforth pack` again", file.display());
    }
    Ok(())
}

/// A bundle with the signature of every file and the checksums that Maven Central wants.
fn complete(bundle: &[u8], signer: &GpgHome) -> Result<Vec<u8>> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut packed = zip::ZipArchive::new(Cursor::new(bundle))?;
    for index in 0..packed.len() {
        let mut file = packed.by_index(index)?;
        let name = file.name()?.into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content)?;
        files.push((name, content));
    }
    let scratch = tempfile::tempdir()?;
    let (unsigned, signature) = (scratch.path().join("file"), scratch.path().join("file.asc"));
    let mut whole = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: String, content: &[u8]| -> Result<()> {
        whole.start_file(name, zip::write::SimpleFileOptions::default())?;
        Ok(whole.write_all(content)?)
    };
    for (name, content) in files {
        std::fs::write(&unsigned, &content)?;
        signer.sign(&unsigned, &signature)?;
        add(format!("{name}.asc"), &std::fs::read(&signature)?)?;
        add(format!("{name}.md5"), digest::hex(&Md5::digest(&content)).as_bytes())?;
        add(format!("{name}.sha1"), digest::hex(&Sha1::digest(&content)).as_bytes())?;
        add(format!("{name}.sha256"), digest::hex(&Sha256::digest(&content)).as_bytes())?;
        add(format!("{name}.sha512"), digest::hex(&Sha512::digest(&content)).as_bytes())?;
        add(name, &content)?;
    }
    Ok(whole.finish()?.into_inner())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Deployment {
    deployment_state: String,
    #[serde(default)]
    errors: Value,
}

impl Central {
    pub fn new(settings: &MavenCentral) -> Result<Self> {
        let portal = settings.portal.trim_end_matches('/').to_owned();
        Url::parse(&portal)?;
        Ok(Self { portal, repository: settings.repository.trim_end_matches('/').to_owned(), http: Http::new(None)? })
    }

    /// A client with the user token of the portal.
    fn account() -> Result<Http> {
        let part = |name: &str| {
            token(&[name]).with_context(|| format!("{name} is not set; make a user token at https://central.sonatype.com/account"))
        };
        let account = format!("{}:{}", part(MAVEN_CENTRAL[0])?, part(MAVEN_CENTRAL[1])?);
        Http::new(Some(format!("Bearer {}", STANDARD.encode(account))))
    }

    /// Whether the portal has published this version already, which it knows before every server shows it.
    fn is_published(&self, account: &Http, coordinates: &str, version: &Version) -> Result<bool> {
        #[derive(Deserialize)]
        struct Answer {
            published: bool,
        }
        let (group, artifact) = coordinates.split_once(':').with_context(|| format!("`{coordinates}` has no group"))?;
        let mut address = Url::parse(&format!("{}/api/v1/publisher/published", self.portal))?;
        address
            .query_pairs_mut()
            .append_pair("namespace", group)
            .append_pair("name", artifact)
            .append_pair("version", &version.to_string());
        let answer: Option<Answer> = account.get(address.as_str())?;
        Ok(answer.is_some_and(|answer| answer.published))
    }

    /// Uploads a bundle and waits until it is published.
    fn send(&self, account: &Http, name: &str, bundle: &[u8]) -> Result<()> {
        let mut address = Url::parse(&format!("{}/api/v1/publisher/upload", self.portal))?;
        address.query_pairs_mut().append_pair("name", name).append_pair("publishingType", "AUTOMATIC");
        let id = account
            .clone()
            .impatient()
            .send(&Method::POST, address.as_str(), &|request| {
                let part = Part::bytes(bundle.to_vec()).file_name("bundle.zip").mime_str("application/octet-stream")?;
                Ok(request.multipart(Form::new().part("bundle", part)))
            })?
            .text()?;
        let mut status = Url::parse(&format!("{}/api/v1/publisher/status", self.portal))?;
        status.query_pairs_mut().append_pair("id", id.trim());
        for _ in 0..LOOKS.0 {
            let deployment: Deployment = read(account.send(&Method::POST, status.as_str(), &Ok)?)?;
            match deployment.deployment_state.as_str() {
                "PUBLISHED" => return Ok(()),
                "FAILED" => bail!("Maven Central refused {name}: {}", deployment.errors),
                _ => std::thread::sleep(LOOKS.1),
            }
        }
        bail!("Maven Central has not said what became of {name}; see https://central.sonatype.com/publishing/deployments")
    }
}

impl Registry for Central {
    fn name(&self) -> &str {
        "Maven Central"
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.portal, &["central.sonatype.com"])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let (name, version) = (&wanted.package.published_name, wanted.version);
        let there = |path: &str| match self.http.send(&Method::HEAD, &format!("{}/{}/{path}", self.repository, directory(name)), &Ok) {
            Ok(_) => Ok(true),
            Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Ok(false),
            Err(error) => Err(error),
        };
        let artifact = name.rsplit(':').next().unwrap_or(name);
        if there(&format!("{version}/{artifact}-{version}.pom"))? {
            return Ok(Presence::Version);
        }
        Ok(if there("maven-metadata.xml")? { Presence::Package } else { Presence::Nothing })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        only(files, &bundle_name(&wanted.package.published_name, wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        check_bundle(file, &wanted.package.published_name, wanted.version)
    }

    fn upload(&self, plan: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        let action = format!("publish {name} {version} to Maven Central");
        if self.presence(&Wanted { package: &release.package, version, wheels: 0 })? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        let bundle = std::fs::read(file)?;
        report.act(action, || {
            let account = Self::account()?;
            if self.is_published(&account, name, version)? {
                return Ok(());
            }
            // Maven Central takes only signatures that are text.
            let key = plan.config.sign.gpg.as_ref().and_then(|gpg| gpg.key.clone());
            let signer = GpgHome::open(&Gpg { key, armor: true }).context("Maven Central takes only signed files")?;
            self.send(&account, &format!("{name}:{version}"), &complete(&bundle, &signer)?)
        })?;
        Ok(())
    }

    fn has_credential(&self) -> bool {
        MAVEN_CENTRAL.iter().all(|name| token(&[name]).is_some())
    }

    fn first(&self, _: &str) -> Option<First> {
        Some(First {
            before: Some("verify the namespace of its group at https://central.sonatype.com/publishing/namespaces".to_owned()),
            token: "make a user token at https://central.sonatype.com/account and set its two parts in MAVEN_CENTRAL_USERNAME and MAVEN_CENTRAL_PASSWORD".to_owned(),
            instead: None,
            afterwards: None,
        })
    }
}
