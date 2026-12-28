//! Homebrew formulae and casks, and Scoop manifests, for the assets of a release.

use crate::build::{BuildError, Prepared};
use crate::config::{Cask, Formula, Listing, Makes, Scoop, Service, Taps};
use crate::pattern::{Pattern, UnknownPlaceholder};
use crate::plan::{Plan, Release};
use crate::ruby::{Expression, Statement, text};
use crate::target::{Arch, Os};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A file attached to a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// Its name.
    pub name: String,
    /// Where to download it.
    pub url: String,
    /// Its SHA-256 digest in hexadecimal.
    pub sha256: String,
}

/// A file for a tap or a bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// The repository it belongs in, as `owner/name`. This one when absent.
    pub repository: Option<String>,
    /// Its path there.
    pub path: String,
    /// Its text.
    pub text: String,
    /// The package it installs, by id.
    pub package: String,
}

/// Why a tap file cannot be written.
#[derive(Debug, thiserror::Error)]
pub enum TapError {
    /// The build it installs cannot be found.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// An asset name holds an unknown placeholder.
    #[error(transparent)]
    Name(#[from] UnknownPlaceholder),
    /// The release lacks something the file needs.
    #[error("{file}: {problem}")]
    Missing {
        /// The file.
        file: String,
        /// What is missing, and what to do about it.
        problem: String,
    },
}

fn formula_path(name: &str) -> String {
    format!("Formula/{name}.rb")
}

fn cask_path(name: &str) -> String {
    format!("Casks/{name}.rb")
}

fn scoop_path(name: &str) -> String {
    format!("bucket/{name}.json")
}

/// The paths of the files that `taps` keeps in this repository. They change after a release, and no package is made from them.
#[must_use]
pub fn own_paths(taps: &Taps) -> BTreeSet<String> {
    let formulae = taps.formula.iter().map(|(name, settings)| (&settings.listing, formula_path(name)));
    let casks = taps.cask.iter().map(|(name, settings)| (&settings.listing, cask_path(name)));
    let buckets = taps.scoop.iter().map(|(name, settings)| (&settings.listing, scoop_path(name)));
    formulae.chain(casks).chain(buckets).filter(|(listing, _)| listing.repository.is_none()).map(|(_, path)| path).collect()
}

/// The files for every tap entry whose package `plan` releases. `assets` gives the files attached to the release with a tag.
///
/// # Errors
///
/// Fails when an entry's build or an asset it installs does not exist.
pub fn files(plan: &Plan, assets: &dyn Fn(&str) -> Vec<Asset>) -> Result<Vec<File>, TapError> {
    let Taps { formula, cask, scoop } = &plan.config.taps;
    let mut files = Vec::new();
    for (name, settings) in formula {
        files.extend(write(plan, assets, &settings.listing, name, formula_path(name), |context| context.formula(settings))?);
    }
    for (name, settings) in cask {
        files.extend(write(plan, assets, &settings.listing, name, cask_path(name), |context| context.cask(settings))?);
    }
    for (name, settings) in scoop {
        files.extend(write(plan, assets, &settings.listing, name, scoop_path(name), |context| context.scoop(settings))?);
    }
    Ok(files)
}

/// Writes one file, or nothing when its package does not release.
fn write(
    plan: &Plan,
    assets: &dyn Fn(&str) -> Vec<Asset>,
    listing: &Listing,
    name: &str,
    path: String,
    render: impl FnOnce(&Context<'_>) -> Result<String, TapError>,
) -> Result<Option<File>, TapError> {
    let build = listing.build.as_deref().unwrap_or(name);
    let ids: Vec<(&str, &str)> = plan.packages().collect();
    let settings = plan.config.build.get(build).cloned().unwrap_or_default();
    let package = crate::build::package_of(build, &settings, &ids)?;
    let Some(release) = plan.releases.iter().find(|release| release.package.id == package) else { return Ok(None) };
    let context = Context { plan, release, listing, name, build, path: &path, assets: assets(&release.tag) };
    let text = render(&context)?;
    Ok(Some(File { repository: listing.repository.clone(), path, text, package }))
}

struct Context<'a> {
    plan: &'a Plan,
    release: &'a Release,
    listing: &'a Listing,
    name: &'a str,
    build: &'a str,
    path: &'a str,
    assets: Vec<Asset>,
}

impl<'a> Context<'a> {
    fn missing(&self, problem: impl Into<String>) -> TapError {
        TapError::Missing { file: self.path.to_owned(), problem: problem.into() }
    }

    fn description(&self) -> Result<&str, TapError> {
        self.listing
            .description
            .as_deref()
            .or(self.release.package.description.as_deref())
            .map(|description| description.trim_end_matches('.'))
            .ok_or_else(|| self.missing("nothing describes the package; set `listing.description`"))
    }

    fn homepage(&self) -> Result<&str, TapError> {
        self.listing.homepage.as_deref().or(self.plan.url.as_deref()).ok_or_else(|| self.missing("set `listing.homepage`"))
    }

    fn license(&self) -> Option<&str> {
        self.listing.license.as_deref().or(self.release.package.license.as_deref())
    }

    fn asset(&self, name: &str) -> Result<&Asset, TapError> {
        self.assets.iter().find(|asset| asset.name == name).ok_or_else(|| {
            let names: Vec<&str> = self.assets.iter().map(|asset| asset.name.as_str()).collect();
            self.missing(format!("the release {} has no asset `{name}`; it has {}", self.release.tag, names.join(", ")))
        })
    }

    /// The archives of the build for an operating system, each with the job that made it.
    fn archives(&self, os: Os) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        let build = self.plan.config.build.get(self.build).ok_or_else(|| BuildError::Unknown(self.build.to_owned()))?;
        let mut archives = Vec::new();
        for target in &build.targets {
            let job = Prepared::new(self.plan, self.build, target.triple())?;
            if job.target.os == os {
                if job.build.makes() == Makes::Tree {
                    return Err(self.missing(format!("build.{} makes a directory, and this installs programs", self.build)));
                }
                let name = job.archive().ok_or_else(|| self.missing(format!("build.{} makes no archive", self.build)))?;
                let asset = self.asset(&name)?;
                archives.push((job, asset));
            }
        }
        // Homebrew's and Scoop's own order: Arm before Intel.
        archives.sort_by_key(|(job, _)| job.target.arch);
        Ok(archives)
    }

    fn formula(&self, settings: &Formula) -> Result<String, TapError> {
        let mut body = vec![
            Statement::Call("desc", vec![text(self.description()?)]),
            Statement::Call("homepage", vec![text(self.homepage()?)]),
            Statement::Call("version", vec![text(self.release.version.to_string())]),
        ];
        body.extend(self.license().map(|license| Statement::Call("license", vec![self::license(license)])));
        let mut systems: Vec<(&'static str, Vec<&str>)> = Vec::new();
        let found = [("on_macos", "OS.mac?", self.archives(Os::Macos)?), ("on_linux", "OS.linux?", self.archives(Os::Linux)?)];
        for (block, condition, archives) in &found {
            let mut inside = Vec::new();
            systems.extend(archives.first().map(|(job, _)| (*condition, job.programs())));
            for (job, asset) in archives {
                let download = download(asset);
                match job.target.arch {
                    Arch::Universal => inside.extend(download),
                    Arch::Arm64 => inside.push(Statement::Block("on_arm", Vec::new(), download)),
                    Arch::X64 => inside.push(Statement::Block("on_intel", Vec::new(), download)),
                }
            }
            if !inside.is_empty() {
                body.extend([Statement::Gap, Statement::Block(block, Vec::new(), inside)]);
            }
        }
        let Some((_, any)) = systems.first() else {
            return Err(self.missing(format!("build.{} has no macOS or Linux target", self.build)));
        };
        let (shared, others): (Vec<&str>, Vec<&str>) =
            any.iter().copied().partition(|program| systems.iter().all(|(_, programs)| programs.contains(program)));
        let first = shared.first().or(others.first()).copied();
        if !settings.depends_on.is_empty() {
            body.push(Statement::Gap);
            body.extend(settings.depends_on.iter().map(|name| Statement::Call("depends_on", vec![text(name)])));
        }
        let mut install = Vec::new();
        if !shared.is_empty() {
            install.push(Statement::Call("bin.install", shared.iter().copied().map(text).collect()));
        }
        for (condition, programs) in &systems {
            let own: Vec<Expression> = programs.iter().filter(|program| !shared.contains(program)).copied().map(text).collect();
            if !own.is_empty() {
                install.push(Statement::CallIf("bin.install", own, condition));
            }
        }
        body.extend([Statement::Gap, Statement::Method("install", install)]);
        if let Some(caveats) = &settings.caveats {
            body.extend([Statement::Gap, Statement::Method("caveats", vec![Statement::Call("return", vec![text(caveats)])])]);
        }
        if let Some(service) = &settings.service {
            body.push(Statement::Gap);
            body.extend(service.comment.clone().map(Statement::Comment));
            body.push(Statement::Block("service", Vec::new(), self::service(service)));
        }
        let test = match &settings.test {
            Some(test) => {
                let command = format!("/{} 2>&1", test.run.join(" "));
                let mut arguments = vec![Expression::Under("bin", command)];
                arguments.extend((test.status != 0).then_some(Expression::Number(test.status)));
                Statement::Call("assert_match", vec![text(&test.output), Expression::Call("shell_output", arguments)])
            }
            None => match first {
                Some(program) => Statement::Call(
                    "assert_predicate",
                    vec![Expression::Path("bin", program.to_owned()), Expression::Symbol("exist?".to_owned())],
                ),
                None => Statement::Gap,
            },
        };
        body.extend([Statement::Gap, Statement::Block("test", Vec::new(), vec![test])]);
        Ok(Statement::Class(class_name(self.name), "Formula", body).to_string())
    }

    fn cask(&self, settings: &Cask) -> Result<String, TapError> {
        let version = self.release.version.to_string();
        let named = |pattern: &Pattern| -> Result<Vec<Statement>, TapError> {
            let name = pattern.render(&[("name", self.name), ("version", &version)])?;
            Ok(download(self.asset(&name)?))
        };
        let mut body = vec![Statement::Call("version", vec![text(&version)])];
        match (&settings.asset, &settings.asset_arm, &settings.asset_intel) {
            (Some(asset), None, None) => body.extend(named(asset)?),
            (None, None, None) => return Err(self.missing("set `asset`, or `asset_arm` and `asset_intel`")),
            (None, arm, intel) => {
                for (block, asset) in [("on_arm", arm), ("on_intel", intel)] {
                    if let Some(asset) = asset {
                        body.extend([Statement::Gap, Statement::Block(block, Vec::new(), named(asset)?)]);
                    }
                }
                body.push(Statement::Gap);
            }
            _ => return Err(self.missing("set either `asset`, or `asset_arm` and `asset_intel`")),
        }
        body.extend([
            Statement::Call("name", vec![text(settings.title.as_deref().unwrap_or(self.name))]),
            Statement::Call("desc", vec![text(self.description()?)]),
            Statement::Call("homepage", vec![text(self.homepage()?)]),
            Statement::Gap,
        ]);
        if let Some(macos) = &settings.macos {
            let oldest = Expression::Keyword("macos", Box::new(text(format!(">= :{macos}"))));
            body.extend([Statement::Call("depends_on", vec![oldest]), Statement::Gap]);
        }
        if settings.app.is_none() && settings.pkg.is_none() && settings.binaries.is_empty() {
            return Err(self.missing("set what to install: `app`, `pkg` or `binaries`"));
        }
        body.extend(settings.app.as_ref().map(|app| Statement::Call("app", vec![text(app)])));
        body.extend(settings.pkg.as_ref().map(|pkg| Statement::Call("pkg", vec![text(pkg)])));
        body.extend(settings.binaries.iter().map(|binary| Statement::Call("binary", vec![text(binary)])));
        let list = |values: &[String]| Expression::List(values.iter().map(text).collect());
        if !settings.pkgutil.is_empty() {
            let packages = Expression::Keyword("pkgutil", Box::new(list(&settings.pkgutil)));
            body.extend([Statement::Gap, Statement::Call("uninstall", vec![packages])]);
        }
        if !settings.zap.is_empty() {
            let trash = Expression::Keyword("trash", Box::new(list(&settings.zap)));
            body.extend([Statement::Gap, Statement::Call("zap", vec![trash])]);
        }
        Ok(Statement::Block("cask", vec![text(self.name)], body).to_string())
    }

    fn scoop(&self, _: &Scoop) -> Result<String, TapError> {
        let mut architecture = BTreeMap::new();
        let mut programs = Vec::new();
        for (job, asset) in self.archives(Os::Windows)? {
            programs = job.programs().into_iter().map(|program| job.target.program(program)).collect();
            let name = if job.target.arch == Arch::Arm64 { "arm64" } else { "64bit" };
            architecture.insert(
                name,
                Download { url: &asset.url, hash: &asset.sha256, extract_dir: job.build.archive.directory.then(|| job.stem.clone()) },
            );
        }
        if architecture.is_empty() {
            return Err(self.missing(format!("build.{} has no Windows target", self.build)));
        }
        let manifest = Manifest {
            version: self.release.version.to_string(),
            description: self.description()?,
            homepage: self.homepage()?,
            license: self.license().ok_or_else(|| self.missing("set `listing.license`"))?,
            architecture,
            bin: programs,
        };
        let mut json = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(&mut json, serde_json::ser::PrettyFormatter::with_indent(b"    "));
        manifest.serialize(&mut serializer).map_err(|error| self.missing(error.to_string()))?;
        json.push(b'\n');
        String::from_utf8(json).map_err(|error| self.missing(error.to_string()))
    }
}

/// A Scoop manifest.
#[derive(Serialize)]
struct Manifest<'a> {
    version: String,
    description: &'a str,
    homepage: &'a str,
    license: &'a str,
    architecture: BTreeMap<&'static str, Download<'a>>,
    bin: Vec<String>,
}

/// What Scoop downloads for one architecture.
#[derive(Serialize)]
struct Download<'a> {
    url: &'a str,
    hash: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    extract_dir: Option<String>,
}

fn download(asset: &Asset) -> Vec<Statement> {
    vec![Statement::Call("url", vec![text(&asset.url)]), Statement::Call("sha256", vec![text(&asset.sha256)])]
}

/// The Ruby class of a formula, as Homebrew derives it from the file name.
fn class_name(name: &str) -> String {
    let mut class = String::new();
    let mut upper = true;
    for character in name.chars() {
        match character {
            '-' | '_' | '.' | ' ' => upper = true,
            '@' => class.push_str("AT"),
            '+' => class.push('x'),
            _ if std::mem::take(&mut upper) => class.extend(character.to_uppercase()),
            _ => class.push(character),
        }
    }
    class
}

/// An SPDX expression as Homebrew writes it: one identifier, or `any_of:` and `all_of:` lists.
fn license(expression: &str) -> Expression {
    let list = |separator: &str| Expression::List(expression.split(separator).map(|name| text(name.trim())).collect());
    if expression.contains(" OR ") && !expression.contains(" AND ") && !expression.contains('(') {
        Expression::Keyword("any_of", Box::new(list(" OR ")))
    } else if expression.contains(" AND ") && !expression.contains(" OR ") && !expression.contains('(') {
        Expression::Keyword("all_of", Box::new(list(" AND ")))
    } else {
        text(expression)
    }
}

fn service(service: &Service) -> Vec<Statement> {
    let argument = |argument: &String| {
        let directories = [("{bin}/", "opt_bin"), ("{etc}/", "etc"), ("{var}/", "var")];
        let found = directories.iter().find_map(|(prefix, method)| Some((*method, argument.strip_prefix(prefix)?)));
        found.map_or_else(|| text(argument), |(method, rest)| Expression::Path(method, rest.to_owned()))
    };
    let run = Expression::List(service.run.iter().map(argument).collect());
    let mut statements = vec![Statement::Call("run", vec![run])];
    statements.extend(service.keep_alive.then(|| Statement::Call("keep_alive", vec![Expression::Flag(true)])));
    statements.extend(service.require_root.then(|| Statement::Call("require_root", vec![Expression::Flag(true)])));
    statements
}
