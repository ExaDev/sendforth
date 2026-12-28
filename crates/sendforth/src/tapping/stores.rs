//! Package managers that take packages themselves: the Arch User Repository, Chocolatey, SDKMAN and the Snap store.

use super::Target;
use crate::building::tool;
use crate::credentials;
use crate::digest;
use crate::git::Git;
use crate::http::{Http, is_refused};
use crate::registry::check_trusted;
use crate::steps::Session;
use anyhow::{Context as _, Result, ensure};
use reqwest::blocking::multipart::{Form, Part};
use reqwest::{Method, StatusCode, Url};
use sendforth_core::tap::{Asset, File};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::Path;
use std::process::Command;

/// The server of the Arch User Repository, and the key that <https://aur.archlinux.org> gives the fingerprint of.
const AUR: (&str, &str) =
    ("aur.archlinux.org", "aur.archlinux.org ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEuBKrPzbawxA/k2g6NcyV5jmqwJ2s+zpgZGZ7tpLIcN\n");

/// The feed that takes packages for the community of Chocolatey users, and the one that they are read from.
const CHOCOLATEY: (&str, &str) = ("https://push.chocolatey.org", "https://community.chocolatey.org");

/// A credential from an environment variable.
fn secret(name: &str) -> Result<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty()).with_context(|| format!("{name} is not set"))
}

/// Writes a file that only this user can read.
fn private(path: &Path, text: &str) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())?;
    Ok(())
}

/// Pushes the files of a package to the server of the Arch User Repository.
pub fn aur(session: &mut Session, address: &str, files: &[File], message: &str) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let bare = scratch.path().join("package");
    fs::create_dir(&bare)?;
    let git = Git::bare(&bare);
    git.run(["init", "--quiet", "--bare"], &[])?;
    let official = Url::parse(address).is_ok_and(|address| address.host_str() == Some(AUR.0));
    let key = secret(credentials::AUR[0]).ok();
    let git = match &key {
        Some(key) if address.starts_with("ssh://") => {
            check_trusted(address, &[AUR.0])?;
            let (file, hosts) = (scratch.path().join("key"), scratch.path().join("hosts"));
            // OpenSSH does not read a key without its last line break, which a secret often loses.
            private(&file, &format!("{}\n", key.trim_end()))?;
            private(&hosts, AUR.1)?;
            git.with_key(&file, official.then_some(hosts.as_path()))
        }
        _ => git,
    };
    // Everyone may read the repositories, over HTTPS.
    let public = address.replace("ssh://aur@", "https://");
    let remote = if key.is_none() && official { &public } else { address };
    let target = Target { git: &git, remote, branch: "master" };
    if key.is_none() && official && !session.report.dry_run && !target.stale(target.tip()?.as_deref(), files)?.is_empty() {
        secret(credentials::AUR[0]).with_context(|| format!("{address} takes files only from its maintainer's SSH key"))?;
    }
    let author = session.author();
    target.bring_up_to_date(&mut session.report, files, address, message, &author)
}

/// The package of a Chocolatey feed that holds these files.
///
/// # Errors
///
/// Fails when it cannot be packed.
pub fn nupkg(files: &[File]) -> Result<Vec<u8>> {
    let mut package = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for file in files {
        package.start_file(file.path.as_str(), zip::write::SimpleFileOptions::default())?;
        package.write_all(file.text.as_bytes())?;
    }
    Ok(package.finish()?.into_inner())
}

/// Pushes a package to a Chocolatey feed.
pub fn chocolatey(session: &mut Session, source: &str, id: &str, version: &str, files: &[File]) -> Result<()> {
    let source = source.trim_end_matches('/');
    let action = format!("push {id} {version} to {source}");
    let read = if source == CHOCOLATEY.0 { CHOCOLATEY.1 } else { source };
    let http = Http::new(None)?;
    match http.send(&Method::GET, &format!("{read}/api/v2/Packages(Id='{id}',Version='{version}')"), &Ok) {
        Ok(_) => {
            session.report.already(action);
            return Ok(());
        }
        Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => {}
        Err(error) => return Err(error),
    }
    let package = nupkg(files)?;
    session.report.act(action, || {
        check_trusted(source, &["push.chocolatey.org"])?;
        let key = secret(credentials::CHOCOLATEY[0])?;
        let sent = http.send(&Method::PUT, &format!("{source}/api/v2/package/"), &|request| {
            let part = Part::bytes(package.clone()).file_name(format!("{id}.{version}.nupkg")).mime_str("application/octet-stream")?;
            Ok(request.header("x-nuget-apikey", &key).multipart(Form::new().part("package", part)))
        });
        match sent {
            // The feed has it, although it does not show a package that waits for its reviewers.
            Err(error) if is_refused(&error, StatusCode::CONFLICT) => Ok(()),
            sent => sent.map(|_| ()),
        }
    })?;
    Ok(())
}

/// Tells SDKMAN of a version.
pub fn sdkman(
    session: &mut Session,
    address: &str,
    candidate: &str,
    version: &str,
    tags: &[String],
    platforms: &[(&'static str, Asset)],
) -> Result<()> {
    #[derive(Deserialize)]
    struct Login {
        token: String,
    }
    #[derive(Deserialize)]
    struct Known {
        url: String,
        #[serde(default)]
        tags: Vec<String>,
    }
    let address = address.trim_end_matches('/');
    let http = Http::new(None)?;
    let mut vendor: Option<Http> = None;
    for (platform, asset) in platforms {
        let action = format!("publish {candidate} {version} for {platform} to SDKMAN");
        let known: Option<Known> = http.get(&format!("{address}/versions/{candidate}/{version}?platform={platform}"))?;
        // A tag moves on with the next version, so one that is gone from this row says nothing.
        if known.is_some_and(|known| known.url == asset.url && (tags.is_empty() || !known.tags.is_empty())) {
            session.report.already(action);
            continue;
        }
        session.report.act(action, || {
            let vendor = match &vendor {
                Some(vendor) => vendor,
                None => {
                    check_trusted(address, &["state.sdkman.io"])?;
                    let account = json!({ "email": secret(credentials::SDKMAN[0])?, "password": secret(credentials::SDKMAN[1])? });
                    let login: Login = http.json(&Method::POST, &format!("{address}/login"), &account)?;
                    vendor.insert(Http::new(Some(format!("Bearer {}", login.token)))?)
                }
            };
            let body = json!({
                "candidate": candidate,
                "version": version,
                "platform": platform,
                "url": asset.url,
                "sha256sum": asset.sha256,
                "tags": tags,
            });
            vendor.tell(&Method::POST, &format!("{address}/versions"), Some(&body))
        })?;
    }
    Ok(())
}

/// Uploads snaps to the store and releases them to channels, with the store's own tool.
pub fn snap(
    session: &mut Session,
    address: &str,
    name: &str,
    version: &str,
    channels: &[String],
    snaps: &[(&'static str, Asset)],
) -> Result<()> {
    let http = Http::new(None)?;
    let page = format!("{}/v2/snaps/info/{name}?fields=version", address.trim_end_matches('/'));
    let known = match http.send(&Method::GET, &page, &|request| Ok(request.header("snap-device-series", "16"))) {
        Ok(response) => crate::http::read(response)?,
        Err(error) if is_refused(&error, StatusCode::NOT_FOUND) => Value::Null,
        Err(error) => return Err(error),
    };
    let map = known.get("channel-map").and_then(Value::as_array).cloned().unwrap_or_default();
    for (arch, asset) in snaps {
        let action = format!("release {} to {}", asset.name, channels.join(", "));
        let text = |entry: &Value, pointer: &str| entry.pointer(pointer).and_then(Value::as_str).map(str::to_owned);
        if map.iter().any(|entry| {
            text(entry, "/version").as_deref() == Some(version) && text(entry, "/channel/architecture").as_deref() == Some(*arch)
        }) {
            session.report.already(action);
            continue;
        }
        session.report.act(action, || {
            secret(credentials::SNAPCRAFT[0])?;
            let directory = tempfile::tempdir()?;
            let file = directory.path().join(&asset.name);
            let mut response = http.send(&Method::GET, &asset.url, &Ok)?;
            response.copy_to(&mut fs::File::create(&file)?)?;
            let sha256 = digest::of(fs::File::open(&file)?)?;
            ensure!(sha256 == asset.sha256, "{} arrived with another content than the release has", asset.name);
            tool(Command::new("snapcraft").arg("upload").arg(format!("--release={}", channels.join(","))).arg(&file)).map(|_| ())
        })?;
    }
    Ok(())
}
