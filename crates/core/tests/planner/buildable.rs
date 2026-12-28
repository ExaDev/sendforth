//! Installers and lists of components, over a plan.

use crate::support::Fixture;
use sendforth_core::build::Prepared;
use sendforth_core::buildable::obstacles;
use sendforth_core::plan::Plan;

const GUID: &str = "6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f";

fn fixture() -> Fixture {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='A demo.'\nlicense='MIT'";
    Fixture::new(&[("Cargo.toml", manifest), ("a.plist", "")]).tag(&["v1.0.0"])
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
}
