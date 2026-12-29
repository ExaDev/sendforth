//! The list of downloads in the notes.

use crate::support::Fixture;
use sendforth_core::changelog;
use sendforth_core::downloads::apart;
use sendforth_core::notes::document;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;

const GUID: &str = "6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f";

fn planned(more: &str) -> Plan {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='A demo.'\nlicense='MIT'";
    let config = format!("[notes]\ndownloads = true\n{more}");
    let fixture = Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs");
    fixture.plan(&config)
}

fn list(plan: &Plan) -> Option<String> {
    let notes = document(plan, &plan.units()[0]).unwrap().to_string();
    apart(&notes).1.map(str::to_owned)
}

#[test]
fn the_downloads_are_in_a_table_for_each_system() {
    let plan = planned(&format!(
        "[build.demo]\ntargets = ['x86_64-unknown-linux-musl', 'aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-pc-windows-msvc']\nsbom = ['spdx']\n[build.demo.install_scripts]\n[build.demo.linux]\nformats = ['rpm', 'deb']\nmaintainer = 'E <e@example.com>'\n[build.demo.macos]\nformats = ['pkg']\nidentifier = 'com.example.demo'\n[build.demo.windows.msi]\nupgrade_code = '{GUID}'\nmanufacturer = 'E'\n"
    ));
    let link = |name: &str| format!("[`{name}`](https://example.com/demo/releases/download/v1.1.0/{name})");
    let expected = [
        "## Downloads\n\n",
        &format!("- {} installs on Linux and macOS\n- {} installs on Windows\n", link("install.sh"), link("install.ps1")),
        &format!("- {} has the checksum of each file\n", link("SHA256SUMS")),
        "\n### Linux\n\n| | Debian and Ubuntu | Fedora and RHEL | Archive |\n|---|---|---|---|\n",
        &format!(
            "| x86-64 | {} | {} | {} |\n",
            link("demo_1.1.0_amd64.deb"),
            link("demo-1.1.0-1.x86_64.rpm"),
            link("demo-v1.1.0-x86_64-unknown-linux-musl.tar.gz")
        ),
        "\n### macOS\n\n| | Installer | Archive |\n|---|---|---|\n",
        &format!(
            "| Apple silicon | {} | {} |\n",
            link("demo-v1.1.0-aarch64-apple-darwin.pkg"),
            link("demo-v1.1.0-aarch64-apple-darwin.tar.gz")
        ),
        &format!("| Intel | {} | {} |\n", link("demo-v1.1.0-x86_64-apple-darwin.pkg"), link("demo-v1.1.0-x86_64-apple-darwin.tar.gz")),
        "\n### Windows\n\n| | Installer | Archive |\n|---|---|---|\n",
        &format!("| x86-64 | {} | {} |\n", link("demo-v1.1.0-x86_64-pc-windows-msvc.msi"), link("demo-v1.1.0-x86_64-pc-windows-msvc.zip")),
    ]
    .concat();
    assert_eq!(list(&plan).unwrap(), expected);
}

#[test]
fn a_list_tells_two_programs_and_two_libraries_apart() {
    let targets = "targets = ['x86_64-unknown-linux-musl', 'x86_64-unknown-linux-gnu']\n";
    let text = list(&planned(&format!("[build.demo]\n{targets}"))).unwrap();
    assert!(text.contains("\n| x86-64 (`x86_64-unknown-linux-gnu`) | "), "{text}");
    let text = list(&planned(
        "[build.demo]\ntargets = ['x86_64-pc-windows-msvc']\n[build.tool]\npackage = 'demo'\ntargets = ['x86_64-pc-windows-msvc']\n",
    ))
    .unwrap();
    assert!(text.contains("\n| demo, x86-64 | ") && text.contains("\n| tool, x86-64 | "), "{text}");
}

#[test]
fn only_a_release_lists_downloads_and_no_changelog_does() {
    let build = "[changelog]\n[build.demo]\ntargets = ['x86_64-unknown-linux-musl']\n";
    let plan = planned(build);
    assert!(list(&plan).is_some());
    assert!(!changelog::add(&Default::default(), &plan, &plan.units()[0], None).unwrap().contains("Downloads"));
    let mut proposed = plan.clone();
    proposed.proposed = true;
    assert_eq!(list(&proposed), None);
    let mut off = plan.clone();
    off.config.notes.downloads = false;
    assert_eq!(list(&off), None);
    assert_eq!(list(&planned("")), None);
    assert_eq!(list(&plan.clone().between_releases(Purpose::Snapshot).unwrap()), None);
    assert!(list(&plan.between_releases(Purpose::Nightly).unwrap()).unwrap().contains("/releases/download/nightly/"));
}

#[test]
fn a_list_is_found_among_the_notes() {
    let list = "## Downloads\n\n- x\n\n### Linux\n\n| | A |\n";
    assert_eq!(apart(&format!("## Features\n\n- a\n\n{list}")), ("## Features\n\n- a".to_owned(), Some(list)));
    let between = format!("Words.\n\n{list}\n## After\n\n- b\n");
    assert_eq!(apart(&between), ("Words.\n\n## After\n\n- b\n".to_owned(), Some(format!("{list}\n").as_str())));
    // What another tool wrote with a heading of its own level.
    assert_eq!(apart("a\n\n### Downloads\n\n#### Linux\n\nb\n").0, "a");
    for text in ["## Downloads are faster\n", "```md\n## Downloads\n```\n", "Downloads\n"] {
        assert_eq!(apart(text), (text.to_owned(), None));
    }
}
