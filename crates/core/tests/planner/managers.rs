//! The files of the package managers besides Homebrew and Scoop, over a plan.

use crate::support::Fixture;
use sendforth_core::config::ForgeKind;
use sendforth_core::filter::globs;
use sendforth_core::plan::Plan;
use sendforth_core::tap::{Asset, Destination, File, MANAGERS, Proposal, assumed_assets, deliveries, own_files};
use serde_json::{Value, json};

const BUILD: &str = r#"
[build.demo]
targets = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-musl", "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"]
binaries = ["demo", "democtl"]
[build.demo.archive]
files = ["LICENSE"]
"#;

fn planned(taps: &str) -> Plan {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='Links machines.'\nlicense='MIT OR Apache-2.0'";
    Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs").plan(&format!("{BUILD}{taps}"))
}

/// The digest of every asset in these tests.
fn digest() -> String {
    "ab".repeat(32)
}

fn try_deliver(taps: &str) -> Result<Vec<Destination>, String> {
    let plan = planned(taps);
    let assets = |tag: &str| {
        let assumed = assumed_assets(&plan, tag).unwrap();
        assumed
            .into_iter()
            .map(|asset| Asset { url: format!("https://example.com/{tag}/{}", asset.name), sha256: digest(), size: 7, ..asset })
            .collect()
    };
    Ok(deliveries(&plan, &assets).map_err(|error| error.to_string())?.into_iter().map(|delivery| delivery.to).collect())
}

fn delivered(taps: &str) -> Destination {
    let mut all = try_deliver(taps).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

fn committed(taps: &str) -> Vec<File> {
    if let Destination::Repository { files, .. } = delivered(taps) { files } else { panic!("no files for a repository") }
}

fn paths(files: &[File]) -> Vec<&str> {
    files.iter().map(|file| file.path.as_str()).collect()
}

fn yaml(file: &File) -> Value {
    serde_saphyr::from_str(&file.text).unwrap_or_else(|error| panic!("{error}: {}", file.text))
}

#[test]
fn every_package_manager_of_the_configuration_is_known_by_its_name() {
    let every: String = MANAGERS.iter().map(|name| format!("[taps.{name}.demo]\n")).collect();
    let taps = toml::from_str::<sendforth_core::config::Config>(&every).unwrap().taps;
    let Value::Object(fields) = serde_json::to_value(&taps).unwrap() else { panic!("no table") };
    let mut names: Vec<&str> = MANAGERS.to_vec();
    names.sort_unstable();
    assert_eq!(fields.keys().map(String::as_str).collect::<Vec<_>>(), names);
}

#[test]
fn a_winget_package_is_three_manifests_in_a_directory_of_its_version() {
    let taps = "[taps.winget.demo]\nid = 'Example.Demo'\nminimum_os_version = '10.0.17763.0'\ninstallation_notes = 'Sign in first.'\ntags = ['net']\ndependencies = ['Git.Git']\n[taps.winget.demo.listing]\nrepository = 'me/winget-pkgs'\n[taps.winget.demo.listing.pull_request]\nrepository = 'microsoft/winget-pkgs'\n";
    let Destination::Repository { repository, proposal, files } = delivered(taps) else { panic!("no files for a repository") };
    let directory = "manifests/e/Example/Demo/1.1.0";
    let names = ["Example.Demo.yaml", "Example.Demo.installer.yaml", "Example.Demo.locale.en-US.yaml"];
    assert_eq!(paths(&files), names.map(|name| format!("{directory}/{name}")));
    let expected = Proposal {
        repository: "microsoft/winget-pkgs".to_owned(),
        base: None,
        title: "New version: Example.Demo version 1.1.0".to_owned(),
        body: "https://example.com/demo/releases/tag/v1.1.0".to_owned(),
        draft: false,
    };
    assert_eq!((repository.as_deref(), proposal), (Some("me/winget-pkgs"), Some(expected)));
    let installer = yaml(&files[1]);
    let arm = &installer["Installers"][0];
    assert_eq!((&arm["InstallerType"], &arm["NestedInstallerType"]), (&json!("zip"), &json!("portable")));
    assert_eq!((&arm["Architecture"], &arm["InstallerSha256"]), (&json!("arm64"), &json!(digest().to_uppercase())));
    let nested = json!({"RelativeFilePath": "demo-v1.1.0-aarch64-pc-windows-msvc\\demo.exe", "PortableCommandAlias": "demo"});
    assert_eq!(arm["NestedInstallerFiles"][0], nested);
    assert_eq!(installer["Dependencies"]["PackageDependencies"][0]["PackageIdentifier"], "Git.Git");
    assert_eq!(installer["MinimumOSVersion"], "10.0.17763.0");
    let locale = yaml(&files[2]);
    assert_eq!(locale["InstallationNotes"], "Sign in first.");
    assert_eq!(
        (&locale["Publisher"], &locale["ShortDescription"], &locale["Tags"]),
        (&json!("Example"), &json!("Links machines"), &json!(["net"]))
    );
    assert!(try_deliver("[taps.winget.demo]").unwrap_err().contains("taps.winget.demo: set `id`"));
}

#[test]
fn a_winget_package_has_the_windows_installer_before_the_archive() {
    let msi = "[build.demo.windows.msi]\nupgrade_code = '6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f'\nmanufacturer = 'Example'\n";
    let installers = |more: &str| {
        let taps = format!("[taps.winget.demo]\nid = 'Example.Demo'\n{msi}{more}");
        let Destination::Repository { files, .. } = delivered(&taps) else { panic!("no files for a repository") };
        yaml(&files[1])["Installers"].as_array().unwrap().clone()
    };
    let both = installers("name = 'The Demo'\n");
    let kinds: Vec<_> =
        both.iter().map(|installer| (installer["InstallerType"].as_str().unwrap(), installer["Architecture"].as_str().unwrap())).collect();
    assert_eq!(kinds, [("wix", "arm64"), ("wix", "x64"), ("zip", "arm64"), ("zip", "x64")]);
    let known = json!([{"DisplayName": "The Demo", "Publisher": "Example", "UpgradeCode": "{6F1F3C3E-8D0A-4D2A-9D3B-5A9A1C4D7E2F}"}]);
    assert_eq!((&both[0]["AppsAndFeaturesEntries"], &both[0]["Scope"]), (&known, &json!("machine")));
    assert!(both[1]["InstallerUrl"].as_str().unwrap().ends_with("/demo-v1.1.0-x86_64-pc-windows-msvc.msi"));
    // What a repository's own source calls the application is not known.
    let own = installers("source = 'demo.wxs'\n");
    assert_eq!(own[0]["AppsAndFeaturesEntries"], json!([{"UpgradeCode": "{6F1F3C3E-8D0A-4D2A-9D3B-5A9A1C4D7E2F}"}]));
}

#[test]
fn only_a_repository_on_github_proposes_its_files() {
    let taps = "[taps.krew.demo.listing]\nrepository = 'me/krew-index'\n[taps.krew.demo.listing.pull_request]\nrepository = 'kubernetes-sigs/krew-index'";
    let mut plan = planned(taps);
    let problem = |plan: &Plan| deliveries(plan, &|tag| assumed_assets(plan, tag).unwrap()).err().map(|error| error.to_string());
    assert_eq!(problem(&plan), None);
    plan.forge = ForgeKind::Gitlab;
    assert!(problem(&plan).unwrap().contains("only a repository on GitHub can propose files"));
}

#[test]
fn a_pull_request_comes_only_from_a_named_fork() {
    let error = try_deliver("[taps.krew.demo.listing.pull_request]\nrepository = 'kubernetes-sigs/krew-index'").unwrap_err();
    assert!(error.contains("set `listing.repository` to your fork"), "{error}");
}

#[test]
fn a_chocolatey_package_downloads_the_archive_of_the_release() {
    let taps = "[taps.chocolatey.demo]\nauthors = ['A & B']\ndocs_url = 'https://example.com/docs'\nlicense_url = 'https://example.com/l'\nrequire_license_acceptance = true\ndependencies = [{id = 'git', version = '2.0'}]";
    let Destination::Chocolatey { source, id, files } = delivered(taps) else { panic!("no package") };
    assert_eq!((source.as_str(), id.as_str()), ("https://push.chocolatey.org", "demo"));
    assert_eq!(paths(&files), ["[Content_Types].xml", "_rels/.rels", "demo.nuspec", "tools/chocolateyInstall.ps1"]);
    for part in [
        "<version>1.1.0</version>",
        "<docsUrl>https://example.com/docs</docsUrl>",
        "<requireLicenseAcceptance>true</requireLicenseAcceptance>",
        "<authors>A &amp; B</authors>",
        "<dependency id=\"git\" version=\"2.0\"/>",
    ] {
        assert!(files[2].text.contains(part), "{part}: {}", files[2].text);
    }
    let script = &files[3].text;
    assert!(script.contains("Url64bit = 'https://example.com/v1.1.0/demo-v1.1.0-x86_64-pc-windows-msvc.zip'"), "{script}");
    assert!(script.contains(&format!("Checksum64 = '{}'", digest())), "{script}");
}

#[test]
fn a_listing_cannot_send_a_stores_package_to_a_repository() {
    let error = try_deliver("[taps.chocolatey.demo]\nauthors = ['A']\nlisting = {repository = 'o/choco'}").unwrap_err();
    assert!(error.contains("it goes to no repository"), "{error}");
}

#[test]
fn an_arch_package_has_an_archive_for_each_machine() {
    let taps = "[taps.aur.demo-bin]\nmaintainers = ['A <a at example.com>']\noptional_depends = [\"git: for the 'x' command\"]";
    let Destination::Aur { address, files } = delivered(taps) else { panic!("no package") };
    assert_eq!(address, "ssh://aur@aur.archlinux.org/demo-bin.git");
    assert_eq!(paths(&files), ["PKGBUILD", ".SRCINFO"]);
    let expected = "\
# Maintainer: A <a at example.com>
pkgname='demo-bin'
pkgdesc='Links machines'
pkgver='1.1.0'
pkgrel=1
url='https://example.com/demo'
arch=('aarch64' 'x86_64')
license=('MIT OR Apache-2.0')
depends=('glibc' 'gcc-libs')
optdepends=('git: for the '\\''x'\\'' command')
provides=('demo')
conflicts=('demo')
source_aarch64=('https://example.com/v1.1.0/demo-v1.1.0-aarch64-unknown-linux-musl.tar.gz')
sha256sums_aarch64=('HASH')
source_x86_64=('https://example.com/v1.1.0/demo-v1.1.0-x86_64-unknown-linux-gnu.tar.gz')
sha256sums_x86_64=('HASH')

package() {
    local directory
    case \"${CARCH}\" in
        aarch64) directory='demo-v1.1.0-aarch64-unknown-linux-musl' ;;
        x86_64) directory='demo-v1.1.0-x86_64-unknown-linux-gnu' ;;
    esac
    install -Dm755 \"${srcdir}/${directory}\"/'demo' \"${pkgdir}\"'/usr/bin/demo'
    install -Dm755 \"${srcdir}/${directory}\"/'democtl' \"${pkgdir}\"'/usr/bin/democtl'
    install -Dm644 \"${srcdir}/${directory}\"/'LICENSE' \"${pkgdir}\"'/usr/share/licenses/demo-bin/LICENSE'
}
";
    assert_eq!(files[0].text, expected.replace("HASH", &digest()));
    assert!(
        files[1].text.starts_with("pkgbase = demo-bin\n\tpkgdesc = Links machines\n\tpkgver = 1.1.0\n\tpkgrel = 1\n"),
        "{}",
        files[1].text
    );
    assert!(files[1].text.ends_with("\n\npkgname = demo-bin\n"), "{}", files[1].text);
    let elsewhere = committed("[taps.aur.demo-bin]\nlisting = {repository = 'o/packages'}");
    assert_eq!(paths(&elsewhere), ["demo-bin/PKGBUILD", "demo-bin/.SRCINFO"]);
}

#[test]
fn a_nix_package_picks_the_archive_of_its_system() {
    let files = committed("[taps.nix.demo]\ndepends_on = ['git']");
    assert_eq!(paths(&files), ["pkgs/demo/default.nix"]);
    let text = &files[0].text;
    assert!(text.starts_with("{\n  lib,\n  stdenv,\n  fetchurl,\n  autoPatchelfHook,\n  makeWrapper,\n  git,\n}:\n"), "{text}");
    for part in [
        "    aarch64-darwin = {\n      url = \"https://example.com/v1.1.0/demo-v1.1.0-aarch64-apple-darwin.tar.gz\";\n      hash = \"sha256-q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s=\";\n    };",
        "  version = \"1.1.0\";",
        "lib.optionals stdenv.hostPlatform.isLinux [ autoPatchelfHook ]",
        "license = map lib.getLicenseFromSpdxId [ \"MIT\" \"Apache-2.0\" ];",
        "mainProgram = \"demo\";",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(paths(&committed("[taps.nix.demo]\nby_name = true")), ["pkgs/by-name/de/demo/package.nix"]);
}

#[test]
fn a_flatpak_manifest_comes_with_what_software_centres_show() {
    let taps = "[taps.flatpak.demo]\nid = 'com.example.Demo'\npermissions = ['--share=network']";
    let files = committed(&format!("{taps}\nlisting = {{repository = 'flathub/com.example.Demo'}}"));
    assert_eq!(paths(&files), ["com.example.Demo.yml", "com.example.Demo.metainfo.xml"]);
    let manifest = yaml(&files[0]);
    assert_eq!((&manifest["command"], &manifest["finish-args"]), (&json!("demo"), &json!(["--share=network"])));
    assert!(manifest["runtime-version"].is_string(), "{manifest}");
    let sources = manifest["modules"][0]["sources"].as_array().unwrap();
    assert_eq!((&sources[0]["only-arches"], &sources[1]["only-arches"]), (&json!(["aarch64"]), &json!(["x86_64"])));
    assert!(files[1].text.contains("<component type=\"console-application\">") && files[1].text.contains("<binary>democtl</binary>"));
    assert_eq!(paths(&committed(taps))[0], "flatpak/com.example.Demo.yml");
}

#[test]
fn snaps_and_appimages_are_among_the_files_of_the_release() {
    let taps = "[taps.snap.demo]\nchannels = ['edge']\n[taps.appimage.demo]\n[taps.sdkman.demo]";
    let plan = planned(taps);
    let assets: Vec<String> = assumed_assets(&plan, "v1.1.0").unwrap().into_iter().map(|asset| asset.name).collect();
    for name in ["demo_1.1.0_amd64.snap", "demo_1.1.0_arm64.snap", "demo-1.1.0-x86_64.AppImage", "demo-1.1.0-aarch64.AppImage"] {
        assert!(assets.iter().any(|asset| asset == name), "{name}: {assets:?}");
    }
    let all = try_deliver(taps).unwrap();
    let Destination::Snap { name, channels, snaps, .. } = &all[0] else { panic!("{all:?}") };
    assert_eq!((name.as_str(), channels.as_slice(), snaps.len(), snaps[0].0), ("demo", &["edge".to_owned()][..], 2, "amd64"));
    assert_eq!(all[1], Destination::Attached);
    let Destination::Sdkman { candidate, tags, platforms, .. } = &all[2] else { panic!("{all:?}") };
    assert_eq!((candidate.as_str(), tags.as_slice()), ("demo", &["stable".to_owned(), "latest".to_owned()][..]));
    // SDKMAN knows no Windows on Arm.
    let names: Vec<&str> = platforms.iter().map(|(platform, _)| *platform).collect();
    assert_eq!(names, ["MAC_ARM64", "MAC_X64", "LINUX_X64", "LINUX_ARM64", "WINDOWS_X64"]);
}

#[test]
fn a_port_has_the_archive_of_each_processor() {
    let files = committed("[taps.macports.demo]\ncategory = 'net'\nmaintainers = ['openmaintainer']");
    assert_eq!(paths(&files), ["net/demo/Portfile"]);
    let text = &files[0].text;
    for part in [
        "PortSystem          1.0\n",
        "license             {MIT Apache-2}\n",
        "supported_archs     arm64 x86_64\n",
        "if {${configure.build_arch} eq \"arm64\"} {\n    master_sites        https://example.com/v1.1.0/\n    distname            demo-v1.1.0-aarch64-apple-darwin\n",
        &format!("    checksums           sha256 {} \\\n        size 7\n}}\n", digest()),
        "destroot {\n    xinstall -m 0755 ${worksrcpath}/demo ${destroot}${prefix}/bin/\n",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_kubectl_plugin_has_a_platform_for_each_archive() {
    let files = committed("[taps.krew.demo]\nshort_description = 'Links'\ncaveats = 'Be careful.'");
    assert_eq!(paths(&files), ["plugins/demo.yaml"]);
    let plugin = yaml(&files[0]);
    assert_eq!(
        (&plugin["apiVersion"], &plugin["spec"]["version"]),
        (&json!("krew.googlecontainertools.github.com/v1alpha2"), &json!("v1.1.0"))
    );
    let platforms = plugin["spec"]["platforms"].as_array().unwrap();
    assert_eq!(platforms.len(), 6);
    assert_eq!(platforms[0]["selector"]["matchLabels"], json!({"os": "darwin", "arch": "arm64"}));
    assert_eq!(platforms[5]["bin"], "demo-v1.1.0-x86_64-pc-windows-msvc/demo.exe");
}

#[test]
fn a_program_of_one_target_is_installed_only_where_it_is() {
    let build =
        "[build.demo]\ntargets = ['aarch64-apple-darwin', {target = 'x86_64-unknown-linux-musl', binaries = ['demo', 'demo-gui']}]\n";
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='d'\nlicense='MIT'";
    let taps = "[taps.nix.demo]\n[taps.asdf.demo.listing]\nrepository = 'o/asdf-demo'\n";
    let plan = Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "a.rs").plan(&format!("{build}{taps}"));
    let texts: String = deliveries(&plan, &|tag| assumed_assets(&plan, tag).unwrap())
        .unwrap()
        .into_iter()
        .flat_map(
            |delivery| if let Destination::Repository { files, .. } = delivery.to { files } else { panic!("no files for a repository") },
        )
        .map(|file| file.text)
        .collect();
    for part in [
        "\\ninstall -Dm755 */demo -t $out/bin\\n[ ! -e */demo-gui ] || install -Dm755 */demo-gui -t $out/bin\\n",
        "cp \"${ASDF_DOWNLOAD_PATH}\"/'demo' \"${ASDF_INSTALL_PATH}/bin/\"\nif [ -e \"${ASDF_DOWNLOAD_PATH}\"/'demo-gui' ]; then\n    cp ",
    ] {
        assert!(texts.contains(part), "{part}: {texts}");
    }
}

#[test]
fn an_asdf_plugin_installs_any_version() {
    let files = committed("[taps.asdf.demo]\nlisting = {repository = 'o/asdf-demo'}");
    assert_eq!(paths(&files), ["bin/list-all", "bin/download", "bin/install"]);
    assert!(files.iter().all(|file| file.executable && file.text.starts_with("#!/usr/bin/env bash\nset -euo pipefail\n")));
    assert!(!files[1].text.contains("1.1.0"), "{}", files[1].text);
    let linux = "Linux-x86_64) url='https://example.com/v'\"${ASDF_INSTALL_VERSION}\"'/demo-v'\"${ASDF_INSTALL_VERSION}\"'-x86_64-unknown-linux-gnu.tar.gz' ;;";
    assert!(files[1].text.contains(linux), "{}", files[1].text);
    assert!(try_deliver("[taps.asdf.demo]").unwrap_err().contains("set `listing.repository`"));
}

#[test]
fn a_jbang_alias_runs_an_asset_or_coordinates() {
    let files = committed("[taps.jbang.demo]\nscript = '{name}-{version}.jar'\njava_version = '17+'");
    let expected = json!({"aliases": {"demo": {"script-ref": "https://example.com/v1.1.0/demo-1.1.0.jar", "description": "Links machines", "java": "17+"}}});
    assert_eq!((files[0].path.as_str(), files[0].merged), ("jbang-catalog.json", true));
    assert_eq!(serde_json::from_str::<Value>(&files[0].text).unwrap(), expected);
    let named = committed("[taps.jbang.demo]\nscript = 'com.example:demo:{version}'");
    assert!(named[0].text.contains("\"com.example:demo:1.1.0\""));
}

#[test]
fn a_gofish_food_links_each_program() {
    let files = committed("[taps.gofish.demo]");
    assert_eq!(paths(&files), ["Food/demo.lua"]);
    let text = &files[0].text;
    assert!(text.starts_with("food = {\n    name = \"demo\",\n"), "{text}");
    assert!(text.contains("installpath = \"bin\\\\democtl.exe\","), "{text}");
}

#[test]
fn the_files_kept_in_this_repository_are_its_own_in_every_version() {
    let taps = "[taps.winget.demo]\nid = 'Example.Demo'\n[taps.krew.demo]\n[taps.chocolatey.demo]\nauthors = ['A']\n[taps.aur.demo-bin]\n[taps.nix.demo.listing]\ndirectory = 'nix'\n[taps.formula.demo.listing]\nrepository = 'o/tap'\n";
    let own = own_files(&planned(taps).config.taps);
    let own = globs(own.iter().map(String::as_str)).unwrap();
    for path in ["manifests/e/Example/Demo/0.9.0/Example.Demo.yaml", "plugins/demo.yaml", "nix/default.nix"] {
        assert!(own.is_match(path), "{path}");
    }
    for path in ["src/main.rs", "PKGBUILD", "Formula/demo.rb", "plugins/other.yaml"] {
        assert!(!own.is_match(path), "{path}");
    }
}
