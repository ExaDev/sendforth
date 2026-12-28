//! Real servers in containers, for the tests that only a Linux runner can do.

use serde_json::{Value, json};
use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long a server may take to start, the download of its image left out.
const START: Duration = Duration::from_secs(90);

/// A container that goes away with the value.
pub struct Container {
    id: String,
}

impl Drop for Container {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // A server that stopped or refused something says so nowhere else.
            Command::new("docker").args(["inspect", "--format", "{{json .State}}", &self.id]).status().ok();
            Command::new("docker").args(["logs", "--tail", "50", &self.id]).status().ok();
        }
        Command::new("docker").args(["rm", "--force", "--volumes", &self.id]).output().ok();
    }
}

/// A port of this machine that nothing uses.
pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Runs docker and returns what it prints.
pub fn docker(arguments: &[&str]) -> String {
    let output = Command::new("docker").args(arguments).output().unwrap();
    assert!(output.status.success(), "docker {arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Asks until the answer is `Some`.
pub fn wait<T>(what: &str, mut ask: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(answer) = ask() {
            return answer;
        }
        assert!(start.elapsed() < START, "{what} did not start");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Waits until the server on a port of this machine says hello with these words. Docker itself takes connections before the server does.
pub fn greeting(port: u16, words: &str) {
    wait(&format!("the server on port {port}"), || {
        let mut said = vec![0; words.len()];
        let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        stream.read_exact(&mut said).ok()?;
        (said == words.as_bytes()).then_some(())
    });
}

impl Container {
    /// Starts a container with `options` for docker before the image, and `command` after it.
    pub fn start(options: &[&str], image: &str, command: &[&str]) -> Self {
        // A public registry refuses or drops a download now and then.
        let pulls = (0..3).any(|_| Command::new("docker").args(["pull", "--quiet", image]).status().unwrap().success());
        assert!(pulls, "{image} cannot be downloaded");
        let arguments = [&["run", "--detach"], options, &[image], command].concat();
        Self { id: docker(&arguments).lines().last().unwrap().to_owned() }
    }

    /// Runs a command in it.
    pub fn run(&self, options: &[&str], command: &[&str]) -> String {
        docker(&[&["exec"], options, &[&self.id], command].concat())
    }
}

/// A Gitea or Forgejo server with the user `o`.
pub struct Forge {
    pub url: String,
    pub token: String,
    _container: Container,
}

impl Forge {
    /// Starts `image`, whose program is `program`. Its pages hold three entries, so that no list fits on one.
    pub fn start(image: &str, program: &str) -> Self {
        let port = free_port();
        let url = format!("http://localhost:{port}");
        let prefix = program.to_uppercase();
        let settings = [
            format!("{prefix}__server__ROOT_URL={url}/"),
            format!("{prefix}__security__INSTALL_LOCK=true"),
            format!("{prefix}__database__DB_TYPE=sqlite3"),
            format!("{prefix}__api__MAX_RESPONSE_ITEMS=3"),
        ];
        let published = format!("{port}:3000");
        let mut options = vec!["--publish", published.as_str()];
        options.extend(settings.iter().flat_map(|setting| ["--env", setting.as_str()]));
        let container = Container::start(&options, image, &[]);
        wait(image, || reqwest::blocking::get(format!("{url}/api/v1/version")).ok().filter(|answer| answer.status().is_success()));
        let user = ["--username", "o", "--password", "a-Long-password-1", "--email", "o@example.com", "--must-change-password=false"];
        container.run(&["--user", "git"], &[&[program, "admin", "user", "create", "--admin"], &user[..]].concat());
        let token = ["--username", "o", "--token-name", "t", "--scopes", "all", "--raw"];
        let token = container.run(&["--user", "git"], &[&[program, "admin", "user", "generate-access-token"], &token[..]].concat());
        Self { url, token: token.lines().last().unwrap().trim().to_owned(), _container: container }
    }

    /// Sends a request to the API as the user, and returns the status and the answer.
    pub fn ask(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let request = reqwest::blocking::Client::new().request(method, format!("{}/api/v1{path}", self.url)).bearer_auth(&self.token);
        let answer = if let Some(body) = body { request.json(&body) } else { request }.send().unwrap();
        (answer.status().as_u16(), serde_json::from_str(&answer.text().unwrap()).unwrap_or(Value::Null))
    }

    /// Makes the user `stranger`, who opens a pull request in the user's repository `name` from a fork, whose branch is called `branch`.
    pub fn stranger(&self, name: &str, branch: &str) {
        let password = "a-Long-password-2";
        let user = json!({"username": "stranger", "email": "s@example.com", "password": password, "must_change_password": false});
        self.post("/admin/users", user);
        let (status, _) =
            self.ask(reqwest::Method::PUT, &format!("/repos/o/{name}/collaborators/stranger"), Some(json!({"permission": "read"})));
        assert_eq!(status, 204);
        let post = |path: &str, body: Value| {
            let request =
                reqwest::blocking::Client::new().post(format!("{}/api/v1{path}", self.url)).basic_auth("stranger", Some(password));
            let answer = request.json(&body).send().unwrap();
            assert!(answer.status().is_success(), "{path}: {}", answer.text().unwrap());
        };
        post(&format!("/repos/o/{name}/forks"), json!({}));
        post(
            &format!("/repos/stranger/{name}/contents/theirs.txt"),
            json!({"content": "eA==", "message": "x", "branch": "main", "new_branch": branch}),
        );
        let pull = json!({"title": "Not yours", "body": "", "base": "main", "head": format!("stranger:{branch}")});
        post(&format!("/repos/o/{name}/pulls"), pull);
    }

    pub fn get(&self, path: &str) -> Value {
        let (status, answer) = self.ask(reqwest::Method::GET, path, None);
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    }

    pub fn post(&self, path: &str, body: Value) -> Value {
        let (status, answer) = self.ask(reqwest::Method::POST, path, Some(body));
        assert!((200..300).contains(&status), "{path}: {status} {answer}");
        answer
    }

    /// Makes a private repository of the user.
    pub fn repository(&self, name: &str) {
        self.post("/user/repos", json!({"name": name, "private": true, "default_branch": "main"}));
    }

    /// Waits until the server has taken note of the first push to a repository, which it does after it has answered.
    pub fn notices(&self, name: &str) {
        wait("the push", || (self.get(&format!("/repos/o/{name}"))["empty"] == false).then_some(()));
    }
}
