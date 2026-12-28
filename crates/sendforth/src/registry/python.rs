//! PyPI and other indexes with its interface.

use super::{First, Presence, Registry, Wanted, attestation, check_trusted, identity, token};
use crate::digest;
use crate::http::Http;
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::read::GzDecoder;
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, Url};
use sendforth_core::config::PythonIndex;
use sendforth_core::manifest::normalise_python;
use sendforth_core::plan::{Plan, Release};
use sendforth_core::version;
use serde::Deserialize;
use serde_json::json;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};

/// The public indexes: the host of each, the host that takes its uploads, and the reader that it wants an identity to name.
const PUBLIC: [(&str, &str, &str); 2] = [("pypi.org", "upload.pypi.org", "pypi"), ("test.pypi.org", "test.pypi.org", "testpypi")];

/// Where the credential is looked for.
const TOKENS: &[&str] = &["UV_PUBLISH_TOKEN", "TWINE_PASSWORD", "PYPI_TOKEN"];

/// Where a CI service that cannot make an identity on demand puts it.
const IDENTITY: &str = "PYPI_ID_TOKEN";

/// An index of Python distributions.
pub struct Index {
    upload: String,
    index: String,
    host: String,
    attestations: bool,
    http: Http,
}

/// One file of an index's project.
#[derive(Deserialize)]
struct Hosted {
    filename: String,
}

impl Index {
    pub fn new(settings: &PythonIndex) -> Result<Self> {
        let index = settings.index.trim_end_matches('/').to_owned();
        let host = Url::parse(&index).with_context(|| format!("publish.python.index: `{index}` is not an address"))?;
        let host = host.host_str().unwrap_or_default().to_owned();
        let upload =
            Url::parse(&settings.upload).with_context(|| format!("publish.python.upload: `{}` is not an address", settings.upload))?;
        let upload = upload.host_str().unwrap_or_default();
        // The index says what exists already, which decides what is uploaded.
        ensure!(
            PUBLIC.iter().all(|(index, uploads, _)| (host == *index) == (upload == *uploads)),
            "publish.python: {upload} does not take the uploads of {host}"
        );
        Ok(Self { upload: settings.upload.clone(), index, host, attestations: settings.attestations, http: Http::new(None)? })
    }

    /// The files the index has for a project.
    fn hosted(&self, name: &str) -> Result<Option<Vec<Hosted>>> {
        #[derive(Deserialize)]
        struct Project {
            files: Vec<Hosted>,
        }
        let address = format!("{}/{}/", self.index, normalise_python(name));
        let project: Option<Project> = self.http.get_as(&address, "application/vnd.pypi.simple.v1+json")?;
        Ok(project.map(|project| project.files))
    }

    /// The value of the `authorization` header for an upload.
    fn credential(&self) -> Result<String> {
        self.check()?;
        #[derive(Deserialize)]
        struct Audience {
            audience: String,
        }
        #[derive(Deserialize)]
        struct Minted {
            token: String,
        }
        let secret = match token(TOKENS) {
            Some(token) => token,
            None => {
                let mut origin = Url::parse(&self.index)?;
                origin.set_path("/_/oidc/");
                let audience: Option<Audience> = self.http.get(origin.join("audience")?.as_str())?;
                let audience = audience.with_context(|| format!("{} takes no trusted publishers, so it needs a PYPI_TOKEN", self.host))?;
                // An identity for the reader `pypi` publishes to PyPI, whoever asked for it.
                let taken = PUBLIC.iter().find(|(.., reader)| *reader == audience.audience);
                ensure!(
                    taken.is_none_or(|(index, ..)| *index == self.host),
                    "{} asks for an identity that is meant for another index",
                    self.host
                );
                let Some(identity) = identity::token(&audience.audience, IDENTITY)? else {
                    bail!("nothing says who publishes to {}: {} PYPI_TOKEN", self.host, identity::NO_CREDENTIAL);
                };
                let minted: Minted = self
                    .http
                    .json(&Method::POST, origin.join("mint-token")?.as_str(), &json!({ "token": identity }))
                    .with_context(|| format!("{} does not know this workflow as a publisher", self.host))?;
                minted.token
            }
        };
        Ok(format!("Basic {}", STANDARD.encode(format!("__token__:{secret}"))))
    }
}

/// The name and the version that a distribution's file name starts with, and its Python tag if it is a wheel.
pub(crate) fn split(file: &str) -> Option<(String, &str, Option<&str>)> {
    if let Some(stem) = file.strip_suffix(".whl") {
        // name-version[-build]-python-abi-platform
        let parts: Vec<&str> = stem.split('-').collect();
        let python = parts.get(parts.len().checked_sub(3)?)?;
        return Some((normalise_python(parts.first()?), parts.get(1)?, Some(python)));
    }
    let (name, version) = file.strip_suffix(".tar.gz")?.rsplit_once('-')?;
    Some((normalise_python(name), version, None))
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Registry for Index {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.index, &PUBLIC.map(|(index, ..)| index))?;
        check_trusted(&self.upload, &PUBLIC.map(|(_, upload, _)| upload))
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let Some(files) = self.hosted(&wanted.package.published_name)? else { return Ok(Presence::Nothing) };
        let version = version::python(wanted.version);
        let files: Vec<_> = files.iter().filter_map(|file| split(&file.filename)).collect();
        // The source comes last, so a version without it stopped half way, unless the project never has one.
        let has_sources = files.iter().any(|(_, _, python)| python.is_none());
        let (wheels, sources): (Vec<_>, Vec<_>) =
            files.iter().filter(|(_, other, _)| *other == version).partition(|(_, _, python)| python.is_some());
        let complete = wheels.len() >= wanted.wheels && if has_sources { !sources.is_empty() } else { !wheels.is_empty() };
        Ok(if complete { Presence::Version } else { Presence::Package })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        let (name, version) = (normalise_python(&wanted.package.published_name), version::python(wanted.version));
        let mut found: Vec<(bool, PathBuf)> = Vec::new();
        for path in files {
            let file = file_name(path);
            if let Some((other, theirs, python)) = split(&file)
                && other == name
                && theirs == version
            {
                found.push((python.is_none(), path.clone()));
            }
        }
        ensure!(
            !found.is_empty(),
            "no wheel or source of {name} {version} is among the packages; `sendforth build` and `sendforth pack` make them"
        );
        let wheels = found.iter().filter(|(is_source, _)| !is_source).count();
        ensure!(
            wheels >= wanted.wheels,
            "{name} {version} has {wheels} of its {} wheels among the packages; every build of the plan makes one",
            wanted.wheels
        );
        found.sort();
        Ok(found.into_iter().map(|(_, path)| path).collect())
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let name = file_name(file);
        let is_wheel = split(&name).is_some_and(|(_, _, python)| python.is_some());
        let metadata = core_metadata(&std::fs::read(file)?, is_wheel).with_context(|| format!("{name} is not a Python distribution"))?;
        let headers = form_fields(&metadata);
        let header = |name: &str| headers.iter().find(|(field, _)| field == name).map(|(_, value)| value.as_str()).unwrap_or_default();
        let held = format!("{} {}", normalise_python(header("name")), header("version"));
        let planned = format!("{} {}", normalise_python(&wanted.package.published_name), version::python(wanted.version));
        ensure!(held == planned, "{name} holds `{} {}`, and the plan has `{planned}`", header("name"), header("version"));
        Ok(())
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let name = file_name(file);
        let action = format!("publish {name} to {}", self.host);
        let has = || {
            Ok::<_, anyhow::Error>(self.hosted(&release.package.published_name)?.into_iter().flatten().any(|other| other.filename == name))
        };
        if has()? {
            report.already(action);
            return Ok(());
        }
        let bytes = std::fs::read(file)?;
        let python = split(&name).and_then(|(_, _, python)| python.map(str::to_owned));
        let metadata = core_metadata(&bytes, python.is_some())?;
        let sha256 = digest::of(bytes.as_slice())?;
        let mut fields = vec![
            (":action".to_owned(), "file_upload".to_owned()),
            ("protocol_version".to_owned(), "1".to_owned()),
            ("filetype".to_owned(), if python.is_some() { "bdist_wheel" } else { "sdist" }.to_owned()),
            ("pyversion".to_owned(), python.unwrap_or_else(|| "source".to_owned())),
            ("sha256_digest".to_owned(), sha256.clone()),
        ];
        fields.extend(form_fields(&metadata));
        report.act(action, || {
            if self.attestations
                && let Some(attestation) = attestation::publication(&name, &sha256)?
            {
                fields.push(("attestations".to_owned(), json!([attestation]).to_string()));
            }
            let http = Http::new(Some(self.credential()?))?.impatient();
            let sent = http.send(&Method::POST, &self.upload, &|request| {
                let form = fields.iter().fold(Form::new(), |form, (field, value)| form.text(field.clone(), value.clone()));
                Ok(request.multipart(form.part("content", Part::bytes(bytes.clone()).file_name(name.clone()))))
            });
            match sent {
                // An answer can be lost after the upload arrived.
                Err(_) if has().unwrap_or(false) => Ok(()),
                sent => sent.map(|_| ()),
            }
        })?;
        Ok(())
    }

    /// An index can trust a workflow before the project exists, so an identity is as good as a token.
    fn has_credential(&self) -> bool {
        token(TOKENS).is_some() || identity::is_available(IDENTITY)
    }

    fn first(&self, name: &str) -> Option<First> {
        let official = self.host == "pypi.org";
        Some(First {
            before: None,
            token: if official {
                "make one for the whole account at https://pypi.org/manage/account/token/ and set it in PYPI_TOKEN".to_owned()
            } else {
                "set it in PYPI_TOKEN".to_owned()
            },
            instead: official.then(|| {
                let workflow = identity::workflow();
                format!("a pending publisher for {name}, {workflow} at https://pypi.org/manage/account/publishing/, which needs no token")
            }),
            afterwards: official.then(|| format!("https://pypi.org/manage/project/{}/settings/publishing/", normalise_python(name))),
        })
    }
}

/// The text of a distribution's metadata file.
fn core_metadata(bytes: &[u8], wheel: bool) -> Result<String> {
    let mut text = String::new();
    if wheel {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        let is_metadata =
            |name: &str| name.split_once('/').is_some_and(|(directory, file)| directory.ends_with(".dist-info") && file == "METADATA");
        let names = archive.file_names().map(|name| Ok(name?.into_owned())).collect::<Result<Vec<String>>>()?;
        let name = names.iter().find(|name| is_metadata(name)).context("it holds no METADATA")?;
        archive.by_name(name)?.read_to_string(&mut text)?;
        return Ok(text);
    }
    for entry in tar::Archive::new(GzDecoder::new(bytes)).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path.components().count() == 2 && path.file_name().is_some_and(|name| name == "PKG-INFO") {
            entry.read_to_string(&mut text)?;
            return Ok(text);
        }
    }
    bail!("it holds no PKG-INFO")
}

/// The fields of an upload from a distribution's metadata: headers as in an email, and the description after them.
fn form_fields(metadata: &str) -> Vec<(String, String)> {
    let metadata = metadata.replace("\r\n", "\n");
    let (headers, body) = metadata.split_once("\n\n").unwrap_or((&metadata, ""));
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in headers.lines() {
        // An indented line goes on with the one before.
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = fields.last_mut() {
                value.push('\n');
                value.push_str(line.trim_start().trim_start_matches('|'));
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        let name = match name.to_ascii_lowercase().replace('-', "_").as_str() {
            "classifier" => "classifiers".to_owned(),
            "project_url" => "project_urls".to_owned(),
            other => other.to_owned(),
        };
        fields.push((name, value.trim().to_owned()));
    }
    // Before version 2.4 of the format this was not a field, and tools wrote it all the same.
    let old = fields
        .iter()
        .any(|(name, value)| name == "metadata_version" && ["1.0", "1.1", "1.2", "2.0", "2.1", "2.2", "2.3"].contains(&value.as_str()));
    fields.retain(|(name, _)| !(old && name == "license_file"));
    if !body.trim().is_empty() {
        fields.push(("description".to_owned(), body.to_owned()));
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_that_does_not_go_with_the_upload_address_is_refused() {
        let open = |index: &str, upload: &str| {
            Index::new(&PythonIndex { index: index.to_owned(), upload: upload.to_owned(), attestations: true }).is_ok()
        };
        assert!(open("https://pypi.org/simple", "https://upload.pypi.org/legacy/"));
        assert!(open("https://test.pypi.org/simple", "https://test.pypi.org/legacy/"));
        assert!(open("https://a.example/simple", "https://b.example/legacy/"));
        assert!(!open("https://test.pypi.org/simple", "https://upload.pypi.org/legacy/"));
        assert!(!open("https://a.example/simple", "https://upload.pypi.org/legacy/"));
        assert!(!open("https://pypi.org/simple", "https://b.example/legacy/"));
    }

    #[test]
    fn a_file_name_says_which_package_and_version_it_is() {
        assert_eq!(split("my_demo-1.2.0rc1-1-cp39-abi3-macosx_11_0_arm64.whl"), Some(("my-demo".to_owned(), "1.2.0rc1", Some("cp39"))));
        assert_eq!(split("my-demo-1.2.0.tar.gz"), Some(("my-demo".to_owned(), "1.2.0", None)));
        assert_eq!(split("demo-1.2.0.crate"), None);
    }

    #[test]
    fn metadata_becomes_the_fields_of_a_form() {
        let text = "Metadata-Version: 2.1\nName: demo\nLicense: A\n        B\nClassifier: X :: Y\nClassifier: Z\nLicense-File: L\nProject-URL: Home, https://example.com\n\n# Demo\n";
        let expected = [
            ("metadata_version", "2.1"),
            ("name", "demo"),
            ("license", "A\nB"),
            ("classifiers", "X :: Y"),
            ("classifiers", "Z"),
            ("project_urls", "Home, https://example.com"),
            ("description", "# Demo\n"),
        ];
        assert_eq!(form_fields(text), expected.map(|(name, value)| (name.to_owned(), value.to_owned())));
    }
}
