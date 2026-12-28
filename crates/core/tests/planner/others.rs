//! Packages for Maven Central, pub.dev, CocoaPods, JSR and the Go proxy: found, versioned and checked.

use crate::support::{Fixture, dependencies, release};
use sendforth_core::config::Config;
use sendforth_core::packages::Package;
use sendforth_core::plan::Plan;
use sendforth_core::publishable::{go_versions, obstacles};
use sendforth_core::rewrite::rewrite;
use std::collections::BTreeMap;

const PARENT: &str = "<project>
  <groupId>com.example</groupId>
  <artifactId>demo-parent</artifactId>
  <version>1.0.0-SNAPSHOT</version> <!-- the one version -->
  <packaging>pom</packaging>
  <name>Demo</name>
  <url>https://example.com</url>
  <licenses><license><name>MIT</name></license></licenses>
  <developers><developer><name>A</name></developer></developers>
  <scm><url>https://example.com</url><connection>scm:git:https://example.com/demo.git</connection></scm>
</project>
";
const CORE: &str = "<project>
  <parent>
    <groupId>com.example</groupId>
    <artifactId>demo-parent</artifactId>
    <version>1.0.0-SNAPSHOT</version>
  </parent>
  <artifactId>demo-core</artifactId>
  <description>The core.</description>
</project>
";
const TOOL: &str = "<project>
  <parent>
    <groupId>com.example</groupId>
    <artifactId>demo-parent</artifactId>
    <version>1.0.0-SNAPSHOT</version>
  </parent>
  <artifactId>demo-tool</artifactId>
  <dependencies>
    <dependency><groupId>${project.groupId}</groupId><artifactId>demo-core</artifactId><version>${project.version}</version></dependency>
    <dependency><groupId>org.other</groupId><artifactId>other</artifactId><version>2.0-SNAPSHOT</version></dependency>
  </dependencies>
</project>
";

fn maven() -> Fixture {
    Fixture::new(&[("pom.xml", PARENT), ("core/pom.xml", CORE), ("tool/pom.xml", TOOL)]).tag(&["v1.0.0"])
}

fn rewritten(fixture: &Fixture, config: &str) -> BTreeMap<String, String> {
    let plan = fixture.plan(config);
    let mut files = fixture.repository().files;
    let changed = rewrite(&plan, &plan.releases.iter().collect::<Vec<_>>(), &mut files).unwrap_or_else(|error| panic!("{error}"));
    changed.into_iter().map(|path| (path.clone(), files.get(&path).cloned().flatten().unwrap())).collect()
}

fn problems(files: &[(&str, &str)], config: &str) -> Vec<String> {
    let repository = Fixture::new(files).repository();
    let config: Config = toml::from_str(config).unwrap();
    let plan = sendforth_core::plan::plan(&repository, &config).unwrap();
    let packages: Vec<&Package> =
        plan.releases.iter().map(|release| &release.package).chain(plan.unchanged.iter().map(|unchanged| &unchanged.package)).collect();
    let found = obstacles(&repository.files, &packages, &config.publish).unwrap();
    found.into_iter().map(|found| format!("{}: {}", found.file, found.problem)).collect()
}

fn check(found: &[String], expected: &[&str]) {
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for part in expected {
        assert!(found.iter().any(|problem| problem.contains(part)), "{part}: {found:#?}");
    }
}

fn names(plan: &Plan) -> Vec<(&str, &str, &str)> {
    plan.releases
        .iter()
        .map(|release| (release.package.id.as_str(), release.package.published_name.as_str(), release.tag.as_str()))
        .collect()
}

#[test]
fn these_manifests_change_nothing_until_the_configuration_asks_for_them() {
    let files = [
        ("package.json", r#"{"name":"@a/b","version":"1.0.0"}"#),
        ("jsr.json", r#"{"name":"@a/b","version":"1.0.0","exports":"./a.ts"}"#),
        ("deno.json", "{ not even JSON"),
        ("b.podspec", "Pod::Spec.new do |s|\n  s.name = 'b'\n  s.version = '1.0.0'\nend\n"),
        ("android/build.gradle", "plugins { id 'maven-publish' }\ngroup = 'a'\nversion = '1'\n"),
        ("flutter/pubspec.yaml", "name: b\nversion: 1.0.0\n"),
    ];
    let fixture = Fixture::new(&files).tag(&["v1.0.0"]).touch("feat: x", "a.ts");
    let plan = fixture.plan("");
    assert_eq!(names(&plan), [("@a/b", "@a/b", "v1.1.0")]);
    assert!(rewritten(&fixture, "").keys().eq(["package.json"]));
}

#[test]
fn modules_of_a_maven_build_release_together_at_their_parents_version() {
    let plan = maven().touch("feat: x", "core/src/main/java/A.java").plan("[publish.maven]");
    let mut found = names(&plan);
    found.sort_unstable();
    let expected = [
        ("demo-core", "com.example:demo-core", "v1.1.0"),
        ("demo-parent", "com.example:demo-parent", "v1.1.0"),
        ("demo-tool", "com.example:demo-tool", "v1.1.0"),
    ];
    assert_eq!(found, expected);
    assert_eq!(plan.releases[0].package.id, "demo-parent");
    assert!(release(&plan, "demo-tool").package.dependencies.contains_key("demo-core"), "{:?}", dependencies(release(&plan, "demo-tool")));
}

#[test]
fn a_maven_version_is_written_where_it_stands_and_into_the_modules() {
    let files = rewritten(&maven().touch("feat: x", "core/A.java"), "[publish.maven]");
    assert_eq!(files["pom.xml"], PARENT.replace("1.0.0-SNAPSHOT", "1.1.0"));
    assert_eq!(files["core/pom.xml"], CORE.replace("1.0.0-SNAPSHOT", "1.1.0"));
    assert_eq!(files["tool/pom.xml"], TOOL.replace("1.0.0-SNAPSHOT", "1.1.0"));
    let property = "<project><groupId>g</groupId><artifactId>a</artifactId><version>${revision}</version><properties><revision>1.0</revision></properties></project>";
    let fixture = Fixture::new(&[("pom.xml", property)]).tag(&["v1.0.0"]).touch("fix: x", "A.java");
    assert_eq!(rewritten(&fixture, "[publish.maven]")["pom.xml"], property.replace("<revision>1.0<", "<revision>1.0.1<"));
}

#[test]
fn what_maven_central_refuses_is_found_before_it_is_tagged() {
    let bare = "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
    let fields = ["`name`", "`description`", "`url`", "`licenses/license/name`", "`developers/developer`", "`scm/url`", "`scm/connection`"];
    check(&problems(&[("pom.xml", bare)], "[publish.maven]"), &fields);
    let found = problems(&[("pom.xml", PARENT), ("core/pom.xml", CORE), ("tool/pom.xml", TOOL)], "[publish.maven]");
    check(&found, &["pom.xml: it has no `description`", "tool/pom.xml: it has no `description`", "a snapshot of `other`"]);
}

const GRADLE: &[(&str, &str)] = &[
    ("settings.gradle.kts", "rootProject.name = \"demo\"\ninclude(\"core\", \"tool\")\n"),
    ("gradle.properties", "org.gradle.caching=true\ngroup=com.example\nversion=1.0.0\n"),
    ("build.gradle.kts", "plugins {\n    `maven-publish` apply false\n}\n"),
    (
        "core/build.gradle.kts",
        "plugins {\n    `java-library`\n    `maven-publish`\n}\njava {\n    withSourcesJar()\n    withJavadocJar()\n}\n",
    ),
    (
        "tool/build.gradle.kts",
        "plugins {\n    `maven-publish`\n}\ndependencies {\n    api(project(\":core\"))\n}\npublishing.publications.create<MavenPublication>(\"m\") {\n    artifactId = \"demo-tool\"\n}\n",
    ),
];

#[test]
fn a_gradle_build_is_read_as_far_as_it_is_written_out() {
    let fixture = Fixture::new(GRADLE).tag(&["v1.0.0"]).touch("feat: x", "core/src/A.kt");
    let plan = fixture.plan("[publish.maven]");
    assert_eq!(names(&plan), [("core", "com.example:core", "v1.1.0"), ("demo-tool", "com.example:demo-tool", "v1.1.0")]);
    let files = rewritten(&fixture, "[publish.maven]");
    assert_eq!((files.len(), files["gradle.properties"].as_str()), (1, "org.gradle.caching=true\ngroup=com.example\nversion=1.1.0\n"));
    check(&problems(GRADLE, "[publish.maven]"), &["withSourcesJar", "withJavadocJar"]);
    let computed = [(
        "build.gradle",
        "plugins { id 'maven-publish' }\ngroup = computeGroup()\nversion = \"${rootVersion}\"\njava { withSourcesJar(); withJavadocJar() }\n",
    )];
    check(&problems(&computed, "[publish.maven]"), &["its group cannot be read", "its version cannot be read"]);
}

const TEXT: &str = "name: demo_text # why\nversion: 1.0.0\ndescription: Text.\nenvironment:\n  sdk: ^3.0.0\n";
const DART: &str =
    "name: demo_tool\nversion: 2.0.0\ndependencies:\n  demo_text: ^1.0.0\n  path: ^1.9.0\ndev_dependencies:\n  test: ^1.0.0\n";

#[test]
fn dart_packages_are_found_versioned_and_checked() {
    let files = [
        ("text/pubspec.yaml", TEXT),
        ("text/LICENSE", ""),
        ("tool/pubspec.yaml", DART),
        ("app/pubspec.yaml", "name: app\npublish_to: none\n"),
    ];
    let fixture = Fixture::new(&files).tag(&["demo_text-v1.0.0", "demo_tool-v2.0.0"]).touch("feat!: x", "text/lib/a.dart");
    let plan = fixture.plan("[publish.dart]");
    assert_eq!(names(&plan).iter().map(|(.., tag)| *tag).collect::<Vec<_>>(), ["demo_text-v2.0.0", "demo_tool-v2.0.1"]);
    let files_after = rewritten(&fixture, "[publish.dart]");
    assert_eq!(files_after["text/pubspec.yaml"], TEXT.replace("version: 1.0.0", "version: 2.0.0"));
    assert_eq!(
        files_after["tool/pubspec.yaml"],
        DART.replace("version: 2.0.0", "version: 2.0.1").replace("demo_text: ^1.0.0", "demo_text: ^2.0.0")
    );
    check(&problems(&files, "[publish.dart]"), &["`description`", "`environment.sdk`", "no LICENSE"]);
    let local = [
        ("pubspec.yaml", "name: Demo\nversion: 1.0.0\ndescription: d\nenvironment: {sdk: ^3.0.0}\ndependencies:\n  a: {path: ../a}\n"),
        ("LICENSE", ""),
    ];
    check(&problems(&local, "[publish.dart]"), &["`Demo` is not a name", "`a` has a `path`"]);
}

const POD: &str = "Pod::Spec.new do |spec|\n  spec.name         = 'Demo'\n  spec.version      = \"1.0.0\"\n  spec.summary      = 'Links.'\n  spec.homepage     = 'https://example.com'\n  spec.license      = { :type => 'MIT', :file => 'LICENSE' }\n  spec.authors      = { 'A' => 'a@example.com' }\n  spec.source       = { :git => 'https://example.com/demo.git', :tag => \"v#{spec.version}\" }\nend\n";

#[test]
fn podspecs_are_found_versioned_and_checked() {
    let config = "[publish.cocoapods]\nrepository = 'o/specs'";
    let fixture = Fixture::new(&[("Demo.podspec", POD)]).tag(&["v1.0.0"]).touch("feat: x", "Sources/A.swift");
    let plan = fixture.plan(config);
    assert_eq!(names(&plan), [("Demo", "Demo", "v1.1.0")]);
    assert_eq!(release(&plan, "Demo").package.license.as_deref(), Some("MIT"));
    assert_eq!(rewritten(&fixture, config)["Demo.podspec"], POD.replace("\"1.0.0\"", "\"1.1.0\""));
    assert_eq!(problems(&[("Demo.podspec", POD)], config), [""; 0]);
    let bad = "Pod::Spec.new do |s|\n  s.name = 'Demo'\n  s.version = '1.0.0'\n  s.source = { :git => 'x', :tag => '1.0.0' }\nend\n";
    check(&problems(&[("Demo.podspec", bad)], config), &["`summary`", "`homepage`", "`license`", "`authors`", "names a tag by its text"]);
    // A pod of a Flutter plugin or of a React Native package has no version of its own.
    let inside = [
        ("package.json", r#"{"name":"rn","version":"3.0.0"}"#),
        ("rn.podspec", "Pod::Spec.new do |s|\n  s.name = 'rn'\n  s.version = package['version']\nend\n"),
    ];
    let plan = Fixture::new(&inside).tag(&["v3.0.0"]).touch("fix: x", "ios/A.swift").plan(config);
    assert_eq!(names(&plan), [("rn", "rn", "v3.0.1")]);
}

#[test]
fn a_package_for_npm_and_jsr_has_one_version_and_one_tag() {
    let jsr = "{\n  // comments are fine\n  \"name\": \"@demo/text\",\n  \"version\": \"1.0.0\",\n  \"exports\": \"./mod.ts\"\n}\n";
    let tool = "{\n  \"name\": \"@demo/tool\",\n  \"exports\": { \".\": \"./gone.ts\" },\n  \"imports\": { \"text\": \"jsr:@demo/text@^1.0.0/part\", \"x\": \"npm:x@1\" }\n}\n";
    let files = [
        ("text/package.json", r#"{"name":"@demo/text","version":"1.0.0","license":"MIT"}"#),
        ("text/jsr.json", jsr),
        ("text/mod.ts", ""),
        ("tool/deno.json", tool),
        ("deno.json", "{\"workspace\": [\"text\", \"tool\"]}"),
    ];
    let config = "[publish.jsr]\n[publish.npm]";
    let fixture = Fixture::new(&files).tag(&["@demo/text-v1.0.0", "@demo/tool-v1.0.0"]).touch("feat: x", "text/mod.ts");
    let plan = fixture.plan(config);
    let mut found = names(&plan);
    found.sort_unstable();
    let expected = [
        ("@demo/tool", "@demo/tool", "@demo/tool-v1.0.1"),
        ("jsr:@demo/text", "@demo/text", "@demo/text-v1.1.0"),
        ("npm:@demo/text", "@demo/text", "@demo/text-v1.1.0"),
    ];
    assert_eq!(found, expected);
    let after = rewritten(&fixture, config);
    assert_eq!(after["text/jsr.json"], jsr.replace("1.0.0", "1.1.0"));
    let moved = tool.replace("^1.0.0", "^1.1.0").replace("\"@demo/tool\",", "\"@demo/tool\",\n  \"version\": \"1.0.1\",");
    assert_eq!(after["tool/deno.json"], moved);
    check(
        &problems(&files, "[publish.jsr]"),
        &["text/jsr.json: it has no `license`", "tool/deno.json: it has no `license`", "./gone.ts, which does not exist"],
    );
}

#[test]
fn a_go_module_that_nobody_could_install_is_found_before_it_is_tagged() {
    let module = "module example.com/demo\n\nrequire example.com/other v1.0.0\n\nreplace example.com/other => ../other\n";
    check(&problems(&[("go.mod", module)], "[publish.go]"), &["it replaces `example.com/other` with a directory"]);
    let next = |module: &str, tag: &str, message: &str| {
        let fixture = Fixture::new(&[("go.mod", &format!("module {module}\n"))]).tag(&[tag]).touch(message, "a.go");
        go_versions(&fixture.plan("[publish.go]")).into_iter().map(|found| found.problem).collect::<Vec<_>>()
    };
    assert_eq!(next("example.com/demo", "v1.0.0", "feat: x"), [""; 0]);
    assert!(next("example.com/demo", "v1.0.0", "feat!: x")[0].contains("`example.com/demo/v2`"));
    assert!(next("example.com/demo/v2", "v2.0.0", "feat!: x")[0].contains("`example.com/demo/v3`"));
    assert_eq!(next("example.com/demo/v3", "v3.0.0", "feat: x"), [""; 0]);
    assert_eq!(next("gopkg.in/demo.v2", "v2.0.0", "fix: x"), [""; 0]);
}
