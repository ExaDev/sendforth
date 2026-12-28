//! Packages on their way to Maven Central, pub.dev, JSR, a repository of podspecs and the proxy of Go modules.

use crate::Demo;
use crate::registries::Registries;
use crate::stores::Stores;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

/// A repository with one package released at 1.0.0 and a feature since.
fn changed(manifest: (&str, &str), configuration: &str) -> Demo {
    let demo = Demo::new();
    let ignored = "/packages\n/plan.json\n";
    demo.commit("feat: start", &[manifest, ("LICENSE", "MIT\n"), (".gitignore", ignored), ("sendforth.toml", configuration)]);
    demo.git(&["tag", "v1.0.0"]);
    demo.commit("feat: more", &[("src/more", "")]);
    demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
    demo
}

/// The variable that lets a job publish to the servers of a test.
fn trusted() -> (&'static str, String) {
    ("SENDFORTH_REGISTRIES", "127.0.0.1".to_owned())
}

/// Puts a file where `pack` would.
fn packed(demo: &Demo, name: &str, content: &[u8]) {
    let directory = demo.path().join("packages");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(name), content).unwrap();
}

/// A `.tar.gz` with one file.
fn archive(name: &str, text: &str) -> Vec<u8> {
    let mut packed = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_ustar();
    header.set_size(text.len().try_into().unwrap());
    header.set_mode(0o644);
    packed.append_data(&mut header, name, text.as_bytes()).unwrap();
    packed.into_inner().unwrap().finish().unwrap()
}

/// Uses `gpg`, which GitHub's Linux runners have.
#[test]
#[cfg(target_os = "linux")]
fn a_maven_bundle_is_signed_and_summed_and_a_refusal_says_why() {
    use std::io::{Cursor, Read as _, Write as _};
    use std::process::Command;
    let stores = Stores::start();
    let pom = "<project><groupId>com.example</groupId><artifactId>demo</artifactId><version>1.0.0</version></project>";
    let configuration = format!("[publish.maven]\nportal = '{0}/central'\nrepository = '{0}/maven'\n", stores.url);
    let mut demo = changed(("pom.xml", pom), &configuration);
    demo.environment.push(trusted());
    demo.plan();
    let mut bundle = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let jar = "com/example/demo/1.1.0/demo-1.1.0.jar";
    bundle.start_file(jar, zip::write::SimpleFileOptions::default()).unwrap();
    bundle.write_all(b"jar").unwrap();
    let bundle = bundle.finish().unwrap().into_inner();
    let mut older = zip::ZipWriter::new(Cursor::new(Vec::new()));
    older.start_file(jar.replace("1.1.0", "1.0.0"), zip::write::SimpleFileOptions::default()).unwrap();
    packed(&demo, "com.example.demo-1.1.0.maven.zip", &older.finish().unwrap().into_inner());
    let wrong = demo.error(&["publish", "maven", "--plan", "plan.json"]);
    assert!(wrong.contains("demo-1.0.0.jar, and the plan has com.example:demo 1.1.0"), "{wrong}");
    packed(&demo, "com.example.demo-1.1.0.maven.zip", &bundle);

    let home = demo.directory.path().join("gpg");
    std::fs::create_dir(&home).unwrap();
    let gpg = |arguments: &[&str]| {
        let mut command = Command::new("gpg");
        command.env("GNUPGHOME", &home).args(["--batch", "--pinentry-mode", "loopback", "--passphrase", "words"]).args(arguments);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    gpg(&["--quick-gen-key", "A <a@example.com>", "ed25519", "sign", "never"]);
    let publish = ["publish", "maven", "--plan", "plan.json"];
    let error = demo.error(&publish);
    assert!(error.contains("https://central.sonatype.com/publishing/namespaces") && error.contains("MAVEN_CENTRAL_USERNAME"), "{error}");
    demo.environment.extend([
        ("MAVEN_CENTRAL_USERNAME", "user".to_owned()),
        ("MAVEN_CENTRAL_PASSWORD", "pass".to_owned()),
        ("GPG_PRIVATE_KEY", gpg(&["--armor", "--export-secret-keys"])),
        ("GPG_PASSPHRASE", "words".to_owned()),
    ]);
    stores.state().fault = Some("no javadoc");
    assert!(demo.error(&publish).contains("no javadoc"));
    stores.state().fault = None;
    stores.state().bundles.clear();
    let planned = demo.ok(&[&publish[..], &["--dry-run"]].concat());
    assert_eq!(planned, "would publish com.example:demo 1.1.0 to Maven Central\n");
    demo.ok(&publish);
    let bundle = stores.state().bundles[0].clone();
    let mut bundle = zip::ZipArchive::new(Cursor::new(bundle)).unwrap();
    let mut read = |name: &str| {
        let mut content = Vec::new();
        bundle.by_name(name).unwrap().read_to_end(&mut content).unwrap();
        content
    };
    assert_eq!(read(&format!("{jar}.md5")), b"68995fcbf432492d15484d04a9d2ac40");
    assert_eq!(read(&format!("{jar}.sha1")).len(), 40);
    let file = demo.directory.path().join("demo.jar");
    std::fs::write(&file, read(jar)).unwrap();
    let signature = demo.directory.path().join("demo.jar.asc");
    std::fs::write(&signature, read(&format!("{jar}.asc"))).unwrap();
    gpg(&["--verify", signature.to_str().unwrap(), file.to_str().unwrap()]);
    // The portal knows of it before every server shows it.
    stores.state().behind = 1;
    demo.ok(&publish);
    assert_eq!(stores.state().bundles.len(), 1);
}

#[test]
fn a_dart_package_is_published_with_the_jobs_own_identity() {
    let (stores, registries) = (Stores::start(), Registries::start());
    let pubspec = "name: demo\nversion: 1.0.0\ndescription: d\nenvironment:\n  sdk: ^3.0.0\n";
    let mut demo = changed(("pubspec.yaml", pubspec), &format!("[publish.dart]\nserver = '{}/pub'\n", stores.url));
    demo.environment.push(trusted());
    stores.state().dart.push("1.0.0".to_owned());
    demo.plan();
    let package = archive("pubspec.yaml", &pubspec.replace("1.0.0", "1.1.0"));
    packed(&demo, "demo-1.1.0.pub.tar.gz", &archive("pubspec.yaml", pubspec));
    let publish = ["publish", "dart", "--plan", "plan.json"];
    // The name says one version, and the content another.
    assert!(demo.error(&publish).contains("holds demo 1.0.0, and the plan has demo 1.1.0"));
    packed(&demo, "demo-1.1.0.pub.tar.gz", &package);
    assert!(demo.error(&publish).contains("nothing says who publishes"));
    demo.environment.extend(registries.identity());
    packed(&demo, "demo-1.1.0.pub.tar.gz", &package);
    demo.ok(&publish);
    {
        let state = stores.state();
        assert_eq!((state.archive.as_slice(), state.dart.as_slice()), (package.as_slice(), &["1.0.0".to_owned(), "1.1.0".to_owned()][..]));
    }
    assert!(demo.ok(&publish).contains("already done: publish demo 1.1.0"));
}

#[test]
fn a_jsr_package_is_published_with_an_identity_for_that_package_alone() {
    let (stores, registries) = (Stores::start(), Registries::start());
    let manifest = "{\"name\": \"@demo/text\", \"version\": \"1.0.0\", \"exports\": \"./mod.ts\"}\n";
    let mut demo = changed(("jsr.json", manifest), &format!("[publish.jsr]\nregistry = '{}/jsr'\n", stores.url));
    demo.environment.extend(registries.identity());
    demo.plan();
    let package = archive("jsr.json", &manifest.replace("1.0.0", "1.1.0"));
    let publish = ["publish", "jsr", "--plan", "plan.json"];
    packed(&demo, "demo-text-1.1.0.jsr.tar.gz", &archive("jsr.json", manifest));
    assert!(demo.error(&publish).contains("holds @demo/text 1.0.0, and the plan has @demo/text 1.1.0"));
    packed(&demo, "demo-text-1.1.0.jsr.tar.gz", &package);
    stores.state().fault = Some("a type is slow");
    assert!(demo.error(&publish).contains("a type is slow"));
    stores.state().fault = None;
    demo.ok(&publish);
    let (query, authorization, body) = stores.state().package.clone();
    assert_eq!((query.as_str(), body.as_slice()), ("config=/jsr.json", package.as_slice()));
    let claims = authorization.strip_prefix("githuboidc ").unwrap().split('.').nth(1).unwrap().to_owned();
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
    let audience: Value = serde_json::from_str(claims["aud"].as_str().unwrap()).unwrap();
    let hash = sendforth::digest::of(package.as_slice()).unwrap();
    let expected = json!({"permission": "package/publish", "scope": "demo", "package": "text", "version": "1.1.0", "tarballHash": format!("sha256-{hash}")});
    assert_eq!(audience["permissions"], json!([expected]));
    assert!(demo.ok(&publish).contains("already done"));
}

#[test]
fn a_podspec_goes_into_the_repository_of_podspecs() {
    let podspec = "{\"name\": \"Demo\", \"version\": \"1.0.0\", \"summary\": \"d\"}\n";
    let mut demo = changed(("Demo.podspec.json", podspec), "[publish.cocoapods]\nrepository = 'o/specs'\n");
    let specs = demo.remote("specs");
    let seed = demo.git_in(&specs, &["commit-tree", "-m", "start", "4b825dc642cb6eb9a060e54bf8d69288fbee4904"]);
    demo.git_in(&specs, &["update-ref", "refs/heads/main", &seed]);
    demo.plan();
    let publish = ["publish", "cocoapods", "--plan", "plan.json"];
    packed(&demo, "Demo-1.1.0.podspec.json", podspec.as_bytes());
    assert!(demo.error(&publish).contains("holds Demo 1.0.0, and the plan has Demo 1.1.0"));
    demo.step("pack");
    assert!(demo.error(&publish).contains("set it in SENDFORTH_TAP_TOKEN"));
    demo.environment.push(("SENDFORTH_TAP_TOKEN", "t0ken".to_owned()));
    demo.ok(&publish);
    assert_eq!(demo.git_in(&specs, &["log", "-1", "--format=%s", "main"]), "[Add] Demo (1.1.0)");
    let written: Value = serde_json::from_str(&demo.git_in(&specs, &["show", "main:Demo/1.1.0/Demo.podspec.json"])).unwrap();
    assert_eq!(written, json!({"name": "Demo", "version": "1.1.0", "summary": "d"}));
    assert!(demo.ok(&publish).contains("already done: publish Demo 1.1.0 to o/specs"));
}

#[test]
fn a_go_module_is_fetched_by_the_proxy_once_its_tag_is_there() {
    let stores = Stores::start();
    let demo = changed(("go.mod", "module example.com/Demo\n"), &format!("[publish.go]\nproxy = '{}/go'\n", stores.url));
    stores.state().fetched.push("v1.0.0".to_owned());
    demo.plan();
    let publish = ["publish", "go", "--plan", "plan.json"];
    assert!(demo.error(&publish).contains("the tag v1.1.0 must be public before this step"));
    stores.state().tagged.push("v1.1.0".to_owned());
    demo.step("release");
    demo.step("finalise");
    // Asking what there is fetches nothing, so a version that no step published is found by the next plan.
    demo.sync();
    assert_eq!(demo.plan()["unpublished"][0]["release"]["tag"], "v1.1.0");
    assert_eq!(stores.state().fetched.len(), 1);
    demo.ok(&publish);
    assert_eq!(stores.state().fetched, ["v1.0.0", "v1.1.0"]);
    assert!(demo.ok(&publish).contains("already done: make 127.0.0.1 fetch example.com/Demo v1.1.0"));
}

#[test]
fn a_registry_that_only_the_configuration_names_gets_no_credential() {
    let stores = Stores::start();
    let url = &stores.url;
    let pom = "<project><groupId>com.example</groupId><artifactId>demo</artifactId><version>1.0.0</version></project>";
    let cases = [
        ("maven", ("pom.xml", pom), format!("portal = '{url}/central'\nrepository = '{url}/maven'")),
        ("dart", ("pubspec.yaml", "name: demo\nversion: 1.0.0\n"), format!("server = '{url}/pub'")),
        (
            "jsr",
            ("jsr.json", "{\"name\": \"@demo/text\", \"version\": \"1.0.0\", \"exports\": \"./mod.ts\"}"),
            format!("registry = '{url}/jsr'"),
        ),
    ];
    for (registry, manifest, settings) in cases {
        let mut demo = changed(manifest, &format!("[publish.{registry}]\n{settings}\n"));
        demo.environment.extend(Registries::start().identity().into_iter().filter(|(name, _)| *name != "SENDFORTH_REGISTRIES"));
        demo.plan();
        let error = demo.error(&["publish", registry, "--plan", "plan.json"]);
        assert!(error.contains("set SENDFORTH_REGISTRIES"), "{registry}: {error}");
    }
}

#[test]
fn a_registry_that_limits_uploads_is_waited_for_or_left() {
    let (stores, registries) = (Stores::start(), Registries::start());
    let manifest = "{\"name\": \"@demo/text\", \"version\": \"1.0.0\", \"exports\": \"./mod.ts\"}\n";
    let mut demo = changed(("jsr.json", manifest), &format!("[publish.jsr]\nregistry = '{}/jsr'\n", stores.url));
    demo.environment.extend(registries.identity());
    demo.plan();
    packed(&demo, "demo-text-1.1.0.jsr.tar.gz", &archive("jsr.json", &manifest.replace("1.0.0", "1.1.0")));
    let publish = ["publish", "jsr", "--plan", "plan.json"];
    stores.state().limited = 1;
    let error = demo.error(&[&publish[..], &["--wait", "0"]].concat());
    assert!(error.contains("@demo/text 1.1.0 is left"), "{error}");
    stores.state().limited = 1;
    demo.ok(&publish);
    assert_eq!(stores.state().jsr, ["1.1.0"]);
}
