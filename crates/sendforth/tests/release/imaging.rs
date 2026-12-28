//! Container images, pushed to a registry and run.

use crate::Demo;

const DOCKERFILE: &str = "FROM alpine:3\nARG TARGETPLATFORM\nARG GREETING\nCOPY $TARGETPLATFORM/demo /usr/bin/demo\nCOPY LICENSE /LICENSE\nENV GREETING=$GREETING\nENTRYPOINT [\"/usr/bin/demo\"]\n";

/// A Go program released at 1.2.0, with a feature since.
fn go(configuration: &str) -> Demo {
    let demo = Demo::new();
    demo.commit(
        "feat: start",
        &[
            ("go.mod", "module example.com/demo\n\ngo 1.22\n"),
            ("main.go", "package main\n\nimport (\n\t\"fmt\"\n\t\"os\"\n)\n\nfunc main() { fmt.Println(\"demo\", os.Getenv(\"GREETING\"), os.Args[1:]) }\n"),
            ("LICENSE", "MIT\n"),
            ("Dockerfile", DOCKERFILE),
            (".gitignore", "/dist\n/plan.json\n/images.json\n"),
            ("sendforth.toml", &format!("[build.demo]\nkind = 'go'\ntargets = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']\n{configuration}")),
        ],
    );
    demo.git(&["tag", "v1.2.0"]);
    demo.commit("feat: more", &[("more.go", "package main\n")]);
    demo.git(&["push", "--quiet", "origin", "main", "v1.2.0"]);
    demo
}

#[test]
fn an_image_needs_a_credential_and_the_programs_and_a_dry_run_needs_neither() {
    let mut demo = go("[images.demo]\nnames = ['ghcr.io/{repository}']\n");
    demo.environment.push(("GITHUB_TOKEN", String::new()));
    demo.environment.push(("DOCKER_CONFIG", demo.directory.path().display().to_string()));
    demo.plan();
    let error = demo.error(&["image", "--plan", "plan.json"]);
    assert!(error.contains("nothing says who pushes to ghcr.io") && error.contains("packages: write"), "{error}");
    let said = demo.ok(&["image", "--plan", "plan.json", "--dry-run"]);
    assert!(said.contains("would push ghcr.io/o/demo:1.3.0") && said.contains("would push ghcr.io/o/demo:latest"), "{said}");
}

#[cfg(target_os = "linux")]
mod registry {
    use super::*;
    use crate::run;
    use crate::signing::{SIGNER, STAGING, staging_root, stranger};
    use serde_json::{Value, json};
    use std::process::Command;

    /// A registry of this test alone.
    struct Registry {
        container: String,
        address: String,
    }

    impl Registry {
        fn start() -> Self {
            let container = run(Command::new("docker").args(["run", "--detach", "--rm", "--publish", "127.0.0.1::5000", "registry:3.1.4"]));
            let port = run(Command::new("docker").args(["port", &container, "5000"]));
            let address = format!("localhost:{}", port.rsplit(':').next().unwrap());
            let url = format!("http://{address}/v2/");
            run(Command::new("curl").args(["--silent", "--fail", "--retry", "20", "--retry-delay", "1", "--retry-all-errors", &url]));
            Self { container, address }
        }

        /// The tags of the image.
        fn tags(&self) -> Vec<String> {
            let url = format!("http://{}/v2/o/demo/tags/list", self.address);
            let list: Value = serde_json::from_str(&run(Command::new("curl").args(["--silent", "--fail", &url]))).unwrap();
            let mut tags: Vec<String> = list["tags"].as_array().unwrap().iter().map(|tag| tag.as_str().unwrap().to_owned()).collect();
            tags.sort();
            tags
        }

        /// The index under a tag.
        fn index(&self, tag: &str) -> Value {
            let accept = "Accept: application/vnd.oci.image.index.v1+json";
            let url = format!("http://{}/v2/o/demo/manifests/{tag}", self.address);
            serde_json::from_str(&run(Command::new("curl").args(["--silent", "--fail", "--header", accept, &url]))).unwrap()
        }
    }

    impl Drop for Registry {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "--force", &self.container]).output().ok();
        }
    }

    /// Plans and builds the next version for both platforms.
    fn build(demo: &Demo) {
        std::fs::remove_dir_all(demo.path().join("dist")).ok();
        demo.plan();
        for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            demo.ok(&["build", "--plan", "plan.json", "--target", target]);
        }
    }

    fn inspect(image: &str, platform: &str) -> Value {
        run(Command::new("docker").args(["pull", "--quiet", "--platform", platform, image]));
        serde_json::from_str::<Value>(&run(Command::new("docker").args(["image", "inspect", image]))).unwrap()[0].clone()
    }

    #[test]
    #[ignore = "needs Docker, which only Linux runners have"]
    fn an_image_for_two_platforms_is_pushed_once_and_runs() {
        let registry = Registry::start();
        let image = format!("{}/o/demo", registry.address);
        let demo = go(&format!(
            "[images.demo]\nnames = ['{}/{{repository}}']\ntags = ['{{version}}', '{{major}}', 'latest']\nlabels = {{team = 'a'}}\nenvironment = {{GREETING = 'hello from {{version}}'}}\ncommand = ['one', 'two']\nports = ['80']\nuser = '1000'\n",
            registry.address
        ));
        build(&demo);
        let head = demo.git(&["rev-parse", "HEAD"]);
        demo.ok(&["image", "--plan", "plan.json", "--output", "images.json"]);
        let says = |arguments: &[&str]| run(Command::new("docker").args(["run", "--rm", "--pull", "always", "--quiet"]).args(arguments));
        assert_eq!(says(&[&format!("{image}:1.3.0")]), "demo hello from 1.3.0 [one two]");
        assert_eq!(says(&[&format!("{image}:latest"), "three"]), "demo hello from 1.3.0 [three]");
        let index = registry.index("1.3.0");
        assert_eq!(index["annotations"]["org.opencontainers.image.revision"], head.as_str());
        let platforms: Vec<&Value> =
            index["manifests"].as_array().unwrap().iter().map(|entry| &entry["platform"]["architecture"]).collect();
        assert_eq!(platforms, [&json!("amd64"), &json!("arm64")]);
        for platform in ["amd64", "arm64"] {
            let details = inspect(&format!("{image}:1.3.0"), &format!("linux/{platform}"));
            assert_eq!((&details["Architecture"], &details["Config"]["Labels"]["team"]), (&json!(platform), &json!("a")));
            assert_eq!((&details["Config"]["User"], &details["Config"]["ExposedPorts"]), (&json!("1000"), &json!({"80/tcp": {}})));
        }

        // The same plan again pushes nothing.
        let first = std::fs::read_to_string(demo.path().join("plan.json")).unwrap();
        let again = demo.ok(&["image", "--plan", "plan.json"]);
        assert!(!again.contains("\ndone: ") && !again.starts_with("done: "), "{again}");
        // Another commit is not that version.
        let forged = first.replace(&head, &demo.git(&["rev-parse", "v1.2.0"]));
        std::fs::write(demo.path().join("plan.json"), forged).unwrap();
        demo.git(&["checkout", "--quiet", "--detach", "v1.2.0"]);
        assert!(demo.error(&["image", "--plan", "plan.json"]).contains("a version's tag is never moved"));
        demo.git(&["checkout", "--quiet", "main"]);

        demo.git(&["tag", "v1.3.0"]);
        demo.commit("feat: still more", &[("still.go", "package main\n")]);
        demo.git(&["push", "--quiet", "origin", "main", "v1.3.0"]);
        build(&demo);
        demo.ok(&["image", "--plan", "plan.json"]);
        assert_eq!(registry.index("latest"), registry.index("1.4.0"));
        // A late run for the older version leaves the moving tags alone.
        std::fs::write(demo.path().join("plan.json"), first).unwrap();
        demo.git(&["checkout", "--quiet", "--detach", "v1.3.0"]);
        assert!(demo.ok(&["image", "--plan", "plan.json"]).contains("latest, which leads to a newer release"));
        assert_eq!(registry.index("latest"), registry.index("1.4.0"));
    }

    /// Releases what the current branch holds, with its image.
    fn release(demo: &Demo, branch: &str) -> Value {
        demo.git(&["push", "--quiet", "--set-upstream", "origin", branch]);
        build(demo);
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
        demo.ok(&["image", "--plan", "plan.json"]);
        demo.step("finalise");
        demo.git(&["fetch", "--quiet", "--tags", "origin"]);
        demo.plan()
    }

    #[test]
    #[ignore = "needs Docker, which only Linux runners have"]
    fn a_merge_that_brings_a_version_to_everyone_moves_the_tags_of_its_image() {
        let registry = Registry::start();
        let demo = go(&format!(
            "[images.demo]\nnames = ['{}/{{repository}}']\ntags = ['{{version}}', '{{major}}.{{minor}}', 'latest']\n[[branches]]\nname = '1.3.x'\n[[branches]]\nname = 'main'\n[[branches]]\nname = 'next'\n",
            registry.address
        ));
        release(&demo, "main");
        assert_eq!(registry.tags(), ["1.3", "1.3.0", "latest"]);
        demo.git(&["branch", "1.3.x"]);
        demo.git(&["switch", "--quiet", "--create", "next"]);
        demo.commit("feat: ahead", &[("ahead.go", "package main\n")]);
        release(&demo, "next");
        assert_eq!(registry.tags(), ["1.3", "1.3.0", "1.4.0", "latest"]);
        assert_eq!(registry.index("latest"), registry.index("1.3.0"));

        demo.git(&["switch", "--quiet", "main"]);
        demo.git(&["merge", "--quiet", "--no-ff", "--message=Merge branch 'next'", "next"]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        // Nothing is compiled, and there is nothing that an image could be made from.
        std::fs::remove_dir_all(demo.path().join("dist")).unwrap();
        let plan = demo.plan();
        assert_eq!((&plan["releases"], &plan["promotions"][0]["tag"]), (&json!([]), &json!("v1.4.0")));
        demo.step("finalise");
        assert_eq!(demo.plan()["promotions"][0]["tag"], "v1.4.0", "the image is still to be promoted");
        assert!(demo.ok(&["image", "--plan", "plan.json", "--dry-run"]).contains("latest to 1.4.0"));
        assert_eq!(registry.tags(), ["1.3", "1.3.0", "1.4.0", "latest"]);
        let image = registry.index("1.4.0");
        let said = demo.step("image");
        assert!(said.contains("done: move") && !said.contains("make the image") && !said.contains("push"), "{said}");
        assert_eq!(registry.tags(), ["1.3", "1.3.0", "1.4", "1.4.0", "latest"]);
        assert_eq!(
            [registry.index("latest"), registry.index("1.4"), registry.index("1.4.0")],
            [image.clone(), image.clone(), image.clone()]
        );
        let again = demo.step("image");
        assert!(again.lines().all(|line| line.starts_with("already done: move")), "{again}");

        // Where the image never went there is nothing to move, and nothing left to do.
        let planned = std::fs::read_to_string(demo.path().join("plan.json")).unwrap();
        std::fs::write(demo.path().join("plan.json"), planned.replace("/{repository}", "/o/other")).unwrap();
        assert!(demo.step("image").contains("/o/other has no image of v1.4.0"));
        assert_eq!(demo.plan()["promotions"], Value::Null);

        demo.git(&["switch", "--quiet", "1.3.x"]);
        demo.commit("fix: behind", &[("behind.go", "package main\n")]);
        release(&demo, "1.3.x");
        assert_eq!((registry.index("1.3"), registry.index("latest")), (registry.index("1.3.1"), image));
    }

    #[test]
    #[ignore = "needs Docker, which only Linux runners have"]
    fn a_tag_moves_to_the_image_of_each_nightly() {
        let registry = Registry::start();
        let demo = go(&format!("[images.demo]\nnames = ['{}/{{repository}}']\n", registry.address));
        // The versions of one day differ by the commit alone, whose id has no order.
        for name in ["a.go", "b.go", "c.go"] {
            demo.commit("feat: more", &[(name, "package main\n")]);
            demo.git(&["push", "--quiet", "origin", "main"]);
            std::fs::remove_dir_all(demo.path().join("dist")).ok();
            demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
            for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
                demo.ok(&["build", "--plan", "plan.json", "--target", target]);
            }
            let said = demo.step("image");
            assert!(!said.contains(":latest"), "{said}");
            let index = registry.index("nightly");
            assert_eq!(index["annotations"]["org.opencontainers.image.revision"], demo.git(&["rev-parse", "HEAD"]).as_str());
            let version = index["annotations"]["org.opencontainers.image.version"].as_str().unwrap().to_owned();
            assert_eq!(registry.index(&version), index);
        }
    }

    #[test]
    #[ignore = "needs Docker, which only Linux runners have"]
    fn an_image_can_have_a_base_or_a_dockerfile() {
        let registry = Registry::start();
        for (settings, entrypoint) in [
            (
                "base = 'alpine:3'\nfiles = [{source = 'LICENSE', destination = '/LICENSE'}]\nenvironment = {GREETING = 'hello'}\n",
                "/usr/local/bin/demo",
            ),
            (
                "dockerfile = 'Dockerfile'\nfiles = [{source = 'LICENSE', destination = '/LICENSE'}]\narguments = {GREETING = 'hello'}\n",
                "/usr/bin/demo",
            ),
        ] {
            let name = entrypoint.replace('/', "-").trim_matches('-').to_owned();
            let demo =
                go(&format!("[images.demo]\nnames = ['{}/{name}', '{}/second/{name}']\n{settings}", registry.address, registry.address));
            build(&demo);
            demo.step("release");
            demo.ok(&["upload", "--plan", "plan.json", "dist"]);
            // A release says that its image can be pulled, so it waits for the image.
            assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("run `sendforth image` first"));
            demo.ok(&["image", "--plan", "plan.json"]);
            demo.step("finalise");
            for place in [name.clone(), format!("second/{name}")] {
                let image = format!("{}/{place}:1.3.0", registry.address);
                assert_eq!(run(Command::new("docker").args(["run", "--rm", &image, "x"])), "demo hello [x]", "{settings}");
                // The rest of the base image is there too.
                assert_eq!(run(Command::new("docker").args(["run", "--rm", "--entrypoint", "/bin/cat", &image, "/LICENSE"])), "MIT");
                let details = inspect(&image, "linux/arm64");
                assert_eq!((&details["Architecture"], &details["Config"]["Entrypoint"]), (&json!("arm64"), &json!([entrypoint])));
                assert_eq!(details["Config"]["Labels"]["org.opencontainers.image.version"], "1.3.0");
            }
        }
    }

    #[test]
    #[ignore = "needs Docker and cosign; CI installs them for this test"]
    fn an_image_is_signed_in_its_registry_with_a_key_or_an_identity() {
        let registry = Registry::start();
        let images = format!("[images.demo]\nnames = ['{}/{{repository}}']\n", registry.address);
        let mut demo = go(&format!("{images}[sign.sigstore]\nkey = 'env://COSIGN_PRIVATE_KEY'\nlog = false\n"));
        let keys = demo.directory.path().join("keys");
        std::fs::create_dir(&keys).unwrap();
        run(Command::new("cosign").current_dir(&keys).env("COSIGN_PASSWORD", "").args(["generate-key-pair"]));
        demo.environment.push(("COSIGN_PRIVATE_KEY", std::fs::read_to_string(keys.join("cosign.key")).unwrap()));
        build(&demo);
        demo.ok(&["image", "--plan", "plan.json", "--output", "images.json"]);
        demo.step("release");
        demo.step("sign");
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
        assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("is not signed; run `sendforth sign --images` first"));
        demo.ok(&["sign", "--plan", "plan.json", "--images", "images.json"]);
        demo.step("finalise");
        let image = format!("{}/o/demo:1.3.0", registry.address);
        let key = keys.join("cosign.pub").display().to_string();
        run(Command::new("cosign").args(["verify", "--insecure-ignore-tlog", "--key", &key, &image]));
        assert!(demo.ok(&["sign", "--plan", "plan.json", "--images", "images.json"]).contains("already done: sign localhost"));

        let registry = Registry::start();
        let images = format!("[images.demo]\nnames = ['{}/{{repository}}']\n", registry.address);
        let mut demo = go(&format!("{images}[sign]\nattestations = true\n[sign.sigstore]\n{STAGING}"));
        build(&demo);
        demo.ok(&["image", "--plan", "plan.json", "--output", "images.json"]);
        demo.environment.extend(stranger());
        demo.ok(&["sign", "--plan", "plan.json", "--images", "images.json"]);
        // A run that ended before the registry had the statement is finished by the next, and one that did not is left alone.
        demo.github.state().attestations.pop();
        assert!(demo.ok(&["sign", "--plan", "plan.json", "--images", "images.json"]).contains("done: attest where localhost"));
        assert!(demo.ok(&["sign", "--plan", "plan.json", "--images", "images.json"]).contains("already done: attest where localhost"));
        let root = staging_root(demo.directory.path());
        let image = format!("{}/o/demo:1.3.0", registry.address);
        run(Command::new("cosign").args(["verify", "--trusted-root", &root]).args(SIGNER).arg(&image));
        run(Command::new("cosign")
            .args(["verify-attestation", "--type", "slsaprovenance1", "--trusted-root", &root])
            .args(SIGNER)
            .arg(&image));
    }
}
