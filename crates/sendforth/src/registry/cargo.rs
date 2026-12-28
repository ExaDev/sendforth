//! crates.io and other registries of crates.

use super::{First, Presence, Registry, Wanted, check_trusted, identity, only, token};
use crate::http::{Http, Refused, check_private, is_refused, is_uncertain, read};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::{Method, StatusCode, Url};
use semver::{Version, VersionReq};
use sendforth_core::config::CargoRegistry;
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Where the credential is looked for.
const TOKENS: &[&str] = &["CARGO_REGISTRY_TOKEN"];

/// Where a CI service that cannot make an identity on demand puts it.
const IDENTITY: &str = "CRATES_IO_ID_TOKEN";

/// A registry of crates.
pub struct Crates {
    index: String,
    name: String,
    http: Http,
}

/// What an index says about its registry.
#[derive(Deserialize)]
struct Settings {
    api: Option<String>,
}

impl Crates {
    pub fn new(settings: &CargoRegistry) -> Result<Self> {
        let index = settings.index.trim_start_matches("sparse+").trim_end_matches('/').to_owned();
        let host = Url::parse(&index).with_context(|| format!("publish.cargo.index: `{index}` is not an address"))?;
        let host = host.host_str().unwrap_or_default();
        let name = if host == "index.crates.io" { "crates.io" } else { host }.to_owned();
        Ok(Self { index, name, http: Http::new(None)? })
    }

    fn api(&self) -> Result<String> {
        let settings: Option<Settings> = self.http.get(&format!("{}/config.json", self.index))?;
        let api = settings.and_then(|settings| settings.api).with_context(|| format!("{} takes no uploads", self.name))?;
        check_private(&api)?;
        Ok(api.trim_end_matches('/').to_owned())
    }

    /// Runs `work` with a client that may publish, and gives a short-lived credential back afterwards. A crate that is `new` can have no trusted publisher, and a token that may only make new crates is no use for any other. The short-lived credential is for the crates that trust the workflow, so one that does not is left to the stored token.
    fn authorised<T>(&self, api: &str, new: bool, work: impl Fn(&Http) -> Result<T>) -> Result<T> {
        self.check()?;
        #[derive(Deserialize)]
        struct Answer {
            token: String,
        }
        let token = token(TOKENS);
        let with_token = |token: String| Http::new(Some(token)).map(Http::impatient);
        if let Some(token) = token.clone().filter(|_| new || !identity::is_available(IDENTITY)) {
            return work(&with_token(token)?);
        }
        let host = Url::parse(api)?.host_str().unwrap_or_default().to_owned();
        let Some(identity) = identity::token(&host, IDENTITY)? else {
            bail!("nothing says who publishes to {}: {} CARGO_REGISTRY_TOKEN", self.name, identity::NO_CREDENTIAL);
        };
        let tokens = format!("{api}/api/v1/trusted_publishing/tokens");
        let answer: Answer = match (self.http.json(&Method::POST, &tokens, &json!({ "jwt": identity })), token.clone()) {
            (Ok(answer), _) => answer,
            (Err(error), Some(token)) if !is_uncertain(&error) => return work(&with_token(token)?),
            (Err(error), _) => return Err(error.context(format!("{} does not know this workflow as a publisher", self.name))),
        };
        let http = Http::new(Some(format!("Bearer {}", answer.token)))?.impatient();
        let result = work(&http);
        // It ends by itself after half an hour, so failing to end it now does not undo a publication.
        http.tell(&Method::DELETE, &tokens, None).ok();
        let is_denied = |error: &anyhow::Error| is_refused(error, StatusCode::FORBIDDEN) || is_refused(error, StatusCode::UNAUTHORIZED);
        match (result, token) {
            (Err(error), Some(token)) if is_denied(&error) => work(&with_token(token)?),
            (result, _) => result,
        }
    }
}

/// Where an index keeps the versions of a crate.
pub(crate) fn index_path(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match (name.len(), name.get(..2), name.get(2..4), name.get(..1)) {
        (1, ..) => format!("1/{name}"),
        (2, ..) => format!("2/{name}"),
        (3, _, _, Some(first)) => format!("3/{first}/{name}"),
        (_, Some(first), Some(second), _) => format!("{first}/{second}/{name}"),
        // A crate's name is ASCII, so nothing else is one.
        _ => name,
    }
}

impl Registry for Crates {
    fn name(&self) -> &str {
        &self.name
    }

    /// The index names the address that takes the uploads, so a trusted index is one whose choice of that is trusted too.
    fn check(&self) -> Result<()> {
        check_trusted(&self.index, &["index.crates.io"])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        #[derive(Deserialize)]
        struct Line {
            vers: String,
        }
        let address = format!("{}/{}", self.index, index_path(&wanted.package.published_name));
        let response = match self.http.send(&Method::GET, &address, &Ok) {
            Ok(response) => response,
            Err(error) => {
                // These three are how an index says that it has no such crate.
                let gone = [StatusCode::NOT_FOUND, StatusCode::GONE, StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS];
                return match error.downcast_ref::<Refused>() {
                    Some(refused) if gone.contains(&refused.status) => Ok(Presence::Nothing),
                    _ => Err(error),
                };
            }
        };
        let text = response.text()?;
        for line in text.lines().filter(|line| !line.is_empty()) {
            let line: Line = serde_json::from_str(line).with_context(|| format!("{address} holds something unexpected"))?;
            // Two versions that differ only in their build metadata are one to a registry.
            if Version::parse(&line.vers).is_ok_and(|other| other.cmp_precedence(wanted.version).is_eq()) {
                return Ok(Presence::Version);
            }
        }
        Ok(Presence::Package)
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        only(files, &format!("{}-{}.crate", wanted.package.published_name, wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let metadata = metadata(&std::fs::read(file)?).with_context(|| format!("{} is not a crate", file.display()))?;
        for (field, planned) in [("name", wanted.package.published_name.clone()), ("vers", wanted.version.to_string())] {
            let found = metadata.get(field).and_then(Value::as_str).unwrap_or_default();
            ensure!(found == planned, "{} holds `{found}`, and the plan has `{planned}`", file.display());
        }
        Ok(())
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        let action = format!("publish {name} {version} to {}", self.name);
        let wanted = Wanted { package: &release.package, version, wheels: 0 };
        let there = self.presence(&wanted)?;
        if there == Presence::Version {
            report.already(action);
            return Ok(());
        }
        let bytes = std::fs::read(file)?;
        let metadata = serde_json::to_vec(&metadata(&bytes)?)?;
        let mut body = Vec::with_capacity(metadata.len() + bytes.len() + 8);
        for part in [&metadata, &bytes] {
            body.extend(u32::try_from(part.len())?.to_le_bytes());
            body.extend(part);
        }
        let warnings = report.act(action, || {
            let api = self.api()?;
            let sent = self.authorised(&api, there == Presence::Nothing, |http| {
                read::<Value>(http.send(&Method::PUT, &format!("{api}/api/v1/crates/new"), &|request| Ok(request.body(body.clone())))?)
            });
            match sent {
                Ok(answer) => Ok(answer),
                // The index can lag behind the registry, and an answer can be lost after the upload arrived.
                Err(_) if self.presence(&wanted).is_ok_and(|presence| presence == Presence::Version) => Ok(Value::Null),
                Err(error) => Err(error),
            }
        })?;
        if let Some(answer) = warnings {
            if let Some(errors) = answer.get("errors") {
                bail!("{} refused {name} {version}: {errors}", self.name);
            }
            for kind in ["invalid_categories", "invalid_badges", "other"] {
                let texts = answer.get("warnings").and_then(|warnings| warnings.get(kind)).and_then(Value::as_array);
                for text in texts.into_iter().flatten().filter_map(Value::as_str) {
                    let what = if kind == "other" { "" } else { "ignored the invalid entry " };
                    report.notes.push(format!("{name}: {} {what}{text}", self.name));
                }
            }
        }
        Ok(())
    }

    fn has_credential(&self) -> bool {
        token(TOKENS).is_some()
    }

    fn first(&self, name: &str) -> Option<First> {
        let official = self.name == "crates.io";
        Some(First {
            before: None,
            token: if official {
                "make one with the scope `publish-new` at https://crates.io/settings/tokens and set it in CARGO_REGISTRY_TOKEN".to_owned()
            } else {
                "set it in CARGO_REGISTRY_TOKEN".to_owned()
            },
            instead: None,
            afterwards: official.then(|| format!("https://crates.io/crates/{name}/settings")),
        })
    }
}

/// What a registry wants to know about a crate, from the manifest that Cargo normalised into it.
///
/// See <https://doc.rust-lang.org/cargo/reference/registry-web-api.html#publish>.
fn metadata(crate_file: &[u8]) -> Result<Value> {
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    for entry in tar::Archive::new(GzDecoder::new(crate_file)).entries()? {
        let mut entry = entry?;
        // Every path starts with the crate's own directory.
        let path: PathBuf = entry.path()?.components().skip(1).collect();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        if let Ok(text) = String::from_utf8(bytes) {
            texts.insert(path.to_string_lossy().replace('\\', "/"), text);
        }
    }
    let manifest: Value = toml::from_str(texts.get("Cargo.toml").context("it holds no Cargo.toml")?)?;
    let package = manifest.get("package").context("its Cargo.toml has no package")?;
    let field = |name: &str| package.get(name).cloned().unwrap_or(Value::Null);
    let list = |name: &str| package.get(name).cloned().unwrap_or_else(|| json!([]));
    let readme = package.get("readme").and_then(Value::as_str);
    // Cargo puts a file from above the crate into it. Links in it lead from where it is in the repository, which only the manifest as it was written says.
    let original: Option<Value> = texts.get("Cargo.toml.orig").and_then(|text| toml::from_str(text).ok());
    let written = original.as_ref().and_then(|manifest| manifest.pointer("/package/readme")).and_then(Value::as_str);
    let mut dependencies = Vec::new();
    collect(&manifest, None, &mut dependencies)?;
    for (target, tables) in manifest.get("target").and_then(Value::as_object).into_iter().flatten() {
        collect(tables, Some(target), &mut dependencies)?;
    }
    Ok(json!({
        "name": field("name"),
        "vers": field("version"),
        "deps": dependencies,
        "features": manifest.get("features").cloned().unwrap_or_else(|| json!({})),
        "authors": list("authors"),
        "description": field("description"),
        "documentation": field("documentation"),
        "homepage": field("homepage"),
        "readme": readme.map(|path| texts.get(path.trim_start_matches("./")).with_context(|| format!("it holds no {path}"))).transpose()?,
        "readme_file": readme.map(|path| written.unwrap_or(path)),
        "keywords": list("keywords"),
        "categories": list("categories"),
        "license": field("license"),
        "license_file": field("license-file"),
        "repository": field("repository"),
        "badges": manifest.get("badges").cloned().unwrap_or_else(|| json!({})),
        "links": field("links"),
        "rust_version": field("rust-version"),
    }))
}

fn collect(tables: &Value, target: Option<&String>, dependencies: &mut Vec<Value>) -> Result<()> {
    for (table, kind) in [("dependencies", "normal"), ("dev-dependencies", "dev"), ("build-dependencies", "build")] {
        for (key, entry) in tables.get(table).and_then(Value::as_object).into_iter().flatten() {
            let (requirement, entry) = match entry {
                Value::String(requirement) => (requirement.as_str(), Map::new()),
                Value::Object(fields) => (fields.get("version").and_then(Value::as_str).unwrap_or("*"), fields.clone()),
                _ => bail!("the dependency {key} is neither a version nor a table"),
            };
            let requirement = VersionReq::parse(requirement).with_context(|| format!("the dependency {key}"))?;
            ensure!(entry.get("git").is_none() || entry.get("version").is_some(), "the dependency {key} is only in a git repository");
            let renamed = entry.get("package").and_then(Value::as_str);
            let mut dependency = json!({
                "name": renamed.unwrap_or(key),
                "version_req": requirement.to_string(),
                "kind": kind,
                "target": target,
                "optional": entry.get("optional").and_then(Value::as_bool).unwrap_or(false),
                "default_features": entry.get("default-features").and_then(Value::as_bool).unwrap_or(true),
                "features": entry.get("features").cloned().unwrap_or_else(|| json!([])),
            });
            if let Some(fields) = dependency.as_object_mut() {
                let mut add = |name: &str, value: Option<Value>| fields.extend(value.map(|value| (name.to_owned(), value)));
                add("explicit_name_in_toml", renamed.map(|_| key.as_str().into()));
                add("registry", entry.get("registry-index").cloned());
            }
            dependencies.push(dependency);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_is_found_where_cargo_looks() {
        let paths = ["a", "ab", "abc", "Serde_JSON"].map(index_path);
        assert_eq!(paths, ["1/a", "2/ab", "3/a/abc", "se/rd/serde_json"]);
    }

    #[test]
    fn links_in_a_readme_from_above_the_crate_lead_from_where_it_is() {
        let packed = |written: &str| {
            let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
            for (path, text) in [
                ("a-1.0.0/Cargo.toml", "[package]\nname = 'a'\nversion = '1.0.0'\nreadme = 'README.md'\n"),
                ("a-1.0.0/Cargo.toml.orig", written),
                ("a-1.0.0/README.md", "# A\n"),
            ] {
                let mut header = tar::Header::new_ustar();
                header.set_size(text.len().try_into().unwrap());
                archive.append_data(&mut header, path, text.as_bytes()).unwrap();
            }
            let found = metadata(&archive.into_inner().unwrap().finish().unwrap()).unwrap();
            assert_eq!(found["readme"], "# A\n");
            found["readme_file"].clone()
        };
        assert_eq!(packed("[package]\nreadme = '../../README.md'\n"), "../../README.md");
        assert_eq!(packed("[package]\nname = 'a'\n"), "README.md");
    }
}
