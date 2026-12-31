//! The npm package, on a Node.js that has `node:ffi` and on one that does not.

use crate::conformance::fixtures;
use crate::{package, repository, run, script, write};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Where the program is that a Node.js runs, and which way that one has to load the library.
struct Node {
    program: PathBuf,
    loader: &'static str,
}

/// Each Node.js that the workflow has installed. One that is missing fails the test, because the other would hide it.
fn nodes() -> [Node; 2] {
    [("SENDFORTH_NODE_API", "node-api"), ("SENDFORTH_NODE_FFI", "node-ffi")].map(|(variable, loader)| Node {
        program: std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} names no Node.js")).into(),
        loader,
    })
}

/// Plans every repository that the arguments name, one after another, and prints each plan or why there is none. It also prints how each thread that ran an operation had loaded the library, as that thread itself said it.
const PLAN: &str = r#"
import { Worker } from "node:worker_threads";
import { Repository } from "sendforth";

const loaders = [];
const { emit } = Worker.prototype;
Worker.prototype.emit = function (event, value) {
  if (event === "message") loaders.push(value.loader);
  return emit.apply(this, arguments);
};
const plans = [];
for (const directory of process.argv.slice(2)) {
  const planned = new Repository({ directory }).plan();
  plans.push(await planned.then((plan) => ({ plan }), (error) => ({ error: error.message })));
}
process.stdout.write(JSON.stringify({ loaders, plans }));
"#;

/// Starts an operation that waits for a file, and makes the file only when another operation has ended.
const BESIDE: &str = r#"
import { writeFileSync } from "node:fs";
import { Repository } from "sendforth";

const [free, waiting] = process.argv.slice(2);
const plan = new Repository({ directory: waiting }).plan();
const { versions } = await new Repository({ directory: free }).next();
writeFileSync(`${waiting}/go`, "");
process.stdout.write(`${versions[0].version} ${(await plan).releases[0].tag}`);
"#;

/// A configuration that is not there before the file `go` is. It gives up in the end, so that a blocked event loop fails the test and does not hang it.
const WAITS: &str = r#"
import { existsSync } from "node:fs";

for (let tries = 0; !existsSync(new URL("./go", import.meta.url)); tries += 1) {
  if (tries === 600) throw new Error("nobody made the file");
  await new Promise((resolve) => setTimeout(resolve, 50));
}
export default {};
"#;

/// Settings that the types allow, each of a kind that a careless type would refuse, and mistakes that they have to find.
const TYPES: &str = r#"
import { defineConfig, Repository, type Configuration, type Plan } from "sendforth";

export default defineConfig({
  $schema: "node_modules/sendforth/sendforth.schema.json",
  branches: ["main", { name: "beta", prerelease: "beta" }],
  versioning: { types: { docs: "patch" }, first_release: "1.0.0" },
  groups: { all: { mode: "fixed", members: ["*"], tag: "v{version}" } },
  build: { demo: { targets: ["aarch64-apple-darwin", { target: "x86_64-unknown-linux-gnu", runner: "ubuntu-22.04" }] } },
  publish: { npm: {} },
  plugins: [{ command: ["node", "plugin.js"], options: { anything: [1, { at: "all" }] } }],
});

// @ts-expect-error There is no such setting.
export const unknown: Configuration = { versoning: {} };
// @ts-expect-error There is no such kind of version.
export const level: Configuration = { versioning: { types: { docs: "tiny" } } };
// @ts-expect-error A group that follows needs a leader.
export const group: Configuration = { groups: { all: { mode: "follows", members: ["a"] } } };

const repository = new Repository({ directory: ".", dry_run: true });
const plan: Plan = await repository.plan();
export const tags: string[] = plan.releases.map((release) => release.tag);
export const problems = (await repository.checkMessage({ message: "feat: add this" })).problems.length;
// @ts-expect-error The plan is needed.
void repository.prepare();
void repository.check();
// @ts-expect-error There is no such field.
void plan.release;
"#;

/// A project with the package installed the way that careful people do it, without its scripts.
fn project() -> TempDir {
    let project = tempfile::tempdir().unwrap();
    write(project.path(), "package.json", r#"{"type": "module"}"#);
    let tarball = package("sendforth-", ".tgz");
    let install = ["install", "--ignore-scripts", "--no-audit", "--no-fund", "--offline", "--engine-strict"];
    run(script("npm", "cmd").args(install).arg(tarball).current_dir(project.path()));
    project
}

/// What `source` prints when it runs in the project with these flags and arguments.
fn output(project: &Path, node: &Node, flags: &[&str], source: &str, arguments: &[&Path]) -> String {
    write(project, "run.js", source);
    let mut command = Command::new(&node.program);
    let output = command.args(flags).arg("run.js").args(arguments).current_dir(project).output().unwrap();
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// The command line that was built from the same commit as the packages, which is beside this test.
fn command_line() -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(format!("sendforth{}", std::env::consts::EXE_SUFFIX))
}

/// A plan without the time at which it was made, which alone is different each time.
fn timeless(mut plan: Value) -> Value {
    assert!(plan.as_object_mut().unwrap().remove("time").is_some());
    plan
}

#[test]
#[ignore = "needs a release's files and two versions of Node.js; a workflow has them"]
fn node_plans_every_repository_as_the_command_line_does() {
    let (project, fixtures) = (project(), fixtures());
    let directories: Vec<&Path> = fixtures.iter().map(crate::conformance::Fixture::path).collect();
    let answers = nodes().map(|node| {
        let answer: Value = serde_json::from_str(&output(project.path(), &node, &[], PLAN, &directories)).unwrap();
        // One that failed gave no answer to say it with.
        let loaders = answer["loaders"].as_array().unwrap();
        assert!(loaders.len() > fixtures.len() / 2 && loaders.iter().all(|loader| loader == node.loader), "{loaders:?}");
        (node.loader, answer)
    });
    let (mut plans, mut errors) = (0, 0);
    for (index, fixture) in fixtures.iter().enumerate() {
        let expected = Command::new(command_line()).args(["plan", "--json", "--directory"]).arg(fixture.path()).output().unwrap();
        for (loader, answer) in &answers {
            let given = &answer["plans"][index];
            if expected.status.success() {
                let expected = timeless(serde_json::from_slice(&expected.stdout).unwrap());
                assert!(given["plan"].is_object(), "{} with {loader}: {}", fixture.name, given["error"]);
                assert_eq!(timeless(given["plan"].clone()), expected, "{} with {loader}", fixture.name);
                plans += 1;
            } else {
                let expected = String::from_utf8(expected.stderr.clone()).unwrap();
                let error = given["error"].as_str().unwrap_or_else(|| panic!("{} with {loader}: only the command failed", fixture.name));
                assert!(!error.is_empty() && expected.contains(&format!("error: {error}")), "{}: {error}\n{expected}", fixture.name);
                errors += 1;
            }
        }
    }
    assert!(plans > errors && errors > 0, "{plans} plans and {errors} errors");
}

#[test]
#[ignore = "needs a release's files and two versions of Node.js; a workflow has them"]
fn node_loads_the_library_in_each_way_that_the_process_allows() {
    let (project, repository) = (project(), repository());
    let restricted = ["--permission", "--allow-fs-read=*", "--allow-worker", "--allow-addons"];
    let [old, new] = nodes();
    for (node, flags, loader) in [
        (&old, &[][..], "node-api"),
        (&new, &[], "node-ffi"),
        (&new, &["--no-experimental-ffi"], "node-api"),
        (&old, &restricted, "node-api"),
        (&new, &restricted, "node-api"),
        (&new, &[&restricted[..], &["--allow-ffi"]].concat(), "node-ffi"),
    ] {
        let answer: Value = serde_json::from_str(&output(project.path(), node, flags, PLAN, &[repository.path()])).unwrap();
        assert_eq!(
            (&answer["loaders"][0], &answer["plans"][0]["plan"]["releases"][0]["tag"]),
            (&loader.into(), &"v1.3.0".into()),
            "{flags:?}"
        );
    }
}

#[test]
#[ignore = "needs a release's files and two versions of Node.js; a workflow has them"]
fn node_runs_an_operation_for_a_program_that_is_no_file() {
    let (project, repository) = (project(), repository());
    for node in nodes() {
        let mut command = Command::new(&node.program);
        // Only a program in a file has its own path before the arguments.
        command.args(["--input-type=module", "--eval", PLAN, "--", "no file"]).arg(repository.path()).current_dir(project.path());
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["plans"][0]["plan"]["releases"][0]["tag"], "v1.3.0", "{}: {answer}", node.loader);
    }
}

#[test]
#[ignore = "needs a release's files and two versions of Node.js; a workflow has them"]
fn node_goes_on_while_an_operation_runs() {
    let (project, free) = (project(), repository());
    for node in nodes() {
        let waiting = repository();
        write(waiting.path(), "sendforth.config.mjs", WAITS);
        assert_eq!(output(project.path(), &node, &[], BESIDE, &[free.path(), waiting.path()]), "1.3.0 v1.3.0");
    }
}

#[test]
#[ignore = "needs a release's files and TypeScript; a workflow has both"]
fn typescript_finds_the_mistakes_in_a_configuration() {
    let project = project();
    write(project.path(), "sendforth.config.ts", TYPES);
    let checks = ["--noEmit", "--strict", "--target", "es2022", "--module", "nodenext", "--types", "", "sendforth.config.ts"];
    run(script("tsc", "cmd").args(checks).current_dir(project.path()));
}
