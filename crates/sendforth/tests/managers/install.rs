//! Each package manager installs the program from the files that were written for it.

use crate::{Built, run};
use std::process::Command;

/// Runs a script in a container that shares the network of this machine, where the server with the archives is, and that finds the written files in `/written`.
#[cfg(target_os = "linux")]
fn in_container(built: &Built, image: &str, script: &str) -> String {
    let mount = format!("{}:/written:ro", built.written().display());
    run(Command::new("docker").args(["run", "--rm", "--network", "host", "--volume", &mount, image, "sh", "-euc", script]))
}

#[cfg(target_os = "linux")]
fn shell(script: &str) -> String {
    run(Command::new("bash").args(["-euc", script]))
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Docker, which only Linux runners have"]
fn arch_linux_builds_and_installs_its_package() {
    let built = Built::new("[taps.aur.demo-bin]\nmaintainers = ['A <a@example.com>']\n");
    let script = "
        pacman -Sy --noconfirm --needed base-devel namcap >/dev/null
        useradd --create-home packer
        cp -r /written /home/packer/package && chown -R packer /home/packer/package
        cd /home/packer/package
        su packer -c 'makepkg --printsrcinfo' > /tmp/srcinfo
        diff .SRCINFO /tmp/srcinfo
        su packer -c 'makepkg --force'
        namcap PKGBUILD ./*.pkg.tar.* | tee /tmp/namcap
        ! grep ' E: ' /tmp/namcap
        pacman -U --noconfirm ./demo-bin-1.1.0-1-x86_64.pkg.tar.*
        pacman -Qi demo-bin
        demo
    ";
    assert!(in_container(&built, "archlinux:base-devel", script).ends_with("demo 1.1.0\n"));
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Docker, which only Linux runners have"]
fn nix_builds_its_package_and_runs_it() {
    let built = Built::new("[taps.nix.demo]\ndepends_on = ['git']\n");
    let script = "
        nix-build --quiet --expr 'with import <nixpkgs> {}; callPackage /written/pkgs/demo/default.nix {}' --out-link /tmp/demo
        nix-instantiate --eval --strict --expr 'with import <nixpkgs> {}; (callPackage /written/pkgs/demo/default.nix {}).meta.license'
        /tmp/demo/bin/demo
    ";
    assert!(in_container(&built, "nixos/nix:latest", script).ends_with("demo 1.1.0\n"));
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs flatpak-builder and appstreamcli; CI installs them for this test"]
fn flatpak_builds_its_package_and_runs_it() {
    let built = Built::new("[taps.flatpak.demo]\nid = 'com.example.Demo'\n");
    let place = built.written().join("flatpak");
    let shown = run(Command::new("flatpak-builder").current_dir(&place).args(["--show-manifest", "com.example.Demo.yml"]));
    assert!(shown.contains("\"runtime-version\" : \"26.08\""), "{shown}");
    run(Command::new("appstreamcli").current_dir(&place).args(["validate", "--no-net", "--explain", "com.example.Demo.metainfo.xml"]));
    let script = format!(
        "cd '{}'
        flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
        flatpak-builder --user --install-deps-from=flathub --disable-rofiles-fuse --force-clean --install build com.example.Demo.yml >&2
        flatpak run --user com.example.Demo",
        place.display()
    );
    assert_eq!(shell(&script), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs snapd, which only GitHub's Ubuntu runners have"]
fn snapd_installs_its_package() {
    let built = Built::new("[taps.snap.demo]\n");
    let script = format!("sudo snap install --dangerous '{}' >&2; snap list demo >&2; /snap/bin/demo", built.made(".snap").display());
    assert_eq!(shell(&script), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs desktop-file-validate; CI installs it for this test"]
fn an_appimage_runs_by_itself() {
    let built = Built::new("[taps.appimage.demo]\nicon = 'icon.png'\n");
    let image = built.made(".AppImage");
    assert_eq!(run(Command::new(&image).env("APPIMAGE_EXTRACT_AND_RUN", "1")), "demo 1.1.0\n");
    run(Command::new(&image).current_dir(built.directory.path()).arg("--appimage-extract"));
    let inside = built.directory.path().join("squashfs-root");
    run(Command::new("desktop-file-validate").arg(inside.join("demo.desktop")));
    assert_eq!(std::fs::read(inside.join(".DirIcon")).unwrap(), crate::ICON);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs kubectl and Krew; CI installs them for this test"]
fn krew_installs_its_plugin() {
    let built = Built::new("[taps.krew.demo]\n");
    let manifest = built.written().join("plugins/demo.yaml");
    run(Command::new("kubectl-krew").arg("install").arg(format!("--manifest={}", manifest.display())));
    assert_eq!(run(Command::new("kubectl").arg("demo")), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs asdf; CI installs it for this test"]
fn asdf_installs_its_plugin_and_a_version() {
    let built = Built::new("[taps.asdf.demo.listing]\nrepository = 'o/asdf-demo'\n");
    let plugin = built.written();
    crate::git(&plugin, &["init", "--quiet"]);
    crate::git(&plugin, &["add", "."]);
    crate::git(&plugin, &["commit", "--quiet", "--message", "chore: add"]);
    // The tags come from the repository's address, which git finds here.
    let settings = built.directory.path().join("gitconfig");
    let here = built.directory.path().display();
    std::fs::write(&settings, format!("[url \"file://{here}\"]\ninsteadOf = https://github.com/o/demo\n")).unwrap();
    crate::git(built.directory.path(), &["tag", "v1.1.0"]);
    let script = format!(
        "export GIT_CONFIG_GLOBAL='{}' ASDF_DATA_DIR='{here}/asdf'
        asdf plugin add demo '{}' >&2
        test \"$(asdf list all demo | xargs echo)\" = '1.0.0 1.1.0'
        asdf install demo 1.1.0 >&2
        ASDF_DEMO_VERSION=1.1.0 asdf exec demo",
        settings.display(),
        plugin.display()
    );
    assert_eq!(shell(&script), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a zip tool and SDKMAN's layout; CI runs it"]
fn sdkmans_archive_has_the_layout_it_asks_for() {
    let built = Built::new("[taps.sdkman.demo]\n");
    let script = format!("cd \"$(mktemp -d)\"; unzip -q '{}'; ls >&2; ./demo-1.1.0/bin/demo", built.made("-sdkman.zip").display());
    assert_eq!(shell(&script), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs JBang; CI installs it for this test"]
fn jbang_runs_its_alias() {
    let built = Built::new("[taps.jbang.demo]\nscript = 'Demo.java'\n");
    let catalogue = built.written().join("jbang-catalog.json");
    run(Command::new("jbang").args(["catalog", "add", "--name", "local"]).arg(&catalogue));
    // JBang asks a person before it runs what it finds on a new address.
    run(Command::new("jbang").args(["trust", "add", "http://127.0.0.1"]));
    assert_eq!(run(Command::new("jbang").arg("demo@local")), "java 1.1.0\n");
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs GoFish; CI installs it for this test"]
fn gofish_reads_and_installs_its_food() {
    let built = Built::new("[taps.gofish.demo]\n");
    let food = built.written().join("Food/demo.lua");
    let home = built.directory.path().join("gofish");
    // GoFish links programs into this directory whatever its settings say.
    let script = format!(
        "export HOME='{0}' GOFISH_HOME='{0}'
        rig='{0}/Rigs/github.com/fishworks/fish-food/Food'
        mkdir -p \"$rig\" '{0}/Barrel' '{0}/.gofish'
        gofish lint '{1}' >&2
        cp '{1}' \"$rig\"
        gofish install demo >&2
        /usr/local/bin/demo
        rm /usr/local/bin/demo",
        home.display(),
        food.display()
    );
    assert_eq!(shell(&script), "demo 1.1.0\n");
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "needs MacPorts; CI installs it for this test"]
fn macports_accepts_and_installs_its_port() {
    let built = Built::new("[taps.macports.demo]\n");
    let ports = built.written();
    let lint = run(Command::new("port").current_dir(ports.join("sysutils/demo")).args(["lint", "--nitpick"]));
    assert!(lint.contains("0 errors"), "{lint}");
    // The user that MacPorts builds as cannot reach this one's temporary files.
    let script = format!(
        "place=/tmp/sendforth-port; rm -rf $place; cp -R '{}/sysutils/demo' $place; chmod -R a+rX $place; cd $place; sudo port -N install >&2; rm -rf $place; /opt/local/bin/demo",
        ports.display()
    );
    assert_eq!(run(Command::new("bash").args(["-euc", &script])), "demo 1.1.0\n");
}

#[test]
#[cfg(windows)]
#[ignore = "needs WinGet, which GitHub's Windows runners have"]
fn winget_accepts_and_installs_its_package() {
    let built = Built::new("[taps.winget.demo]\nid = 'Example.Demo'\n");
    let manifests = built.written().join("manifests/e/Example/Demo/1.1.0");
    run(Command::new("winget").args(["validate", "--disable-interactivity", "--manifest"]).arg(&manifests));
    // An administrator has to allow packages that come from no source, and the runner's user is one.
    run(Command::new("winget").args(["settings", "--enable", "LocalManifestFiles"]));
    let agreed = ["--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"];
    run(Command::new("winget").arg("install").args(agreed).arg("--manifest").arg(&manifests));
    let program = std::path::Path::new(&std::env::var("LOCALAPPDATA").unwrap()).join("Microsoft/WinGet/Links/demo.exe");
    assert_eq!(run(&mut Command::new(program)).trim(), "demo 1.1.0");
}

#[test]
#[cfg(windows)]
#[ignore = "needs WinGet, which GitHub's Windows runners have, and the WiX Toolset, which CI installs"]
fn winget_installs_the_windows_installer() {
    let msi =
        "[build.demo.windows.msi]\nupgrade_code = '0d8f6a52-3b1c-4e57-9a86-2f4c7be1d903'\nmanufacturer = 'Example'\nname = 'Winget Demo'\n";
    let built = Built::new(&format!("[taps.winget.demo]\nid = 'Example.Installed'\n{msi}"));
    let manifests = built.written().join("manifests/e/Example/Installed/1.1.0");
    run(Command::new("winget").args(["validate", "--disable-interactivity", "--manifest"]).arg(&manifests));
    run(Command::new("winget").args(["settings", "--enable", "LocalManifestFiles"]));
    let agreed = ["--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"];
    // WinGet marks an installer that no trusted source lists as one from the internet, and Windows asks a person before it opens such a file.
    run(Command::new("winget").env("SEE_MASK_NOZONECHECKS", "1").arg("install").args(agreed).arg("--manifest").arg(&manifests));
    // Without a word about it, WinGet takes the installer and not the archive.
    let program = std::path::Path::new(&std::env::var("ProgramFiles").unwrap()).join("Winget Demo/demo.exe");
    assert_eq!(run(&mut Command::new(program)).trim(), "demo 1.1.0");
}

#[test]
#[cfg(windows)]
#[ignore = "needs Chocolatey, which GitHub's Windows runners have"]
fn chocolatey_installs_its_package() {
    use sendforth_core::tap::Destination;
    let built = Built::new("[taps.chocolatey.demo]\nauthors = ['A']\n");
    let Destination::Chocolatey { files, .. } = built.delivered() else { panic!("no package") };
    let feed = built.directory.path().join("feed");
    std::fs::create_dir(&feed).unwrap();
    std::fs::write(feed.join("demo.1.1.0.nupkg"), sendforth::tapping::nupkg(&files).unwrap()).unwrap();
    run(Command::new("choco").args(["install", "demo", "--yes", "--no-progress", "--source"]).arg(&feed));
    let shims = std::env::var("ChocolateyInstall").unwrap();
    assert_eq!(run(&mut Command::new(format!("{shims}\\bin\\demo.exe"))).trim(), "demo 1.1.0");
    // Its own packer reads the same files.
    run(Command::new("choco").arg("pack").arg(built.written().join("demo.nuspec")).arg("--output-directory").arg(built.directory.path()));
}
