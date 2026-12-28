//! Package managers that run shell scripts: the Arch User Repository and asdf.

use super::code::{Language, Statement, Value, code, text, texts};
use super::{Context, Destination, File, Manager, TapError, programs};
use crate::config::{ArchiveFormat, Asdf, Aur, BuildKind, Listing};
use crate::target::{Arch, Os};

fn assign(name: impl Into<String>, value: Value) -> Statement {
    Statement::Assign(name.into(), value)
}

fn call(name: &str, arguments: Vec<Value>) -> Statement {
    Statement::Call(name.to_owned(), arguments)
}

/// One arm of a `case`, on one line.
fn arm(patterns: &str, statement: Vec<Value>) -> Statement {
    Statement::Call(format!("{patterns})"), statement.into_iter().chain([code(";;")]).collect())
}

/// The first line of what is done only where a file is.
fn when(file: Value) -> String {
    format!("if [ -e {} ]; then", Language::Shell.expression(&file))
}

/// The name of an Arch package without the `-bin` that says it is not built from source.
fn plain(name: &str) -> &str {
    name.strip_suffix("-bin").unwrap_or(name)
}

impl Manager for Aur {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    /// The one it has in a repository that the listing names.
    fn directory(&self, name: &str) -> String {
        name.to_owned()
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let name = context.name;
        let archives = context.needed_archives(&[Os::Linux])?;
        // A hyphen ends the version in Arch's file names.
        let version = context.version().replace('-', "_");
        let mut depends = self.depends.clone();
        if archives.iter().any(|(job, _)| job.build.kind != BuildKind::Go && job.target.triple.contains("gnu")) {
            depends.extend(
                ["glibc", "gcc-libs"]
                    .iter()
                    .filter(|needed| !self.depends.iter().any(|name| name == *needed))
                    .map(|name| (*name).to_owned()),
            );
        }
        let own = || vec![plain(name).to_owned()];
        let provides = self.provides.clone().unwrap_or_else(own);
        let conflicts = self.conflicts.clone().unwrap_or_else(own);
        let machines: Vec<String> = archives.iter().map(|(job, _)| job.target.machine().to_owned()).collect();
        let license = context.needed_license()?;
        // Each field in the order in which `makepkg --printsrcinfo` prints them.
        let single = [("pkgdesc", context.description()?), ("pkgver", version.as_str())];
        let release = self.release.to_string();
        let url = context.homepage()?;
        let lists: [(&str, Vec<String>); 7] = [
            ("arch", machines),
            ("license", vec![license.to_owned()]),
            ("depends", depends),
            ("optdepends", self.optional_depends.clone()),
            ("provides", provides),
            ("conflicts", conflicts),
            ("backup", self.backup.clone()),
        ];
        let mut build: Vec<Statement> = Vec::new();
        build.extend(self.maintainers.iter().map(|person| Statement::Comment(format!("Maintainer: {person}"))));
        build.extend(self.contributors.iter().map(|person| Statement::Comment(format!("Contributor: {person}"))));
        build.push(assign("pkgname", text(name)));
        build.extend(single.iter().map(|(key, value)| assign(*key, text(*value))));
        build.extend([assign("pkgrel", code(&release)), assign("url", text(url))]);
        build.extend(lists.iter().filter(|(_, values)| !values.is_empty()).map(|(key, values)| assign(*key, texts(values))));
        let mut arms = Vec::new();
        let mut information = format!("pkgbase = {name}\n");
        let mut field = |key: &str, value: &str| information.push_str(&format!("\t{key} = {value}\n"));
        single.iter().for_each(|(key, value)| field(key, value));
        field("pkgrel", &release);
        field("url", url);
        lists.iter().for_each(|(key, values)| values.iter().for_each(|value| field(key, value)));
        for (job, asset) in &archives {
            let machine = job.target.machine();
            for (key, value) in [("source", &asset.url), ("sha256sums", &asset.sha256)] {
                build.push(assign(format!("{key}_{machine}"), texts([value])));
                field(&format!("{key}_{machine}"), value);
            }
            let directory = if job.build.archive.directory { &job.stem } else { "." };
            arms.push(arm(machine, vec![Value::Joined(vec![code("directory="), text(directory)])]));
        }
        information.push_str(&format!("\npkgname = {name}\n"));
        let install = |mode: &str, from: &str, to: String| {
            let from = Value::Joined(vec![code("\"${srcdir}/${directory}\"/"), text(from)]);
            call("install", vec![code(mode), from, Value::Joined(vec![code("\"${pkgdir}\""), text(to)])])
        };
        let mut package = vec![call("local", vec![code("directory")]), Statement::Block("case \"${CARCH}\" in".to_owned(), arms, "esac")];
        let (shared, others) = programs(&archives);
        package.extend(shared.iter().map(|program| install("-Dm755", program, format!("/usr/bin/{program}"))));
        package.extend(others.iter().map(|program| {
            let there = Value::Joined(vec![code("\"${srcdir}/${directory}\"/"), text(*program)]);
            Statement::Block(when(there), vec![install("-Dm755", program, format!("/usr/bin/{program}"))], "fi")
        }));
        let packed = archives.first().map(|(job, _)| job.build.archive.files.as_slice()).unwrap_or_default();
        let licences = packed.iter().filter_map(|path| path.rsplit('/').next()).filter(|file| {
            let file = file.to_uppercase();
            file.starts_with("LICEN") || file.starts_with("COPYING")
        });
        package.extend(licences.map(|file| install("-Dm644", file, format!("/usr/share/licenses/{name}/{file}"))));
        build.extend([Statement::Gap, Statement::Block("package() {".to_owned(), package, "}")]);
        let files = vec![("PKGBUILD".to_owned(), Language::Shell.write(&build)), (".SRCINFO".to_owned(), information)];
        if self.listing.repository.is_some() {
            return context.commit(self, files);
        }
        let files = files.into_iter().map(|(path, text)| File { path, text, executable: false, merged: false }).collect();
        Ok(Destination::Aur { address: format!("{}/{name}.git", self.address.trim_end_matches('/')), files })
    }
}

/// `value` with the version that asdf was asked for wherever it has `version`.
fn for_any_version(value: &str, version: &str) -> Value {
    let mut parts = Vec::new();
    for (index, part) in value.split(version).enumerate() {
        parts.extend((index > 0).then(|| code("\"${ASDF_INSTALL_VERSION}\"")));
        parts.extend((!part.is_empty()).then(|| text(part)));
    }
    Value::Joined(parts)
}

/// `text` as a pattern of `sed` that matches only itself, with `|` as the sign between the parts of a command.
fn literal(text: &str) -> String {
    text.chars().flat_map(|character| "\\.[]*^$|".contains(character).then_some('\\').into_iter().chain([character])).collect()
}

impl Manager for Asdf {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        if self.listing.repository.is_none() {
            return Err(context.missing("set `listing.repository`, because asdf clones the plugin's repository to install it"));
        }
        let version = context.version();
        let address = context.plan.url.as_deref().ok_or_else(|| context.missing("the repository has no address on a forge"))?;
        let mut arms = Vec::new();
        let mut strip = false;
        let archives = context.needed_archives(&[Os::Macos, Os::Linux])?;
        for (job, asset) in &archives {
            if job.format() != ArchiveFormat::TarGz {
                return Err(context.missing(format!("the release has `{}`, and the plugin unpacks only `.tar.gz` files", asset.name)));
            }
            let patterns = match (job.target.os, job.target.arch) {
                (Os::Macos, Arch::Arm64) => "Darwin-arm64",
                (Os::Macos, Arch::X64) => "Darwin-x86_64",
                (Os::Macos, Arch::Universal) => "Darwin-*",
                (_, Arch::Arm64) => "Linux-aarch64 | Linux-arm64",
                _ => "Linux-x86_64",
            };
            arms.push(arm(patterns, vec![Value::Joined(vec![code("url="), for_any_version(&asset.url, &version)])]));
            strip |= job.build.archive.directory;
        }
        let say = |problem: String| vec![call("echo", vec![text(problem), code(">&2")]), call("exit", vec![code("1")])];
        arms.push(Statement::Block("*)".to_owned(), say(format!("{} has no build for this machine", context.name)), ";;"));
        let start = || vec![call("#!/usr/bin/env bash", Vec::new()), call("set", vec![code("-euo pipefail")])];

        let format = context.release.package.tag.fill(&context.release.package.tag_name, "\n");
        let (before, after) = format.split_once('\n').unwrap_or((&format, ""));
        let pattern = format!("s|^.*refs/tags/{}\\([0-9].*\\){}$|\\1|p", literal(before), literal(after));
        let mut list = start();
        list.push(call(
            "git",
            vec![code("ls-remote --tags --refs"), text(address), code("| sed -n"), text(pattern), code("| sort -V | xargs echo")],
        ));

        let mut download = start();
        download.push(Statement::Block("case \"$(uname -s)-$(uname -m)\" in".to_owned(), arms, "esac"));
        let archive = "\"${ASDF_DOWNLOAD_PATH}/archive.tar.gz\"";
        let unpack = format!("-xzf {archive} -C \"${{ASDF_DOWNLOAD_PATH}}\"{}", if strip { " --strip-components 1" } else { "" });
        download.extend([
            call("mkdir", vec![code("-p \"${ASDF_DOWNLOAD_PATH}\"")]),
            call("curl", vec![code(format!("--fail --silent --show-error --location --output {archive} \"${{url}}\""))]),
            call("tar", vec![code(unpack)]),
            call("rm", vec![code(archive)]),
        ]);

        let mut install = start();
        install.push(Statement::Block(
            "if [ \"${ASDF_INSTALL_TYPE}\" != version ]; then".to_owned(),
            say(format!("{} can be installed only by version", context.name)),
            "fi",
        ));
        install.push(call("mkdir", vec![code("-p \"${ASDF_INSTALL_PATH}/bin\"")]));
        let from = |program: &str| Value::Joined(vec![code("\"${ASDF_DOWNLOAD_PATH}\"/"), text(program)]);
        let copy = |program: &str| call("cp", vec![from(program), code("\"${ASDF_INSTALL_PATH}/bin/\"")]);
        let (shared, others) = programs(&archives);
        install.extend(shared.iter().map(|program| copy(program)));
        install.extend(others.iter().map(|program| Statement::Block(when(from(program)), vec![copy(program)], "fi")));
        let scripts = [("list-all", list), ("download", download), ("install", install)];
        let file = |(name, script): (&str, Vec<Statement>)| File {
            path: format!("bin/{name}"),
            text: Language::Shell.write(&script),
            executable: true,
            merged: false,
        };
        context.commit_files(self, scripts.map(file).to_vec())
    }
}
