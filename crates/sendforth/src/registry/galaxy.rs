//! Ansible Galaxy, and other servers with its interface: collections, which are uploaded, and roles, which the server reads from GitHub.
//!
//! The requests are those of `ansible-galaxy`, whose source is the client's side of the interface: <https://github.com/ansible/ansible/blob/v2.21.7/lib/ansible/galaxy/api.py>.

use super::{First, Presence, Registry, Wanted, check_trusted, only, token};
use crate::digest;
use crate::http::Http;
use crate::steps::Report;
use anyhow::{Context as _, Result, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, Url};
use sendforth_core::config::{Ecosystem, GalaxyServer};
use sendforth_core::packages::Package;
use sendforth_core::plan::{Plan, Release};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the credential is looked for.
const TOKENS: &[&str] = &["ANSIBLE_GALAXY_TOKEN", "GALAXY_API_KEY"];

/// How often the server is asked whether it has finished an import, and the longest pause in between as a power of two in seconds.
const LOOKS: (u32, u32) = (80, 3);

/// A Galaxy server.
pub struct Galaxy {
    server: String,
    host: String,
    /// The owner and the name of this repository on GitHub, where the server reads a role from.
    repository: Option<(String, String)>,
    http: Http,
    /// The address of each version of the interface, once the server has said what it has.
    addresses: OnceCell<BTreeMap<String, Url>>,
}

impl Galaxy {
    pub fn new(settings: &GalaxyServer, repository: Option<&str>) -> Result<Self> {
        let server = settings.server.trim_end_matches('/').to_owned();
        let host = Url::parse(&server)?.host_str().unwrap_or_default().to_owned();
        let path = repository.and_then(|url| url.strip_prefix("https://github.com/"));
        let repository = path.and_then(|path| path.split_once('/')).map(|(owner, name)| (owner.to_owned(), name.to_owned()));
        Ok(Self { server, host, repository, http: Http::new(None)?, addresses: OnceCell::new() })
    }

    /// The address of one version of the server's interface. The interface is at the configured address or in `api` below it.
    fn address(&self, version: &str) -> Result<Url> {
        #[derive(Deserialize)]
        struct Root {
            available_versions: BTreeMap<String, String>,
        }
        if self.addresses.get().is_none() {
            let roots = [format!("{}/api/", self.server), format!("{}/", self.server)];
            let mut answers =
                roots.iter().map(|root| Ok((root, self.http.get::<Root>(root)?.with_context(|| format!("{root} does not exist"))?)));
            let first = answers.next().context("there is no address to ask")?;
            // The web pages of a server may answer at its bare address, so the first failure is the one that says something.
            let (root, answer) = first.or_else(|error: anyhow::Error| answers.next().and_then(Result::ok).ok_or(error))?;
            let root = Url::parse(root)?;
            let found = answer.available_versions.into_iter().map(|(version, path)| {
                let address = root.join(&path)?;
                ensure!(
                    address.origin() == root.origin(),
                    "{} has version {version} of its interface at {address}, which gets no credential",
                    self.host
                );
                Ok((version, address))
            });
            self.addresses.set(found.collect::<Result<_>>()?).ok();
        }
        let address = self.addresses.get().and_then(|addresses| addresses.get(version)).cloned();
        address.with_context(|| format!("{} does not have version {version} of Galaxy's interface", self.host))
    }

    /// A client that may publish.
    fn authorised(&self) -> Result<Http> {
        self.check()?;
        let token = token(TOKENS).with_context(|| format!("nothing says who publishes to {}: set ANSIBLE_GALAXY_TOKEN", self.host))?;
        Http::new(Some(format!("Token {token}")))
    }

    /// The owner and the name of a role on the server. The name in its manifest may hold another owner than that of its repository.
    fn role<'a>(&'a self, package: &'a Package) -> Result<(&'a str, &'a str)> {
        let (owner, _) = self.source()?;
        Ok(package.published_name.split_once('.').unwrap_or((owner, &package.published_name)))
    }

    fn source(&self) -> Result<&(String, String)> {
        self.repository.as_ref().context("Galaxy reads roles from GitHub, and this repository has no remote named `origin` there")
    }

    /// Whether the server lists the tag of this version of a role.
    fn role_presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        #[derive(Deserialize)]
        struct List<T> {
            results: Vec<T>,
        }
        #[derive(Deserialize)]
        struct Role {
            id: u64,
        }
        #[derive(Deserialize)]
        struct Tagged {
            name: String,
        }
        let (owner, name) = self.role(wanted.package)?;
        let base = self.address("v1")?;
        let mut address = base.join("roles/")?;
        address.query_pairs_mut().append_pair("owner__username", owner).append_pair("name", name);
        let found: List<Role> = self.http.get(address.as_str())?.context("the server lists no roles")?;
        let Some(role) = found.results.first() else { return Ok(Presence::Nothing) };
        let versions: List<Tagged> = self
            .http
            .get(base.join(&format!("roles/{}/versions/", role.id))?.as_str())?
            .with_context(|| format!("{} lists the role {owner}.{name} and does not have it", self.host))?;
        let tag = wanted.package.tag.render(&wanted.package.tag_name, wanted.version);
        Ok(if versions.results.iter().any(|other| other.name == tag) { Presence::Version } else { Presence::Package })
    }

    /// Asks the server to read a role from its repository, and waits until it has.
    fn import(&self) -> Result<()> {
        #[derive(Deserialize)]
        struct Started {
            results: Vec<Task>,
        }
        #[derive(Deserialize)]
        struct Task {
            pulp_id: String,
        }
        let (owner, name) = self.source()?;
        let http = self.authorised()?;
        let address = self.address("v1")?.join("imports/")?;
        let started: Started = http.json(&Method::POST, address.as_str(), &json!({ "github_user": owner, "github_repo": name }))?;
        let task = started.results.first().context("the server started no import")?;
        // The interface knows a task by its id written as one number, which is too long for most readers of JSON.
        let id = u128::from_str_radix(&task.pulp_id.replace('-', ""), 16).with_context(|| format!("`{}` is not a task", task.pulp_id))?;
        let address = format!("{address}?id={id}");
        self.wait(|| {
            let answer: Value = http.get(&address)?.context("the server has forgotten the import")?;
            let state = answer.pointer("/results/0/state").and_then(Value::as_str).unwrap_or_default();
            match state {
                "SUCCESS" => Ok(true),
                "WAITING" | "RUNNING" => Ok(false),
                _ => {
                    let messages = answer.pointer("/results/0/summary_fields/task_messages").and_then(Value::as_array);
                    let texts = messages.into_iter().flatten().filter_map(|message| message.get("message_text")?.as_str());
                    // A failure ends with the trace of the server's own program, and what is wrong is said before it.
                    let texts: Vec<&str> = texts.filter(|text| !text.trim().is_empty() && !text.starts_with("Traceback")).collect();
                    let last = texts.get(texts.len().saturating_sub(3)..).unwrap_or_default().join(" ");
                    bail!("the import ended as {state}: {last}")
                }
            }
        })
    }

    /// Waits until `look` says that the server is done.
    fn wait(&self, look: impl Fn() -> Result<bool>) -> Result<()> {
        for asked in 0..LOOKS.0 {
            if look()? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1 << asked.min(LOOKS.1)));
        }
        bail!("{} has not finished the import yet; run this again to see what became of it", self.host)
    }

    /// Sends a collection and waits until the server has imported it. Returns what the server warned about.
    fn send(&self, name: &str, bytes: &[u8]) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Started {
            task: String,
        }
        #[derive(Deserialize)]
        struct Import {
            state: String,
            finished_at: Option<String>,
            error: Option<Value>,
            #[serde(default)]
            messages: Vec<Message>,
        }
        #[derive(Deserialize)]
        struct Message {
            level: String,
            message: String,
        }
        let http = self.authorised()?.impatient();
        let sha256 = digest::of(bytes)?;
        let address = self.address("v3")?.join("artifacts/collections/")?;
        let response = http.send(&Method::POST, address.as_str(), &|request| {
            let file = Part::bytes(bytes.to_vec()).file_name(name.to_owned()).mime_str("application/octet-stream")?;
            Ok(request.multipart(Form::new().text("sha256", sha256.clone()).part("file", file)))
        })?;
        let started: Started = crate::http::read(response)?;
        let task = address.join(&started.task)?;
        ensure!(task.origin() == address.origin(), "{} sent its answer from {task}, which gets no credential", self.host);
        let warnings = OnceCell::new();
        let http = self.authorised()?;
        self.wait(|| {
            // The import may not have an address until it starts.
            let Some(import) = http.get::<Import>(task.as_str())?.filter(|import| import.finished_at.is_some()) else { return Ok(false) };
            if import.state == "failed" {
                let part = |name: &str| import.error.as_ref()?.get(name)?.as_str().map(str::to_owned);
                bail!("the import failed: {}", part("description").or_else(|| part("code")).unwrap_or_else(|| task.to_string()));
            }
            let texts =
                import.messages.into_iter().filter(|message| ["warning", "error"].contains(&message.level.to_ascii_lowercase().as_str()));
            warnings.set(texts.map(|message| message.message).collect()).ok();
            Ok(true)
        })?;
        Ok(warnings.into_inner().unwrap_or_default())
    }
}

/// The name and the version that the archive of a collection says it holds.
fn description(archive: &[u8]) -> Result<String> {
    #[derive(Deserialize)]
    struct Manifest {
        collection_info: Info,
    }
    #[derive(Deserialize)]
    struct Info {
        namespace: String,
        name: String,
        version: String,
    }
    for entry in tar::Archive::new(GzDecoder::new(archive)).entries()? {
        let entry = entry?;
        if *entry.path()? == *Path::new("MANIFEST.json") {
            let Info { namespace, name, version } = serde_json::from_reader::<_, Manifest>(entry)?.collection_info;
            return Ok(format!("{namespace}.{name} {version}"));
        }
    }
    bail!("it has no MANIFEST.json")
}

impl Registry for Galaxy {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        check_trusted(&self.server, &["galaxy.ansible.com"])
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        if wanted.package.ecosystem == Ecosystem::GalaxyRole {
            return self.role_presence(wanted);
        }
        let collection = self.address("v3")?.join(&format!("collections/{}/", wanted.package.published_name.replacen('.', "/", 1)))?;
        if self.http.get::<Value>(collection.join(&format!("versions/{}/", wanted.version))?.as_str())?.is_some() {
            return Ok(Presence::Version);
        }
        Ok(if self.http.get::<Value>(collection.as_str())?.is_some() { Presence::Package } else { Presence::Nothing })
    }

    fn files(&self, wanted: &Wanted<'_>, files: &[PathBuf]) -> Result<Vec<PathBuf>> {
        if wanted.package.ecosystem == Ecosystem::GalaxyRole {
            return Ok(Vec::new());
        }
        only(files, &format!("{}-{}.tar.gz", wanted.package.published_name.replace('.', "-"), wanted.version))
    }

    fn inspect(&self, wanted: &Wanted<'_>, file: &Path) -> Result<()> {
        let held = description(&std::fs::read(file)?).with_context(|| format!("{} is not a collection", file.display()))?;
        let planned = format!("{} {}", wanted.package.published_name, wanted.version);
        ensure!(held == planned, "{} holds `{held}`, and the plan has `{planned}`", file.display());
        Ok(())
    }

    fn publish(&self, plan: &Plan, release: &Release, files: &[PathBuf], report: &mut Report) -> Result<()> {
        if release.package.ecosystem != Ecosystem::GalaxyRole {
            return files.iter().try_for_each(|file| self.upload(plan, release, file, report));
        }
        let (owner, name) = self.role(&release.package)?;
        let wanted = Wanted { package: &release.package, version: &release.version, wheels: 0 };
        let action = format!("have {} import the role {owner}.{name} with the tag {}", self.host, release.tag);
        if self.presence(&wanted)? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        report.act(action, || {
            self.import()?;
            ensure!(
                self.presence(&wanted)? == Presence::Version,
                "the import found no tag {}; `sendforth release` pushes it, and this step comes after that",
                release.tag
            );
            Ok(())
        })?;
        Ok(())
    }

    fn upload(&self, _: &Plan, release: &Release, file: &Path, report: &mut Report) -> Result<()> {
        let (name, version) = (&release.package.published_name, &release.version);
        let action = format!("publish {name} {version} to {}", self.host);
        let wanted = Wanted { package: &release.package, version, wheels: 0 };
        if self.presence(&wanted)? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        let bytes = std::fs::read(file)?;
        let file = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let warnings = report.act(action, || match self.send(&file, &bytes) {
            // An answer can be lost after the upload arrived.
            Err(_) if self.presence(&wanted).is_ok_and(|presence| presence == Presence::Version) => Ok(Vec::new()),
            sent => sent,
        })?;
        report.notes.extend(warnings.into_iter().flatten().map(|warning| format!("{name}: {warning}")));
        Ok(())
    }

    fn has_credential(&self) -> bool {
        token(TOKENS).is_some()
    }

    fn first(&self, _: &str) -> Option<First> {
        Some(First {
            before: None,
            token: "make one at https://galaxy.ansible.com/ui/token/, as an owner of the namespace, and set it in ANSIBLE_GALAXY_TOKEN"
                .to_owned(),
            instead: None,
            afterwards: None,
        })
    }
}
