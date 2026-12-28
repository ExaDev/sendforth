//! Lists of components, read by the tools that other people read them with.

#![cfg(target_os = "linux")]

use crate::{Demo, host, run};
use serde_json::Value;
use std::process::Command;

#[test]
#[ignore = "needs cyclonedx-cli and spdx-tools; CI installs them for this test"]
fn other_tools_read_the_lists_of_components() {
    let demo = Demo::new();
    let target = host();
    demo.commit(
        "feat: start",
        &[
            (
                "Cargo.toml",
                "[package]\nname = 'demo'\nversion = '1.0.0'\nedition = '2021'\ndescription = 'A demo.'\nlicense = 'MIT'\n[features]\nextra = ['dep:ryu']\n[dependencies]\nsemver = '1'\nryu = {version = '1', optional = true}\n[target.'cfg(windows)'.dependencies]\nwindows-link = '0.2'\n[build-dependencies]\nautocfg = '1'\n[dev-dependencies]\nitoa = '1'\n",
            ),
            ("src/main.rs", "fn main() {\n    println!(\"{}\", semver::Version::new(1, 0, 0));\n}\n"),
            ("build.rs", "fn main() {\n    autocfg::new();\n}\n"),
            ("LICENSE", "MIT\n"),
            (".gitignore", "/target\n/dist\n/plan.json\n"),
            ("sendforth.toml", &format!("[build.demo]\ntargets = ['{target}']\nfeatures = ['extra']\nsbom = ['spdx', 'cyclonedx']\n")),
        ],
    );
    run(demo.command("cargo", &demo.path()).arg("generate-lockfile"));
    let lock = std::fs::read_to_string(demo.path().join("Cargo.lock")).unwrap();
    demo.commit("chore: lock", &[("Cargo.lock", &lock)]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    let list = |extension: &str| demo.path().join(format!("dist/demo-v1.0.0-{target}{extension}"));
    let read = |extension: &str| -> Value { serde_json::from_str(&std::fs::read_to_string(list(extension)).unwrap()).unwrap() };
    let names = |value: &Value| -> Vec<String> {
        let mut names: Vec<String> = value.as_array().unwrap().iter().map(|part| part["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        names
    };
    // What only a build, a test or another system needs is not in the program.
    let (spdx, cyclonedx) = (read(".spdx.json"), read(".cdx.json"));
    assert_eq!(names(&cyclonedx["components"]), ["demo", "ryu", "semver"]);
    assert_eq!(names(&spdx["packages"]), ["demo", "demo", "ryu", "semver"]);
    let semver = cyclonedx["components"].as_array().unwrap().iter().find(|part| part["name"] == "semver").unwrap();
    let digest = semver["hashes"][0]["content"].as_str().unwrap();
    assert!(lock.contains(digest) && spdx.to_string().contains(digest), "{semver}");
    assert!(semver["purl"].as_str().unwrap().starts_with("pkg:cargo/semver@1."));
    run(Command::new("cyclonedx")
        .args(["validate", "--fail-on-errors", "--input-format", "json", "--input-version", "v1_6", "--input-file"])
        .arg(list(".cdx.json")));
    run(Command::new("pyspdxtools").arg("--infile").arg(list(".spdx.json")));
}
