//! The wheels for Python.

use crate::DESCRIPTION;
use anyhow::{Context as _, Result, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sendforth_core::target::{Arch, Os, Target};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read as _, Write as _};

/// What the package's page on PyPI says.
const PAGE: &str = include_str!("python.md");

/// The version of glibc that the Linux libraries need, which is the one on the runner that builds them.
const GLIBC: &str = "2_35";

/// The files of a wheel by path.
type Files = BTreeMap<String, Vec<u8>>;

fn read(wheel: &[u8]) -> Result<Files> {
    let mut archive = zip::ZipArchive::new(Cursor::new(wheel))?;
    let mut files = Files::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        let mut content = Vec::new();
        file.read_to_end(&mut content)?;
        files.insert(file.name()?.into_owned(), content);
    }
    Ok(files)
}

/// The fields of `METADATA` that BoltFFI leaves out, and the page after them.
fn metadata(written: &str) -> String {
    let fields = [
        ("Summary", DESCRIPTION),
        ("Author", "ExaDev"),
        ("License-Expression", "MIT"),
        ("License-File", "LICENSE"),
        ("Project-URL", "Repository, https://github.com/ExaDev/sendforth"),
        ("Description-Content-Type", "text/markdown"),
    ];
    let mut text = written.trim_end().to_owned();
    for (name, value) in fields {
        text.extend(["\n", name, ": ", value]);
    }
    text.extend(["\n\n", PAGE]);
    text
}

/// The systems that a wheel for `target` works on, as its file name says it, for wheels that say `theirs`.
fn platform(target: &Target, theirs: &BTreeSet<&str>) -> Result<String> {
    let is_arm = target.arch == Arch::Arm64;
    match target.os {
        // The plain name says nothing about glibc, and PyPI refuses it.
        Os::Linux => Ok(format!("manylinux_{GLIBC}_{}", if is_arm { "aarch64" } else { "x86_64" })),
        Os::Windows => Ok(if is_arm { "win_arm64" } else { "win_amd64" }.to_owned()),
        // Each Python names the oldest macOS that it runs on itself. It also names both processors when it is made for both, which the library is not.
        Os::Macos => {
            let mut newest = if is_arm { (11, 0) } else { (10, 12) };
            for name in theirs {
                let version = name.strip_prefix("macosx_").and_then(|rest| {
                    let mut parts = rest.split('_').map(str::parse::<u32>);
                    Some((parts.next()?.ok()?, parts.next()?.ok()?))
                });
                newest = newest.max(version.with_context(|| format!("{name} names no version of macOS"))?);
            }
            Ok(format!("macosx_{}_{}_{}", newest.0, newest.1, if is_arm { "arm64" } else { "x86_64" }))
        }
    }
}

/// Makes one wheel, for every Python that `wheels` are for, out of wheels for `target` by file name. Returns its file name and its content.
///
/// The wheels hold the same program, and differ only in a small module that has the version of Python in its name. `license` is the text of the licence.
///
/// # Errors
///
/// Fails when there are no wheels, one is not a wheel, or they hold different files of one name.
pub fn merge(wheels: &BTreeMap<String, Vec<u8>>, target: &Target, license: &[u8]) -> Result<(String, Vec<u8>)> {
    let mut files = Files::new();
    let (mut packages, mut pythons, mut abis, mut platforms) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for (name, wheel) in wheels {
        let parts: Vec<&str> = name.strip_suffix(".whl").unwrap_or_default().split('-').collect();
        let [distribution, version, python, abi, theirs] = parts.as_slice() else { anyhow::bail!("{name} is not the name of a wheel") };
        packages.insert((*distribution, *version));
        pythons.insert(*python);
        abis.insert(*abi);
        platforms.insert(*theirs);
        let information = format!("{distribution}-{version}.dist-info");
        for (path, content) in read(wheel).with_context(|| format!("{name} cannot be read"))? {
            // Each says which wheel it is in, so both are written again below.
            if [format!("{information}/RECORD"), format!("{information}/WHEEL")].contains(&path) {
                continue;
            }
            let same = files.get(&path).is_none_or(|other| *other == content);
            ensure!(same, "{name} and another wheel hold a different {path}");
            files.insert(path, content);
        }
    }
    let (Some((distribution, version)), 1) = (packages.first(), packages.len()) else {
        anyhow::bail!("the wheels to merge are not all of one version")
    };
    let platform = platform(target, &platforms)?;

    let information = format!("{distribution}-{version}.dist-info");
    let described = files.get_mut(&format!("{information}/METADATA")).context("the wheels hold no METADATA")?;
    *described = metadata(std::str::from_utf8(described)?).into_bytes();
    files.insert(format!("{information}/licenses/LICENSE"), license.to_owned());
    let mut kind = "Wheel-Version: 1.0\nGenerator: sendforth\nRoot-Is-Purelib: false\n".to_owned();
    for python in &pythons {
        for abi in &abis {
            kind.extend(["Tag: ", python, "-", abi, "-", &platform, "\n"]);
        }
    }
    files.insert(format!("{information}/WHEEL"), kind.into_bytes());

    let record = format!("{information}/RECORD");
    let mut listed = String::new();
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (path, content) in &files {
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(content));
        listed.extend([path, ",sha256=", &digest, ",", &content.len().to_string(), "\n"]);
        archive.start_file(path, options)?;
        archive.write_all(content)?;
    }
    listed.extend([&record, ",,\n"]);
    archive.start_file(&record, options)?;
    archive.write_all(listed.as_bytes())?;
    let joined = |tags: BTreeSet<&str>| tags.into_iter().collect::<Vec<_>>().join(".");
    let name = format!("{distribution}-{version}-{}-{}-{platform}.whl", joined(pythons), joined(abis));
    Ok((name, archive.finish()?.into_inner()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "a failed step is a failed test")]
mod tests {
    use super::*;

    fn wheel(files: &[(&str, &str)]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, content) in files {
            archive.start_file(*path, zip::write::SimpleFileOptions::default()).unwrap();
            archive.write_all(content.as_bytes()).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    fn target(triple: &str) -> Target {
        Target::parse(triple).unwrap()
    }

    fn made(python: &str, program: &str) -> (String, Vec<u8>) {
        let module = format!("demo/_native.{python}.so");
        let files = [
            ("demo/library.so", program),
            (&module, python),
            ("demo-1.0.0.dist-info/METADATA", "Metadata-Version: 2.4\nName: demo\nVersion: 1.0.0\n"),
            ("demo-1.0.0.dist-info/WHEEL", python),
            ("demo-1.0.0.dist-info/RECORD", python),
        ];
        (format!("demo-1.0.0-{python}-{python}-linux_x86_64.whl"), wheel(&files))
    }

    #[test]
    fn one_wheel_serves_every_python_of_its_platform() {
        let wheels = BTreeMap::from([made("cp311", "program"), made("cp312", "program")]);
        let (name, content) = merge(&wheels, &target("x86_64-unknown-linux-gnu"), b"MIT").unwrap();
        assert_eq!(name, "demo-1.0.0-cp311.cp312-cp311.cp312-manylinux_2_35_x86_64.whl");
        let files = read(&content).unwrap();
        let text = |path: &str| String::from_utf8(files[path].clone()).unwrap();
        assert_eq!((text("demo/_native.cp311.so"), text("demo/_native.cp312.so")), ("cp311".to_owned(), "cp312".to_owned()));
        assert!(text("demo-1.0.0.dist-info/WHEEL").contains("\nTag: cp312-cp312-manylinux_2_35_x86_64\n"));
        assert!(text("demo-1.0.0.dist-info/METADATA").contains("\nVersion: 1.0.0\nSummary: "));
        let record = text("demo-1.0.0.dist-info/RECORD");
        assert!(record.contains("demo/_native.cp311.so,sha256="), "{record}");
        assert_eq!(record.lines().count(), files.len());
        // The name of the module says which Python it is for, so two that differ and share one cannot both be right.
        let different = BTreeMap::from([made("cp311", "program"), made("cp312", "another")]);
        assert!(merge(&different, &target("x86_64-pc-windows-msvc"), b"").unwrap_err().to_string().contains("different demo/library.so"));
        assert!(merge(&BTreeMap::new(), &target("x86_64-pc-windows-msvc"), b"").is_err());
    }

    #[test]
    fn a_wheel_names_the_one_processor_that_its_library_is_for() {
        let theirs = BTreeSet::from(["macosx_10_9_universal2", "macosx_10_15_universal2"]);
        let named = |triple: &str| platform(&target(triple), &theirs).unwrap();
        assert_eq!(named("x86_64-apple-darwin"), "macosx_10_15_x86_64");
        assert_eq!(named("aarch64-apple-darwin"), "macosx_11_0_arm64");
        assert_eq!(platform(&target("aarch64-apple-darwin"), &BTreeSet::from(["macosx_14_0_arm64"])).unwrap(), "macosx_14_0_arm64");
        assert!(platform(&target("aarch64-apple-darwin"), &BTreeSet::from(["linux_x86_64"])).is_err());
    }
}
