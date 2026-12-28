//! The operation that copies the files of a release to servers other than the forge.

mod ftp;
mod s3;
mod ssh;
mod web;

use crate::assets::{Assigned, CHECKSUMS, assign, source_archive};
use crate::digest;
use crate::operation::{Context, Effect, Operation};
use crate::releasing::has_list;
use crate::steps::{Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use schemars::JsonSchema;
use sendforth_core::config::Store as Settings;
use sendforth_core::filter;
use sendforth_core::pattern::Pattern;
use sendforth_core::unit::Unit;
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

/// A server that holds files.
trait Store {
    /// Where this file goes.
    fn place(&self, unit: &Unit<'_>, name: &str) -> Result<String>;

    /// The digest of the file that is there, or `None` when there is none, or no way to tell.
    fn sha256(&self, place: &str) -> Result<Option<String>>;

    /// Puts a file there, so that nobody finds a part of it.
    fn put(&self, place: &str, file: &Path, sha256: &str) -> Result<()>;
}

/// Copies files.
#[derive(Debug)]
pub struct Deliver;

/// What `deliver` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeliverInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// Only to this entry of `uploads`. To every one when left out.
    #[arg(long, value_name = "NAME")]
    #[serde(default)]
    to: Option<String>,
    /// The tag whose files these are. Needed only for a file that no build of the plan makes, when the plan has several releases.
    #[arg(long)]
    #[serde(default)]
    tag: Option<String>,
    /// The files, or directories whose files to copy.
    #[arg(value_name = "FILES", default_value = "dist")]
    #[serde(default = "dist")]
    files: Vec<PathBuf>,
}

fn dist() -> Vec<PathBuf> {
    vec!["dist".into()]
}

/// The start of the names of the variables that hold the secrets.
pub(crate) const SECRETS: &str = "SENDFORTH_UPLOAD_";

/// The variable that holds the secret of an entry.
fn variable(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("{SECRETS}{name}")
}

/// The variables without which the servers in `stores` cannot be reached.
pub(crate) fn needed(stores: &BTreeMap<String, Settings>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for (name, store) in stores {
        let is_needed = match store {
            Settings::S3(_) => {
                names.extend(["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"].map(str::to_owned));
                false
            }
            Settings::Artifactory(_) | Settings::Ftp(_) => true,
            Settings::Http(settings) => settings.username.is_some() || web::has_secret(settings),
            // The key can be one that the SSH agent holds.
            Settings::Ssh(_) => false,
        };
        names.extend(is_needed.then(|| variable(name)));
    }
    names
}

/// The secret of an entry.
fn secret(name: &str) -> Option<String> {
    std::env::var(variable(name)).ok().filter(|secret| !secret.is_empty())
}

/// The directory that `path` gives the files of `unit`.
fn directory(path: &Pattern, unit: &Unit<'_>) -> Result<String> {
    let version = unit.version.to_string();
    let filled = path.render(&[("name", unit.name), ("version", &version), ("tag", unit.tag)])?;
    Ok(filled.trim_end_matches('/').to_owned())
}

/// A file in a directory, which may be the empty one.
fn below(directory: &str, name: &str) -> String {
    if directory.is_empty() { name.to_owned() } else { format!("{directory}/{name}") }
}

fn open(name: &str, settings: &Settings) -> Result<Box<dyn Store>> {
    Ok(match settings {
        Settings::S3(settings) => Box::new(s3::Bucket::open(settings)?),
        Settings::Artifactory(settings) => Box::new(web::Web::artifactory(name, settings)?),
        Settings::Http(settings) => Box::new(web::Web::open(name, settings)?),
        Settings::Ssh(settings) => Box::new(ssh::Shell::open(name, settings)?),
        Settings::Ftp(settings) => Box::new(ftp::Ftp::open(name, settings)?),
    })
}

impl Operation for Deliver {
    const NAME: &'static str = "deliver";
    const ABOUT: &'static str = "Copy the files of the releases to the configured servers";
    const EFFECT: Effect = Effect::Remote;
    type Input = DeliverInput;
    type Output = Report;

    fn run(input: DeliverInput, context: &Context) -> Result<Report> {
        Session::open(context, &input.plan, Self::NAME)?.guard(|session| deliver(session, &input))
    }
}

fn deliver(session: &mut Session, input: &DeliverInput) -> Result<()> {
    let plan = session.plan.clone();
    let uploads = &plan.config.uploads;
    if plan.releases.is_empty() || plan.proposed {
        return Ok(());
    }
    ensure!(plan.purpose != Purpose::Snapshot, "a snapshot is only built; `plan --nightly` makes a plan whose files can be delivered");
    if let Some(name) = input.to.as_ref().filter(|name| !uploads.contains_key(*name)) {
        bail!("`uploads` has no `{name}`; it has {}", uploads.keys().map(String::as_str).collect::<Vec<_>>().join(", "));
    }
    let scratch = tempfile::tempdir()?;
    let mut files = assign(&plan, &input.files, input.tag.as_deref())?;
    files.retain(|file| !file.is_record());
    for unit in plan.units() {
        if let Some(path) = source_archive(session, &unit, scratch.path())? {
            files.push(Assigned::generated(unit.tag, path)?);
        }
    }
    for (name, settings) in uploads.iter().filter(|(name, _)| input.to.as_ref().is_none_or(|wanted| wanted == *name)) {
        let wanted = filter::globs(settings.files().iter().map(String::as_str))?;
        let store = open(name, settings).with_context(|| format!("uploads.{name}"))?;
        for unit in plan.units() {
            let mut sums: BTreeMap<String, String> = BTreeMap::new();
            // The digests of the files that the server has from another build.
            let mut kept: BTreeMap<String, String> = BTreeMap::new();
            // The name of a file comes before those of its signature and its checksum.
            for file in files.iter().filter(|file| file.tag == unit.tag) {
                if !settings.files().is_empty() && !wanted.is_match(&file.name) {
                    continue;
                }
                if let Some(of) = file.signs.as_ref().filter(|of| kept.contains_key(*of)) {
                    let note = format!("left out `{}`, which does not sign the `{of}` that {name} has from another build", file.name);
                    session.report.notes.push(note);
                    continue;
                }
                let summed = file.name.strip_suffix(".sha256").and_then(|of| kept.get_key_value(of));
                let there = if let Some((of, sha256)) = summed {
                    let path = scratch.path().join(&file.name);
                    std::fs::write(&path, format!("{sha256}  {of}\n"))?;
                    let fitting = Assigned { tag: file.tag.clone(), name: file.name.clone(), path, rebuilt: true, signs: None };
                    copy(session, name, store.as_ref(), &unit, &fitting)?
                } else {
                    copy(session, name, store.as_ref(), &unit, file)?
                };
                if there != digest::of(File::open(&file.path)?)? {
                    kept.insert(file.name.clone(), there.clone());
                }
                sums.insert(file.name.clone(), there);
            }
            sums.retain(|name, _| !name.ends_with(".sha256") && name != CHECKSUMS && plan.config.sign.signed(name).is_none());
            // It comes last, so whoever finds it finds everything that it lists.
            if has_list(plan.config.release.checksums) && !sums.is_empty() {
                let path = scratch.path().join(CHECKSUMS);
                std::fs::write(&path, sums.iter().map(|(name, sha256)| format!("{sha256}  {name}\n")).collect::<String>())?;
                copy(
                    session,
                    name,
                    store.as_ref(),
                    &unit,
                    &Assigned { tag: unit.tag.to_owned(), name: CHECKSUMS.to_owned(), path, rebuilt: false, signs: None },
                )?;
            }
        }
    }
    Ok(())
}

/// Copies one file, unless the same one is there, and returns the digest of the one that is there now.
fn copy(session: &mut Session, name: &str, store: &dyn Store, unit: &Unit<'_>, file: &Assigned) -> Result<String> {
    let place = store.place(unit, &file.name)?;
    let action = format!("copy {} to {name}, as {place}", file.name);
    let sha256 = digest::of(File::open(&file.path)?)?;
    let moves = session.plan.purpose == Purpose::Nightly;
    match store.sha256(&place).with_context(|| format!("could not see whether {name} has {place}"))? {
        Some(there) if there == sha256 => {
            session.report.already(action);
            return Ok(sha256);
        }
        // Signing a file again makes another signature that fits it just as well.
        Some(there) if (file.rebuilt || file.signs.is_some()) && !moves => {
            session.report.already(action);
            session.report.notes.push(format!("{name} keeps the {place} that it has, which another build made"));
            return Ok(there);
        }
        Some(_) if !moves => bail!("{name} has a different {place}; a file that people may have is never replaced"),
        _ => {}
    }
    session.report.act(action, || store.put(&place, &file.path, &sha256))?;
    Ok(sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_can_lie_at_the_root() {
        assert_eq!((below("", "a").as_str(), below("x/y", "a").as_str()), ("a", "x/y/a"));
        assert_eq!(variable("my-mirror"), "SENDFORTH_UPLOAD_MY_MIRROR");
    }
}
