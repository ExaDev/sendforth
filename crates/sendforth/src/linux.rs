//! Debian, RPM and Alpine packages, written without the distributions' own tools.

use crate::building::made_at;
use crate::digest;
use anyhow::{Context as _, Result, anyhow, ensure};
use flate2::{Compression, GzBuilder};
use semver::Version;
use sendforth_core::build::Prepared;
use sendforth_core::config::{LinuxFormat, LinuxPackages};
use sendforth_core::plan::Plan;
use sha1::{Digest as _, Sha1};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// One file that a package installs.
struct Member {
    /// The path without the leading `/`.
    path: String,
    content: Vec<u8>,
    mode: u32,
    config: bool,
}

/// Everything a package holds, whatever its format.
pub(crate) struct Contents {
    name: String,
    version: Version,
    summary: String,
    license: String,
    homepage: String,
    maintainer: String,
    depends: Vec<String>,
    /// The architecture's name in Debian packages.
    arch: &'static str,
    /// The architecture's name in the other two.
    machine: &'static str,
    members: Vec<Member>,
    post_install: Option<String>,
    pre_remove: Option<String>,
    time: u64,
}

impl Contents {
    /// Reads the files of `job`'s packages.
    pub fn gather(job: &Prepared<'_>, settings: &LinuxPackages, plan: &Plan, root: &Path, programs: &[PathBuf]) -> Result<Self> {
        let read = |path: &Path| std::fs::read(path).with_context(|| format!("{} cannot be read", path.display()));
        let script = |path: &Option<String>| -> Result<Option<String>> {
            path.as_ref().map(|path| std::fs::read_to_string(root.join(path)).with_context(|| format!("{path} cannot be read"))).transpose()
        };
        let mut members = Vec::new();
        for program in programs {
            let name = program.file_name().context("a program has no name")?.to_string_lossy().into_owned();
            let path = match settings.locations.get(&name) {
                Some(path) => {
                    let place = || format!("build.{}.linux.locations: `{path}` does not start with /", job.name);
                    path.strip_prefix('/').with_context(place)?.to_owned()
                }
                None => format!("usr/bin/{name}"),
            };
            members.push(Member { path, content: read(program)?, mode: 0o755, config: false });
        }
        for file in &settings.files {
            let place = format!("build.{}.linux.files: `{}`", job.name, file.destination);
            let path = file.destination.strip_prefix('/').with_context(|| format!("{place} does not start with /"))?.to_owned();
            let mode = u32::from_str_radix(&file.mode, 8)
                .ok()
                .filter(|mode| *mode <= 0o7777)
                .with_context(|| format!("{place} has the mode `{}`, which is not one", file.mode))?;
            members.push(Member { path, content: read(&root.join(&file.source))?, mode, config: file.config });
        }
        members.sort_by(|a, b| a.path.cmp(&b.path));
        let package = &job.release.package;
        let missing = |what: &str| {
            format!("a Linux package needs a {what}; add one to {}", package.manifest.as_deref().unwrap_or("the package's manifest"))
        };
        Ok(Self {
            name: settings.name.clone().unwrap_or_else(|| job.name.to_owned()),
            version: job.release.version.clone(),
            summary: package.description.clone().with_context(|| missing("description"))?.split_whitespace().collect::<Vec<_>>().join(" "),
            license: package.license.clone().with_context(|| missing("licence"))?,
            homepage: plan.url.clone().unwrap_or_default(),
            maintainer: settings.maintainer.clone(),
            depends: settings.depends.clone(),
            arch: job.target.arch_name(),
            machine: job.target.machine(),
            members,
            post_install: script(&settings.post_install)?,
            pre_remove: script(&settings.pre_remove)?,
            time: made_at(root)?,
        })
    }

    fn installed_size(&self) -> usize {
        self.members.iter().map(|member| member.content.len()).sum()
    }

    /// The directories of the files, each after the one that holds it.
    fn directories(&self) -> BTreeSet<String> {
        let parents = |member: &Member| {
            let parts: Vec<&str> = member.path.split('/').collect();
            (1..parts.len()).filter_map(|end| parts.get(..end).map(|parts| parts.join("/"))).collect::<Vec<_>>()
        };
        self.members.iter().flat_map(parents).collect()
    }
}

/// Writes one package.
pub(crate) fn write(format: LinuxFormat, contents: &Contents, path: &Path) -> Result<()> {
    let bytes = match format {
        LinuxFormat::Deb => deb(contents)?,
        LinuxFormat::Apk => apk(contents)?,
        LinuxFormat::Rpm => rpm(contents)?,
    };
    std::fs::write(path, bytes).with_context(|| format!("{} cannot be written", path.display()))
}

/// A version in the order that Debian and RPM sort: `~` comes before everything, so a prerelease comes before its release. Neither allows a `-` here.
fn tilde(version: &Version) -> String {
    let mut text = format!("{}.{}.{}", version.major, version.minor, version.patch);
    if !version.pre.is_empty() {
        write!(text, "~{}", version.pre.replace('-', ".")).ok();
    }
    if !version.build.is_empty() {
        write!(text, "+{}", version.build.replace('-', ".")).ok();
    }
    text
}

/// A version as Alpine writes it, which knows a few words for prereleases.
fn alpine(version: &Version) -> String {
    let mut text = format!("{}.{}.{}", version.major, version.minor, version.patch);
    if !version.pre.is_empty() {
        let word = ["alpha", "beta", "pre", "rc"].into_iter().find(|word| version.pre.starts_with(word)).unwrap_or("pre");
        let number: String = version.pre.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
        write!(text, "_{word}{number}").ok();
    }
    text + "-r0"
}

fn header(size: usize, mode: u32, time: u64) -> Result<tar::Header> {
    let mut header = tar::Header::new_ustar();
    // The type byte is empty until it is set, and `apk` skips an entry without one.
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(u64::try_from(size)?);
    header.set_mode(mode);
    header.set_mtime(time);
    header.set_uid(0);
    header.set_gid(0);
    header.set_username("root")?;
    header.set_groupname("root")?;
    Ok(header)
}

/// A tar file of these texts.
fn small_tar(prefix: &str, files: &[(&str, String, u32)], time: u64) -> Result<Vec<u8>> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, text, mode) in files {
        archive.append_data(&mut header(text.len(), *mode, time)?, format!("{prefix}{name}"), text.as_bytes())?;
    }
    Ok(archive.into_inner()?)
}

/// A tar file of what the package installs.
fn data_tar(contents: &Contents, prefix: &str, checksums: bool) -> Result<Vec<u8>> {
    let mut archive = tar::Builder::new(Vec::new());
    for directory in contents.directories() {
        let mut header = header(0, 0o755, contents.time)?;
        header.set_entry_type(tar::EntryType::Directory);
        archive.append_data(&mut header, format!("{prefix}{directory}/"), std::io::empty())?;
    }
    for member in &contents.members {
        if checksums {
            // `apk` takes an entry without a name for the end of the archive, and the library's own function for these records gives them none.
            let field = format!(" APK-TOOLS.checksum.SHA1={}\n", digest::hex(&Sha1::digest(&member.content)));
            // A record starts with its own length, which has two digits here.
            let record = format!("{}{field}", field.len() + 2);
            let mut header = header(record.len(), 0o644, contents.time)?;
            header.set_entry_type(tar::EntryType::XHeader);
            archive.append_data(&mut header, "PaxHeaders/checksum", record.as_bytes())?;
        }
        let mut header = header(member.content.len(), member.mode, contents.time)?;
        archive.append_data(&mut header, format!("{prefix}{}", member.path), member.content.as_slice())?;
    }
    Ok(archive.into_inner()?)
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut writer = GzBuilder::new().write(Vec::new(), Compression::best());
    writer.write_all(bytes)?;
    Ok(writer.finish()?)
}

/// Lines of `name`, a separator and a value, without those that have no value.
fn fields(separator: &str, fields: &[(&str, String)]) -> String {
    fields.iter().filter(|(_, value)| !value.is_empty()).map(|(name, value)| format!("{name}{separator}{value}\n")).collect()
}

/// A Debian package: an `ar` archive of a version, the control files and the data.
fn deb(contents: &Contents) -> Result<Vec<u8>> {
    let control = fields(
        ": ",
        &[
            ("Package", contents.name.clone()),
            ("Version", tilde(&contents.version)),
            ("Architecture", contents.arch.to_owned()),
            ("Maintainer", contents.maintainer.clone()),
            ("Installed-Size", contents.installed_size().div_ceil(1024).to_string()),
            ("Depends", contents.depends.join(", ")),
            ("Section", "utils".to_owned()),
            ("Priority", "optional".to_owned()),
            ("Homepage", contents.homepage.clone()),
            ("Description", contents.summary.clone()),
        ],
    );
    let mut files = vec![("control", control, 0o644)];
    let configs: String = contents.members.iter().filter(|member| member.config).map(|member| format!("/{}\n", member.path)).collect();
    files.extend((!configs.is_empty()).then_some(("conffiles", configs, 0o644)));
    files.extend(contents.post_install.clone().map(|script| ("postinst", script, 0o755)));
    files.extend(contents.pre_remove.clone().map(|script| ("prerm", script, 0o755)));
    let members = [
        ("debian-binary", b"2.0\n".to_vec()),
        ("control.tar.gz", gzip(&small_tar("./", &files, contents.time)?)?),
        ("data.tar.gz", gzip(&data_tar(contents, "./", false)?)?),
    ];
    let mut package = b"!<arch>\n".to_vec();
    for (name, content) in members {
        writeln!(package, "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`", contents.time, 0, 0, "100644", content.len())?;
        package.extend(&content);
        if content.len() % 2 == 1 {
            package.push(b'\n');
        }
    }
    Ok(package)
}

/// An Alpine package: two compressed tar files one after the other, the first with the description and the scripts. It is not signed, so `apk add` needs `--allow-untrusted`.
fn apk(contents: &Contents) -> Result<Vec<u8>> {
    let data = gzip(&data_tar(contents, "", true)?)?;
    let mut lines = vec![
        ("pkgname", contents.name.clone()),
        ("pkgver", alpine(&contents.version)),
        ("pkgdesc", contents.summary.clone()),
        ("url", contents.homepage.clone()),
        ("builddate", contents.time.to_string()),
        ("packager", contents.maintainer.clone()),
        ("size", contents.installed_size().to_string()),
        ("arch", contents.machine.to_owned()),
        ("license", contents.license.clone()),
    ];
    lines.extend(contents.depends.iter().map(|name| ("depend", name.clone())));
    lines.extend(contents.members.iter().filter(|member| member.config).map(|member| ("backup", member.path.clone())));
    lines.push(("datahash", digest::of(data.as_slice())?));
    let mut files = vec![(".PKGINFO", fields(" = ", &lines), 0o644)];
    files.extend(contents.post_install.clone().map(|script| (".post-install", script, 0o755)));
    files.extend(contents.pre_remove.clone().map(|script| (".pre-deinstall", script, 0o755)));
    let mut control = small_tar("", &files, contents.time)?;
    // The two empty blocks that end a tar file would end the package here, before its data.
    let end = control.len().checked_sub(1024).context("the control file is empty")?;
    ensure!(control.get(end..).is_some_and(|end| end.iter().all(|byte| *byte == 0)), "the control file does not end with empty blocks");
    control.truncate(end);
    Ok([gzip(&control)?, data].concat())
}

fn rpm(contents: &Contents) -> Result<Vec<u8>> {
    let mut package =
        rpm::PackageBuilder::new(&contents.name, &tilde(&contents.version), &contents.license, contents.machine, &contents.summary);
    let time = u32::try_from(contents.time)?;
    let settings = rpm::BuildConfig::default().compression(rpm::CompressionType::Gzip).source_date(time);
    package.using_config(settings).release("1").url(&contents.homepage).packager(&contents.maintainer).description(&contents.summary);
    // The name of the machine that built it would make every build different.
    package.build_host("localhost");
    for member in &contents.members {
        let mut options = rpm::FileOptions::new(format!("/{}", member.path)).permissions(u16::try_from(member.mode)?);
        if member.config {
            options = options.config().noreplace();
        }
        package.with_file_contents(member.content.clone(), options)?;
    }
    for name in &contents.depends {
        package.requires(rpm::Dependency::any(name));
    }
    if let Some(script) = &contents.post_install {
        package.post_install_script(script.as_str());
    }
    if let Some(script) = &contents.pre_remove {
        package.pre_uninstall_script(script.as_str());
    }
    let mut bytes = Vec::new();
    package.build().and_then(|package| package.write(&mut bytes)).map_err(|error| anyhow!("the RPM package cannot be made: {error}"))?;
    Ok(bytes)
}

/// Writes a package of every format with made-up contents, for the test that installs them.
///
/// # Errors
///
/// Fails when a package cannot be written.
#[cfg(test)]
fn samples(directory: &Path) -> Result<()> {
    let member = |path: &str, text: &str, mode, config| Member { path: path.to_owned(), content: text.into(), mode, config };
    let contents = Contents {
        name: "sample".to_owned(),
        version: Version::new(1, 2, 3),
        summary: "A sample".to_owned(),
        license: "MIT".to_owned(),
        homepage: "https://example.com".to_owned(),
        maintainer: "A Person <person@example.com>".to_owned(),
        depends: Vec::new(),
        arch: "amd64",
        machine: "x86_64",
        members: vec![
            member("etc/sample/sample.conf", "a=1\n", 0o644, true),
            member("usr/bin/sample", "#!/bin/sh\necho sample runs\n", 0o755, false),
        ],
        post_install: Some("#!/bin/sh\necho installed > /var/sample-installed\n".to_owned()),
        pre_remove: None,
        time: 1_700_000_000,
    };
    for (format, name) in [(LinuxFormat::Deb, "sample.deb"), (LinuxFormat::Rpm, "sample.rpm"), (LinuxFormat::Apk, "sample.apk")] {
        write(format, &contents, &directory.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_prerelease_sorts_before_its_release_in_every_format() {
        let version = Version::parse("1.2.0-rc.1+b-2").unwrap();
        assert_eq!((tilde(&version).as_str(), alpine(&version).as_str()), ("1.2.0~rc.1+b.2", "1.2.0_rc1-r0"));
        assert_eq!(alpine(&Version::parse("1.0.0-next.4").unwrap()), "1.0.0_pre4-r0");
        assert_eq!((tilde(&Version::new(1, 0, 0)).as_str(), alpine(&Version::new(1, 0, 0)).as_str()), ("1.0.0", "1.0.0-r0"));
    }

    #[test]
    #[ignore = "needs Docker, which only Linux runners have"]
    fn each_distribution_installs_and_runs_its_package() {
        let directory = tempfile::tempdir().unwrap();
        samples(directory.path()).unwrap();
        for (image, install) in [
            ("debian:stable-slim", "dpkg -i /p/sample.deb && dpkg -s sample | grep 'Version: 1.2.3'"),
            // Newer versions of RPM refuse a package without a signature unless they are told that it has none.
            ("fedora:latest", "rpm -i --nosignature /p/sample.rpm && rpm -V sample && rpm -q sample | grep sample-1.2.3-1.x86_64"),
            ("alpine:latest", "apk add --allow-untrusted /p/sample.apk && apk info -v | grep sample-1.2.3-r0"),
        ] {
            let script = format!(
                "set -e; {install}; sample | grep 'sample runs'; grep a=1 /etc/sample/sample.conf; grep installed /var/sample-installed"
            );
            let mount = format!("{}:/p:ro", directory.path().display());
            let output = Command::new("docker").args(["run", "--rm", "--volume", &mount, image, "sh", "-c", &script]).output().unwrap();
            assert!(
                output.status.success(),
                "{image}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
