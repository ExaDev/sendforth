//! npm and other registries with its interface.

use super::{First, Presence, Registry, Wanted, attestation, check_trusted, identity, only, token};
use crate::digest;
use crate::http::{Http, is_uncertain};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::read::GzDecoder;
use reqwest::{Method, Url};
use semver::{Version, VersionReq};
use sendforth_core::channel::Track;
use sendforth_core::config::{Access, NpmRegistry};
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha1::Sha1;
use sha2::{Digest as _, Sha512};
use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Where the credential is looked for.
const TOKENS: &[&str] = &["NODE_AUTH_TOKEN", "NPM_TOKEN"];

/// Where a CI service that cannot make an identity on demand puts it.
const IDENTITY: &str = "NPM_ID_TOKEN";

/// A registry of npm packages.
pub struct Npm {
    address: String,
    host: String,
    access: Option<Access>,
    attestations: bool,
    http: Http,
}

/// What a registry says about a package, in its short form.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Known {
    versions: Map<String, Value>,
    #[serde(rename = "dist-tags")]
    tags: Map<String, Value>,
}

/// A package's name inside an address.
fn escaped(name: &str) -> String {
    name.replace('/', "%2f")
}

impl Npm {
    pub fn new(settings: &NpmRegistry) -> Result<Self> {
        let address = settings.registry.trim_end_matches('/').to_owned();
        let host = Url::parse(&address)?.host_str().unwrap_or_default().to_owned();
        Ok(Self { address, host, access: settings.access, attestations: settings.attestations, http: Http::new(None)? })
    }

    /// What the registry says about a package to everyone, or to the holder of `credential`. It says that it has none also when the reader may not know of it.
    fn known(&self, name: &str, credential: Option<&str>) -> Result<Option<Known>> {
        let address = format!("{}/{}", self.address, escaped(name));
        match credential {
            Some(credential) => Http::new(Some(format!("Bearer {credential}")))?.get(&address),
            None => self.http.get(&address),
        }
    }

    /// What the registry says about a package to everyone, or else to the holder of the stored token.
    fn visible(&self, name: &str) -> Result<Option<Known>> {
        let known = self.known(name, None)?;
        if known.is_none()
            && Self::may_hide(name, self.access)
            && let Some(token) = token(TOKENS)
            && self.check().is_ok()
        {
            return self.known(name, Some(&token));
        }
        Ok(known)
    }

    /// Whether a package that the registry does not show may be there all the same. Only one in a scope can be private.
    fn may_hide(name: &str, access: Option<Access>) -> bool {
        name.starts_with('@') && access != Some(Access::Public)
    }

    /// The credential to publish `name` with. As npm does, this asks for one that lasts for this package only before it uses a stored one, unless the package is `new` and so can have no trusted publisher.
    fn credential(&self, name: &str, new: bool) -> Result<String> {
        #[derive(Deserialize)]
        struct Answer {
            token: String,
        }
        self.check()?;
        let token = token(TOKENS);
        if let Some(token) = token.clone().filter(|_| new || !identity::is_available(IDENTITY)) {
            return Ok(token);
        }
        let Some(identity) = identity::token(&format!("npm:{}", self.host), IDENTITY)? else {
            bail!("nothing says who publishes to {}: {} NPM_TOKEN", self.host, identity::NO_CREDENTIAL);
        };
        let address = format!("{}/-/npm/v1/oidc/token/exchange/package/{}", self.address, escaped(name));
        let answer: Result<Answer> = Http::new(Some(format!("Bearer {identity}")))?.json(&Method::POST, &address, &json!({}));
        match (answer, token) {
            (Ok(answer), _) => Ok(answer.token),
            (Err(error), Some(token)) if !is_uncertain(&error) => Ok(token),
            (Err(error), _) => Err(error.context(format!("{} does not know this workflow as a publisher of {name}", self.host))),
        }
    }

    fn upload_with_tag(&self, plan: &Plan, release: &Release, file: &Path, tag_override: Option<&str>, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, release.version.to_string());
        let action = format!("publish {name} {version} to {}", self.host);
        let mut known = self.known(name, None)?;
        let has = |known: &Option<Known>| known.as_ref().is_some_and(|known| known.versions.contains_key(&version));
        if has(&known) {
            report.already(action);
            return Ok(());
        }
        let tarball = std::fs::read(file)?;
        let mut manifest = manifest(&tarball)?;
        let configured = |field: &str| manifest.get("publishConfig")?.get(field)?.as_str().map(str::to_owned);
        let access = match (self.access, configured("access").as_deref()) {
            (Some(access), _) => Some(access),
            (None, None) => None,
            (None, Some("public")) => Some(Access::Public),
            (None, Some("restricted")) => Some(Access::Restricted),
            (None, Some(other)) => bail!("the `publishConfig.access` of {name} is `{other}`, which is neither `public` nor `restricted`"),
        };
        let channel = plan.track.as_ref().filter(|track| !track.is_default()).map(|track| dist_tag(&track.channel));
        let hides = known.is_none() && Self::may_hide(name, access);
        // A dry run asks for no credential, so it cannot tell whether a private package has the version.
        let credential = if report.dry_run {
            None
        } else {
            let stored = token(TOKENS);
            if hides && let Some(token) = &stored {
                self.check()?;
                known = self.known(name, Some(token))?;
            }
            let credential = self.credential(name, known.is_none())?;
            if hides && known.is_none() {
                known = self.known(name, Some(&credential))?;
            }
            // A trusted publisher is set up on a package that exists, so this answer only means that its credential cannot read.
            ensure!(
                !hides || known.is_some() || tag_override.is_some() || channel.is_some() || configured("tag").is_some() || stored.is_some(),
                "{} does not say which version of {name} is the latest, so nothing decides whether this one is; set `publishConfig.tag`, or give an NPM_TOKEN that may read the package",
                self.host
            );
            Some(credential)
        };
        if has(&known) {
            report.already(action);
            return Ok(());
        }
        let known = known.unwrap_or_default();
        let tag = tag_override
            .map(str::to_owned)
            .or(channel)
            .or_else(|| configured("tag"))
            .unwrap_or_else(|| tag(&release.version, &known.tags));
        let sha512 = Sha512::digest(&tarball);
        manifest.extend([
            ("_id".to_owned(), format!("{name}@{version}").into()),
            ("gitHead".to_owned(), plan.head.clone().into()),
            (
                "dist".to_owned(),
                json!({
                    "integrity": format!("sha512-{}", STANDARD.encode(sha512)),
                    "shasum": digest::hex(&Sha1::digest(&tarball)),
                    "tarball": format!("{}/{name}/-/{name}-{version}.tgz", self.address),
                }),
            ),
        ]);
        let mut attachments = Map::new();
        attachments.insert(
            format!("{name}-{version}.tgz"),
            json!({ "content_type": "application/octet-stream", "data": STANDARD.encode(&tarball), "length": tarball.len() }),
        );
        report.act(action, || {
            if self.attestations
                && let Some(bundle) = attestation::provenance(&package_url(name, &version), "sha512", &digest::hex(&sha512))?
            {
                let text = bundle.to_string();
                let kind = bundle.get("mediaType").cloned().unwrap_or(Value::Null);
                attachments
                    .insert(format!("{name}-{version}.sigstore"), json!({ "content_type": kind, "length": text.len(), "data": text }));
            }
            let body = json!({
                "_id": name,
                "name": name,
                "description": manifest.get("description"),
                "dist-tags": { tag: version },
                "versions": { &version: manifest },
                "access": access,
                "_attachments": attachments,
            });
            let credential = credential.as_deref().unwrap_or_default();
            let http = Http::new(Some(format!("Bearer {credential}")))?.impatient();
            let sent = http.send(&Method::PUT, &format!("{}/{}", self.address, escaped(name)), &|request| {
                let request = request.json(&body);
                // The code from an authenticator, for a person who publishes from their own machine.
                Ok(if let Ok(code) = std::env::var("NPM_CONFIG_OTP") { request.header("npm-otp", code) } else { request })
            });
            match sent {
                // An answer can be lost after the upload arrived.
                Err(_)
                    if self
                        .known(name, Some(credential))
                        .is_ok_and(|known| known.is_some_and(|known| known.versions.contains_key(&version))) =>
                {
                    Ok(())
                }
                sent => sent.map(|_| ()),
            }
        })?;
        Ok(())
    }
}

impl Registry for Npm {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.address, &["registry.npmjs.org"])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        Ok(match self.visible(&wanted.package.published_name)? {
            None if Self::may_hide(&wanted.package.published_name, self.access) => Presence::Hidden,
            None => Presence::Nothing,
            Some(known) if known.versions.contains_key(&wanted.version.to_string()) => Presence::Version,
            Some(_) => Presence::Package,
        })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        let name = wanted.package.published_name.trim_start_matches('@').replace('/', "-");
        only(files, &format!("{name}-{}.tgz", wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let manifest = manifest(&std::fs::read(file)?).with_context(|| format!("{} is not an npm package", file.display()))?;
        for (field, planned) in [("name", wanted.package.published_name.clone()), ("version", wanted.version.to_string())] {
            let found = manifest.get(field).and_then(Value::as_str).unwrap_or_default();
            ensure!(found == planned, "{} has the {field} `{found}`, and the plan has `{planned}`", file.display());
        }
        Ok(())
    }

    fn supports_dist_tags(&self) -> bool {
        true
    }

    fn publish_tagged(
        &self,
        plan: &Plan,
        release: &Release,
        files: &[PathBuf],
        tag: Option<&str>,
        report: &mut Report,
    ) -> Result<()> {
        files.iter().try_for_each(|file| self.upload_with_tag(plan, release, file, tag, report))
    }

    fn upload(&self, plan: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        self.upload_with_tag(plan, release, file, None, report)
    }

    fn promote(&self, release: &Release, track: &Track, report: &mut Report) -> Result<()> {
        let (name, version, tag) = (&release.package.published_name, release.version.to_string(), dist_tag(&track.channel));
        let known = self.visible(name)?;
        if known.is_none() && Self::may_hide(name, self.access) {
            report.notes.push(format!(
                "{} does not show {name}, so its tag {tag} stays as it is; an NPM_TOKEN that may read it moves the tag",
                self.host
            ));
        }
        // A version that never arrived is published for this channel in the first place.
        let Some(known) = known.filter(|known| known.versions.contains_key(&version)) else { return Ok(()) };
        let action = format!("move the tag {tag} of {name} to {version} on {}", self.host);
        let current = known.tags.get(&tag).and_then(Value::as_str).and_then(|current| Version::parse(current).ok());
        if current.is_some_and(|current| current >= release.version) {
            report.already(action);
            return Ok(());
        }
        report.act(action, || {
            let http = Http::new(Some(format!("Bearer {}", self.credential(name, false)?)))?;
            let address = format!("{}/-/package/{}/dist-tags/{}", self.address, escaped(name), escaped(&tag));
            http.tell(&Method::PUT, &address, Some(&json!(version)))
                .context("a trusted publisher may do this only when its setting `Allow npm dist-tag` is on")
        })?;
        Ok(())
    }

    fn is_new(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<bool> {
        match (self.presence(wanted)?, files) {
            (Presence::Nothing, _) => Ok(true),
            // Everyone would see the package if it were there, when its own manifest is what makes it public.
            (Presence::Hidden, [file]) if self.access.is_none() => {
                let manifest = manifest(&std::fs::read(file)?)?;
                let access = manifest.get("publishConfig").and_then(|settings| settings.get("access"));
                Ok(access.is_some_and(|access| access == "public"))
            }
            _ => Ok(false),
        }
    }

    fn has_credential(&self) -> bool {
        token(TOKENS).is_some()
    }

    fn first(&self, name: &str) -> Option<First> {
        let official = self.host == "registry.npmjs.org";
        Some(First {
            before: None,
            token: if official {
                "make a granular one that may write packages, as https://docs.npmjs.com/creating-and-viewing-access-tokens says, and set it in NPM_TOKEN".to_owned()
            } else {
                "set it in NPM_TOKEN".to_owned()
            },
            instead: None,
            afterwards: official.then(|| format!("https://www.npmjs.com/package/{name}/access")),
        })
    }
}

/// The dist-tag of a channel. A tag cannot look like a range of versions, so one that does gets a word in front.
fn dist_tag(channel: &str) -> String {
    if VersionReq::parse(channel).is_ok() { format!("release-{channel}") } else { channel.to_owned() }
}

/// The name of one version of an npm package, as attestations write it.
fn package_url(name: &str, version: &str) -> String {
    format!("pkg:npm/{}@{version}", name.replace('@', "%40"))
}

/// The tag that people install the version by: `latest`, unless it is a prerelease or a higher version has that tag.
fn tag(version: &Version, tags: &Map<String, Value>) -> String {
    let word: String = version.pre.chars().take_while(char::is_ascii_alphabetic).collect();
    if !version.pre.is_empty() {
        return if word.is_empty() { "next".to_owned() } else { word };
    }
    let latest = tags.get("latest").and_then(Value::as_str).and_then(|latest| Version::parse(latest).ok());
    // A tag cannot look like a version range, so the line of an older version gets a word in front.
    if latest.is_some_and(|latest| latest > *version && latest.pre.is_empty()) {
        format!("release-{}.{}.x", version.major, version.minor)
    } else {
        "latest".to_owned()
    }
}

/// The manifest of a package, with the fields that npm itself fills in for those who read it from the registry.
fn manifest(tarball: &[u8]) -> Result<Map<String, Value>> {
    let mut manifest: Option<Map<String, Value>> = None;
    let mut readme = None;
    let (mut native, mut locked) = (false, false);
    for entry in tar::Archive::new(GzDecoder::new(tarball)).entries()? {
        let mut entry = entry?;
        // Everything is in one directory, which npm calls `package` and others may not.
        let path: PathBuf = entry.path()?.components().skip(1).collect();
        let path = path.to_string_lossy().into_owned();
        let mut text = || {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map(|_| String::from_utf8_lossy(&bytes).into_owned())
        };
        match path.to_ascii_lowercase().as_str() {
            "package.json" => manifest = Some(serde_json::from_str(&text()?)?),
            "readme.md" => readme = Some((path, text()?)),
            "readme" | "readme.markdown" if readme.is_none() => readme = Some((path, text()?)),
            "binding.gyp" => native = true,
            "npm-shrinkwrap.json" => locked = true,
            _ => {}
        }
    }
    let mut manifest = manifest.context("it holds no package.json")?;
    let name = manifest.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    if let Some(Value::String(program)) = manifest.get("bin").cloned() {
        let command = name.rsplit('/').next().unwrap_or(&name).to_owned();
        manifest.insert("bin".to_owned(), json!({ command: program }));
    }
    if let Some(Value::String(repository)) = manifest.get("repository").cloned() {
        manifest.insert("repository".to_owned(), json!({ "type": "git", "url": repository_url(&repository) }));
    }
    let scripts = manifest.entry("scripts").or_insert_with(|| json!({}));
    if native && scripts.get("install").is_none() && scripts.get("preinstall").is_none() {
        if let Some(scripts) = scripts.as_object_mut() {
            scripts.insert("install".to_owned(), "node-gyp rebuild".into());
        }
        manifest.insert("gypfile".to_owned(), true.into());
    }
    manifest.insert("_hasShrinkwrap".to_owned(), locked.into());
    if let Some((file, text)) = readme {
        manifest.insert("readme".to_owned(), text.into());
        manifest.insert("readmeFilename".to_owned(), file.into());
    }
    Ok(manifest)
}

/// The files that a package's manifest names as its entry points and that the package does not hold.
pub fn missing_files(tarball: &[u8]) -> Result<Vec<String>> {
    let mut held = BTreeSet::new();
    let mut manifest = Value::Null;
    for entry in tar::Archive::new(GzDecoder::new(tarball)).entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry.path()?.components().skip(1).collect();
        let path = path.to_string_lossy().replace('\\', "/");
        if path == "package.json" {
            manifest = serde_json::from_reader(&mut entry)?;
        }
        held.insert(path);
    }
    let mut named = Vec::new();
    for field in ["main", "module", "browser", "types", "typings", "bin", "exports"] {
        paths(manifest.get(field).unwrap_or(&Value::Null), &mut named);
    }
    let is_held = |path: &str| {
        let path = path.trim_start_matches("./").trim_end_matches('/');
        // Node looks for these when `main` leaves out the extension or names a directory.
        ["", ".js", ".json", ".node", "/index.js", "/index.json", "/index.node"].iter().any(|end| held.contains(&format!("{path}{end}")))
    };
    named.retain(|path| !path.contains('*') && !is_held(path));
    named.sort_unstable();
    named.dedup();
    Ok(named)
}

/// Every path among an entry point's conditions.
fn paths(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::String(path) => into.push(path.clone()),
        Value::Array(values) => values.iter().for_each(|value| paths(value, into)),
        Value::Object(conditions) => conditions.values().for_each(|value| paths(value, into)),
        _ => {}
    }
}

/// A repository's address from npm's short forms, `owner/name` and `host:owner/name`.
fn repository_url(short: &str) -> String {
    let (host, path) = match short.split_once(':') {
        Some(("github", path)) => ("github.com", path),
        Some(("gitlab", path)) => ("gitlab.com", path),
        Some(("bitbucket", path)) => ("bitbucket.org", path),
        None if short.split('/').count() == 2 => ("github.com", short),
        _ => return short.to_owned(),
    };
    format!("git+https://{host}/{path}.git")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_highest_full_release_is_the_latest() {
        let tags = |latest: &str| Map::from_iter([("latest".to_owned(), Value::from(latest))]);
        let tag = |version: &str, tags: &Map<String, Value>| tag(&Version::parse(version).unwrap(), tags);
        assert_eq!(tag("1.0.0", &Map::new()), "latest");
        assert_eq!(tag("2.0.0", &tags("1.9.0")), "latest");
        assert_eq!(tag("1.9.1", &tags("2.0.0")), "release-1.9.x");
        assert_eq!(tag("1.0.0", &tags("2.0.0-rc.1")), "latest");
        assert_eq!((tag("2.0.0-rc.1", &Map::new()), tag("2.0.0-1", &Map::new())), ("rc".to_owned(), "next".to_owned()));
    }

    #[test]
    fn a_channel_that_looks_like_a_range_gets_a_word_in_front() {
        for (channel, tag) in [("next", "next"), ("latest", "latest"), ("1.x", "release-1.x"), ("1.2.x", "release-1.2.x")] {
            assert_eq!(dist_tag(channel), tag);
        }
    }

    #[test]
    fn short_forms_of_a_repository_become_its_address() {
        assert_eq!(repository_url("o/r"), "git+https://github.com/o/r.git");
        assert_eq!(repository_url("gitlab:o/r"), "git+https://gitlab.com/o/r.git");
        assert_eq!(repository_url("https://example.com/o/r"), "https://example.com/o/r");
    }
}
