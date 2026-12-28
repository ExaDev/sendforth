//! Which updates are taken, and how files change for them.

use crate::support::configuration;
use semver::Version;
use sendforth_core::config::{Config, Ecosystem};
use sendforth_core::update::manifests::{Project, projects, replaced, requirements};
use sendforth_core::update::plugins::{self, Move, Origin};
use sendforth_core::update::uses::{self, Tags, Target};
use sendforth_core::update::{Rules, Update, UpdateError, locks::locked, units};

const DAY: i64 = 24 * 60 * 60;

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// The version that `demo` moves to from `from`, where each version on offer has its age in days.
fn chosen(config: &str, name: &str, from: &str, offered: &[(&str, i64)]) -> Option<String> {
    let config: Config = configuration(config);
    let rules = Rules::new(&config.update, Ecosystem::Cargo).unwrap();
    let now = 1000 * DAY;
    let published = |wanted: &Version| {
        Ok::<_, UpdateError>(
            offered.iter().find(|(text, _)| version(text) == *wanted).filter(|(_, age)| *age >= 0).map(|(_, age)| now - age * DAY),
        )
    };
    let available = offered.iter().map(|(text, _)| version(text)).collect();
    rules.choose(name, &version(from), available, now, published).unwrap().map(|version| version.to_string())
}

#[test]
fn nothing_is_updated_that_the_configuration_does_not_name() {
    let config: Config = configuration("[update.cargo]");
    assert!(Rules::new(&Config::default().update, Ecosystem::Cargo).is_none());
    assert!(Rules::new(&config.update, Ecosystem::Cargo).is_some() && Rules::new(&config.update, Ecosystem::Npm).is_none());
}

#[test]
fn a_version_is_taken_once_it_is_old_enough() {
    let offered = [("1.1.0", 30), ("1.2.0", 7), ("1.3.0", 6)];
    assert_eq!(chosen("[update.cargo]", "demo", "1.0.0", &offered).as_deref(), Some("1.2.0"));
    assert_eq!(chosen("[update]\nminimum_age = 14\n[update.cargo]", "demo", "1.0.0", &offered).as_deref(), Some("1.1.0"));
    assert_eq!(chosen("[update.cargo]\nminimum_age = 0", "demo", "1.0.0", &offered).as_deref(), Some("1.3.0"));
    assert_eq!(chosen("[update.cargo]\ntrusted = ['de*']", "demo", "1.0.0", &offered).as_deref(), Some("1.3.0"));
    // Nobody says when this one was published.
    assert_eq!(chosen("[update.cargo]", "demo", "1.0.0", &[("1.1.0", -1)]), None);
}

#[test]
fn the_rules_say_which_sizes_and_versions_are_taken() {
    let offered = [("1.0.1", 9), ("1.1.0", 9), ("2.0.0", 9), ("3.0.0-rc.1", 9)];
    let with = |rules: &str| chosen(&format!("[update.cargo]\n{rules}"), "demo", "1.0.0", &offered);
    assert_eq!(with("").as_deref(), Some("2.0.0"));
    assert_eq!(with("bumps = ['patch', 'minor']").as_deref(), Some("1.1.0"));
    assert_eq!(with("bumps = ['patch']").as_deref(), Some("1.0.1"));
    assert_eq!(with("ignore = [{name = 'd*', versions = '>=2'}]").as_deref(), Some("1.1.0"));
    assert_eq!(with("ignore = [{name = 'demo', bumps = ['major', 'minor']}]").as_deref(), Some("1.0.1"));
    assert_eq!(with("ignore = [{name = 'other'}]").as_deref(), Some("2.0.0"));
    // Below 1.0.0 the middle number says what breaks.
    assert_eq!(chosen("[update.cargo]\nbumps = ['minor']", "demo", "0.1.0", &[("0.2.0", 9)]), None);
    // A prerelease leads to its own version and to no other.
    assert_eq!(chosen("[update.cargo]", "demo", "2.0.0-rc.1", &[("2.0.0-rc.2", 9), ("2.1.0-rc.1", 9)]).as_deref(), Some("2.0.0-rc.2"));
    let config = configuration("[update.cargo]\ninclude = ['a*']\nignore = [{name = 'ab'}]");
    let rules = Rules::new(&config.update, Ecosystem::Cargo).unwrap();
    assert_eq!(["a", "ab", "b"].map(|name| rules.includes(name).unwrap()), [true, false, false]);
    let config = configuration("[update.npm]\ninclude = ['*']");
    assert!(Rules::new(&config.update, Ecosystem::Npm).unwrap().includes("@scope/name").unwrap());
}

#[test]
fn updates_are_divided_into_groups() {
    let config = configuration(
        "[update]\ncommit_type = 'build'\n[update.cargo]\ncommit_type = 'fix'\n[update.npm]\n[update.groups.rust]\necosystems = ['cargo']\nexcept = ['big']\nbumps = ['patch', 'minor']\n",
    );
    let update = |ecosystem, name: &str, to: &str| Update { ecosystem, name: name.to_owned(), from: version("1.0.0"), to: version(to) };
    let all = vec![
        update(Ecosystem::Npm, "@a/b", "1.0.1"),
        update(Ecosystem::Cargo, "two", "1.1.0"),
        update(Ecosystem::Cargo, "one", "1.0.1"),
        update(Ecosystem::Cargo, "big", "1.0.1"),
        update(Ecosystem::Cargo, "far", "2.0.0"),
    ];
    let headers: Vec<(String, String)> =
        units(&config.update, all).unwrap().into_iter().map(|unit| (unit.slug.clone(), unit.header(&config.update))).collect();
    let expected = [
        ("cargo-big", "fix(deps): update big from 1.0.0 to 1.0.1"),
        ("cargo-far", "fix(deps): update far from 1.0.0 to 2.0.0"),
        ("npm-a-b", "build(deps): update @a/b from 1.0.0 to 1.0.1"),
        ("rust", "fix(deps): update the group rust"),
    ];
    assert_eq!(headers, expected.map(|(slug, header)| (slug.to_owned(), header.to_owned())));
}

/// Each requirement of a manifest as its name and text.
fn asked(path: &str, text: &str) -> Vec<(String, String)> {
    requirements(path, text).unwrap().into_iter().map(|found| (found.name, found.text)).collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect()
}

#[test]
fn each_manifest_says_what_it_asks_a_registry_for() {
    let cargo = "[dependencies]\na = '1'\nb = {version = '2', package = 'c'}\nd = {path = '../d', version = '1'}\ne.workspace = true\n[target.'cfg(unix)'.dependencies]\nf = '3'\n[workspace.dependencies]\ne = '4'\ng = {git = 'x'}";
    assert_eq!(asked("Cargo.toml", cargo), pairs(&[("a", "1"), ("c", "2"), ("f", "3"), ("e", "4")]));
    let npm = r#"{"dependencies": {"a": "^1.0.0", "b": "workspace:^1", "c": "github:o/r", "d": "*"}, "devDependencies": {"e": "2.0.0"}, "peerDependencies": {"f": "1"}}"#;
    assert_eq!(asked("package.json", npm), pairs(&[("a", "^1.0.0"), ("e", "2.0.0")]));
    assert_eq!(
        asked("pnpm-workspace.yaml", "catalog:\n  a: ^1.0.0\ncatalogs:\n  x:\n    b: ^2.0.0\n"),
        pairs(&[("a", "^1.0.0"), ("b", "^2.0.0")])
    );
    let python = "[project]\ndependencies = ['A_b[x]>=1; python_version > \"3\"', 'c', 'd @ https://x/1']\n[dependency-groups]\ndev = ['e==2', {include-group = 'x'}]\n[tool.poetry.dependencies]\npython = '^3'\nf = '^1'\ng = {git = 'x', rev = '1'}";
    let expected = [("e", "e==2"), ("a-b", "A_b[x]>=1; python_version > \"3\""), ("f", "^1")];
    assert_eq!(asked("pyproject.toml", python), pairs(&expected));
    assert_eq!(asked("requirements.txt", "# x\na==1.0 # why\nb>=1\n-r other.txt\n"), pairs(&[("a", "a==1.0")]));
    let go = "module x\n\nrequire a.b/c v1.0.0\nrequire (\n\ta.b/d v1.2.0\n\ta.b/e v1.0.0 // indirect\n)\n";
    assert_eq!(asked("go.mod", go), pairs(&[("a.b/c", "v1.0.0"), ("a.b/d", "v1.2.0")]));
}

#[test]
fn a_range_asks_for_a_new_version_in_the_form_it_had() {
    let moved = |path: &str, text: String, to: &str| {
        let found = requirements(path, &text).unwrap();
        let allowed = found[0].allows(&version(to));
        (allowed, replaced(&text, &found, &|found| found.moved(&version(to))))
    };
    for (range, to, allowed, new) in [
        ("1", "1.4.0", true, "1"),
        ("1", "2.3.4", false, "2"),
        ("0.4", "0.5.1", false, "0.5"),
        ("=1.2.3", "1.2.4", false, "=1.2.4"),
        (">=1, <2", "2.1.0", false, ">=2.1.0, <3"),
        ("~1.2", "1.3.0", false, "~1.3"),
    ] {
        let text = |range: &str| format!("[dependencies]\na = \"{range}\" # why\n");
        assert_eq!(moved("Cargo.toml", text(range), to), (Some(allowed), text(new)), "{range}");
    }
    for (range, to, allowed, new) in [
        ("^1.2.3", "1.4.0", true, "^1.4.0"),
        ("1.2.3", "1.2.4", false, "1.2.4"),
        ("^1", "2.0.0", false, "^2"),
        (">=1.0.0 <2.0.0", "2.1.0", false, ">=2.1.0 <3.0.0"),
        ("^1 || ^2", "2.1.0", true, "^1 || ^2"),
    ] {
        let text = |range: &str| format!("{{\"dependencies\": {{\"a\": \"{range}\"}}}}");
        assert_eq!(moved("package.json", text(range), to), (Some(allowed), text(new)), "{range}");
    }
    for (range, to, allowed, new) in [
        ("a==1.2.0", "1.3.0", false, "a==1.3.0"),
        ("a[b]~=1.2", "1.3.1", true, "a[b]~=1.3"),
        ("a~=1.2.0; x > 1", "1.3.1", false, "a~=1.3.1; x > 1"),
        ("a>=1.2,<2", "2.0.0", false, "a>=2.0.0,<3"),
        ("a==1.*", "1.3.0", true, "a==1.*"),
    ] {
        let text = |range: &str| format!("[project]\ndependencies = ['{range}']\n");
        assert_eq!(moved("pyproject.toml", text(range), to).0, Some(allowed), "{range}");
        if range != new {
            assert_eq!(moved("pyproject.toml", text(range), to).1, text(new), "{range}");
        }
    }
    assert_eq!(moved("go.mod", "require a.b/v2 v2.0.0 // why\n".to_owned(), "2.1.0").1, "require a.b/v2 v2.1.0 // why\n");
}

#[test]
fn each_lockfile_says_which_versions_come_from_a_registry() {
    let expected = pairs(&[("@s/a", "1.0.0"), ("b", "2.0.0")]).into_iter().collect();
    for (path, text) in [
        (
            "package-lock.json",
            r#"{"packages": {"": {"version": "9.0.0"}, "node_modules/@s/a": {"version": "1.0.0", "resolved": "https://r/a.tgz"}, "node_modules/x/node_modules/b": {"version": "2.0.0"}, "node_modules/l": {"link": true, "version": "3.0.0"}, "node_modules/g": {"version": "1.0.0", "resolved": "git+ssh://x"}}}"#,
        ),
        (
            "pnpm-lock.yaml",
            "---\npackages:\n  '@s/a@1.0.0':\n    resolution: {}\n---\npackages:\n  b@2.0.0(c@1.0.0):\n    resolution: {}\n  g@https://x/y:\n    resolution: {}\n",
        ),
        (
            "yarn.lock",
            "__metadata:\n  version: 8\n\n\"@s/a@npm:^1\":\n  version: 1.0.0\n  resolution: \"@s/a@npm:1.0.0\"\n\n\"b@npm:2\":\n  resolution: \"b@npm:2.0.0\"\n\n\"w@workspace:.\":\n  resolution: \"w@workspace:.\"\n",
        ),
        ("yarn.lock", "# yarn lockfile v1\n\n\"@s/a@^1.0.0\", \"@s/a@^1\":\n  version \"1.0.0\"\n\nb@2:\n  version \"2.0.0\"\n"),
        (
            "bun.lock",
            "{\"packages\": {\"@s/a\": [\"@s/a@1.0.0\", \"\", {}, \"x\"], \"b\": [\"b@2.0.0\", \"\"], \"w\": [\"w@workspace:w\"],}}",
        ),
    ] {
        assert_eq!(locked(path, text).unwrap(), expected, "{path}");
    }
    let table =
        |source: &str| format!("[[package]]\nname = 'b'\nversion = '2.0.0'\n{source}\n[[package]]\nname = 'own'\nversion = '1.0.0'\n");
    let only = pairs(&[("b", "2.0.0")]).into_iter().collect();
    assert_eq!(locked("Cargo.lock", &table("source = 'registry+https://x'")).unwrap(), only);
    let uv = table("source = {registry = 'https://x'}") + "source = {editable = '.'}\n";
    assert_eq!(locked("uv.lock", &uv).unwrap(), only);
    let poetry = "[[package]]\nname = 'b'\nversion = '2.0.0'\n[[package]]\nname = 'g'\nversion = '1.0.0'\n[package.source]\ntype = 'git'\n";
    assert_eq!(locked("poetry.lock", poetry).unwrap(), only);
}

#[test]
fn a_lockfile_covers_the_manifests_beneath_it() {
    let paths = [
        "Cargo.lock",
        "Cargo.toml",
        "a/Cargo.toml",
        "a/tests/Cargo.toml",
        "web/package.json",
        "web/bun.lock",
        "tool/go.mod",
        "old/package.json",
        "requirements-dev.txt",
        "uv.lock",
    ];
    let found = projects(&paths.map(str::to_owned).into(), &["old/**".to_owned()]).unwrap();
    let project = |ecosystem, directory: &str, lockfile: Option<&str>, manifests: &[&str]| Project {
        ecosystem,
        directory: directory.to_owned(),
        lockfile: lockfile.map(str::to_owned),
        manifests: manifests.iter().map(|path| (*path).to_owned()).collect(),
    };
    let expected = [
        project(Ecosystem::Cargo, "", Some("Cargo.lock"), &["Cargo.toml", "a/Cargo.toml"]),
        project(Ecosystem::Python, "", None, &["requirements-dev.txt"]),
        project(Ecosystem::Go, "tool", Some("tool/go.mod"), &["tool/go.mod"]),
        project(Ecosystem::Npm, "web", Some("web/bun.lock"), &["web/package.json"]),
    ];
    assert_eq!(found, expected);
}

fn tags() -> Tags {
    [("v4", "c"), ("v4.1.0", "b"), ("v4.2.0", "c"), ("v5", "d"), ("v5.0.0", "d"), ("other-v9.0.0", "e"), ("v6.0.0-beta.1", "f")]
        .map(|(tag, commit)| (tag.to_owned(), commit.repeat(40)))
        .into()
}

#[test]
fn a_pin_and_its_comment_change_together() {
    let old = "b".repeat(40);
    let text = format!(
        "jobs:\n  a:\n    uses: o/r/.github/workflows/x.yml@v4\n  b:\n    steps:\n      - uses: o/r@{old} # v4.1.0 for a reason\n      - uses: 'o/r/sub@v4.1.0'\n      - uses: ./local\n      - uses: docker://x@sha256:1\n      - run: |\n          uses: o/r@v4\n"
    );
    let found = uses::uses(".github/workflows/x.yml", &text).unwrap();
    let references: Vec<&str> = found.iter().map(|used| used.reference.as_str()).collect();
    assert_eq!(references, ["v4", old.as_str(), "v4.1.0"]);
    let new = "d".repeat(40);
    let target = |_: &uses::Use| Some(Target { reference: new.clone(), comment: Some("v5.0.0".to_owned()) });
    let expected = format!(
        "jobs:\n  a:\n    uses: o/r/.github/workflows/x.yml@{new} # v5.0.0\n  b:\n    steps:\n      - uses: o/r@{new} # v5.0.0 for a reason\n      - uses: 'o/r/sub@{new}' # v5.0.0\n      - uses: ./local\n      - uses: docker://x@sha256:1\n      - run: |\n          uses: o/r@v4\n"
    );
    assert_eq!(uses::rewrite(&text, &found, &target), expected);
}

#[test]
fn a_reference_stands_for_the_most_exact_version_of_its_commit() {
    let tags = tags();
    let standing = |reference: &str, comment: Option<&str>| {
        uses::standing(&tags, reference, comment).map(|found| (found.version.to_string(), found.mismatched))
    };
    let is = |version: &str, mismatched| Some((version.to_owned(), mismatched));
    assert_eq!(standing("v4", None), is("4.2.0", false));
    assert_eq!(standing(&"b".repeat(40), None), is("4.1.0", false));
    assert_eq!(standing(&"b".repeat(40), Some("v4")), is("4.1.0", false));
    // The commit is not the one of the version that stands beside it.
    assert_eq!(standing(&"a".repeat(40), Some("v4.1.0")), is("4.1.0", true));
    assert_eq!(standing("main", None), None);
    assert_eq!(standing(&"a".repeat(40), None), None);
    let offered: Vec<String> = uses::offered(&tags, "v4").iter().map(ToString::to_string).collect();
    assert_eq!(offered, ["4.1.0", "4.2.0", "5.0.0", "6.0.0-beta.1"]);
    let five = version("5.0.0");
    assert_eq!(uses::tag_for(&tags, "v4", &five, false).unwrap().0, "v5");
    assert_eq!(uses::tag_for(&tags, "v4", &five, true).unwrap(), ("v5.0.0".to_owned(), "d".repeat(40)));
    assert_eq!(uses::tag_for(&tags, "v4.1.0", &five, false).unwrap().0, "v5.0.0");
}

#[test]
fn a_marketplace_moves_the_plugins_it_takes_from_elsewhere() {
    let text = r#"{
  "name": "m",
  "plugins": [
    {"name": "own", "source": "./own"},
    {"name": "a", "source": {"source": "github", "repo": "o/a", "ref": "v1.0.0"}},
    {"name": "b", "source": {"source": "npm", "package": "b", "version": "1.0.0"}},
    {"name": "c", "source": {"source": "github", "repo": "o/c"}}
  ]
}"#;
    let found = plugins::plugins(text).unwrap();
    assert_eq!(found.iter().map(|plugin| plugin.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert!(matches!(&found[0].origin, Origin::Git { url, .. } if url == "https://github.com/o/a"));
    let commit = "d".repeat(40);
    let target = |plugin: &plugins::Plugin| {
        Some(match plugin.origin {
            Origin::Git { .. } => Move::Tag(Target { reference: commit.clone(), comment: Some("v2.0.0".to_owned()) }),
            Origin::Npm { .. } => Move::Version("2.0.0".to_owned()),
        })
    };
    let new = plugins::rewrite(text, &found, &target).unwrap();
    assert!(new.contains(&format!("\"ref\": \"v2.0.0\", \"sha\": \"{commit}\"")) && new.contains("\"version\": \"2.0.0\""), "{new}");
}
