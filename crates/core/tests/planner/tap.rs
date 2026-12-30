//! Builds, tap files and changelogs, over a plan.

use crate::support::Fixture;
use sendforth_core::build::Prepared;
use sendforth_core::changelog;
use sendforth_core::config::Changelog;
use sendforth_core::plan::Plan;
use sendforth_core::tap::{Asset, Destination, File, deliveries};

const CONFIG: &str = r#"
[build.demo]
targets = ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", {target = "aarch64-unknown-linux-gnu", runner = "arm"}, "x86_64-pc-windows-msvc"]
binaries = ["demod", "democtl"]
[taps.formula.demo.service]
run = ["{bin}/demod", "{etc}/demod/config.json"]
keep_alive = true
require_root = true
comment = "demod changes network configuration, so it runs as root"
[taps.formula.demo.test]
run = ["democtl"]
output = "usage"
status = 1
[taps.scoop.demo]
[taps.cask.demo-app]
asset = "Demo-{version}.dmg"
app = "Demo.app"
macos = "sonoma"
zap = ["~/Library/Demo"]
listing = {build = "demo"}
"#;

fn planned() -> Plan {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='Links machines.'\nlicense='MIT OR Apache-2.0'";
    Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs").plan(CONFIG)
}

fn rendered(plan: &Plan) -> Vec<File> {
    let mut names: Vec<String> =
        plan.jobs.iter().map(|job| Prepared::new(plan, &job.build, &job.target).unwrap().archive().unwrap()).collect();
    names.push("Demo-1.1.0.dmg".to_owned());
    let assets = |tag: &str| {
        let asset = |name: &String| Asset {
            name: name.clone(),
            url: format!("https://example.com/{tag}/{name}"),
            sha256: "ab".repeat(32),
            size: 1,
        };
        names.iter().map(asset).collect()
    };
    let deliveries = deliveries(plan, &assets).unwrap_or_else(|error| panic!("{error}"));
    let files = |to| if let Destination::Repository { files, .. } = to { files } else { panic!("{to:?}") };
    deliveries.into_iter().flat_map(|delivery| files(delivery.to)).collect()
}

#[test]
fn one_target_list_gives_the_jobs_and_the_file_names() {
    let plan = planned();
    let jobs: Vec<(&str, &str)> = plan.jobs.iter().map(|job| (job.target.as_str(), job.runner.as_str())).collect();
    assert_eq!(jobs[0], ("aarch64-apple-darwin", "macos-15"));
    assert_eq!(jobs[3], ("aarch64-unknown-linux-gnu", "arm"));
    let archive = |target: &str| Prepared::new(&plan, "demo", target).unwrap().archive().unwrap();
    assert_eq!(archive("x86_64-unknown-linux-gnu"), "demo-v1.1.0-x86_64-unknown-linux-gnu.tar.gz");
    assert_eq!(archive("x86_64-pc-windows-msvc"), "demo-v1.1.0-x86_64-pc-windows-msvc.zip");
}

#[test]
fn a_formula_installs_the_archives() {
    let files = rendered(&planned());
    assert_eq!(files[0].path, "Formula/demo.rb");
    let expected = r##"class Demo < Formula
  desc "Links machines"
  homepage "https://example.com/demo"
  version "1.1.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://example.com/v1.1.0/demo-v1.1.0-aarch64-apple-darwin.tar.gz"
      sha256 "HASH"
    end
    on_intel do
      url "https://example.com/v1.1.0/demo-v1.1.0-x86_64-apple-darwin.tar.gz"
      sha256 "HASH"
    end
  end

  on_linux do
    on_arm do
      url "https://example.com/v1.1.0/demo-v1.1.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "HASH"
    end
    on_intel do
      url "https://example.com/v1.1.0/demo-v1.1.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "HASH"
    end
  end

  def install
    bin.install "demod", "democtl"
  end

  # demod changes network configuration, so it runs as root
  service do
    run [opt_bin/"demod", etc/"demod/config.json"]
    keep_alive true
    require_root true
  end

  test do
    assert_match "usage", shell_output("#{bin}/democtl 2>&1", 1)
  end
end
"##;
    assert_eq!(files[0].text, expected.replace("HASH", &"ab".repeat(32)));
}

#[test]
fn a_program_of_one_system_is_installed_only_there() {
    let config = r#"
[build.demo]
targets = ["aarch64-apple-darwin", {target = "x86_64-unknown-linux-gnu", binaries = ["demo", "demo-gui"]}]
[taps.formula.demo]
"#;
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='Links machines.'\nlicense='MIT'";
    let plan = Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs").plan(config);
    let formula = &rendered(&plan)[0].text;
    let install = "  def install\n    bin.install \"demo\"\n    bin.install \"demo-gui\" if OS.linux?\n  end\n";
    assert!(formula.contains(install), "{formula}");
}

#[test]
fn a_cask_and_a_scoop_manifest_install_theirs() {
    let files = rendered(&planned());
    let cask = &files[1];
    assert!(
        cask.text.starts_with("cask \"demo-app\" do\n  version \"1.1.0\"\n  url \"https://example.com/v1.1.0/Demo-1.1.0.dmg\"\n"),
        "{}",
        cask.text
    );
    assert!(
        cask.text.contains("  depends_on macos: \">= :sonoma\"\n\n  app \"Demo.app\"\n\n  zap trash: [\"~/Library/Demo\"]\nend\n"),
        "{}",
        cask.text
    );
    let scoop: serde_json::Value = serde_json::from_str(&files[2].text).unwrap();
    assert_eq!(scoop["bin"], serde_json::json!(["demod.exe", "democtl.exe"]));
    assert_eq!(scoop["architecture"]["64bit"]["extract_dir"], "demo-v1.1.0-x86_64-pc-windows-msvc");
}

#[test]
fn a_changelog_gains_one_section_for_each_version() {
    let plan = planned();
    let unit = &plan.units()[0];
    let settings = Changelog::default();
    let first = changelog::add(&settings, &plan, unit, None).unwrap();
    assert!(
        first.starts_with(
            "# Changelog\n\n## [1.1.0](https://example.com/demo/compare/v1.0.0...v1.1.0) (1970-01-01)\n\n### Features\n\n- x ("
        ),
        "{first}"
    );
    assert_eq!(changelog::add(&settings, &plan, unit, Some(&first)).unwrap(), first);
    let older = "# Changelog\n\nWords.\n\n## 1.0.0\n\n- old\n";
    let added = changelog::add(&settings, &plan, unit, Some(older)).unwrap();
    assert!(added.starts_with("# Changelog\n\nWords.\n\n## [1.1.0]") && added.ends_with("\n\n## 1.0.0\n\n- old\n"), "{added}");
}

#[test]
fn a_group_with_one_tag_is_one_release_with_every_commit_once() {
    let crates = [("a/Cargo.toml", "[package]\nname='a'\nversion='1.0.0'"), ("b/Cargo.toml", "[package]\nname='b'\nversion='1.0.0'")];
    let fixture = Fixture::new(&crates).tag(&["v1.0.0"]);
    let fixture = fixture.touch("fix: one", "a/x").commit("fix: two", &[("a/x", "2"), ("b/x", "2")]).touch("fix: three", "b/y");
    let plan = fixture.plan("[groups.all]\nmode='fixed'\nmembers=['*']\ntag='v{version}'");
    let units = plan.units();
    assert_eq!((units.len(), units[0].name, units[0].tag), (1, "all", "v1.0.1"));
    let texts: Vec<&str> = units[0].commits().iter().map(|entry| entry.message.description.as_str()).collect();
    assert_eq!(texts, ["three", "two", "one"]);
}

#[test]
fn a_changelog_keeps_its_line_endings() {
    let fixture = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"]).touch("feat: a", "run.sh");
    let plan = fixture.plan("");
    let older = "# Changelog\r\n\r\nWhat changed.\r\n\r\n## 1.0.0\r\n\r\n- x\r\n";
    let added = changelog::add(&Default::default(), &plan, &plan.units()[0], Some(older)).unwrap();
    let (head, rest) = older.split_at(older.find("## ").unwrap());
    assert!(added.starts_with(head) && added.ends_with(rest) && added.contains("1.1.0"), "{added:?}");
    assert_eq!(added.matches('\n').count(), added.matches("\r\n").count(), "{added:?}");
}

#[test]
fn directory_builds_install_into_homebrew_libexec_and_scoop_bin() {
    let manifest = "[package]\nname='demo'\nversion='1.0.0'\ndescription='Java runtime app.'\nlicense='MIT'";
    for (kind, jvm, brew_install, scoop_bin) in [
        (
            "jlink",
            "{module = 'demo', main_class = 'demo.Main'}",
            "  def install\n    libexec.install Dir[\"*\"]\n    bin.install_symlink libexec/\"bin/demo\"\n  end\n",
            "bin/demo.bat",
        ),
        (
            "jpackage",
            "{jar = 'lib/demo.jar', package = 'app-image'}",
            "  def install\n    libexec.install Dir[\"*\"]\n    bin.install_symlink libexec/\"Contents/MacOS/demo\" if OS.mac?\n    bin.install_symlink libexec/\"bin/demo\" if OS.linux?\n  end\n",
            "demo.exe",
        ),
    ] {
        let config = format!(
            "[build.demo]\nkind = '{kind}'\ntargets = ['aarch64-apple-darwin', 'x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc']\njvm = {jvm}\n[taps.formula.demo]\n[taps.scoop.demo]\n"
        );
        let plan = Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs").plan(&config);
        let files = rendered(&plan);
        let formula = &files[0].text;
        assert!(formula.contains(brew_install), "{kind}: {formula}");
        assert!(formula.contains("assert_predicate bin/\"demo\", :exist?"), "{kind}: {formula}");
        let scoop: serde_json::Value = serde_json::from_str(&files[1].text).unwrap();
        assert_eq!(scoop["bin"], serde_json::json!([scoop_bin]), "{kind}");
        assert_eq!(scoop["architecture"]["64bit"]["extract_dir"], "demo-v1.1.0-x86_64-pc-windows-msvc", "{kind}");

        let nix_config = format!(
            "[build.demo]\nkind = '{kind}'\ntargets = ['x86_64-unknown-linux-gnu']\njvm = {jvm}\n[taps.nix.demo]\n"
        );
        let nix_plan = Fixture::new(&[("Cargo.toml", manifest)]).tag(&["v1.0.0"]).touch("feat: x", "src/main.rs").plan(&nix_config);
        let name = Prepared::new(&nix_plan, "demo", "x86_64-unknown-linux-gnu").unwrap().archive().unwrap();
        let error = deliveries(&nix_plan, &|tag| {
            vec![Asset { name: name.clone(), url: format!("https://example.com/{tag}/{name}"), sha256: "ab".repeat(32), size: 1 }]
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("makes a directory, and this installs programs"), "{kind}: {error}");
    }
}
