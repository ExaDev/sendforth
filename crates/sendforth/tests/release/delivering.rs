//! Copies of a release's files on other servers, source archives, and builds between releases.

use crate::Demo;
use crate::containers::{Container, free_port, greeting, wait};
use crate::forges::on_gitlab;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Method, Response, Server};

fn sha256(content: &[u8]) -> String {
    Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Files by address.
type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// A server that keeps the files it gets under their addresses, and like Artifactory tells their digests.
fn shelf() -> (String, Files) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let files = Arc::new(Mutex::new(BTreeMap::new()));
    let shared: Files = Arc::clone(&files);
    std::thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let mut body = Vec::new();
            request.as_reader().read_to_end(&mut body).unwrap();
            let header = |name: &'static str| {
                request.headers().iter().find(|header| header.field.equiv(name)).map(|header| header.value.to_string()).unwrap_or_default()
            };
            // The password of a user, a token, and a token in a header of its own.
            let known = ["Basic bWU6czNjcmV0", "Bearer s3cret"].contains(&header("authorization").as_str()) || header("x-key") == "s3cret";
            let mut files = shared.lock().unwrap();
            let path = request.url().to_owned();
            let status = match request.method() {
                _ if !known => 401,
                Method::Put | Method::Post => {
                    if path.starts_with("/artifactory/") {
                        assert_eq!((header("x-checksum-sha256"), header("x-checksum-sha1").len()), (sha256(&body), 40));
                    }
                    files.insert(path.clone(), body);
                    201
                }
                _ if files.contains_key(&path) => 200,
                _ => 404,
            };
            let content = if status == 200 { files[&path].clone() } else { Vec::new() };
            let digest = Header::from_bytes("x-checksum-sha256", sha256(&content)).unwrap();
            request.respond(Response::from_data(content).with_status_code(status).with_header(digest)).ok();
        }
    });
    (url, files)
}

/// Runs `deliver` with the files `app.txt` and `app.json`, again, and with another `app.txt`, and checks what each run says. `read` gets a file of the server.
fn delivers(demo: &Demo, name: &str, read: &dyn Fn(&str) -> Vec<u8>) {
    let dist = demo.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    for (file, text) in [("app.txt", "one"), ("app.json", "{}")] {
        std::fs::write(dist.join(file), text).unwrap();
    }
    let arguments = ["deliver", "--plan", "plan.json", "--to", name];
    assert!(demo.ok(&[&arguments[..], &["--dry-run"]].concat()).contains("would copy app.txt"));
    let first = demo.ok(&arguments);
    assert!(first.lines().all(|line| line.starts_with("done: copy")) && !first.contains("app.json"), "{first}");
    assert_eq!(read("app.txt"), b"one");
    assert_eq!(String::from_utf8(read("SHA256SUMS")).unwrap(), format!("{}  app.txt\n", sha256(b"one")));
    let second = demo.ok(&arguments);
    assert!(second.lines().all(|line| line.starts_with("already done: copy")), "{second}");
    std::fs::write(dist.join("app.txt"), "two").unwrap();
    let refused = demo.error(&arguments);
    assert!(refused.contains("is never replaced") && !refused.contains("s3cret"), "{refused}");
    assert_eq!(read("app.txt"), b"one");
}

/// A demo that is tagged and has this store under `uploads.mirror`.
fn tagged(store: &str, secret: &str) -> Demo {
    let mut demo = Demo::released(&format!("[uploads.mirror]\nfiles = ['*.txt']\n{store}"));
    demo.environment.push(("SENDFORTH_UPLOAD_MIRROR", secret.to_owned()));
    demo.plan();
    demo.step("release");
    demo
}

#[test]
fn files_go_to_a_web_server_and_to_artifactory() {
    let (url, files) = shelf();
    let read = |path: &str| files.lock().unwrap()[path].clone();
    let demo = tagged(&format!("kind = 'http'\nurl = '{url}/files/{{name}}/{{version}}/{{file}}'\nusername = 'me'\n"), "s3cret");
    delivers(&demo, "mirror", &|name| read(&format!("/files/demo/1.3.0/{name}")));
    let demo = tagged(&format!("kind = 'artifactory'\nurl = '{url}/artifactory/generic/'\n"), "s3cret");
    delivers(&demo, "mirror", &|name| read(&format!("/artifactory/generic/demo/v1.3.0/{name}")));

    // A server that only takes files gets them each time.
    let demo = tagged(
        &format!("kind = 'http'\nmethod = 'post'\nurl = '{url}/in/{{file}}'\nreadable = false\nheaders = {{x-key = '{{secret}}'}}\n"),
        "s3cret",
    );
    let file = demo.directory.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    let deliver = || demo.ok(&["deliver", "--plan", "plan.json", file.to_str().unwrap()]);
    assert_eq!((deliver(), read("/in/a.txt")), (deliver(), b"a".to_vec()));
    assert!(demo.error(&["deliver", "--plan", "plan.json", "--to", "other"]).contains("it has mirror"));
}

#[test]
fn a_file_of_an_earlier_build_gets_no_signature_or_checksum_of_a_later_one() {
    let (url, files) = shelf();
    let mut demo = Demo::released(&format!(
        "[build.demo]\ntargets = ['x86_64-unknown-linux-gnu']\n[sign]\nminisign = true\n[uploads.mirror]\nkind = 'http'\nurl = '{url}/{{file}}'\n"
    ));
    demo.environment.push(("SENDFORTH_UPLOAD_MIRROR", "s3cret".to_owned()));
    demo.plan();
    demo.step("release");
    let archive = "demo-v1.3.0-x86_64-unknown-linux-gnu.tar.gz";
    let dist = demo.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    for (suffix, text) in [("", "later"), (".sha256", "of the later one"), (".minisig", "of the later one")] {
        std::fs::write(dist.join(format!("{archive}{suffix}")), text).unwrap();
    }
    let earlier = format!("/{archive}");
    files.lock().unwrap().insert(earlier.clone(), b"earlier".to_vec());
    let said = demo.step("deliver");
    assert!(said.contains(&format!("left out `{archive}.minisig`")), "{said}");
    let there = files.lock().unwrap().clone();
    let names: Vec<&str> = there.keys().map(String::as_str).collect();
    assert_eq!(names, ["/SHA256SUMS", &earlier, &format!("{earlier}.sha256")]);
    let sum = format!("{}  {archive}\n", sha256(b"earlier"));
    assert_eq!(there["/SHA256SUMS"], sum.as_bytes());
    assert_eq!(there[&format!("{earlier}.sha256")], sum.as_bytes());
    // Beside the file that they were made with, both go along.
    files.lock().unwrap().clear();
    demo.step("deliver");
    assert_eq!(files.lock().unwrap()[&format!("{earlier}.minisig")], b"of the later one");
    assert_eq!(files.lock().unwrap()["/SHA256SUMS"], format!("{}  {archive}\n", sha256(b"later")).as_bytes());
    // A file that no build makes keeps the signature that people have when it is signed again.
    for signature in ["one", "two"] {
        std::fs::write(dist.join("schema.json"), "{}").unwrap();
        std::fs::write(dist.join("schema.json.minisig"), signature).unwrap();
        files.lock().unwrap().remove("/SHA256SUMS");
        demo.step("deliver");
        assert_eq!(files.lock().unwrap()["/schema.json.minisig"], b"one");
    }
}

#[test]
fn a_release_can_carry_its_source() {
    let demo = Demo::released("[release]\nsource = {}\n[commit]\nmode = 'detached'\n");
    demo.plan();
    demo.step("release");
    demo.step("finalise");
    assert_eq!(demo.github.assets("v1.3.0"), ["SHA256SUMS", "demo-1.3.0-source.tar.gz"]);
    let archive = demo.github.file("v1.3.0", "demo-1.3.0-source.tar.gz");
    assert!(String::from_utf8(demo.github.file("v1.3.0", "SHA256SUMS")).unwrap().starts_with(&sha256(&archive)));
    let unpacked = demo.directory.path().join("source");
    std::fs::create_dir(&unpacked).unwrap();
    std::fs::write(unpacked.join("a.tar.gz"), archive).unwrap();
    assert!(Command::new("tar").current_dir(&unpacked).args(["-xzf", "a.tar.gz"]).status().unwrap().success());
    // It is the source at the tag, whose manifest has the new version.
    let manifest = std::fs::read_to_string(unpacked.join("demo-1.3.0-source/Cargo.toml")).unwrap();
    assert!(manifest.contains("version = \"1.3.0\""), "{manifest}");
    demo.step("finalise");
}

#[test]
fn a_snapshot_is_built_and_goes_nowhere() {
    let target = crate::host();
    let demo = Demo::released(&format!("[build.demo]\ntargets = ['{target}']\n[unreleased]\nsnapshot = '{{version}}-dev'\n"));
    demo.git(&["tag", "v1.3.0"]);
    let before = demo.there(&["for-each-ref"]);
    demo.ok(&["plan", "--snapshot", "--output", "plan.json"]);
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    let archive = format!("demo-v1.3.1-dev-{target}.{}", if cfg!(windows) { "zip" } else { "tar.gz" });
    assert!(demo.path().join("dist").join(archive).is_file());
    demo.git(&["reset", "--quiet", "--hard"]);
    for arguments in [&["release"][..], &["finalise"], &["deliver"], &["image"], &["sign"]] {
        assert!(demo.error(&[arguments, &["--plan", "plan.json"]].concat()).contains("a snapshot is only built"));
    }
    assert_eq!((demo.there(&["for-each-ref"]), demo.github.state().changes.len()), (before, 0));
    let both = demo.run(&["plan", "--snapshot", "--nightly"]);
    assert!(String::from_utf8(both.stderr).unwrap().contains("cannot be used with"));
}

#[test]
fn a_nightly_takes_the_place_of_the_one_before_it() {
    let target = crate::host();
    let demo = Demo::released(&format!(
        "[build.demo]\ntargets = ['{target}']\n[release]\nmilestone = 'x'\ncomment = true\n[taps.formula.demo]\n[announce.channels]\na = {{kind = 'slack'}}\n"
    ));
    let night = || {
        demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
        let plan: Value = serde_json::from_str(&std::fs::read_to_string(demo.path().join("plan.json")).unwrap()).unwrap();
        if plan["releases"] == json!([]) {
            return None;
        }
        std::fs::remove_dir_all(demo.path().join("dist")).ok();
        demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
        demo.git(&["reset", "--quiet", "--hard"]);
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", "dist"]);
        Some(plan["releases"][0]["version"].as_str().unwrap().to_owned())
    };
    let head = || demo.git(&["rev-parse", "HEAD"]);
    let first = night().unwrap();
    assert!(first.starts_with("1.3.0-nightly.") && first.ends_with(&format!(".g{}", &head()[..7])), "{first}");
    assert!(demo.github.state().releases.iter().all(|release| release["draft"] == true));
    demo.step("finalise");
    demo.step("finalise");
    let release = demo.github.release("nightly");
    assert_eq!((&release["draft"], &release["prerelease"], &release["make_latest"]), (&json!(false), &json!(true), &json!("false")));
    assert_eq!((&release["name"], demo.there(&["rev-parse", "nightly^{commit}"])), (&json!(format!("demo {first}")), head()));
    // Neither taps nor people hear of it.
    for step in ["tap", "announce"] {
        assert!(demo.step(step).contains("a build between releases"));
    }
    demo.sync();
    assert_eq!(night(), None);

    // While the next one is made, the last one stays.
    demo.commit("fix: more", &[("src/more.rs", "")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    let second = night().unwrap();
    assert_eq!(demo.github.release("nightly")["name"], format!("demo {first}"));
    demo.step("finalise");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    assert_eq!(demo.github.state().releases.len(), 1);
    assert_eq!(
        (&demo.github.release("nightly")["name"], demo.there(&["rev-parse", "nightly^{commit}"])),
        (&json!(format!("demo {second}")), head())
    );
    assert!(demo.github.assets("nightly").iter().any(|name| name.contains(&second)));

    // The line of releases goes on as if there had been none.
    demo.sync();
    let plan = demo.plan();
    assert_eq!((&plan["releases"][0]["tag"], &plan["releases"][0]["previous"]["tag"]), (&json!("v1.3.0"), &json!("v1.2.0")));
}

#[test]
fn a_nightly_on_gitlab_leaves_nothing_of_the_one_before_it() {
    let (demo, gitlab) = on_gitlab("");
    let file = demo.directory.path().join("app.txt");
    for text in ["one", "two"] {
        std::fs::write(&file, text).unwrap();
        demo.commit("fix: more", &[("src/more.rs", text)]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", file.to_str().unwrap()]);
        let before = gitlab.state().releases.len();
        assert_eq!(before, usize::from(text == "two"));
        demo.step("finalise");
        assert!(demo.step("finalise").contains("already done: make the release nightly public"));
        let head = demo.git(&["rev-parse", "HEAD"]);
        let state = gitlab.state();
        let [release] = state.releases.as_slice() else { panic!("{:?}", state.releases) };
        assert_eq!((&release["tag_name"], &release["ref"]), (&json!("nightly"), &json!(head)));
        assert_eq!(release["assets"]["links"].as_array().unwrap().len(), 2);
        let kept: Vec<&[u8]> =
            state.files.iter().filter(|(.., name, _)| name == "app.txt").map(|(.., content)| content.as_slice()).collect();
        assert_eq!(kept, [text.as_bytes()]);
    }
}

#[test]
fn a_nightly_moves_its_tag_on_any_git_server() {
    let demo = Demo::on("https://git.example.com", "o/demo").start("forge.kind = 'git'\n");
    for _ in 0..2 {
        demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
        demo.step("release");
        demo.step("finalise");
        assert_eq!(demo.there(&["rev-parse", "nightly"]), demo.git(&["rev-parse", "HEAD"]));
        assert!(demo.step("finalise").contains("already done: move the tag nightly"));
        demo.commit("fix: more", &[]);
        demo.git(&["push", "--quiet", "origin", "main"]);
    }
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn files_go_to_a_bucket() {
    let port = free_port();
    let published = format!("{port}:9000");
    let options = ["--publish", published.as_str(), "--env", "RUSTFS_ACCESS_KEY=key", "--env", "RUSTFS_SECRET_KEY=s3cret-s3cret"];
    let _server = Container::start(&options, "rustfs/rustfs:1.0.7", &["/data"]);
    let endpoint = format!("http://localhost:{port}");
    let bucket = rusty_s3::Bucket::new(endpoint.parse().unwrap(), rusty_s3::UrlStyle::Path, "releases", "us-east-1").unwrap();
    let credentials = rusty_s3::Credentials::new("key", "s3cret-s3cret");
    let client = reqwest::blocking::Client::new();
    let valid = std::time::Duration::from_secs(60);
    wait("the object store", || {
        let url = rusty_s3::S3Action::sign(&rusty_s3::actions::CreateBucket::new(&bucket, &credentials), valid);
        client.put(url).send().ok().filter(|answer| answer.status().is_success())
    });
    let mut demo = tagged(
        &format!(
            "kind = 's3'\nbucket = 'releases'\nendpoint = '{endpoint}'\npath = 'd/{{name}}/{{version}}'\nheaders = {{cache-control = 'max-age=60'}}\n"
        ),
        "",
    );
    demo.environment.extend([("AWS_ACCESS_KEY_ID", "key".to_owned()), ("AWS_SECRET_ACCESS_KEY", "s3cret-s3cret".to_owned())]);
    let get = |name: &str| {
        let key = format!("d/demo/1.3.0/{name}");
        let url = rusty_s3::S3Action::sign(&rusty_s3::actions::GetObject::new(&bucket, Some(&credentials), &key), valid);
        client.get(url).send().unwrap().error_for_status().unwrap()
    };
    delivers(&demo, "mirror", &|name| get(name).bytes().unwrap().to_vec());
    assert_eq!(get("app.txt").headers()["cache-control"], "max-age=60");
    demo.environment.push(("AWS_SECRET_ACCESS_KEY", "another".to_owned()));
    let refused = demo.error(&["deliver", "--plan", "plan.json"]);
    assert!(refused.contains("the bucket releases") && !refused.contains("X-Amz-Signature"), "{refused}");
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn files_go_through_ssh() {
    let keys = tempfile::tempdir().unwrap();
    let key = keys.path().join("key");
    assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&key).status().unwrap().success());
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    let port = free_port();
    let published = format!("{port}:22");
    let script = format!(
        "apk add --no-cache openssh >/dev/null && ssh-keygen -A >/dev/null && adduser -D me && passwd -u me 2>/dev/null; mkdir -p /home/me/.ssh && echo '{}' > /home/me/.ssh/authorized_keys && chown -R me /home/me && exec /usr/sbin/sshd -D -e",
        public.trim()
    );
    let server = Container::start(&["--publish", &published], "alpine:3.23", &["sh", "-c", &script]);
    greeting(port, "SSH-2.0");
    let hosts = wait("the SSH server", || {
        let output = Command::new("ssh-keyscan").args(["-p", &port.to_string(), "localhost"]).output().unwrap();
        Some(String::from_utf8(output.stdout).unwrap()).filter(|hosts| hosts.contains("ed25519"))
    });
    let secret = std::fs::read_to_string(&key).unwrap();
    for protocol in ["sftp", "scp"] {
        let store = format!(
            "kind = 'ssh'\nhost = 'localhost'\nport = {port}\nusername = 'me'\nprotocol = '{protocol}'\npath = '/home/me/{protocol}/{{name}}'\nknown_hosts = '''\n{hosts}'''\n"
        );
        // The end of the key's last line is lost in the settings of many CI services.
        let demo = tagged(&store, secret.trim_end());
        delivers(&demo, "mirror", &|name| server.run(&[], &["cat", &format!("/home/me/{protocol}/demo/{name}")]).into_bytes_with(name));
        assert!(!server.run(&[], &["ls", &format!("/home/me/{protocol}/demo")]).contains(".part"));
    }
    let stranger = tagged(
        &format!("kind = 'ssh'\nhost = 'localhost'\nport = {port}\nusername = 'me'\nknown_hosts = 'localhost ssh-ed25519 AAAA'\n"),
        &secret,
    );
    let file = stranger.directory.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    let error = stranger.error(&["deliver", "--plan", "plan.json", file.to_str().unwrap()]);
    assert!(error.contains("Host key verification failed"), "{error}");
}

/// Gives back the newline that the runner of docker trims from the end of a list of checksums.
trait Untrimmed {
    fn into_bytes_with(self, name: &str) -> Vec<u8>;
}

impl Untrimmed for String {
    fn into_bytes_with(self, name: &str) -> Vec<u8> {
        if name == "SHA256SUMS" { format!("{self}\n").into_bytes() } else { self.into_bytes() }
    }
}

/// Makes an authority and a certificate of it for `localhost`, and returns the paths of the first, and of the second with its key.
fn certificate(directory: &Path) -> (String, String) {
    let file = |name: &str| directory.join(name).display().to_string();
    let openssl = |arguments: &[&str]| {
        let output = Command::new("openssl").args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    };
    std::fs::write(file("names"), "subjectAltName = DNS:localhost\n").unwrap();
    let new = ["-newkey", "rsa:2048", "-nodes"];
    let (authority, authority_key) = (file("authority.pem"), file("authority.key"));
    openssl(&[&["req", "-x509", "-days", "2", "-subj", "/CN=authority", "-keyout", &authority_key, "-out", &authority], &new[..]].concat());
    openssl(&[&["req", "-subj", "/CN=localhost", "-keyout", &file("key.pem"), "-out", &file("request")], &new[..]].concat());
    let (request, names, certificate) = (file("request"), file("names"), file("cert.pem"));
    let sign = ["x509", "-req", "-days", "2", "-in", &request, "-CA", &authority, "-CAkey", &authority_key, "-CAcreateserial"];
    openssl(&[&sign[..], &["-extfile", &names, "-out", &certificate]].concat());
    let both = [std::fs::read(file("key.pem")).unwrap(), std::fs::read(file("cert.pem")).unwrap()].concat();
    std::fs::write(file("server.pem"), both).unwrap();
    (authority, file("server.pem"))
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn files_go_through_ftp() {
    let certificates = tempfile::tempdir().unwrap();
    let (authority, certificate) = certificate(certificates.path());
    let port = free_port();
    // The server tells the client which port to fetch a file from, so these are the same inside and outside.
    let (published, mount) = (format!("{port}:21"), format!("{certificate}:/etc/ssl/private/pure-ftpd.pem:ro"));
    let options = [
        "--publish",
        &published,
        "--publish",
        "30000-30009:30000-30009",
        "--volume",
        &mount,
        "--env",
        "PUBLICHOST=localhost",
        "--env",
        "FTP_USER_NAME=me",
        "--env",
        "FTP_USER_PASS=s3cret",
        "--env",
        "FTP_USER_HOME=/home/me",
        "--env",
        "ADDED_FLAGS=--tls=1",
    ];
    let server = Container::start(&options, "stilliard/pure-ftpd:trixie-1.0.50", &[]);
    greeting(port, "220");
    for encryption in ["none", "explicit"] {
        let demo = tagged(
            &format!(
                "kind = 'ftp'\nhost = 'localhost'\nport = {port}\nusername = 'me'\nencryption = '{encryption}'\ncertificates = '{}'\npath = '{encryption}/{{name}}'\n",
                authority
            ),
            "s3cret",
        );
        delivers(&demo, "mirror", &|name| server.run(&[], &["cat", &format!("/home/me/{encryption}/demo/{name}")]).into_bytes_with(name));
        assert!(!server.run(&[], &["ls", &format!("/home/me/{encryption}/demo")]).contains(".part"));
    }
    // A certificate that nothing vouches for is refused, and with it the password is not sent.
    let demo = tagged(&format!("kind = 'ftp'\nhost = 'localhost'\nport = {port}\nusername = 'me'\n"), "s3cret");
    let file = demo.directory.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    assert!(demo.error(&["deliver", "--plan", "plan.json", file.to_str().unwrap()]).contains("no connection to localhost"));
}

#[test]
#[ignore = "needs Docker, which only Linux runners have"]
fn files_go_through_ftp_that_is_encrypted_from_the_start() {
    let certificates = tempfile::tempdir().unwrap();
    let (authority, certificate) = certificate(certificates.path());
    let port = free_port();
    let (published, mount) = (format!("{port}:21"), format!("{certificate}:/etc/server.pem:ro"));
    let settings = [
        "listen=YES",
        "background=NO",
        "seccomp_sandbox=NO",
        "anonymous_enable=NO",
        "local_enable=YES",
        "write_enable=YES",
        "pasv_address=127.0.0.1",
        "pasv_min_port=30010",
        "pasv_max_port=30019",
        "ssl_enable=YES",
        "implicit_ssl=YES",
        "force_local_logins_ssl=YES",
        "force_local_data_ssl=YES",
        "require_ssl_reuse=NO",
        "ssl_ciphers=HIGH",
        "rsa_cert_file=/etc/server.pem",
    ]
    .join("\n");
    let script = format!(
        "apk add --no-cache vsftpd >/dev/null && adduser -D me && echo me:s3cret | chpasswd && echo '{settings}' > /etc/settings && exec vsftpd /etc/settings"
    );
    // As the first process of a container, vsftpd crashes at the end of a session.
    let options = ["--init", "--publish", &published, "--publish", "30010-30019:30010-30019", "--volume", &mount];
    let server = Container::start(&options, "alpine:3.23", &["sh", "-c", &script]);
    wait("the FTP server", || server.run(&[], &["netstat", "-ltn"]).contains(":21 ").then_some(()));
    let demo = tagged(
        &format!(
            "kind = 'ftp'\nhost = 'localhost'\nport = {port}\nusername = 'me'\nencryption = 'implicit'\ncertificates = '{authority}'\npath = 'files/{{name}}'\n"
        ),
        "s3cret",
    );
    delivers(&demo, "mirror", &|name| server.run(&[], &["cat", &format!("/home/me/files/demo/{name}")]).into_bytes_with(name));
    assert!(!server.run(&[], &["ls", "/home/me/files/demo"]).contains(".part"));
}
