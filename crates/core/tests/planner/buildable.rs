//! Installers, lists of components, signatures and images, over a plan.

use crate::support::Fixture;
use sendforth_core::build::Prepared;
use sendforth_core::buildable::obstacles;
use sendforth_core::channel::{Track, TrackKind};
use sendforth_core::config::ForgeKind;
use sendforth_core::image::PreparedImage;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;

const GUID: &str = "6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f";

fn fixture() -> Fixture {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='A demo.'\nlicense='MIT'";
    Fixture::new(&[("Cargo.toml", manifest), ("a.plist", ""), ("Dockerfile", "")]).tag(&["v1.0.0"])
}

fn planned(config: &str) -> Plan {
    fixture().touch("feat: x", "src/main.rs").plan(config)
}

/// What is wrong with a configuration, as one text.
fn wrong(config: &str) -> String {
    let fixture = fixture().touch("feat: x", "src/main.rs");
    let found = obstacles(&fixture.repository().files, &fixture.plan(config));
    found.into_iter().map(|found| format!("{}: {}\n", found.file, found.problem)).collect()
}

#[test]
fn installers_and_lists_are_among_the_files_that_a_release_waits_for() {
    let plan = planned(&format!(
        "[release]\nchecksums = 'both'\n[build.demo]\ntargets = ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-musl']\nsbom = ['spdx', 'cyclonedx']\n[build.demo.macos]\nformats = ['pkg', 'dmg']\nidentifier = 'com.example.demo'\n[build.demo.windows.msi]\nupgrade_code = '{GUID}'\nmanufacturer = 'Example'\n"
    ));
    let assets = |target: &str| {
        let names = Prepared::new(&plan, "demo", target).unwrap().assets();
        let stem = format!("demo-v1.1.0-{target}");
        let (sums, files): (Vec<String>, Vec<String>) = names.into_iter().partition(|name| name.ends_with(".sha256"));
        assert_eq!(sums, files.iter().map(|name| format!("{name}.sha256")).collect::<Vec<_>>());
        files.iter().map(|name| name.strip_prefix(&stem).unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(assets("aarch64-apple-darwin"), [".tar.gz", ".pkg", ".dmg", ".spdx.json", ".cdx.json"]);
    assert_eq!(assets("x86_64-pc-windows-msvc"), [".zip", ".msi", ".spdx.json", ".cdx.json"]);
    assert_eq!(assets("x86_64-unknown-linux-musl"), [".tar.gz", ".spdx.json", ".cdx.json"]);
}

#[test]
fn what_would_stop_a_build_is_found_before_it_starts() {
    let build = |rest: &str| wrong(&format!("[build.demo]\ntargets = ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc']\n{rest}"));
    assert_eq!(build(""), "");
    assert_eq!(build("[build.demo.macos]\nsignature = 'ad-hoc'\nentitlements = {demo = 'a.plist'}\n"), "");
    for (rest, expected) in [
        ("[build.demo.macos]\nformats = ['pkg']\n", "needs `macos.identifier`"),
        ("[build.demo.macos]\nnotarise = true\n", "Apple notarises only what is signed"),
        ("[build.demo.macos]\nentitlements = {demo = 'a.plist'}\n", "entitlements are part of a signature"),
        ("[build.demo.macos]\nsignature = 'ad-hoc'\nentitlements = {other = 'a.plist'}\n", "names `other`"),
        ("[build.demo.macos]\nsignature = 'ad-hoc'\nentitlements = {demo = 'b.plist'}\n", "b.plist is not in the repository"),
        ("[build.demo.macos]\ninstall_location = 'bin'\n", "does not start with /"),
        ("kind = 'command'\nrun = ['true']\nsbom = ['spdx']\n", "needs a build of the kind `cargo`, `go` or `maturin`"),
        ("kind = 'maturin'\n[build.demo.macos]\n", "makes none"),
    ] {
        assert!(build(rest).contains(expected), "{rest}: {}", build(rest));
    }
    let msi = format!("[build.demo.windows.msi]\nupgrade_code = '{GUID}'\nmanufacturer = 'E'\n");
    let on =
        |target: &str, rest: &str| wrong(&format!("[build.demo]\ntargets = [{{target = '{target}', runner = 'ubuntu-24.04'}}]\n{rest}"));
    assert!(on("x86_64-pc-windows-msvc", &msi).contains("use a Windows runner"));
    assert!(on("aarch64-apple-darwin", "[build.demo.macos]\nsignature = 'ad-hoc'\n").contains("use a macOS runner"));
    let large = format!("[versioning]\nfirst_release = 'manifest'\n[build.demo]\ntargets = ['x86_64-pc-windows-msvc']\n{msi}");
    let fixture =
        Fixture::new(&[("Cargo.toml", "[package]\nname='demo'\nversion='2026.1.0'")]).tag(&["v2026.1.0"]).touch("feat: x", "a.rs");
    assert!(obstacles(&fixture.repository().files, &fixture.plan(&large))[0].problem.contains("cannot hold the version 2026.2.0"));
    assert!(wrong("[sign.sigstore]\nlog = false\n").contains("worth nothing without the log"));
    assert!(wrong("[sign.services]\nfulcio = 'https://example.com'\n").contains("needs `rekor` or `timestamp`"));
    let jpackage = |first: &str| {
        format!(
            "[versioning]\nfirst_release = '{first}'\n[build.demo]\nkind = 'jpackage'\ntargets = ['aarch64-apple-darwin']\njvm = {{jar = 'lib/demo.jar', main_class = 'demo.Main'}}\n"
        )
    };
    let zero = Fixture::new(&[("Cargo.toml", "[package]\nname='demo'\nversion='0.1.0'")]).touch("feat: x", "a.rs");
    assert!(
        obstacles(&zero.repository().files, &zero.plan(&jpackage("0.1.0")))
            .iter()
            .any(|obstacle| obstacle.problem.contains("jpackage on macOS cannot hold the version 0.1.0"))
    );
    assert!(
        !obstacles(&zero.repository().files, &zero.plan(&jpackage("1.0.0")))
            .iter()
            .any(|obstacle| obstacle.problem.contains("jpackage on macOS"))
    );
}

const IMAGE: &str = "[build.demo]\ntargets = ['x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl', 'x86_64-unknown-linux-gnu', 'aarch64-apple-darwin']\n[images.demo]\nnames = ['ghcr.io/{repository}']\n";

#[test]
fn an_image_that_could_not_run_is_found_before_it_is_made() {
    assert!(wrong(IMAGE).contains("several Linux targets for amd64"));
    let with = |rest: &str| wrong(&format!("{IMAGE}{rest}"));
    assert_eq!(with("targets = ['x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl']\n"), "");
    assert!(with("targets = ['x86_64-unknown-linux-gnu']\n").contains("needs a C library"));
    assert_eq!(with("targets = ['x86_64-unknown-linux-gnu']\nbase = 'debian:stable-slim'\n"), "");
    assert_eq!(with("targets = ['x86_64-unknown-linux-gnu']\ndockerfile = 'Dockerfile'\narguments = {A = '{version}'}\n"), "");
    let one = "targets = ['x86_64-unknown-linux-musl']\n";
    for (rest, expected) in [
        ("targets = ['x86_64-unknown-freebsd']\n".to_owned(), "is not a target of its build"),
        (format!("{one}tags = ['{{nmae}}']\n"), "{nmae}"),
        (format!("{one}arguments = {{A = 'b'}}\n"), "are for your own `dockerfile`"),
        (format!("{one}dockerfile = 'Other'\n"), "Other is not in the repository"),
        ("build = 'other'\n".to_owned(), "is not under `build`"),
    ] {
        assert!(with(&rest).contains(expected), "{rest}: {}", with(&rest));
    }
}

#[test]
fn an_image_has_the_versions_tags_and_a_prerelease_moves_none() {
    let config = format!(
        "{IMAGE}targets = ['x86_64-unknown-linux-musl']\ntags = ['latest', '{{major}}.{{minor}}', 'v{{version}}']\nlabels = {{team = '{{name}}'}}\n"
    );
    let plan = planned(&config);
    let images = PreparedImage::all(&plan).unwrap();
    let tags = |image: &PreparedImage<'_>| image.tags().unwrap().into_iter().map(|tag| (tag.name, tag.fixed)).collect::<Vec<_>>();
    assert_eq!(tags(&images[0]), [("v1.1.0".to_owned(), true), ("latest".to_owned(), false), ("1.1".to_owned(), false)]);
    assert_eq!(images[0].names().unwrap(), ["ghcr.io/demo"]);
    let labels = images[0].labels().unwrap();
    assert_eq!(labels["org.opencontainers.image.revision"], plan.head);
    assert_eq!((labels["org.opencontainers.image.created"].as_str(), labels["team"].as_str()), ("1970-01-01T00:00:00Z", "demo"));
    for (kind, channel, moving) in [
        (TrackKind::Release, "latest", vec!["latest", "1.1"]),
        (TrackKind::Maintenance, "1.x", vec!["1.1"]),
        (TrackKind::Release, "next", Vec::new()),
    ] {
        let mut other = plan.clone();
        other.track = Some(Track { kind, channel: channel.to_owned(), prerelease: None });
        let found = tags(&PreparedImage::all(&other).unwrap()[0]);
        let found: Vec<&str> = found.iter().filter(|(_, fixed)| !fixed).map(|(name, _)| name.as_str()).collect();
        assert_eq!(found, moving, "{channel}");
    }
    let nightly = plan.clone().between_releases(Purpose::Nightly).unwrap();
    assert_eq!(
        tags(&PreparedImage::all(&nightly).unwrap()[0]),
        [("v1.1.0-nightly.19700101.g0000000".to_owned(), true), ("nightly".to_owned(), false)]
    );
    let mut early = plan.clone();
    early.releases[0].version = "2.0.0-rc.1+b".parse().unwrap();
    assert_eq!(tags(&PreparedImage::all(&early).unwrap()[0]), [("v2.0.0-rc.1-b".to_owned(), true)]);
}

#[test]
fn only_github_keeps_attestations() {
    let mut plan = planned("[sign]\nattestations = true\n");
    assert!(obstacles(&fixture().repository().files, &plan).is_empty());
    plan.forge = ForgeKind::Gitlab;
    assert!(obstacles(&fixture().repository().files, &plan)[0].problem.contains("only GitHub"));
}

#[test]
fn a_signature_is_told_from_the_file_it_signs() {
    let sign = planned("[sign]\nminisign = true\n[sign.sigstore]\n[sign.gpg]\narmor = false\n").config.sign;
    assert_eq!(sign.extensions(), [".sigstore.json", ".sig", ".minisig"]);
    assert_eq!((sign.signed("a.tar.gz.sig"), sign.signed("a.tar.gz"), sign.signed("a.asc")), (Some("a.tar.gz"), None, None));
}
