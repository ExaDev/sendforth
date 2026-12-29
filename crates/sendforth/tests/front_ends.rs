//! Every operation is in every front end. The terminal interface's own test is beside it, because it looks inside.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, reason = "a failed step in a fixture is a failed test")]

use sendforth::mcp::{Server, tool};
use sendforth::operation::{ALL, Context, Effect};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn names<'a>(schema: &'a Value, of: &str) -> BTreeSet<&'a str> {
    match &schema[of] {
        Value::Object(fields) => fields.keys().map(String::as_str).collect(),
        Value::Array(names) => names.iter().map(|name| name.as_str().unwrap()).collect(),
        _ => BTreeSet::new(),
    }
}

#[test]
fn the_command_line_and_the_mcp_server_have_every_operation_with_all_it_takes() {
    let command = sendforth::cli::command();
    for operation in ALL {
        let schema = (operation.input_schema)().to_value();
        let subcommand = command.find_subcommand(operation.name).unwrap_or_else(|| panic!("the command line lacks {}", operation.name));
        let arguments: BTreeSet<&str> = subcommand.get_arguments().map(|argument| argument.get_id().as_str()).collect();
        assert_eq!(arguments, names(&schema, "properties"), "{}", operation.name);

        let tool = serde_json::to_value(tool(operation)).unwrap();
        let taken = names(&tool["inputSchema"], "properties");
        assert!(names(&schema, "properties").is_subset(&taken) && taken.contains("dry_run"), "{}", operation.name);
        assert_eq!(names(&tool["inputSchema"], "required"), names(&schema, "required"));
        assert_eq!(tool["annotations"]["readOnlyHint"], operation.effect == Effect::Read, "{}", operation.name);
        // The protocol has room only for an object in a tool's structured result.
        assert_eq!(
            (&tool["inputSchema"]["type"], &tool["outputSchema"]["type"]),
            (&json!("object"), &json!("object")),
            "{}",
            operation.name
        );
        // Everything else that changes a remote is refused until a dry run has shown it.
        if operation.effect == Effect::Remote && !names(&schema, "required").contains("plan") {
            let directory = repository();
            let server = Server::new(Context { directory: Some(directory.path().to_owned()), ..Context::default() });
            let refused = server.call(operation.name, Map::new()).unwrap_err().to_string();
            assert!(refused.contains("call it with `dry_run` first"), "{} changes a remote unseen: {refused}", operation.name);
        }
    }
}

fn git(directory: &Path, arguments: &[&str]) {
    let identity = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false"];
    let output = Command::new("git").arg("-C").arg(directory).args(identity).args(arguments).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn repository() -> TempDir {
    let directory = tempfile::tempdir().unwrap();
    git(directory.path(), &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(directory.path().join("Cargo.toml"), "[package]\nname='demo'\nversion='0.0.0'\n").unwrap();
    git(directory.path(), &["add", "Cargo.toml"]);
    git(directory.path(), &["commit", "--quiet", "--message=feat: start"]);
    directory
}

#[test]
fn an_agent_can_release_only_what_it_was_shown() {
    let directory = repository();
    let server = Server::new(Context { directory: Some(directory.path().to_owned()), ..Context::default() });
    let plan = directory.path().join("plan.json").display().to_string();
    let call = |name: &str, input: Value| server.call(name, serde_json::from_value::<Map<String, Value>>(input).unwrap());
    let output =
        Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory.path()).args(["plan", "--output", &plan]).output().unwrap();
    assert!(output.status.success());
    let unseen = call("release", json!({ "plan": plan })).unwrap_err().to_string();
    assert!(unseen.contains("is not a plan that this session has shown"), "{unseen}");
    // A dry run shows, and changes nothing.
    assert!(call("tap", json!({ "plan": plan, "dry_run": true })).is_ok());
    let shown = call("plan", json!({ "output": plan })).unwrap();
    assert_eq!(shown.value["releases"][0]["tag"], "v0.1.0");
    let refused = format!("{:#}", call("release", json!({ "plan": plan })).unwrap_err());
    assert!(refused.contains("no remote named `origin`"), "{refused}");
    // The file was changed after it was shown.
    let changed = std::fs::read_to_string(&plan).unwrap().replace("v0.1.0", "v9.0.0");
    std::fs::write(&plan, changed).unwrap();
    assert!(call("release", json!({ "plan": plan })).unwrap_err().to_string().contains("is not a plan"));
}

#[test]
fn an_agent_can_update_only_with_the_configuration_it_was_shown() {
    let directory = repository();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--quiet", "--bare"]);
    let address = remote.path().display().to_string().replace('\\', "/");
    let address = format!("file://{}{address}", if address.starts_with('/') { "" } else { "/" });
    git(directory.path(), &["remote", "add", "origin", "https://github.com/o/demo"]);
    git(directory.path(), &["config", &format!("url.{address}.insteadOf"), "https://github.com/o/demo"]);
    git(directory.path(), &["push", "--quiet", "origin", "main"]);
    let configuration = |name: &str, more: &str| {
        let path = directory.path().join(name);
        std::fs::write(&path, format!("[update]\ndelivery = 'commit'\n{more}[update.cargo]\n")).unwrap();
        path.display().to_string()
    };
    let (shown, other) = (configuration("shown.toml", ""), configuration("other.toml", "commit_type = 'fix'\n"));
    let server = Server::new(Context { directory: Some(directory.path().to_owned()), ..Context::default() });
    let call = |input: Value| server.call("update", serde_json::from_value::<Map<String, Value>>(input).unwrap());
    call(json!({"config": shown, "dry_run": true})).unwrap();
    call(json!({"config": shown})).unwrap();
    let refused = |input: Value| call(input).unwrap_err().to_string();
    assert!(refused(json!({"config": other})).contains("call it with `dry_run` first"));
    // The same file with other content is another configuration.
    configuration("shown.toml", "commit_type = 'fix'\n");
    assert!(refused(json!({"config": shown})).contains("call it with `dry_run` first"));
}

#[test]
fn an_agent_can_describe_earlier_releases_only_as_it_was_shown() {
    let directory = repository();
    std::fs::write(directory.path().join("sendforth.toml"), "[changelog]\n").unwrap();
    git(directory.path(), &["tag", "v0.1.0"]);
    let server = Server::new(Context { directory: Some(directory.path().to_owned()), ..Context::default() });
    let call = |input: Value| server.call("backfill", serde_json::from_value::<Map<String, Value>>(input).unwrap());
    let file = directory.path().join("CHANGELOG.md");
    let shown = call(json!({"dry_run": true})).unwrap().value;
    assert!(shown["steps"][0]["action"].as_str().unwrap().contains("- start"), "{shown}");
    assert!(!file.exists());
    // Another range is another change.
    let refused = call(json!({"since": "2020-01-01"})).unwrap_err().to_string();
    assert!(refused.contains("call it with `dry_run` first") && !file.exists(), "{refused}");
    call(json!({})).unwrap();
    assert!(std::fs::read_to_string(file).unwrap().contains("- start"));
}

#[test]
fn an_mcp_client_lists_and_calls_the_tools() {
    let directory = repository();
    let mut server = Command::new(env!("CARGO_BIN_EXE_sendforth"))
        .arg("mcp")
        .current_dir(directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut ask = |message: Value| {
        writeln!(input, "{message}").unwrap();
        let id = message.get("id")?;
        lines.by_ref().map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap()).find(|answer| answer["id"] == *id)
    };
    let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
    ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": hello})).unwrap();
    ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
    let listed: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(listed, ALL.iter().map(|operation| operation.name).collect::<Vec<_>>());
    let call = |id: u64, name: &str, arguments: Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let next = ask(call(3, "plan", json!({}))).unwrap();
    assert_eq!(next["result"]["structuredContent"]["releases"][0]["version"], "0.1.0");
    let wrong = ask(call(4, "next", json!({"nonsense": 1}))).unwrap();
    assert!(wrong["result"]["isError"] == true && wrong["result"]["content"][0]["text"].as_str().unwrap().contains("nonsense"), "{wrong}");
    drop(input);
    assert!(server.wait().unwrap().success());
}

#[test]
fn the_command_line_describes_each_operation() {
    let mut command = sendforth::cli::command();
    let help = command.render_long_help().to_string();
    for operation in ALL {
        assert!(help.contains(operation.about), "{}", operation.name);
        let own = command.find_subcommand_mut(operation.name).unwrap().render_long_help().to_string();
        assert!(own.starts_with(operation.about), "{own}");
    }
}

#[test]
fn the_bare_command_prints_help_where_there_is_no_terminal() {
    let output = Command::new(env!("CARGO_BIN_EXE_sendforth")).stdin(Stdio::null()).output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("Usage: sendforth"));
}

#[test]
fn completions_and_manual_pages_know_every_operation() {
    let directory = tempfile::tempdir().unwrap();
    let run = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory.path()).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    run(&["man", "pages"]);
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let script = run(&["completions", shell]);
        for operation in ALL {
            assert!(script.contains(operation.name), "{shell} lacks {}", operation.name);
            assert!(directory.path().join("pages").join(format!("sendforth-{}.1", operation.name)).is_file());
        }
    }
}

#[test]
fn init_writes_a_configuration_that_loads_and_converts_semantic_releases() {
    let directory = repository();
    let run =
        |arguments: &[&str]| Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory.path()).args(arguments).output().unwrap();
    std::fs::write(directory.path().join(".releaserc"), "tagFormat: r-${version}\nplugins:\n  - '@semantic-release/commit-analyzer'\n")
        .unwrap();
    assert!(String::from_utf8_lossy(&run(&["init", "--dry-run"]).stdout).contains("would write sendforth.config.toml"));
    assert!(!directory.path().join("sendforth.config.toml").exists());
    let output = run(&["init"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = std::fs::read_to_string(directory.path().join("sendforth.config.toml")).unwrap();
    assert!(
        text.starts_with(&format!("#:schema https://github.com/ExaDev/sendforth/releases/download/v{}/", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert_eq!(run(&["next"]).stdout, b"1.0.0\n");
    assert!(String::from_utf8_lossy(&run(&["plan"]).stdout).contains("tag r-1.0.0"));
    assert!(String::from_utf8_lossy(&run(&["init"]).stderr).contains("has a configuration already"));
}

#[test]
fn init_keeps_the_one_version_that_semantic_release_gives_to_several_packages() {
    let planned = |tag: &str| {
        let directory = tempfile::tempdir().unwrap();
        git(directory.path(), &["init", "--quiet", "--initial-branch=main"]);
        let write = |name: &str, text: &str| {
            std::fs::create_dir_all(directory.path().join(name).parent().unwrap()).unwrap();
            std::fs::write(directory.path().join(name), text).unwrap();
        };
        let commit = |message: &str| {
            git(directory.path(), &["add", "package.json", "packages"]);
            git(directory.path(), &["commit", "--quiet", "--message", message]);
        };
        write("package.json", r#"{ "name": "root", "private": true, "workspaces": ["packages/*"], "release": { "plugins": [] } }"#);
        write("packages/hidden/package.json", r#"{ "name": "hidden", "version": "1.0.0", "private": true }"#);
        write("packages/open/package.json", r#"{ "name": "open", "version": "1.0.0" }"#);
        write("packages/other/package.json", r#"{ "name": "other", "version": "1.0.0" }"#);
        commit("feat: start");
        git(directory.path(), &["tag", tag]);
        write("packages/hidden/index.js", "");
        write("packages/open/index.js", "");
        commit("fix: a thing");
        let run = |arguments: &[&str]| {
            let output = Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory.path()).args(arguments).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            output.stdout
        };
        run(&["init"]);
        let plan: Value = serde_json::from_slice(&run(&["plan", "--json"])).unwrap();
        plan["releases"].as_array().unwrap().iter().map(|release| release["tag"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(planned("v1.0.0"), ["v1.0.1"]);
    // The last tag is of one package, so a tool ran semantic-release for each.
    assert_eq!(planned("open-v1.0.0"), ["open-v1.0.1", "other-v1.0.0"]);
}

#[test]
fn the_skill_holds_every_operation_and_argument_and_follows_the_format() {
    let directory = repository();
    let run = |arguments: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_sendforth")).current_dir(directory.path()).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(run(&["skill", "--dry-run"]).contains("would write") && !directory.path().join(".claude").exists());
    run(&["skill"]);
    run(&["skill", "--agent", "any"]);
    let read =
        |holder: &str, file: &str| std::fs::read_to_string(directory.path().join(holder).join("skills/sendforth").join(file)).unwrap();
    let (skill, reference) = (read(".claude", "SKILL.md"), read(".claude", "references/operations.md"));
    assert_eq!((&skill, &reference), (&read(".agents", "SKILL.md"), &read(".agents", "references/operations.md")));

    // The format's own rules: https://agentskills.io/specification
    let (frontmatter, body) = skill.strip_prefix("---\n").unwrap().split_once("---\n").unwrap();
    let frontmatter: Value = serde_saphyr::from_str(frontmatter).unwrap();
    let length = |field: &str| frontmatter[field].as_str().unwrap().chars().count();
    assert_eq!((&frontmatter["name"], &frontmatter["metadata"]["version"]), (&json!("sendforth"), &json!(env!("CARGO_PKG_VERSION"))));
    assert!((1..=1024).contains(&length("description")) && (1..=500).contains(&length("compatibility")));
    assert!(body.lines().count() < 500 && body.contains("](references/operations.md)"));

    let command = sendforth::cli::command();
    for operation in ALL {
        assert!(body.contains(&format!("- `{}`: {}.", operation.name, operation.about)), "{}", operation.name);
        let section = reference.split(&format!("\n## {}\n", operation.name)).nth(1).unwrap().split("\n## ").next().unwrap();
        for argument in command.find_subcommand(operation.name).unwrap().get_arguments() {
            let written = argument
                .get_long()
                .map_or_else(|| format!("- `<{}>", argument.get_value_names().unwrap()[0]), |long| format!("- `--{long}"));
            assert!(section.contains(&written), "{}: {written} is not in {section}", operation.name);
        }
    }
    // Every command it tells an agent to run exists.
    for example in skill.split('`').skip(1).step_by(2).filter(|text| text.starts_with("sendforth ") && !text.contains('<')) {
        command.clone().try_get_matches_from(example.split(' ')).unwrap();
    }

    assert!(run(&["skill"]).lines().all(|line| line.starts_with("already done: write")));
    std::fs::write(directory.path().join(".claude/skills/sendforth/SKILL.md"), "old").unwrap();
    run(&["skill"]);
    assert_eq!(read(".claude", "SKILL.md"), skill);
}

/// Calls the C function as another language does.
fn call(operation: &std::ffi::CStr, input: &std::ffi::CStr) -> Value {
    // SAFETY: both are texts that end in a zero byte, and the result is freed once, after it was copied.
    let text = unsafe {
        let result = sendforth::library::sendforth_call(operation.as_ptr(), input.as_ptr());
        let text = std::ffi::CStr::from_ptr(result).to_str().unwrap().to_owned();
        sendforth::library::sendforth_free(result);
        text
    };
    serde_json::from_str(&text).unwrap()
}

#[test]
fn the_c_function_gives_what_the_command_line_does() {
    let directory = repository();
    for name in ["plan", "next", "notes", "identity", "check", "config", "schema"] {
        let operation = std::ffi::CString::new(name).unwrap();
        let input = std::ffi::CString::new(json!({"directory": directory.path()}).to_string()).unwrap();
        let output =
            Command::new(env!("CARGO_BIN_EXE_sendforth")).args([name, "--json", "--directory"]).arg(directory.path()).output().unwrap();
        let answer = call(&operation, &input);
        let mut expected: Value = serde_json::from_slice(&output.stdout).unwrap();
        // The clock may have moved on between the two plans.
        if let Some(time) = expected.get_mut("time") {
            *time = answer["value"]["time"].clone();
        }
        assert_eq!(answer["value"], expected, "{name}");
        assert_eq!(answer["passed"], output.status.success(), "{name}");
    }
    for (operation, input, reason) in [
        (c"nonsense", c"{}", "no operation `nonsense`"),
        (c"next", c"[]", "not a JSON object"),
        (c"next", c"{\"dry_run\": 1}", "`dry_run`"),
    ] {
        let answer = call(operation, input);
        assert!(answer["error"].as_str().unwrap().contains(reason) && answer.get("value").is_none(), "{answer}");
    }
}
