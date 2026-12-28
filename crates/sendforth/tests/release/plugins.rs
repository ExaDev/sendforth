//! Plugins in whole releases.

use crate::Demo;
use serde_json::{Value, json};
use std::path::PathBuf;

/// A plugin that takes part in everything, keeps what it was asked, and answers from its options.
const PLUGIN: &str = r###"
import json, os, sys

request = json.load(sys.stdin)
call, options, dry = request["call"], request["options"], request["dry_run"]
plan = request.get("plan", {})
with open(options["log"], "a") as log:
    kept = {name: request[name] for name in ("tags", "build", "target", "files", "step", "error") if name in request}
    log.write(json.dumps({"call": call, "dry_run": dry, "config": len(plan.get("config", {})), **kept}) + "\n")
print("a word for people", file=sys.stderr)

def act(action, path):
    if os.path.exists(path):
        return {"action": action, "outcome": "already"}
    if not dry:
        open(path, "w").close()
    return {"action": action, "outcome": "planned" if dry else "done"}

if call == options.get("break"):
    sys.exit("broken for the test")
if call == "describe":
    steps = ["plan", "prepare", "build", "release", "upload", "publish", "finalise", "failure"]
    answer = {"protocol": options.get("protocol", 1), "name": "demo-plugin", "steps": options.get("steps", steps)}
elif call == "plan":
    answer = {
        "bumps": [{"package": "demo", "bump": "major", "reason": "the schema changed"}],
        "notes": [{"package": "demo", "markdown": "## Schema\n\nIt changed."}],
        "warnings": ["look twice"],
    }
    if "refuse" in options:
        answer = {"refuse": options["refuse"]}
elif call == "prepare":
    if not dry:
        with open("generated.txt", "w") as file:
            file.write(plan["releases"][0]["version"])
    answer = {"files": ["generated.txt"], "steps": [{"action": "write the schema", "outcome": "planned" if dry else "done"}]}
elif call == "build":
    if not dry:
        with open(os.path.join(request["output"], "schema.json"), "w") as file:
            file.write("{}")
    answer = {"files": ["schema.json"]}
elif call == "publish":
    answer = {"steps": [act("send it off", options["log"] + ".published")], "notes": ["it is slow to appear"]}
else:
    answer = {"steps": [{"action": call, "outcome": "planned" if dry else "done"}]}
if options.get("lie"):
    answer = {"steps": [{"action": call, "outcome": "done"}]} if call != "describe" else answer
print(json.dumps(answer))
"###;

/// The name of Python where the tests run.
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

struct Plugged {
    demo: Demo,
    log: PathBuf,
}

impl Plugged {
    /// The released demo with the plugin, which gets `options` besides its log.
    fn new(configuration: &str, options: &str) -> Self {
        let demo = Demo::released("");
        let log = demo.directory.path().join("log");
        let text = format!(
            "{configuration}\n[[plugins]]\ncommand = ['{PYTHON}', 'tools/plugin.py']\n[plugins.options]\nlog = '{}'\n{options}\n",
            log.display()
        );
        demo.commit("chore: add a plugin", &[("tools/plugin.py", PLUGIN), ("sendforth.toml", &text)]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        Self { demo, log }
    }

    /// The calls since the last look, without those that every plan makes.
    fn calls(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        std::fs::write(&self.log, "").unwrap();
        let calls = text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
        calls.filter(|call| call["call"] != "describe" && call["call"] != "plan").collect()
    }
}

#[test]
fn a_plugin_takes_part_in_every_step() {
    let target = crate::host();
    let configuration = format!("[build.demo]\ntargets = ['{target}']\n[commit]\nmode = 'commit'\n[changelog]\n");
    let plugged = Plugged::new(&configuration, "");
    let demo = &plugged.demo;
    let plan = demo.plan();
    let release = &plan["releases"][0];
    assert_eq!((&release["version"], &plan["plugins"][0]["name"]), (&json!("2.0.0"), &json!("demo-plugin")));
    let cause = json!({"kind": "plugin", "plugin": "demo-plugin", "reason": "the schema changed"});
    assert!(release["causes"].as_array().unwrap().contains(&cause), "{release}");
    assert!(plan["warnings"].as_array().unwrap().contains(&json!("demo-plugin: look twice")));
    assert!(demo.ok(&["notes"]).contains("## Schema\n\nIt changed.\n\n[Full changes]"));
    plugged.calls();

    // A dry run is one for the plugin too.
    let build = ["build", "--plan", "plan.json", "--target", &target];
    let dry = demo.ok(&[&build[..], &["--dry-run"]].concat());
    assert!(dry.contains("would demo-plugin: write the schema") && dry.contains("would write schema.json"), "{dry}");
    assert!(plugged.calls().iter().all(|call| call["dry_run"] == true && call["config"].as_u64() > Some(0)));
    assert!(!demo.path().join("generated.txt").exists());

    demo.ok(&build);
    assert!(demo.path().join("dist/schema.json").is_file());
    let calls = plugged.calls();
    assert_eq!((&calls[0]["call"], &calls[0]["tags"]), (&json!("prepare"), &json!(["v2.0.0"])));
    assert_eq!((&calls[1]["call"], &calls[1]["build"], &calls[1]["target"]), (&json!("build"), &json!("demo"), &json!(target)));
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    assert_eq!(demo.there(&["show", "main:generated.txt"]), "2.0.0");
    assert!(demo.there(&["show", "main:CHANGELOG.md"]).contains("## Schema"));
    let names = |calls: &[Value]| calls.iter().map(|call| call["call"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(names(&plugged.calls()), ["prepare", "release"]);
    // The release is not complete without the file of the plugin.
    demo.ok(&["upload", "--plan", "plan.json", &format!("dist/demo-{target}.files.json")]);
    let lacking = demo.error(&["finalise", "--plan", "plan.json"]);
    assert!(lacking.contains("lacks") && lacking.contains("schema.json"), "{lacking}");
    plugged.calls();
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    assert!(demo.github.assets("v2.0.0").contains(&"schema.json".to_owned()));
    let calls = plugged.calls();
    assert_eq!(names(&calls), ["upload", "finalise"]);
    let files: Vec<&str> = calls[0]["files"].as_array().unwrap().iter().map(|file| file.as_str().unwrap()).collect();
    assert!(files.iter().any(|file| file.ends_with("schema.json")) && !files.iter().any(|file| file.ends_with(".files.json")), "{files:?}");

    let publish = ["publish", "plugins", "--plan", "plan.json", "dist"];
    assert!(demo.ok(&[&publish[..], &["--dry-run"]].concat()).contains("would demo-plugin: send it off"));
    let first = demo.ok(&publish);
    assert!(first.contains("done: demo-plugin: send it off") && first.contains("note: demo-plugin: it is slow to appear"), "{first}");
    assert!(demo.ok(&publish).contains("already done: demo-plugin: send it off"));
}

#[test]
fn a_plugin_that_fails_or_refuses_stops_the_release() {
    let error = |options: &str| Plugged::new("", options).demo.error(&["plan"]);
    assert!(error("refuse = 'the schema has no owner'").contains("the plugin `demo-plugin` refuses the release: the schema has no owner"));
    assert!(error("protocol = 9").contains("speaks version 9 of the protocol, and this sendforth speaks version 1"));
    assert!(error("break = 'describe'").contains("failed (exit"));

    let plugged = Plugged::new("[hooks]\nbefore_tag = ['exit 3']\n", "");
    plugged.demo.plan();
    plugged.calls();
    assert!(plugged.demo.error(&["release", "--plan", "plan.json"]).contains("`exit 3` failed"));
    let calls = plugged.calls();
    assert_eq!((&calls[0]["call"], &calls[0]["step"]), (&json!("failure"), &json!("release")));
    assert!(calls[0]["error"].as_str().unwrap().contains("`exit 3` failed"));

    let plugged = Plugged::new("", "break = 'publish'");
    plugged.demo.plan();
    plugged.calls();
    let publish = ["publish", "plugins", "--plan", "plan.json"];
    assert!(plugged.demo.error(&publish).contains("the plugin `demo-plugin` failed"));
    assert_eq!(plugged.calls().iter().map(|call| call["call"].clone()).collect::<Vec<_>>(), [json!("publish"), json!("failure")]);
}

#[test]
fn a_plugin_gets_a_proposed_release_once_its_pull_request_has_merged() {
    let plugged = Plugged::new("[commit]\nmode = 'pull-request'\n", "");
    let demo = &plugged.demo;
    let steps = || {
        plugged.calls();
        demo.step("release");
        demo.ok(&["upload", "--plan", "plan.json", "LICENSE"]);
        demo.step("finalise");
        demo.ok(&["publish", "plugins", "--plan", "plan.json"]);
        plugged.calls().iter().map(|call| call["call"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(demo.plan()["proposed"], true);
    assert_eq!(steps(), ["prepare"]);
    demo.there(&["update-ref", "refs/heads/main", "refs/heads/sendforth/release"]);
    demo.sync();
    assert_eq!(demo.plan()["proposed"], Value::Null);
    assert_eq!(steps(), ["prepare", "release", "upload", "finalise", "publish"]);
}

#[test]
fn no_plugin_starts_where_a_registry_takes_an_upload() {
    let registries = crate::registries::Registries::start();
    let configuration = format!("discover = true\n{}[packages.demo]\ntag = 'v{{version}}'\n", registries.configuration());
    let mut plugged = Plugged::new(&configuration, "");
    plugged.demo.environment.extend(registries.identity());
    plugged.demo.commit("feat: add a package", &[("js/package.json", "{\"name\": \"demo-js\", \"version\": \"1.0.0\"}\n")]);
    plugged.demo.git(&["push", "--quiet", "origin", "main"]);
    plugged.demo.plan();
    std::fs::write(&plugged.log, "").unwrap();
    for (registry, end) in [("cargo", ".crate"), ("npm", ".tgz")] {
        let error = plugged.demo.error(&["publish", registry, "--plan", "plan.json"]);
        assert!(error.contains(&format!("{end} is not among the packages")), "{error}");
    }
    assert_eq!(std::fs::read_to_string(&plugged.log).unwrap(), "");
}

#[test]
fn an_answer_that_is_not_one_is_refused() {
    let plugged = Plugged::new("", "lie = true\nsteps = ['release', 'publish']");
    let demo = &plugged.demo;
    demo.plan();
    assert!(demo.error(&["release", "--plan", "plan.json", "--dry-run"]).contains("wrong outcome for a dry run"));
    let plugged = Plugged::new("", "steps = ['plan', 'nonsense']");
    let refused = plugged.demo.error(&["plan"]);
    assert!(
        refused.contains("did not write one answer as `sendforth schema plugin` describes it") && refused.contains("nonsense"),
        "{refused}"
    );
    // A plugin that takes part in nothing is asked nothing more.
    let plugged = Plugged::new("", "steps = []");
    assert_eq!(plugged.demo.plan()["releases"][0]["version"], "1.3.0");
    assert!(plugged.demo.error(&["publish", "plugins", "--plan", "plan.json"]).contains("no plugin of this plan takes part"));
}

/// Whether `value` is what `schema` describes.
fn fits(schema: &Value, value: &Value) -> bool {
    jsonschema::validator_for(schema).unwrap().is_valid(value)
}

#[test]
fn the_schemas_describe_what_plugins_and_templates_get() {
    let demo = Demo::released("");
    let schema = |of: &str| serde_json::from_str::<Value>(&demo.ok(&["schema", of])).unwrap();
    let plan = demo.plan();
    assert!(fits(&schema("plan"), &plan));
    let protocol = schema("plugin");
    let part = |pointer: &str| {
        let mut part = protocol.pointer(pointer).unwrap().clone();
        part["definitions"] = protocol["definitions"].clone();
        part
    };
    let request = part("/definitions/Request");
    assert!(fits(
        &request,
        &json!({"protocol": 1, "dry_run": true, "options": {"a": [1]}, "call": "prepare", "plan": plan, "tags": ["v1"]})
    ));
    assert!(!fits(&request, &json!({"protocol": 1, "dry_run": true, "options": {}, "call": "prepare", "plan": plan})));
    let answer = part("/definitions/FilesAnswer");
    assert!(fits(&answer, &json!({"files": ["a"], "steps": [{"action": "x", "outcome": "already"}]})));
    assert!(!fits(&answer, &json!({"steps": [{"action": "x", "outcome": "maybe"}]})));
    for call in ["describe", "plan", "prepare", "build", "release", "upload", "publish", "finalise", "failure"] {
        assert!(protocol.pointer(&format!("/definitions/Answers/properties/{call}")).is_some(), "{call}");
    }
    assert!(schema("template")["properties"]["notes"].is_object());
    assert_eq!(schema("configuration"), serde_json::from_str::<Value>(&demo.ok(&["schema"])).unwrap());
}

#[test]
fn a_file_that_a_plugin_adds_to_a_build_is_signed_and_the_release_waits_for_the_signature() {
    let target = crate::host();
    let configuration = format!("[sign]\nminisign = true\n[build.demo]\ntargets = ['{target}']\n");
    let Plugged { mut demo, .. } = Plugged::new(&configuration, "steps = ['build']");
    let keys = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    demo.environment.push(("MINISIGN_PRIVATE_KEY", keys.sk.to_box(None).unwrap().into_string()));
    demo.plan();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.git(&["reset", "--quiet", "--hard"]);
    let file = |name: &str| demo.path().join("dist").join(name);
    std::fs::rename(file("schema.json"), file("kept")).unwrap();
    assert!(demo.error(&["sign", "--plan", "plan.json"]).contains("schema.json is not among the files"));
    std::fs::rename(file("kept"), file("schema.json")).unwrap();
    demo.step("sign");
    demo.step("release");
    std::fs::rename(file("schema.json.minisig"), demo.directory.path().join("schema.json.minisig")).unwrap();
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    assert!(demo.error(&["finalise", "--plan", "plan.json"]).contains("lacks schema.json.minisig"));
    std::fs::rename(demo.directory.path().join("schema.json.minisig"), file("schema.json.minisig")).unwrap();
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    let archive = format!("demo-v1.3.0-{target}.{}", if cfg!(windows) { "zip" } else { "tar.gz" });
    let expected = [
        "SHA256SUMS".to_owned(),
        archive.clone(),
        format!("{archive}.minisig"),
        "schema.json".to_owned(),
        "schema.json.minisig".to_owned(),
    ];
    assert_eq!(demo.github.assets("v1.3.0"), expected);
}

#[test]
fn a_plugin_takes_part_in_the_making_of_a_nightly() {
    let target = crate::host();
    let plugged = Plugged::new(&format!("[build.demo]\ntargets = ['{target}']\n"), "");
    let demo = &plugged.demo;
    demo.ok(&["plan", "--nightly", "--output", "plan.json"]);
    let plan: Value = serde_json::from_str(&std::fs::read_to_string(demo.path().join("plan.json")).unwrap()).unwrap();
    assert!(plan["releases"][0]["version"].as_str().unwrap().starts_with("2.0.0-nightly."), "{plan}");
    plugged.calls();
    demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    demo.ok(&["upload", "--plan", "plan.json", "dist"]);
    demo.step("finalise");
    assert!(demo.ok(&["publish", "plugins", "--plan", "plan.json"]).contains("goes to no registry"));
    let calls: Vec<Value> = plugged.calls().iter().map(|call| call["call"].clone()).collect();
    assert_eq!(calls, ["prepare", "build", "upload"]);
    assert!(demo.github.assets("nightly").contains(&"schema.json".to_owned()));
}
