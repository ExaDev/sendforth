//! Signatures, statements and lists of components, checked with the tools that people check them with.

use crate::{Demo, host};
use minisign::{KeyAlgorithm, KeyPair};
#[cfg(target_os = "linux")]
use {crate::run, serde_json::Value, std::path::Path, std::process::Command};

/// The archive that the demo's build makes on this machine.
fn archive() -> String {
    format!("demo-v1.3.0-{}.{}", host(), if cfg!(windows) { "zip" } else { "tar.gz" })
}

fn built(configuration: &str) -> Demo {
    let demo = Demo::released(&format!("{configuration}\n[build.demo]\ntargets = ['{}']\n", host()));
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &host()]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo
}

#[test]
fn a_missing_key_is_found_before_anything_is_signed() {
    let demo = built("[sign]\nminisign = true\n[sign.sigstore]\n");
    let error = demo.error(&["sign", "--plan", "plan.json"]);
    assert!(error.contains("nothing vouches for this job"), "{error}");
    let demo = built("[sign]\nminisign = true\n");
    assert!(demo.error(&["sign", "--plan", "plan.json"]).contains("needs MINISIGN_PRIVATE_KEY"));
    assert_eq!(std::fs::read_dir(demo.path().join("dist")).unwrap().count(), 1);
    assert!(demo.ok(&["sign", "--plan", "plan.json", "--dry-run"]).contains(&format!("would write {}.minisig", archive())));
    // A build that is not there would be a release that waits for ever.
    std::fs::remove_file(demo.path().join("dist").join(archive())).unwrap();
    assert!(demo.error(&["sign", "--plan", "plan.json", "LICENSE"]).contains("is not among the files"));
}

#[test]
fn a_release_waits_for_every_signature_and_lists_none() {
    let mut demo = built("[sign]\nminisign = true\n");
    let keys = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some("secret".to_owned())).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    demo.environment.push(("MINISIGN_PASSWORD", "wrong".to_owned()));
    let error = demo.error(&["sign", "--plan", "plan.json"]);
    assert!(error.contains("MINISIGN_PASSWORD does not open MINISIGN_PRIVATE_KEY") && !error.contains("wrong"), "{error}");
    demo.environment.push(("MINISIGN_PASSWORD", "secret".to_owned()));
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    let signature = format!("{}.minisig", archive());
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains(&signature));
    demo.step("sign");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS".to_owned(), archive(), signature.clone()]);
    assert_eq!(String::from_utf8(demo.github.file("v1.3.0", "SHA256SUMS")).unwrap().lines().count(), 1);
    // A second run signs again, and the public release keeps what people have.
    let before = demo.github.release("v1.3.0");
    demo.step("sign");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    assert_eq!(before, demo.github.release("v1.3.0"));
    let file = std::fs::File::open(demo.path().join("dist").join(archive())).unwrap();
    let signature = minisign::SignatureBox::from_file(demo.path().join("dist").join(signature)).unwrap();
    minisign::verify(&keys.pk, &signature, file, true, false, false).unwrap();
}

#[test]
fn a_job_that_cannot_attest_signs_nothing() {
    let mut demo = built("[sign]\nminisign = true\nattestations = true\n");
    let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    assert!(demo.error(&["sign", "--plan", "plan.json"]).contains("only a GitHub Actions job can attest"));
    demo.environment.push(("GITHUB_ACTIONS", "true".to_owned()));
    assert!(demo.error(&["sign", "--plan", "plan.json"]).contains("nothing vouches for this job"));
    assert_eq!(std::fs::read_dir(demo.path().join("dist")).unwrap().count(), 1);
}

#[test]
fn a_public_file_that_no_build_makes_keeps_its_signature_when_it_is_signed_again() {
    let mut demo = built("[sign]\nminisign = true\n");
    let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    std::fs::write(demo.path().join("dist/schema.json"), "{}").unwrap();
    demo.step("sign");
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    let before = demo.github.file("v1.3.0", "schema.json.minisig");
    std::fs::write(demo.path().join("dist/schema.json.minisig"), "another").unwrap();
    assert!(demo.ok(&["upload", "--plan", "plan.json", "dist"]).contains("keeps the `schema.json.minisig` it has"));
    assert_eq!(before, demo.github.file("v1.3.0", "schema.json.minisig"));
    std::fs::write(demo.path().join("dist/schema.json"), "{ }").unwrap();
    assert!(demo.error(&["upload", "--plan", "plan.json", "dist"]).contains("a public file is never replaced"));
}

#[test]
fn a_signature_of_a_rebuilt_file_is_not_attached_beside_the_file_that_the_release_keeps() {
    let mut demo = built("[sign]\nminisign = true\n");
    let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    let file = demo.path().join("dist").join(archive());
    let signature = format!("{}.minisig", archive());
    let first = std::fs::read(&file).unwrap();
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    // Another run builds the file again, and it differs.
    std::fs::write(&file, [first.as_slice(), b"rebuilt"].concat()).unwrap();
    demo.step("sign");
    let left_out = format!("left out `{signature}`");
    assert!(demo.ok(&["upload", "--plan", "plan.json", "dist"]).contains(&left_out));
    assert_eq!(demo.github.assets("v1.3.0"), [archive()]);
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains(&signature));
    // Without the file nobody can tell what the signature is of.
    let alone = demo.directory.path().join(&signature);
    std::fs::copy(demo.path().join("dist").join(&signature), &alone).unwrap();
    assert!(demo.error(&["upload", "--plan", "plan.json", &alone.display().to_string()]).contains("is here without"));

    std::fs::write(&file, &first).unwrap();
    demo.step("sign");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    let kept = demo.github.file("v1.3.0", &signature);
    std::fs::write(&file, [first.as_slice(), b"rebuilt"].concat()).unwrap();
    demo.step("sign");
    assert!(demo.ok(&["upload", "--plan", "plan.json", "dist"]).contains(&left_out));
    assert_eq!((demo.github.file("v1.3.0", &archive()), demo.github.file("v1.3.0", &signature)), (first.clone(), kept.clone()));
    let signature = minisign::SignatureBox::from_string(&String::from_utf8(kept).unwrap()).unwrap();
    minisign::verify(&keys.pk, &signature, std::io::Cursor::new(first), true, false, false).unwrap();
}

#[test]
fn a_draft_takes_the_newest_signature_of_a_file_that_no_build_makes_and_no_record_is_signed() {
    let mut demo = built("[sign]\nminisign = true\n");
    let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    demo.step("release");
    let record = demo.path().join("dist/other.files.json");
    std::fs::write(&record, "{\"tag\": \"v1.3.0\", \"files\": []}").unwrap();
    for text in ["{}", "{ }"] {
        std::fs::write(demo.path().join("dist/schema.json"), text).unwrap();
        assert!(!demo.step("sign").contains("files.json"));
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    }
    let signature = String::from_utf8(demo.github.file("v1.3.0", "schema.json.minisig")).unwrap();
    let signature = minisign::SignatureBox::from_string(&signature).unwrap();
    minisign::verify(&keys.pk, &signature, std::io::Cursor::new("{ }"), true, false, false).unwrap();
}

/// Makes a key for `gpg` that `sign` can take, and returns it with the directory that trusts it.
#[cfg(target_os = "linux")]
fn gpg_key(home: &Path) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir(home).unwrap();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let gpg = |arguments: &[&str]| {
        let base = ["--batch", "--quiet", "--pinentry-mode", "loopback", "--passphrase", "gpg secret"];
        run(Command::new("gpg").env("GNUPGHOME", home).args(base).args(arguments))
    };
    gpg(&["--quick-generate-key", "Demo <demo@example.com>", "ed25519", "sign", "never"]);
    gpg(&["--armor", "--export-secret-keys"])
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs cosign and minisign; CI installs them for this test"]
fn the_tools_that_people_use_accept_each_signature_made_with_a_key() {
    let mut demo = built(
        "[sign]\nminisign = true\n[sign.sigstore]\nkey = 'env://COSIGN_PRIVATE_KEY'\nlog = false\n[sign.gpg]\nkey = 'demo@example.com'\n",
    );
    let keys = demo.directory.path().join("keys");
    std::fs::create_dir(&keys).unwrap();
    run(Command::new("cosign").current_dir(&keys).env("COSIGN_PASSWORD", "cosign secret").args(["generate-key-pair"]));
    demo.environment.push(("COSIGN_PRIVATE_KEY", std::fs::read_to_string(keys.join("cosign.key")).unwrap()));
    demo.environment.push(("COSIGN_PASSWORD", "cosign secret".to_owned()));
    let home = demo.directory.path().join("gpg");
    demo.environment.push(("GPG_PRIVATE_KEY", gpg_key(&home)));
    demo.environment.push(("GPG_PASSPHRASE", "gpg secret".to_owned()));
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some("minisign secret".to_owned())).unwrap();
    std::fs::write(keys.join("minisign.pub"), pair.pk.to_box().unwrap().into_string()).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", pair.sk.to_box(None).unwrap().into_string()));
    demo.environment.push(("MINISIGN_PASSWORD", "minisign secret".to_owned()));
    let output = demo.run(&["sign", "--plan", "plan.json"]);
    let printed = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && !printed.contains(" secret"), "{printed}");

    let file = demo.path().join("dist").join(archive()).display().to_string();
    let signature = |extension: &str| format!("{file}{extension}");
    let cosign = |file: &str| {
        let mut command = Command::new("cosign");
        command.args(["verify-blob", "--insecure-ignore-tlog", "--key"]).arg(keys.join("cosign.pub"));
        command.args(["--bundle", &signature(".sigstore.json"), file]);
        command
    };
    let gpg = |file: &str| {
        let mut command = Command::new("gpg");
        command.env("GNUPGHOME", &home).args(["--batch", "--verify", &signature(".asc"), file]);
        command
    };
    let minisign = |file: &str| {
        let mut command = Command::new("minisign");
        command.arg("-V").arg("-p").arg(keys.join("minisign.pub")).args(["-x", &signature(".minisig"), "-m", file]);
        command
    };
    let other = demo.path().join("LICENSE").display().to_string();
    let checks: [&dyn Fn(&str) -> Command; 3] = [&cosign, &gpg, &minisign];
    for check in checks {
        run(&mut check(&file));
        assert!(!check(&other).output().unwrap().status.success(), "another file passes");
    }
}

/// The variables of a job whose identity is the public one that Sigstore gives away for tests.
#[cfg(target_os = "linux")]
pub fn stranger() -> Vec<(&'static str, String)> {
    const REPOSITORY: &str = "o/demo";
    let address = "https://storage.googleapis.com/sigstore-conformance-testing-token/untrusted-testing-token.txt";
    let token = run(Command::new("curl").args(["--silent", "--fail", "--show-error", "--retry", "5", address]));
    let set = |name, value: &str| (name, value.to_owned());
    vec![
        set("SIGSTORE_ID_TOKEN", &token),
        set("GITHUB_ACTIONS", "true"),
        set("GITHUB_SERVER_URL", "https://github.com"),
        set("GITHUB_REPOSITORY", REPOSITORY),
        set("GITHUB_REPOSITORY_ID", "1"),
        set("GITHUB_REPOSITORY_OWNER_ID", "2"),
        set("GITHUB_REF", "refs/heads/main"),
        set("GITHUB_SHA", &"0".repeat(40)),
        set("GITHUB_EVENT_NAME", "push"),
        set("GITHUB_RUN_ID", "3"),
        set("GITHUB_RUN_ATTEMPT", "1"),
        set("GITHUB_WORKFLOW_REF", &format!("{REPOSITORY}/.github/workflows/release.yml@refs/heads/main")),
        set("RUNNER_ENVIRONMENT", "github-hosted"),
    ]
}

/// Sigstore's services for tests, which record nothing that anyone relies on.
#[cfg(target_os = "linux")]
pub const STAGING: &str = "[sign.services]\nfulcio = 'https://fulcio.sigstage.dev'\nrekor = 'https://rekor.sigstage.dev'\ntimestamp = 'https://timestamp.sigstage.dev/api/v1/timestamp'\n";

/// Writes what a verifier has to trust to believe those services, and returns the file.
#[cfg(target_os = "linux")]
pub fn staging_root(directory: &Path) -> String {
    let address = "https://raw.githubusercontent.com/sigstore/root-signing-staging/main/targets/trusted_root.json";
    let root: Value =
        serde_json::from_str(&run(Command::new("curl").args(["--silent", "--fail", "--show-error", "--retry", "5", address]))).unwrap();
    let file = directory.join("root.jsonl");
    std::fs::write(&file, format!("{root}\n")).unwrap();
    file.display().to_string()
}

/// Who signed, as the verifiers have to be told.
#[cfg(target_os = "linux")]
pub const SIGNER: [&str; 4] = [
    "--certificate-oidc-issuer",
    "https://accounts.google.com",
    "--certificate-identity",
    "untrusted-sa@sigstore-conformance.iam.gserviceaccount.com",
];

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs cosign; CI installs it for this test"]
fn the_identity_of_a_job_signs_files_and_attests_where_they_were_built() {
    let mut demo = built(&format!("[sign]\nattestations = true\n[sign.sigstore]\n{STAGING}"));
    demo.environment.extend(stranger());
    demo.step("sign");
    let root = staging_root(demo.directory.path());
    let file = demo.path().join("dist").join(archive()).display().to_string();
    run(Command::new("cosign")
        .args(["verify-blob", "--trusted-root", &root, "--bundle", &format!("{file}.sigstore.json")])
        .args(SIGNER)
        .arg(&file));

    let bundles = demo.github.state().attestations.clone();
    assert_eq!(bundles.len(), 1);
    let bundle = demo.directory.path().join("bundle.json").display().to_string();
    std::fs::write(&bundle, bundles[0].to_string()).unwrap();
    let verify = |file: &str| {
        let mut command = Command::new("cosign");
        command.args(["verify-blob-attestation", "--type", "slsaprovenance1", "--trusted-root", &root, "--bundle", &bundle]);
        command.args(SIGNER).arg(file);
        command
    };
    run(&mut verify(&file));
    assert!(!verify(&demo.path().join("LICENSE").display().to_string()).output().unwrap().status.success());
    // The forge has the statement, so another run makes no second one.
    assert!(demo.step("sign").contains("already done: attest where"));
    assert_eq!(demo.github.state().attestations.len(), 1);
}
