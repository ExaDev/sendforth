//! Repositories whose plan every library has to give as the command line does. Each one needs another part of the planner or of what surrounds it.

use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// A repository, and what it is an example of.
pub struct Fixture {
    pub name: String,
    directory: TempDir,
}

/// A setting that decides whether the last commit of a repository releases something, so that a file nobody read shows.
const DOCUMENTS: &str = r#"{"versioning": {"types": {"docs": "patch"}}}"#;

impl Fixture {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let fixture = Self { name: name.to_owned(), directory: tempfile::tempdir().unwrap() };
        fixture.git(&["init", "--quiet", "--initial-branch=main"]);
        fixture.git(&["remote", "add", "origin", "https://example.com/o/demo.git"]);
        fixture.commit("chore: start", files)
    }

    /// A crate at 1.2.0.
    fn released(name: &str, files: &[(&str, &str)]) -> Self {
        let manifest = ("Cargo.toml", "[package]\nname = 'demo'\nversion = '1.2.0'\n");
        Self::new(name, &[&[manifest, ("src/lib.rs", "")], files].concat()).tag("v1.2.0")
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    fn git(&self, arguments: &[&str]) {
        let settings = ["user.name=T", "user.email=t@example.com", "commit.gpgSign=false", "tag.gpgSign=false", "core.autocrlf=false"];
        let mut command = Command::new("git");
        command.arg("-C").arg(self.path()).args(settings.iter().flat_map(|setting| ["-c", setting])).args(arguments);
        assert!(command.status().unwrap().success(), "{}: {command:?}", self.name);
    }

    fn commit(self, message: &str, files: &[(&str, &str)]) -> Self {
        files.iter().for_each(|(name, text)| crate::write(self.path(), name, text));
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "--message", message]);
        self
    }

    fn tag(self, name: &str) -> Self {
        self.git(&["tag", name]);
        self
    }

    fn branch(self, name: &str) -> Self {
        self.git(&["switch", "--quiet", "--create", name]);
        self
    }
}

/// The configuration [`DOCUMENTS`] in the file `name`, in the format that its name calls for.
fn configured(name: &str) -> Fixture {
    let toml = "versioning.types.docs = 'patch'\n";
    let text = match name.rsplit('.').next().unwrap() {
        _ if name == "package.json" => format!("{{\"name\": \"demo\", \"version\": \"1.2.0\", \"sendforth\": {DOCUMENTS}}}"),
        _ if name == "pyproject.toml" => {
            "[project]\nname = 'demo'\nversion = '1.2.0'\n[tool.sendforth.versioning.types]\ndocs = 'patch'\n".to_owned()
        }
        _ if name == "Cargo.toml" => {
            "[package]\nname = 'demo'\nversion = '1.2.0'\n[package.metadata.sendforth.versioning.types]\ndocs = 'patch'\n".to_owned()
        }
        "toml" => toml.to_owned(),
        "yaml" | "yml" => "versioning:\n  types:\n    docs: patch\n".to_owned(),
        "json" | "jsonc" => format!("// A comment.\n{DOCUMENTS}"),
        "js" | "mjs" => format!("export default {DOCUMENTS};\n"),
        "ts" | "mts" => format!("const settings: object = {DOCUMENTS};\nexport default settings;\n"),
        "cjs" => format!("module.exports = {DOCUMENTS};\n"),
        "cts" => format!("const settings: object = {DOCUMENTS};\nmodule.exports = settings;\n"),
        _ => DOCUMENTS.to_owned(),
    };
    let what = format!("a configuration in {name}");
    let fixture = if ["package.json", "pyproject.toml", "Cargo.toml"].contains(&name) {
        Fixture::new(&what, &[(name, &text)]).tag("v1.2.0")
    } else {
        Fixture::released(&what, &[(name, &text)])
    };
    fixture.commit("docs: explain", &[("src/explained.rs", "")])
}

/// Every repository, those last that differ only in the file that holds their configuration.
pub fn fixtures() -> Vec<Fixture> {
    let manifest = |name: &str, more: &str| format!("[package]\nname = '{name}'\nversion = '1.0.0'\n{more}");
    let mut fixtures = vec![
        Fixture::released("a feature", &[]).commit("feat(api): add café (#3)\n\nWith more to say.", &[("src/größe.rs", "")]),
        Fixture::released("a breaking change", &[]).commit("feat!: drop it\n\nBREAKING CHANGE: it is gone", &[("src/lib.rs", "// 1")]),
        Fixture::new("a first version", &[("Cargo.toml", &manifest("demo", ""))]).commit("feat: begin", &[("src/lib.rs", "")]),
        Fixture::released("nothing to release", &[]).commit("chore: tidy", &[(".editorconfig", "")]),
        Fixture::new("files without a manifest", &[("tool.sh", "")]).tag("v0.4.0").commit("fix: quote it", &[("tool.sh", "true")]),
        Fixture::new(
            "packages in several languages that need each other",
            &[
                ("core/Cargo.toml", &manifest("demo-core", "")),
                ("tool/Cargo.toml", &manifest("demo-tool", "[dependencies]\ndemo-core = { path = '../core', version = '1.0.0' }\n")),
                ("web/package.json", r#"{"name": "@demo/web", "version": "1.0.0"}"#),
                ("site/package.json", r#"{"name": "demo-site", "version": "1.0.0", "dependencies": {"@demo/web": "^1.0.0"}}"#),
                ("py/pyproject.toml", "[project]\nname = 'demo-py'\nversion = '1.0.0'\n"),
            ],
        )
        .tag("demo-core-v1.0.0")
        .tag("demo-tool-v1.0.0")
        .tag("@demo/web-v1.0.0")
        .tag("demo-site-v1.0.0")
        .tag("demo-py-v1.0.0")
        .commit("fix(core): count", &[("core/src/lib.rs", "// 1")])
        .commit("feat(web): show", &[("web/index.js", "")]),
        Fixture::new(
            "packages at one version, with their builds",
            &[
                ("a/Cargo.toml", &manifest("a", "")),
                ("b/Cargo.toml", &manifest("b", "")),
                (
                    "sendforth.toml",
                    "[groups.all]\nmode = 'fixed'\nmembers = ['*']\ntag = 'v{version}'\n[build.a]\ntargets = ['x86_64-unknown-linux-musl', 'aarch64-apple-darwin']\n",
                ),
            ],
        )
        .tag("v1.0.0")
        .commit("perf(b): be quick", &[("b/src/lib.rs", "// 1")]),
        Fixture::released(
            "a branch for prereleases",
            &[("sendforth.toml", "branches = ['main', { name = 'beta', prerelease = 'beta' }]\n")],
        )
        .branch("beta")
        .commit("feat: try it", &[("src/lib.rs", "// 1")])
        .tag("v1.3.0-beta.1")
        .commit("fix: try it again", &[("src/lib.rs", "// 2")]),
        Fixture::released("a branch for an older line", &[("sendforth.toml", "branches = ['[0-9]*.x', 'main']\n")])
            .branch("1.2.x")
            .commit("fix: mend the old one", &[("src/lib.rs", "// 1")]),
        Fixture::released("a setting that does not exist", &[("sendforth.toml", "versoning = 1\n")]),
        Fixture::released("a manifest that does not parse", &[]).commit("fix: break it", &[("Cargo.toml", "[package\n")]),
    ];
    fixtures.extend(["package.json", "pyproject.toml", "Cargo.toml", ".sendforthrc"].map(configured));
    fixtures.extend(
        ["toml", "yaml", "json", "jsonc", "js", "mjs", "cjs", "ts", "mts", "cts"].map(|end| configured(&format!("sendforth.config.{end}"))),
    );
    fixtures
}
