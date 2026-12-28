//! Each language's own tool packs a package at its new version.

use crate::{repository, sendforth};
use std::io::Read as _;
use std::path::Path;

/// Plans and packs, and returns the only file that was made.
fn packed(files: &[(&str, &str)]) -> (tempfile::TempDir, std::path::PathBuf) {
    let ignored = "/packages\n/plan.json\ntarget\nbuild\n.gradle\n.dart_tool\npubspec.lock\nnode_modules\n";
    let demo = repository(
        &[files, &[(".gitignore", ignored), ("LICENSE", "MIT\n"), ("README.md", "# Demo\n"), ("CHANGELOG.md", "## 1.1.0\n")]].concat(),
    );
    sendforth(demo.path(), &["plan", "--output", "plan.json"]);
    sendforth(demo.path(), &["pack", "--plan", "plan.json"]);
    let made: Vec<_> = std::fs::read_dir(demo.path().join("packages")).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(made.len(), 1, "{made:?}");
    (demo, made[0].clone())
}

/// The text of a file in a `.tar.gz`.
fn inside(archive: &Path, wanted: &str) -> String {
    let file = flate2::read::GzDecoder::new(std::fs::File::open(archive).unwrap());
    for entry in tar::Archive::new(file).entries().unwrap() {
        let mut entry = entry.unwrap();
        if entry.path().unwrap().to_string_lossy().trim_start_matches("./") == wanted {
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            return text;
        }
    }
    panic!("{} has no {wanted}", archive.display());
}

fn members(archive: &Path) -> Vec<String> {
    let archive = zip::ZipArchive::new(std::fs::File::open(archive).unwrap()).unwrap();
    archive.file_names().map(|name| name.unwrap().into_owned()).collect()
}

/// What Maven Central asks of every version, besides its signatures and checksums.
fn is_whole(bundle: &Path) {
    let names = members(bundle);
    for end in [".pom", ".jar", "-sources.jar", "-javadoc.jar"] {
        assert!(names.contains(&format!("com/example/demo/1.1.0/demo-1.1.0{end}")), "{end}: {names:?}");
    }
    assert!(!names.iter().any(|name| name.ends_with(".sha1") || name.contains("maven-metadata")), "{names:?}");
}

const JAVA: (&str, &str) = (
    "src/main/java/com/example/Demo.java",
    "package com.example;\n\n/** A demo. */\npublic final class Demo {\n    private Demo() {}\n}\n",
);

#[test]
#[ignore = "needs Maven and a JDK, which GitHub's runners have"]
fn maven_makes_every_file_that_central_wants() {
    let plugin = |name: &str, goal: &str, version: &str| {
        format!(
            "<plugin><groupId>org.apache.maven.plugins</groupId><artifactId>{name}</artifactId><version>{version}</version><executions><execution><id>{name}</id><goals><goal>{goal}</goal></goals></execution></executions></plugin>"
        )
    };
    let pom = format!(
        "<project xmlns=\"http://maven.apache.org/POM/4.0.0\"><modelVersion>4.0.0</modelVersion><groupId>com.example</groupId><artifactId>demo</artifactId><version>1.0.0-SNAPSHOT</version><properties><maven.compiler.release>17</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties><build><plugins>{}{}</plugins></build></project>\n",
        plugin("maven-source-plugin", "jar-no-fork", "3.3.1"),
        plugin("maven-javadoc-plugin", "jar", "3.11.2")
    );
    let (_demo, bundle) = packed(&[("pom.xml", &pom), JAVA, ("sendforth.toml", "[publish.maven]\n")]);
    assert_eq!(bundle.file_name().unwrap(), "com.example.demo-1.1.0.maven.zip");
    is_whole(&bundle);
}

#[test]
#[cfg(unix)]
#[ignore = "needs Gradle and a JDK, which GitHub's runners have"]
fn gradle_makes_every_file_that_central_wants() {
    let build = "plugins {\n    `java-library`\n    `maven-publish`\n}\n\njava {\n    withSourcesJar()\n    withJavadocJar()\n}\n\npublishing {\n    publications {\n        create<MavenPublication>(\"maven\") {\n            from(components[\"java\"])\n        }\n    }\n}\n";
    let files = [
        ("settings.gradle.kts", "rootProject.name = \"demo\"\n"),
        ("gradle.properties", "group=com.example\nversion=1.0.0\n"),
        ("build.gradle.kts", build),
        JAVA,
        ("sendforth.toml", "[publish.maven]\n"),
    ];
    let (_demo, bundle) = packed(&files);
    is_whole(&bundle);
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Dart; CI installs it for this test"]
fn dart_packs_a_package() {
    let pubspec = "name: demo\nversion: 1.0.0\ndescription: Says which version of the demo package it is, and nothing else at all.\nrepository: https://github.com/o/demo\nenvironment:\n  sdk: ^3.0.0\n";
    let files = [("pubspec.yaml", pubspec), ("lib/demo.dart", "/// A demo.\nconst demo = 1;\n"), ("sendforth.toml", "[publish.dart]\n")];
    let (_demo, archive) = packed(&files);
    assert_eq!(archive.file_name().unwrap(), "demo-1.1.0.pub.tar.gz");
    assert!(inside(&archive, "pubspec.yaml").contains("version: 1.1.0\n"));
}

#[test]
#[ignore = "needs Node and the network; CI runs it"]
fn jsrs_own_tool_writes_the_imports_out() {
    let manifest = "{\n  \"name\": \"@demo/text\",\n  \"version\": \"1.0.0\",\n  \"exports\": \"./mod.ts\",\n  \"imports\": { \"bytes\": \"jsr:@std/bytes@^1.0.0/concat\" }\n}\n";
    let source = "import { concat } from \"bytes\";\n\n/** Joins two. */\nexport function join(a: Uint8Array, b: Uint8Array): Uint8Array {\n  return concat([a, b]);\n}\n";
    let (_demo, archive) = packed(&[("deno.json", manifest), ("mod.ts", source), ("sendforth.toml", "[publish.jsr]\n")]);
    assert_eq!(archive.file_name().unwrap(), "demo-text-1.1.0.jsr.tar.gz");
    assert!(inside(&archive, "mod.ts").contains("from \"jsr:@std/bytes@^1.0.0/concat\""));
    assert!(inside(&archive, "deno.json").contains("\"version\": \"1.1.0\""));
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "needs CocoaPods, which GitHub's macOS runners have"]
fn cocoapods_writes_a_podspec_that_nobody_has_to_run() {
    let podspec = "Pod::Spec.new do |spec|\n  spec.name = 'Demo'\n  spec.version = '1.0.0'\n  spec.summary = 'A demo.'\n  spec.homepage = 'https://example.com'\n  spec.license = { :type => 'MIT', :file => 'LICENSE' }\n  spec.authors = { 'A' => 'a@example.com' }\n  spec.source = { :git => 'https://github.com/o/demo.git', :tag => \"v#{spec.version}\" }\n  spec.source_files = 'Sources/**/*.swift'\nend\n";
    let (demo, file) = packed(&[("Demo.podspec", podspec), ("sendforth.toml", "[publish.cocoapods]\nrepository = 'o/specs'\n")]);
    let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!((&written["version"], &written["source"]["tag"]), (&"1.1.0".into(), &"v1.1.0".into()));
    // CocoaPods knows a podspec by its file's name, which is this one in a repository of podspecs.
    let named = demo.path().join("Demo.podspec.json");
    std::fs::copy(&file, &named).unwrap();
    crate::run(std::process::Command::new("pod").args(["spec", "lint", "--quick", "--allow-warnings"]).arg(&named));
}
