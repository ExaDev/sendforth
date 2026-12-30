//! Packages on their way to registries, and people installing them from there.

use crate::registries::Registries;
use crate::{Demo, run};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

/// A demo whose jobs can prove who they are to registries that stand in for the real ones.
pub fn publisher(files: &[(&str, &str)], tags: &[&str]) -> (Demo, Registries) {
    let (mut demo, registries) = (Demo::new(), Registries::start());
    demo.environment.extend(registries.identity());
    let home = demo.directory.path().join("cargo");
    std::fs::create_dir(&home).unwrap();
    demo.environment.push(("CARGO_HOME", home.display().to_string()));
    demo.environment.push(("npm_config_registry", format!("{}/npm/", registries.url)));
    demo.environment.push(("npm_config_cache", demo.directory.path().join("npm").display().to_string()));
    let ignored = "target\nnode_modules\n/dist\n/packages\n/plan.json\n";
    let configuration = registries.configuration();
    demo.commit("feat: start", &[files, &[(".gitignore", ignored), ("sendforth.toml", &configuration)]].concat());
    for tag in tags {
        demo.git(&["tag", tag]);
    }
    (demo, registries)
}

/// Makes Cargo find crates.io in the registry that stands in for it. Cargo cannot pack a crate together with another that it needs while a mirror is set.
pub fn mirror(demo: &Demo, registries: &Registries) {
    // Without multiplexing Cargo does not ask to go on in HTTP/2, which this server cannot do.
    let settings = format!(
        "[http]\nmultiplexing = false\n[source.crates-io]\nreplace-with = 'here'\n[source.here]\nregistry = 'sparse+{}/index/'\n",
        registries.url
    );
    std::fs::write(demo.directory.path().join("cargo/config.toml"), settings).unwrap();
}

fn push(demo: &Demo) {
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
}

fn packages(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

const LOCK: &str = "version = 4\n\n[[package]]\nname = \"demo-core\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"demo-tool\"\nversion = \"1.0.0\"\ndependencies = [\n \"demo-core\",\n]\n";

#[test]
fn a_crate_that_did_not_reach_crates_io_is_published_by_the_next_run() {
    let (demo, registries) = publisher(
        &[
            ("Cargo.toml", "[workspace]\nresolver = '2'\nmembers = ['core', 'tool']\n"),
            ("Cargo.lock", LOCK),
            ("core/Cargo.toml", "[package]\nname = 'demo-core'\nversion = '1.0.0'\nedition = '2021'\ndescription = 'A'\nlicense = 'MIT'\n"),
            ("core/src/lib.rs", "pub fn text() -> &'static str {\n    \"old\"\n}\n"),
            (
                "tool/Cargo.toml",
                "[package]\nname = 'demo-tool'\nversion = '1.0.0'\nedition = '2021'\ndescription = 'B'\nlicense = 'MIT'\nreadme = 'README.md'\n[dependencies]\ndemo-core = {path = '../core', version = '1.0.0'}\n",
            ),
            ("tool/README.md", "# Tool\n"),
            ("tool/src/main.rs", "fn main() {\n    println!(\"{}\", demo_core::text());\n}\n"),
        ],
        &["demo-core-v1.0.0", "demo-tool-v1.0.0"],
    );
    ["demo-core", "demo-tool"].iter().for_each(|name| registries.know_crate(name));
    demo.commit("feat: speak", &[("core/src/lib.rs", "pub fn text() -> &'static str {\n    \"new\"\n}\n")]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    assert_eq!(packages(&demo.path().join("packages")), ["demo-core-1.1.0.crate", "demo-tool-1.0.1.crate"]);
    assert!(demo.ok(&["publish", "cargo", "--plan", "plan.json", "--dry-run"]).contains("would publish demo-tool 1.0.1"));
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    registries.state().busy = 1;
    registries.state().refused.push("demo-tool".to_owned());
    assert!(demo.error(&["publish", "cargo", "--plan", "plan.json"]).contains("refused for the test"));
    assert_eq!(registries.state().published, ["demo-core 1.1.0"]);
    demo.step("finalise");

    // The next run starts from nothing but the repository and the registry.
    mirror(&demo, &registries);
    std::fs::remove_dir_all(demo.path().join("packages")).unwrap();
    demo.sync();
    let plan = demo.plan();
    assert_eq!((&plan["releases"], &plan["unpublished"][0]["release"]["tag"]), (&json!([]), &json!("demo-tool-v1.0.1")));
    demo.step("pack");
    assert_eq!(packages(&demo.path().join("packages")), ["demo-tool-1.0.1.crate"]);
    assert_eq!(demo.git(&["worktree", "list"]).lines().count(), 1);
    demo.ok(&["publish", "cargo", "--plan", "plan.json"]);
    assert_eq!(registries.state().published, ["demo-core 1.1.0", "demo-tool 1.0.1"]);
    assert!(demo.ok(&["publish", "cargo", "--plan", "plan.json"]).contains("already done: publish demo-tool 1.0.1"));
    assert_eq!(demo.plan()["unpublished"], Value::Null);

    let root = demo.directory.path().join("installed");
    run(demo.command("cargo", demo.directory.path()).args(["install", "--quiet", "demo-tool", "--root"]).arg(&root));
    assert_eq!(run(&mut Command::new(root.join("bin/demo-tool"))), "new");
}

fn npm(directory: &Path, demo: &Demo) -> Command {
    demo.command(if cfg!(windows) { "npm.cmd" } else { "npm" }, directory)
}

#[test]
fn an_npm_package_is_published_after_the_one_it_needs() {
    let manifest = |name: &str, rest: &str| format!("{{\"name\": \"{name}\", \"version\": \"1.0.0\", \"main\": \"index.js\"{rest}}}\n");
    let (demo, registries) = publisher(
        &[
            ("package.json", "{\"private\": true, \"workspaces\": [\"text\", \"tool\"]}\n"),
            ("text/package.json", &manifest("@demo/text", ", \"publishConfig\": {\"access\": \"public\"}, \"repository\": \"o/demo\"")),
            ("text/index.js", "module.exports = 'old';\n"),
            ("tool/package.json", &manifest("demo-tool", ", \"bin\": \"index.js\", \"dependencies\": {\"@demo/text\": \"^1.0.0\"}")),
            ("tool/index.js", "#!/usr/bin/env node\nconsole.log(require('@demo/text'));\n"),
            ("tool/README.md", "# Tool\n"),
        ],
        &["demo-text-v1.0.0", "@demo/text-v1.0.0", "demo-tool-v1.0.0"],
    );
    ["@demo/text", "demo-tool"].iter().for_each(|name| registries.know_npm(name));
    demo.commit("feat: speak", &[("text/index.js", "module.exports = 'new';\n")]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    assert_eq!(packages(&demo.path().join("packages")), ["demo-text-1.1.0.tgz", "demo-tool-1.0.1.tgz"]);
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    assert_eq!(registries.state().published, ["@demo/text 1.1.0", "demo-tool 1.0.1"]);
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    assert_eq!(registries.state().published.len(), 2);
    {
        let state = registries.state();
        let text = &state.npm["@demo/text"]["versions"]["1.1.0"];
        assert_eq!((&text["_access"], &text["repository"]["url"]), (&json!("public"), &json!("git+https://github.com/o/demo.git")));
        let tool = &state.npm["demo-tool"];
        assert_eq!((&tool["dist-tags"]["latest"], &tool["versions"]["1.0.1"]["bin"]), (&json!("1.0.1"), &json!({"demo-tool": "index.js"})));
        assert_eq!(tool["versions"]["1.0.1"]["readme"], "# Tool\n");
    }
    let user = demo.directory.path().join("user");
    std::fs::create_dir(&user).unwrap();
    std::fs::write(user.join("package.json"), "{}").unwrap();
    // The versions are newer than the week that a careful user waits.
    run(npm(&user, &demo).args(["install", "--no-audit", "--no-fund", "--min-release-age=0", "demo-tool"]));
    assert_eq!(run(Command::new("node").current_dir(&user).arg("node_modules/demo-tool/index.js")), "new");
}

#[test]
fn a_package_that_lacks_its_entry_point_is_not_packed() {
    let manifest =
        "{\"name\": \"demo\", \"version\": \"1.0.0\", \"exports\": {\".\": {\"types\": \"./index.d.ts\", \"default\": \"./index.js\"}}}\n";
    let (demo, _) = publisher(&[("package.json", manifest), ("index.js", "")], &["v1.0.0"]);
    demo.commit("fix: more", &[("other.js", "")]);
    push(&demo);
    demo.plan();
    assert!(demo.error(&["pack", "--plan", "plan.json"]).contains("does not hold ./index.d.ts"));
}

#[test]
fn a_plan_cannot_send_credentials_to_a_registry_of_its_own_choice() {
    let (mut demo, registries) = publisher(
        &[
            ("a/Cargo.toml", "[package]\nname = 'demo-a'\nversion = '1.0.0'\ndescription = 'A'\nlicense = 'MIT'\n"),
            ("b/package.json", "{\"name\": \"demo-b\", \"version\": \"1.0.0\"}\n"),
            ("c/pyproject.toml", "[project]\nname = 'demo-c'\nversion = '1.0.0'\n"),
        ],
        &[],
    );
    push(&demo);
    demo.plan();
    std::fs::create_dir(demo.path().join("packages")).unwrap();
    demo.environment.retain(|(name, _)| *name != "SENDFORTH_REGISTRIES");
    for (name, value) in [("NPM_TOKEN", "t"), ("CARGO_REGISTRY_TOKEN", "t"), ("PYPI_TOKEN", "t")] {
        demo.environment.push((name, value.to_owned()));
    }
    for registry in ["cargo", "npm", "python"] {
        let error = demo.error(&["publish", registry, "--plan", "plan.json"]);
        assert!(error.contains("set SENDFORTH_REGISTRIES"), "{registry}: {error}");
    }
    assert!(registries.state().tokens.is_empty());
}

#[test]
fn a_file_that_holds_another_package_than_its_name_says_is_not_published() {
    let manifest = "[package]\nname = 'demo'\nversion = '1.0.0'\ndescription = 'A'\nlicense = 'MIT'\n";
    let project = "[project]\nname = 'demo_text'\nversion = '1.0.0'\n";
    let (demo, registries) = publisher(&[("a/Cargo.toml", manifest), ("b/pyproject.toml", project)], &[]);
    push(&demo);
    demo.plan();
    let packages = demo.path().join("packages");
    distributions(&packages, "demo_other", "1.0.0");
    for end in ["-py3-none-any.whl", ".tar.gz"] {
        std::fs::rename(packages.join(format!("demo_other-1.0.0{end}")), packages.join(format!("demo_text-1.0.0{end}"))).unwrap();
    }
    let file = std::fs::File::create(packages.join("demo-1.0.0.crate")).unwrap();
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::fast()));
    let other = manifest.replace("1.0.0", "2.0.0");
    let mut header = tar::Header::new_ustar();
    header.set_size(other.len().try_into().unwrap());
    archive.append_data(&mut header, "demo-1.0.0/Cargo.toml", other.as_bytes()).unwrap();
    archive.into_inner().unwrap().finish().unwrap();
    assert!(demo.error(&["publish", "cargo", "--plan", "plan.json"]).contains("holds `2.0.0`, and the plan has `1.0.0`"));
    assert!(demo.error(&["publish", "python", "--plan", "plan.json"]).contains("holds `demo_other 1.0.0`"));
    assert!(registries.state().published.is_empty());
}

#[test]
fn a_private_npm_package_keeps_its_newest_version_as_the_latest() {
    let manifest = "{\"name\": \"@demo/own\", \"version\": \"1.0.0\", \"publishConfig\": {\"access\": \"restricted\"}}\n";
    let (demo, registries) = publisher(&[("package.json", manifest), ("index.js", "")], &["v1.0.0"]);
    {
        let mut state = registries.state();
        state.npm.insert(
            "@demo/own".to_owned(),
            json!({"name": "@demo/own", "versions": {"1.0.0": {}, "3.0.0": {}}, "dist-tags": {"latest": "3.0.0"}}),
        );
        state.hidden.push("@demo/own".to_owned());
        state.write_only = true;
    }
    demo.commit("fix: more", &[("other.js", "")]);
    push(&demo);
    // The registry says the same of a private package and of none, so nothing is concluded from it.
    assert!(demo.plan()["warnings"].to_string().contains("private or not there"));
    demo.step("pack");
    assert!(demo.error(&["publish", "npm", "--plan", "plan.json"]).contains("does not say which version of @demo/own is the latest"));
    registries.state().write_only = false;
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    let state = registries.state();
    assert_eq!(state.published, ["@demo/own 1.0.1"]);
    assert_eq!(state.npm["@demo/own"]["dist-tags"], json!({"latest": "3.0.0", "release-1.0.x": "1.0.1"}));
}

#[test]
fn a_version_that_waits_for_its_pull_request_is_not_published() {
    let (demo, registries) =
        publisher(&[("package.json", "{\n  \"name\": \"demo\",\n  \"version\": \"1.0.0\"\n}\n"), ("index.js", "")], &["v1.0.0"]);
    registries.state().npm.insert("demo".to_owned(), json!({"name": "demo", "versions": {"1.0.0": {}}, "dist-tags": {"latest": "1.0.0"}}));
    let configuration = format!("{}[commit]\nmode = 'pull-request'\n", registries.configuration());
    demo.commit("feat: more", &[("other.js", ""), ("sendforth.toml", &configuration)]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    assert!(demo.ok(&["publish", "npm", "--plan", "plan.json"]).contains("Nothing to do"));
    demo.there(&["update-ref", "refs/heads/main", "refs/heads/sendforth/release"]);
    demo.sync();
    demo.plan();
    demo.step("pack");
    demo.ok(&["publish", "npm", "--plan", "plan.json"]);
    assert_eq!(registries.state().published, ["demo 1.1.0"]);
}

#[test]
fn a_python_version_is_whole_once_every_build_has_given_its_wheel() {
    let project = "[project]\nname = 'demo_text'\nversion = '1.0.0'\n";
    let (demo, registries) = publisher(&[("pyproject.toml", project), ("demo_text.py", "")], &["v1.0.0"]);
    let configuration = |targets: &str| {
        format!("{}[build.wheel]\nkind = 'maturin'\npackage = 'demo_text'\ntargets = [{targets}]\n", registries.configuration())
    };
    let two = configuration("'x86_64-unknown-linux-gnu', 'aarch64-apple-darwin'");
    demo.commit("feat: more", &[("other.py", ""), ("sendforth.toml", &two)]);
    push(&demo);
    assert_eq!(demo.plan()["jobs"].as_array().unwrap().len(), 2);
    let dist = demo.path().join("dist");
    distributions(&dist, "demo_text", "1.1.0");
    std::fs::remove_file(dist.join("demo_text-1.1.0.tar.gz")).unwrap();
    let publish = ["publish", "python", "--plan", "plan.json", "dist"];
    assert!(demo.error(&publish).contains("has 1 of its 2 wheels"));
    std::fs::copy(dist.join("demo_text-1.1.0-py3-none-any.whl"), dist.join("demo_text-1.1.0-py3-none-macosx_11_0_arm64.whl")).unwrap();
    // An index cannot ask for the identity that PyPI takes.
    registries.state().audience = Some("pypi".to_owned());
    assert!(demo.error(&publish).contains("meant for another index"));
    registries.state().audience = None;
    registries.state().refused.push("demo_text-1.1.0-py3-none-macosx_11_0_arm64.whl".to_owned());
    demo.error(&publish);
    assert_eq!(registries.state().published, ["demo_text-1.1.0-py3-none-any.whl"]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.sync();
    demo.commit("ci: test more", &[("test.yml", "")]);
    push(&demo);
    let again = demo.plan();
    assert_eq!((&again["unpublished"][0]["release"]["tag"], again["jobs"].as_array().unwrap().len()), (&json!("v1.1.0"), 2));
    demo.ok(&publish);
    assert_eq!(demo.plan()["unpublished"], Value::Null);
    // A target that is added later does not make the versions before it incomplete.
    demo.commit(
        "ci: build more",
        &[("sendforth.toml", &two.replace("'aarch64-apple-darwin'", "'aarch64-apple-darwin', 'x86_64-apple-darwin'"))],
    );
    push(&demo);
    assert_eq!(demo.plan()["unpublished"], Value::Null);
}

#[test]
fn a_python_package_without_a_manifest_is_the_wheels_of_a_build() {
    let (demo, registries) = publisher(&[("demo.c", "")], &["v1.0.0"]);
    let configuration = |build: &str| {
        format!(
            "{}[packages.demo_text]\npath = '.'\necosystem = 'python'\ntag = 'v{{version}}'\nbuild = '{build}'\n[build.bindings]\nkind = 'command'\nrun = ['true']\ntargets = ['x86_64-unknown-linux-gnu', 'aarch64-apple-darwin']\n",
            registries.configuration()
        )
    };
    demo.commit("feat: more", &[("other.c", ""), ("sendforth.toml", &configuration("absent"))]);
    push(&demo);
    assert!(demo.error(&["plan"]).contains("no build named `absent`"));
    demo.commit("fix: name the build", &[("sendforth.toml", &configuration("bindings"))]);
    push(&demo);
    demo.ok(&["check"]);
    assert_eq!(demo.plan()["jobs"].as_array().unwrap().len(), 2);
    // There is no source to pack.
    demo.step("pack");
    assert!(!demo.path().join("packages").exists());
    let dist = demo.path().join("dist");
    distributions(&dist, "demo_text", "1.1.0");
    std::fs::remove_file(dist.join("demo_text-1.1.0.tar.gz")).unwrap();
    let publish = ["publish", "python", "--plan", "plan.json", "dist"];
    assert!(demo.error(&publish).contains("has 1 of its 2 wheels"));
    demo.step("release");
    demo.sync();
    demo.commit("ci: test more", &[("test.yml", "")]);
    push(&demo);
    // The version did not reach the index, so its wheels are built again from its tag.
    let again = demo.plan();
    assert_eq!((&again["unpublished"][0]["release"]["tag"], again["jobs"].as_array().unwrap().len()), (&json!("v1.1.0"), 2));
    std::fs::copy(dist.join("demo_text-1.1.0-py3-none-any.whl"), dist.join("demo_text-1.1.0-py3-none-macosx_11_0_arm64.whl")).unwrap();
    demo.ok(&publish);
    assert_eq!(demo.plan()["unpublished"], Value::Null);
}

#[test]
fn an_npm_package_without_a_manifest_is_put_together_after_its_build() {
    let (demo, registries) = publisher(&[("demo.c", "")], &["v1.0.0"]);
    registries.know_npm("demo");
    let build = "[build.bindings]\nkind = 'command'\nrun = ['true']\ntargets = ['x86_64-unknown-linux-gnu']\n";
    let package = "[packages.demo]\npath = 'npm'\necosystem = 'npm'\nsources = ['*.c']\ntag = 'v{version}'\nbuild = 'bindings'\n";
    let configuration = format!("{}{package}{build}", registries.configuration());
    demo.commit("feat: more", &[("demo.c", "1"), ("sendforth.toml", &configuration)]);
    push(&demo);
    demo.ok(&["check"]);
    let plan = demo.plan();
    assert_eq!((&plan["releases"][0]["tag"], plan["jobs"].as_array().unwrap().len()), (&json!("v1.1.0"), 1));
    // A job that has the tools of another language packs for that one alone.
    demo.ok(&["pack", "--plan", "plan.json", "python"]);
    assert!(demo.error(&["pack", "--plan", "plan.json", "npm"]).contains("npm has no package.json"));
    let together = demo.path().join("npm");
    std::fs::create_dir(&together).unwrap();
    std::fs::write(together.join("package.json"), "{\"name\": \"demo\", \"version\": \"1.1.0\", \"main\": \"index.js\"}\n").unwrap();
    std::fs::write(together.join("index.js"), "").unwrap();
    demo.ok(&["pack", "--plan", "plan.json", "npm"]);
    assert_eq!(packages(&demo.path().join("packages")), ["demo-1.1.0.tgz"]);
    std::fs::remove_dir_all(together).unwrap();
    demo.step("release");
    demo.sync();
    demo.commit("ci: test more", &[("test.yml", "")]);
    push(&demo);
    // No commit holds what the build made, so nothing can pack that version again.
    let plan = demo.plan();
    assert!(plan["warnings"].to_string().contains("does not have demo 1.1.0"), "{plan}");
    assert_eq!(plan["unpublished"], Value::Null);
}

/// The files of a Python version that has a wheel and a source.
fn distributions(directory: &Path, name: &str, version: &str) {
    std::fs::create_dir_all(directory).unwrap();
    let metadata = format!("Metadata-Version: 2.4\nName: {name}\nVersion: {version}\nClassifier: A :: B\nClassifier: C\n\n# Demo\n");
    let information = format!("{name}-{version}.dist-info");
    let files = [
        (format!("{name}.py"), "text = 'new'\n".to_owned()),
        (format!("{information}/METADATA"), metadata.clone()),
        (format!("{information}/WHEEL"), "Wheel-Version: 1.0\nGenerator: t\nRoot-Is-Purelib: true\nTag: py3-none-any\n".to_owned()),
        (
            format!("{information}/RECORD"),
            format!("{name}.py,,\n{information}/METADATA,,\n{information}/WHEEL,,\n{information}/RECORD,,\n"),
        ),
    ];
    let mut wheel = zip::ZipWriter::new(std::fs::File::create(directory.join(format!("{name}-{version}-py3-none-any.whl"))).unwrap());
    for (path, text) in files {
        wheel.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
        wheel.write_all(text.as_bytes()).unwrap();
    }
    wheel.finish().unwrap();
    let file = std::fs::File::create(directory.join(format!("{name}-{version}.tar.gz"))).unwrap();
    let mut source = tar::Builder::new(flate2::write::GzEncoder::new(file, flate2::Compression::fast()));
    let mut header = tar::Header::new_ustar();
    header.set_size(metadata.len().try_into().unwrap());
    header.set_mode(0o644);
    source.append_data(&mut header, format!("{name}-{version}/PKG-INFO"), metadata.as_bytes()).unwrap();
    source.into_inner().unwrap().finish().unwrap();
}

#[test]
fn a_python_version_that_arrived_in_part_is_completed() {
    let project = "[project]\nname = 'demo_text'\nversion = '1.0.0'\n[build-system]\nrequires = ['setuptools']\nbuild-backend = 'setuptools.build_meta'\n";
    let (demo, registries) = publisher(&[("pyproject.toml", project), ("demo_text.py", "text = 'new'\n")], &["v1.0.0"]);
    demo.commit("fix: more", &[("other.py", "")]);
    push(&demo);
    demo.plan();
    assert!(
        demo.run(&["publish", "python", "--plan", "plan.json", "."]).stderr.starts_with(b"error: no wheel or source of demo-text 1.0.1")
    );
    distributions(&demo.path().join("dist"), "demo_text", "1.0.1");
    let publish = ["publish", "python", "--plan", "plan.json", "dist"];
    registries.state().refused.push("demo_text-1.0.1.tar.gz".to_owned());
    demo.error(&publish);
    assert_eq!(registries.state().published, ["demo_text-1.0.1-py3-none-any.whl"]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    // A wheel alone looks like a whole version until the project has had a source, so this run finishes with the same plan.
    demo.ok(&publish);
    assert_eq!(registries.state().published, ["demo_text-1.0.1-py3-none-any.whl", "demo_text-1.0.1.tar.gz"]);
    demo.ok(&publish);
    {
        let state = registries.state();
        assert_eq!(state.published.len(), 2);
        let (fields, _) = &state.python[0];
        assert_eq!((&fields["filetype"], &fields["pyversion"]), (&vec!["bdist_wheel".to_owned()], &vec!["py3".to_owned()]));
        assert_eq!(
            (&fields["classifiers"], &fields["description"]),
            (&vec!["A :: B".to_owned(), "C".to_owned()], &vec!["# Demo\n".to_owned()])
        );
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let place = demo.directory.path().join("site");
    run(demo
        .command(python, demo.directory.path())
        .args(["-m", "pip", "install", "--quiet", "--isolated", "--index-url", &format!("{}/simple", registries.url), "--target"])
        .arg(&place)
        .arg("demo-text"));
    assert_eq!(run(Command::new(python).env("PYTHONPATH", &place).args(["-c", "import demo_text; print(demo_text.text)"])), "new");
}

/// Needs maturin, which not every machine has.
#[test]
#[ignore = "needs maturin; CI installs it for this test"]
fn a_wheel_and_an_npm_package_follow_the_crate_they_are_built_from() {
    let target = crate::host();
    let lock = LOCK.replace("demo-tool", "demo-wheel");
    let (demo, registries) = publisher(
        &[
            ("Cargo.toml", "[workspace]\nresolver = '2'\nmembers = ['core', 'python']\n"),
            ("Cargo.lock", &lock),
            (
                "core/Cargo.toml",
                "[package]\nname = 'demo-core'\nversion = '1.0.0'\nedition = '2021'\ndescription = 'A'\nlicense = 'MIT'\n[lib]\ncrate-type = ['rlib', 'cdylib']\n",
            ),
            ("core/src/lib.rs", "pub fn text() -> &'static str {\n    \"old\"\n}\n"),
            (
                "python/Cargo.toml",
                "[package]\nname = 'demo-wheel'\nversion = '1.0.0'\nedition = '2021'\npublish = false\n[dependencies]\ndemo-core = {path = '../core', version = '1.0.0'}\n",
            ),
            ("python/src/main.rs", "fn main() {\n    println!(\"{}\", demo_core::text());\n}\n"),
            (
                "python/pyproject.toml",
                "[project]\nname = 'demo-wheel'\ndynamic = ['version']\nrequires-python = '>=3.9'\n[build-system]\nrequires = ['maturin>=1']\nbuild-backend = 'maturin'\n[tool.maturin]\nbindings = 'bin'\n",
            ),
            (
                "node/package.json",
                "{\"name\": \"demo-node\", \"version\": \"1.0.0\", \"main\": \"core.bin\", \"files\": [\"core.bin\"], \"scripts\": {\"prepack\": \"cargo build --release --manifest-path ../core/Cargo.toml && node copy.js\"}}\n",
            ),
            (
                "node/copy.js",
                "require('fs').copyFileSync('../target/release/libdemo_core.' + (process.platform === 'darwin' ? 'dylib' : 'so'), 'core.bin');\n",
            ),
        ],
        &["demo-core-v1.0.0", "demo-wheel-v1.0.0", "demo-node-v1.0.0"],
    );
    registries.know_crate("demo-core");
    registries.know_npm("demo-node");
    let configuration =
        format!("{}[build.wheel]\nkind = 'maturin'\npackage = 'demo-wheel'\ntargets = ['{target}']\n", registries.configuration());
    demo.commit(
        "feat: speak",
        &[("sendforth.toml", &configuration), ("core/src/lib.rs", "pub fn text() -> &'static str {\n    \"new\"\n}\n")],
    );
    push(&demo);
    let plan = demo.plan();
    let releases: Vec<(&str, &str)> = plan["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|release| (release["package"]["id"].as_str().unwrap(), release["version"].as_str().unwrap()))
        .collect();
    assert_eq!(releases[0], ("demo-core", "1.1.0"), "{releases:?}");
    assert!(releases[1..].contains(&("demo-wheel", "1.0.1")) && releases[1..].contains(&("demo-node", "1.0.1")), "{releases:?}");
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.step("pack");
    for registry in ["cargo", "npm", "python"] {
        demo.ok(&["publish", registry, "--plan", "plan.json", "dist", "packages"]);
    }
    let published = registries.state().published.clone();
    assert_eq!((published[0].as_str(), published[1].as_str(), published.len()), ("demo-core 1.1.0", "demo-node 1.0.1", 4), "{published:?}");
    assert!(published[2].ends_with(".whl") && published[3] == "demo_wheel-1.0.1.tar.gz", "{published:?}");
    let place = demo.directory.path().join("site");
    run(demo
        .command("python3", demo.directory.path())
        .args([
            "-m",
            "pip",
            "install",
            "--quiet",
            "--isolated",
            "--only-binary",
            ":all:",
            "--index-url",
            &format!("{}/simple", registries.url),
            "--target",
        ])
        .arg(&place)
        .arg("demo-wheel"));
    assert_eq!(run(&mut Command::new(place.join("bin/demo-wheel"))), "new");
}

/// Two npm packages with a change each, of which `old` has a first version on the registry.
fn several(old: &[&str]) -> (Demo, Registries) {
    let manifest = |name: &str| format!("{{\"name\": \"{name}\", \"version\": \"1.0.0\", \"main\": \"index.js\"}}\n");
    let (demo, registries) = publisher(
        &[("a/package.json", &manifest("a")), ("a/index.js", ""), ("b/package.json", &manifest("b")), ("b/index.js", "")],
        &["a-v1.0.0", "b-v1.0.0"],
    );
    old.iter().for_each(|name| registries.know_npm(name));
    demo.commit("fix: both", &[("a/index.js", "1"), ("b/index.js", "1")]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.step("finalise");
    (demo, registries)
}

#[test]
fn a_first_version_says_what_it_needs_and_takes_a_token_that_only_makes_new_packages() {
    let (mut demo, registries) = several(&["a"]);
    let publish = ["publish", "npm", "--plan", "plan.json"];
    // `a` could go, and nothing does: a person sees everything that is missing before the first upload.
    let refused = demo.error(&publish);
    assert!(refused.contains("127.0.0.1 has no package named `b` yet; its first version needs a token: set it in NPM_TOKEN"), "{refused}");
    assert_eq!(registries.state().published, [""; 0]);
    assert!(demo.ok(&["publish", "npm", "--plan", "plan.json", "--dry-run"]).contains("note: 127.0.0.1 has no package named `b` yet"));
    registries.state().starters.push("st4rt".to_owned());
    demo.environment.push(("NPM_TOKEN", "st4rt".to_owned()));
    demo.ok(&publish);
    // The token would be refused for `a`, which the workflow's own identity publishes.
    assert_eq!(registries.state().published, ["a 1.0.1", "b 1.0.1"]);
}

#[test]
fn a_first_version_in_a_scope_is_found_before_anything_is_sent() {
    let new = "{\"name\": \"@demo/new\", \"version\": \"1.0.0\", \"publishConfig\": {\"access\": \"public\"}}\n";
    let (demo, registries) = publisher(
        &[
            ("a/package.json", "{\"name\": \"a\", \"version\": \"1.0.0\"}\n"),
            ("a/index.js", ""),
            ("new/package.json", new),
            ("new/index.js", ""),
        ],
        &["a-v1.0.0"],
    );
    registries.know_npm("a");
    demo.commit("fix: both", &[("a/index.js", "1"), ("new/index.js", "1")]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    let refused = demo.error(&["publish", "npm", "--plan", "plan.json"]);
    assert!(refused.contains("has no package named `@demo/new` yet") && refused.contains("NPM_TOKEN"), "{refused}");
    assert_eq!(registries.state().published, [""; 0]);
}

#[test]
fn a_registry_that_limits_uploads_is_waited_for_or_left_to_the_next_run() {
    let (demo, registries) = several(&["a", "b"]);
    registries.state().limit = Some((1, 900));
    let refused = demo.error(&["publish", "npm", "--plan", "plan.json", "--wait", "10"]);
    assert!(refused.contains("takes no more packages for 900 seconds, which is longer than `--wait` allows"), "{refused}");
    assert!(refused.contains("It has a 1.0.1, and b 1.0.1 is left"), "{refused}");
    assert_eq!(registries.state().published, ["a 1.0.1"]);
    // Another run starts from nothing but the repository and the registry, and waits as long as it is told to.
    std::fs::remove_dir_all(demo.path().join("packages")).unwrap();
    demo.sync();
    assert_eq!(demo.plan()["unpublished"].as_array().unwrap().len(), 1);
    demo.step("pack");
    {
        let mut state = registries.state();
        (state.limit, state.busy) = (None, 2);
    }
    demo.ok(&["publish", "npm", "--plan", "plan.json", "--wait", "1"]);
    assert_eq!(registries.state().published, ["a 1.0.1", "b 1.0.1"]);
}

#[test]
fn a_crate_that_does_not_trust_the_workflow_is_published_with_the_stored_token() {
    let manifest =
        |name: &str| format!("[package]\nname = '{name}'\nversion = '1.0.0'\nedition = '2021'\ndescription = 'A'\nlicense = 'MIT'\n");
    let (mut demo, registries) = publisher(
        &[
            ("Cargo.toml", "[workspace]\nresolver = '2'\nmembers = ['a', 'b']\n"),
            (
                "Cargo.lock",
                &LOCK.replace("demo-core", "demo-a").replace("demo-tool", "demo-b").replace("dependencies = [\n \"demo-a\",\n]\n", ""),
            ),
            ("a/Cargo.toml", &manifest("demo-a")),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", &manifest("demo-b")),
            ("b/src/lib.rs", ""),
        ],
        &["demo-a-v1.0.0", "demo-b-v1.0.0"],
    );
    ["demo-a", "demo-b"].iter().for_each(|name| registries.know_crate(name));
    demo.commit("fix: both", &[("a/src/lib.rs", "// 1\n"), ("b/src/lib.rs", "// 1\n")]);
    push(&demo);
    demo.plan();
    demo.step("pack");
    registries.state().distrusting.push("demo-b".to_owned());
    let publish = ["publish", "cargo", "--plan", "plan.json"];
    assert!(demo.error(&publish).contains("the credential is for other crates"));
    assert_eq!(registries.state().published, ["demo-a 1.0.1"]);
    registries.state().owners.push("0wner".to_owned());
    demo.environment.push(("CARGO_REGISTRY_TOKEN", "0wner".to_owned()));
    demo.ok(&publish);
    assert_eq!(registries.state().published, ["demo-a 1.0.1", "demo-b 1.0.1"]);
}

#[test]
fn a_snapshot_publishes_to_a_dist_tag_without_git_tags() {
    let manifest = "{\"name\": \"demo\", \"version\": \"1.0.0\", \"main\": \"index.js\"}\n";
    let (demo, registries) = publisher(&[("package.json", manifest), ("index.js", "module.exports = 1;\n")], &["v1.0.0"]);
    registries.know_npm("demo");
    push(&demo);
    let tags_before = demo.git(&["tag", "--list"]);
    let plan: Value = serde_json::from_str(&demo.ok(&["plan", "--snapshot", "--output", "plan.json", "--json"])).unwrap();
    let version = plan["releases"][0]["version"].as_str().unwrap().to_owned();
    demo.ok(&["pack", "--plan", "plan.json", "npm"]);

    assert!(demo.error(&["publish", "npm", "--plan", "plan.json"]).contains("requires `--tag <TAG>`"));
    assert!(demo.error(&["publish", "npm", "--plan", "plan.json", "--tag", "latest"]).contains("`latest` dist-tag"));
    assert!(demo.error(&["publish", "cargo", "--plan", "plan.json", "--tag", "snapshot"]).contains("does not support dist-tags"));

    demo.ok(&["publish", "npm", "--plan", "plan.json", "--tag", "snapshot"]);
    assert_eq!(demo.git(&["tag", "--list"]), tags_before);
    {
        let state = registries.state();
        assert_eq!(state.published, [format!("demo {version}")]);
        assert_eq!(state.npm["demo"]["dist-tags"], json!({"latest": "1.0.0", "snapshot": version}));
    }
    assert!(demo.ok(&["publish", "npm", "--plan", "plan.json", "--tag", "snapshot"]).contains("already done"));
}
