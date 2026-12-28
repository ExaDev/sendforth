//! The versions that a lockfile holds.

use crate::document::{Document, DocumentError, Node};
use crate::update::manifests;
use std::collections::BTreeSet;

/// A package from a registry and its version, as the lockfile writes them.
pub type Locked = BTreeSet<(String, String)>;

/// The packages that the lockfile at `path` takes from a registry. Packages of the repository itself and those from an address of their own are left out, because no registry says when those were published.
///
/// # Errors
///
/// Fails when the text does not parse.
pub fn locked(path: &str, text: &str) -> Result<Locked, DocumentError> {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "go.mod" => Ok(manifests::go(text).map(|(module, version, ..)| (module.to_owned(), version.to_owned())).collect()),
        "yarn.lock" if text.contains("# yarn lockfile v1") => Ok(yarn_classic(text)),
        "yarn.lock" => Ok(yarn(&Document::read("yarn.yaml", text)?)),
        "Cargo.lock" | "uv.lock" | "poetry.lock" => Ok(tables(name, &Document::read(path, text)?)),
        "pnpm-lock.yaml" => Ok(pnpm(&Document::read(path, text)?)),
        "bun.lock" => Ok(bun(&Document::read(path, text)?)),
        _ => Ok(npm(&Document::read(path, text)?)),
    }
}

/// `name@1.2.3` taken apart, when a version stands there and not an address.
fn split(text: &str) -> Option<(String, String)> {
    let at = text.rfind('@').filter(|at| *at > 0)?;
    let (name, version) = (text.get(..at)?, text.get(at + 1..)?);
    version.starts_with(|first: char| first.is_ascii_digit()).then(|| (name.to_owned(), version.to_owned()))
}

/// Lockfiles that are a list of tables, one for each package.
fn tables(name: &str, document: &Document) -> Locked {
    let hosted = |package: &Node| match package.get("source") {
        // Cargo leaves the source out for a crate of the repository, and Poetry for a package from its main index.
        None => name == "poetry.lock",
        Some(source) if name == "Cargo.lock" => {
            document.scalar(source).is_some_and(|source| source.starts_with("registry+") || source.starts_with("sparse+"))
        }
        Some(source) if name == "uv.lock" => source.get("registry").is_some(),
        Some(source) => source.get("type").and_then(|kind| document.scalar(kind)) == Some("legacy"),
    };
    let packages = document.root().get("package").into_iter().flat_map(Node::entries).map(|(_, package)| package);
    let text = |package: &Node, key: &str| Some(document.scalar(package.get(key)?)?.to_owned());
    packages.filter(|package| hosted(package)).filter_map(|package| Some((text(package, "name")?, text(package, "version")?))).collect()
}

fn npm(document: &Document) -> Locked {
    let text = |package: &Node, key: &str| Some(document.scalar(package.get(key)?)?.to_owned());
    let packages = document.root().get("packages").into_iter().flat_map(Node::entries);
    let entry = |(place, package): (&str, &Node)| {
        let (_, name) = place.rsplit_once("node_modules/")?;
        let elsewhere = text(package, "resolved").is_some_and(|address| !address.starts_with("http"));
        // An alias has the package's own name beside its place.
        (!elsewhere && package.get("link").is_none())
            .then(|| Some((text(package, "name").unwrap_or_else(|| name.to_owned()), text(package, "version")?)))?
    };
    packages.filter_map(entry).collect()
}

fn pnpm(document: &Document) -> Locked {
    let packages = document.root().get("packages").into_iter().flat_map(Node::entries);
    // Older files write a slash first, and what a package was resolved with in parentheses.
    packages.filter_map(|(key, _)| split(key.trim_start_matches('/').split('(').next()?)).collect()
}

fn yarn(document: &Document) -> Locked {
    let resolutions = document.root().entries().filter_map(|(_, package)| document.scalar(package.get("resolution")?));
    resolutions
        .filter_map(|resolution| {
            let (name, version) = resolution.split_once("@npm:")?;
            // What follows the version of a package from another registry is that registry's address.
            Some((name.to_owned(), version.split("::").next()?.to_owned()))
        })
        .collect()
}

fn yarn_classic(text: &str) -> Locked {
    let mut name = None;
    let mut found = Locked::new();
    for line in text.lines() {
        if let Some(version) = line.strip_prefix("  version ") {
            found.extend(name.take().map(|name| (name, version.trim_matches('"').to_owned())));
        } else if !line.starts_with([' ', '#']) && line.ends_with(':') {
            let first = line.trim_end_matches(':').split(", ").next().unwrap_or_default().trim_matches('"');
            name = first.rfind('@').filter(|at| *at > 0).and_then(|at| first.get(..at)).map(str::to_owned);
        }
    }
    found
}

fn bun(document: &Document) -> Locked {
    let packages = document.root().get("packages").into_iter().flat_map(Node::entries);
    packages.filter_map(|(_, package)| split(document.scalar(package.get("0")?)?)).collect()
}
