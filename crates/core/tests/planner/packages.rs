//! Repositories that release several packages.

use crate::support::{Fixture, dependencies, release};
use sendforth_core::config::Ecosystem;
use sendforth_core::plan::Cause;

/// Two npm packages, of which `app` depends on `lib`, and a third that stands alone.
fn npm() -> Fixture {
    Fixture::new(&[
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#),
        ("packages/app/package.json", r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"workspace:^"}}"#),
        ("packages/lib/package.json", r#"{"name":"lib","version":"2.0.0"}"#),
        ("packages/solo/package.json", r#"{"name":"solo","version":"3.0.0"}"#),
    ])
    .tag(&["app-v1.0.0", "lib-v2.0.0", "solo-v3.0.0"])
}

#[test]
fn each_package_has_its_own_tag_and_paths() {
    assert_eq!(npm().touch("feat: a", "packages/solo/a.js").tags(""), ["solo-v3.1.0"]);
    assert_eq!(npm().touch("feat: a", "tools/a.js").tags(""), [""; 0]);
    let config =
        "tag = '{name}@{version}'\n[packages.solo]\ntag = 'only-{version}'\nsources = ['tools/**']\n[packages.lib]\n[packages.app]";
    let repository =
        npm().tag(&["only-3.0.0", "lib@2.0.0", "app@1.0.0"]).touch("feat: a", "tools/a.js").touch("fix: b", "packages/lib/b.js");
    assert_eq!(repository.tags(config), ["lib@2.0.1", "app@1.0.1", "only-3.1.0"]);
}

#[test]
fn a_package_without_a_manifest_has_every_file_below_it_that_is_in_no_other_package() {
    let config = "tag = '{name}-v{version}'\n[packages.all]\npath = '.'\n[packages.solo]";
    let files = [
        ("packages/lib/package.json", r#"{"name":"lib","version":"2.0.0"}"#),
        ("packages/solo/package.json", r#"{"name":"solo","version":"3.0.0"}"#),
    ];
    let repository = Fixture::new(&files).tag(&["all-v1.0.0", "solo-v3.0.0"]);
    assert_eq!(repository.clone().touch("feat: a", "packages/lib/a.js").tags(config), ["all-v1.1.0"]);
    assert_eq!(repository.clone().touch("feat: a", "tools/a.js").tags(config), ["all-v1.1.0"]);
    assert_eq!(repository.touch("feat: a", "packages/solo/a.js").tags(config), ["solo-v3.1.0"]);
}

#[test]
fn dependents_are_patch_released_after_what_they_depend_on() {
    let plan = npm().touch("feat!: a", "packages/lib/a.js").plan("");
    let tags: Vec<&str> = plan.releases.iter().map(|release| release.tag.as_str()).collect();
    assert_eq!(tags, ["lib-v3.0.0", "app-v1.0.1"]);
    assert_eq!(dependencies(release(&plan, "app")), ["lib"]);
}

#[test]
fn a_package_that_bundles_another_takes_its_bump() {
    let config = "[[dependencies]]\npackage = 'app'\non = 'lib'\nrelation = 'bundles'";
    assert_eq!(npm().touch("feat: a", "packages/lib/a.js").tags(config), ["lib-v2.1.0", "app-v1.1.0"]);
    let declared = npm()
        .commit("chore: bundle", &[("packages/app/package.json", r#"{"name":"app","bundleDependencies":["lib"]}"#)])
        .tag(&["app-v1.0.1"]);
    assert_eq!(declared.touch("feat: a", "packages/lib/a.js").tags(""), ["lib-v2.1.0", "app-v1.1.0"]);
}

#[test]
fn a_dependency_can_be_added_or_removed_by_hand() {
    let change = npm().touch("fix: a", "packages/lib/a.js");
    assert_eq!(change.tags("[[dependencies]]\npackage = 'app'\non = 'lib'\nrelation = 'none'"), ["lib-v2.0.1"]);
    assert_eq!(change.tags("[[dependencies]]\npackage = 'solo'\non = 'lib'"), ["lib-v2.0.1", "app-v1.0.1", "solo-v3.0.1"]);
    let unknown = change.try_plan("[[dependencies]]\npackage = 'nope'\non = 'lib'").unwrap_err().to_string();
    assert!(unknown.contains("`nope`") && unknown.contains("app, lib, solo"), "{unknown}");
}

#[test]
fn a_circle_of_dependencies_is_an_error_that_names_its_members() {
    let error = npm().try_plan("[[dependencies]]\npackage = 'lib'\non = 'app'").unwrap_err().to_string();
    assert!(error.contains("app -> lib -> app"), "{error}");
}

#[test]
fn a_fixed_group_releases_together_at_one_version() {
    let config = "[groups.all]\nmode = 'fixed'\nmembers = ['*']";
    let plan = npm().touch("feat: a", "packages/solo/a.js").plan(config);
    let mut tags: Vec<&str> = plan.releases.iter().map(|release| release.tag.as_str()).collect();
    tags.sort_unstable();
    assert_eq!(tags, ["app-v3.1.0", "lib-v3.1.0", "solo-v3.1.0"]);
    assert_eq!(release(&plan, "lib").causes, [Cause::Group { name: "all".to_owned(), member: "solo".to_owned() }]);
    let cause = serde_json::to_value(&release(&plan, "lib").causes[0]).unwrap();
    assert_eq!(cause, serde_json::json!({"kind": "group", "group": "all", "member": "solo"}));
    assert!(plan.warnings[0].contains("1.0.0, 2.0.0, 3.0.0") && plan.warnings[0].contains("3.1.0"), "{:?}", plan.warnings);
}

#[test]
fn a_fixed_group_can_have_one_tag() {
    let config = "[groups.all]\nmode = 'fixed'\nmembers = ['*']\ntag = 'v{version}'";
    let plan = npm().tag(&["v4.0.0"]).touch("fix: a", "packages/solo/a.js").plan(config);
    assert!(plan.releases.len() == 3 && plan.releases.iter().all(|release| release.tag == "v4.0.1"));
}

#[test]
fn a_linked_group_releases_only_what_changed_at_the_groups_next_version() {
    let config = "[groups.pair]\nmode = 'linked'\nmembers = ['lib', 'solo']";
    assert_eq!(npm().touch("feat: a", "packages/lib/a.js").tags(config), ["lib-v3.1.0", "app-v1.0.1"]);
}

#[test]
fn a_follower_takes_its_leaders_version() {
    let config = "[groups.pair]\nmode = 'follows'\nleader = 'solo'\nmembers = ['lib']";
    let led = npm().touch("feat: a", "packages/solo/a.js").tags(config);
    assert_eq!(led, ["lib-v3.1.0", "app-v1.0.1", "solo-v3.1.0"]);
    assert_eq!(npm().touch("fix: a", "packages/lib/a.js").tags(config), ["lib-v3.0.1", "app-v1.0.1", "solo-v3.0.1"]);
}

#[test]
fn groups_of_each_mode_work_side_by_side() {
    let package = |name: &str| (format!("p/{name}/package.json"), format!(r#"{{"name":"{name}","version":"1.0.0"}}"#));
    let files: Vec<(String, String)> = ["f1", "f2", "l1", "l2", "lead", "tail", "alone"].into_iter().map(package).collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let config = "groups.f = {mode='fixed', members=['f*']}\ngroups.l = {mode='linked', members=['l1','l2']}\ngroups.t = {mode='follows', leader='lead', members=['tail']}";
    let names = ["f1", "f2", "l1", "l2", "lead", "tail", "alone"];
    let tags: Vec<String> = names.iter().map(|name| format!("{name}-v1.0.0")).collect();
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let start = Fixture::new(&files).tag(&tags);
    assert_eq!(start.clone().touch("fix: a", "p/f1/a").touch("feat: b", "p/l2/a").tags(config), ["f1-v1.0.1", "f2-v1.0.1", "l2-v1.1.0"]);
    assert_eq!(
        start.touch("feat: a", "p/lead/a").touch("fix: b", "p/alone/a").tags(config),
        ["alone-v1.0.1", "lead-v1.1.0", "tail-v1.1.0"]
    );
}

#[test]
fn a_package_in_two_groups_is_refused() {
    let error =
        npm().try_plan("groups.a = {mode='fixed', members=['*']}\ngroups.b = {mode='linked', members=['lib']}").unwrap_err().to_string();
    assert!(error.contains("`lib` is in the groups `a` and `b`"), "{error}");
}

/// A Rust workspace whose crates share a version, beside a Python wheel and an npm package that are built from it.
fn polyglot() -> Fixture {
    Fixture::new(&[
        ("Cargo.toml", "[workspace]\nmembers=['crates/*','python']\n[workspace.dependencies]\nserde='1'\nregex='1'"),
        ("crates/engine/Cargo.toml", "[package]\nname='engine'\nversion='1.0.0'\n[dependencies]\nserde.workspace=true"),
        ("crates/unrelated/Cargo.toml", "[package]\nname='unrelated'\nversion='1.0.0'"),
        // The crate that only makes the wheel is not published, and reaches the engine through another that is not.
        ("python/Cargo.toml", "[package]\nname='engine-py'\nversion='0.0.0'\npublish=false\n[dependencies]\nglue={path='../crates/glue'}"),
        (
            "python/pyproject.toml",
            "[build-system]\nrequires=['maturin>=1']\nbuild-backend='maturin'\n[project]\nname='engine-wheel'\nversion='2.0.0'",
        ),
        ("crates/glue/Cargo.toml", "[package]\nname='glue'\nversion='0.0.0'\npublish=false\n[dependencies]\nengine={path='../engine'}"),
        (
            "crates/wasm/Cargo.toml",
            "[package]\nname='engine-wasm'\nversion='0.0.0'\npublish=false\n[dependencies]\nengine={path='../engine'}",
        ),
        (
            "js/package.json",
            r#"{"name":"engine-js","version":"3.0.0","scripts":{"build":"wasm-pack build ../crates/wasm --out-dir ../../js/pkg"}}"#,
        ),
        ("tool/package.json", r#"{"name":"tool-js","version":"4.0.0","dependencies":{"engine-js":"^3.0.0"}}"#),
    ])
    .tag(&["engine-v1.0.0", "unrelated-v1.0.0", "engine-wheel-v2.0.0", "engine-js-v3.0.0", "tool-js-v4.0.0"])
}

#[test]
fn a_rust_change_releases_the_wheel_and_npm_package_built_from_it() {
    let plan = polyglot().touch("feat: a", "crates/engine/src/lib.rs").plan("");
    let tags: Vec<&str> = plan.releases.iter().map(|release| release.tag.as_str()).collect();
    assert_eq!(tags, ["engine-v1.1.0", "engine-js-v3.0.1", "engine-wheel-v2.0.1", "tool-js-v4.0.1"]);
    assert_eq!(dependencies(release(&plan, "engine-wheel")), ["engine"]);
    assert_eq!(dependencies(release(&plan, "engine-js")), ["engine"]);
    assert_eq!(dependencies(release(&plan, "tool-js")), ["engine-js"]);
    assert!(plan.config.groups.is_empty());
}

#[test]
fn an_unpublished_crate_belongs_to_the_package_it_builds() {
    assert_eq!(polyglot().touch("feat: a", "crates/glue/src/lib.rs").tags(""), ["engine-wheel-v2.1.0"]);
    assert_eq!(polyglot().touch("fix: a", "python/src/lib.rs").tags(""), ["engine-wheel-v2.0.1"]);
    assert_eq!(polyglot().touch("feat: a", "crates/wasm/src/lib.rs").tags(""), ["engine-js-v3.1.0", "tool-js-v4.0.1"]);
}

#[test]
fn a_shared_dependency_version_belongs_to_the_crates_that_inherit_it() {
    let change = |serde: &str, regex: &str| {
        let text = format!("[workspace]\nmembers=['crates/*','python']\n[workspace.dependencies]\nserde='{serde}'\nregex='{regex}'");
        polyglot().commit("fix: a", &[("Cargo.toml", &text)]).tags("")
    };
    assert_eq!(change("2", "1"), ["engine-v1.0.1", "engine-js-v3.0.1", "engine-wheel-v2.0.1", "tool-js-v4.0.1"]);
    assert_eq!(change("1", "2"), [""; 0]);
}

#[test]
fn every_way_to_build_from_a_crate_is_an_edge() {
    let engine = ("engine/Cargo.toml", "[package]\nname='engine'\nversion='1.0.0'");
    let released = |path: &str, text: &str| {
        let repository = Fixture::new(&[engine, (path, text)]).tag(&["engine-v1.0.0", "pkg-v1.0.0"]);
        assert_eq!(repository.touch("fix: a", "engine/src/lib.rs").tags(""), ["engine-v1.0.1", "pkg-v1.0.1"], "{text}");
    };
    released(
        "js/package.json",
        r#"{"name":"pkg","version":"1.0.0","scripts":{"build":"napi build --manifest-path ../engine/Cargo.toml"}}"#,
    );
    released(
        "js/package.json",
        r#"{"name":"pkg","version":"1.0.0","scripts":{"prepack":"npm run native","native":"cd ../engine && wasm-pack build"}}"#,
    );
    released("js/package.json", r#"{"name":"pkg","version":"1.0.0","scripts":{"build":"cargo build --release -p engine"}}"#);
    released("js/package.json", r#"{"name":"pkg","version":"1.0.0","dependencies":{"engine-wasm":"file:../engine/pkg"}}"#);
    released("engine/package.json", r#"{"name":"pkg","version":"1.0.0","napi":{"binaryName":"engine"}}"#);
    released("engine/package.json", r#"{"name":"pkg","version":"1.0.0","files":["pkg/*.wasm"]}"#);
    released(
        "py/pyproject.toml",
        "[build-system]\nbuild-backend='maturin'\n[tool.maturin]\nmanifest-path='../engine/Cargo.toml'\n[project]\nname='pkg'\nversion='1.0.0'",
    );
    released("engine/pyproject.toml", "[build-system]\nbuild-backend='maturin'\n[project]\nname='pkg'\nversion='1.0.0'");
    released(
        "py/pyproject.toml",
        "[build-system]\nrequires=['setuptools','setuptools-rust']\n[[tool.setuptools-rust.ext-modules]]\npath='../engine/Cargo.toml'\n[project]\nname='pkg'\nversion='1.0.0'",
    );
}

#[test]
fn packages_of_two_ecosystems_can_share_a_name() {
    let files = [("rust/Cargo.toml", "[package]\nname='x'\nversion='1.0.0'"), ("js/package.json", r#"{"name":"x","version":"1.0.0"}"#)];
    let repository = Fixture::new(&files).tag(&["cargo/x-v1.0.0", "npm/x-v1.0.0"]);
    assert_eq!(repository.clone().touch("fix: a", "js/a.js").tags(""), ["npm/x-v1.0.1"]);
    let one = "[groups.x]\nmode='follows'\nleader='npm:x'\nmembers=['cargo:x']";
    assert_eq!(repository.touch("fix: a", "js/a.js").tags(one), ["cargo/x-v1.0.1", "npm/x-v1.0.1"]);
}

#[test]
fn crates_that_inherit_one_version_are_released_together_under_one_tag() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers=['a','b']\n[workspace.package]\nversion='0.3.0'"),
        ("a/Cargo.toml", "[package]\nname='a'\nversion.workspace=true"),
        ("b/Cargo.toml", "[package]\nname='b'\nversion.workspace=true\n[dependencies]\na={path='../a'}"),
    ];
    assert_eq!(Fixture::new(&files).tag(&["v0.3.0"]).touch("feat: a", "b/src/lib.rs").tags(""), ["v0.4.0", "v0.4.0"]);
}

#[test]
fn plugins_go_modules_and_actions_are_packages() {
    let marketplace = r#"{"name":"m","plugins":[{"name":"one","source":"./plugins/one"}]}"#;
    let plugins = Fixture::new(&[
        (".claude-plugin/marketplace.json", marketplace),
        ("plugins/one/.claude-plugin/plugin.json", r#"{"name":"one","version":"1.0.0"}"#),
        ("plugins/two/.claude-plugin/plugin.json", r#"{"name":"two","version":"1.0.0","dependencies":["one"]}"#),
    ])
    .tag(&["one--v1.0.0", "two--v1.0.0"]);
    assert_eq!(plugins.touch("feat: a", "plugins/one/skills/a/SKILL.md").tags(""), ["one--v1.1.0", "two--v1.0.1"]);

    let go = Fixture::new(&[
        ("go.mod", "module example.com/a\n"),
        ("sub/go.mod", "module example.com/a/sub\n\nrequire example.com/a v1.0.0\nreplace example.com/a => ../\n"),
    ]);
    assert_eq!(go.tag(&["v1.0.0", "sub/v1.0.0"]).touch("fix: a", "a.go").tags(""), ["v1.0.1", "sub/v1.0.1"]);

    let actions =
        Fixture::new(&[("setup/action.yml", "name: setup"), ("lint/action.yml", "name: lint")]).tag(&["setup-v1.0.0", "lint-v1.0.0"]);
    assert_eq!(actions.touch("feat: a", "lint/run.sh").tags(""), ["lint-v1.1.0"]);

    let workflows = Fixture::new(&[(".github/workflows/reuse.yml", "on: workflow_call\njobs: {}")]).tag(&["v1.0.0"]);
    assert_eq!(workflows.commit("feat: a", &[(".github/workflows/reuse.yml", "on: [workflow_call]\njobs: {}")]).tags(""), ["v1.1.0"]);
}

#[test]
fn a_workflow_that_does_not_parse_is_nobodys_product() {
    let files = [
        ("Cargo.toml", "[package]\nname='a'\nversion='1.0.0'\npublish=false"),
        (".github/workflows/x.yml", "on: push\non: workflow_call\n"),
    ];
    assert_eq!(Fixture::new(&files).tag(&["v1.0.0"]).commit("feat: a", &[("src/lib.rs", "")]).tags(""), ["v1.1.0"]);
}

#[test]
fn a_reusable_workflow_beside_a_package_is_not_a_package() {
    let files = [("Cargo.toml", "[package]\nname='a'\nversion='1.0.0'"), (".github/workflows/x.yml", "on: workflow_call\njobs: {}")];
    assert_eq!(Fixture::new(&files).tag(&["v1.0.0"]).touch("feat: a", "src/lib.rs").tags(""), ["v1.1.0"]);
}

#[test]
fn a_second_package_does_not_silently_restart_the_first_ones_versions() {
    let one = Fixture::new(&[("a/Cargo.toml", "[package]\nname='a'\nversion='1.0.0'")]).tag(&["v1.4.0"]);
    let two = one.commit("feat: b", &[("b/Cargo.toml", "[package]\nname='b'\nversion='0.1.0'")]).touch("fix: a", "a/src/lib.rs");
    let error = two.try_plan("").unwrap_err().to_string();
    assert!(error.contains("tagged like `v1.4.0`"), "{error}");
    assert_eq!(two.tags("[groups.all]\nmode='fixed'\nmembers=['*']\ntag='v{version}'"), ["v1.5.0", "v1.5.0"]);
    assert_eq!(two.tags("tag='{name}-v{version}'"), ["a-v1.0.0", "b-v0.1.0"]);
}

#[test]
fn files_outside_every_package_belong_to_a_repository_that_releases_as_one() {
    let config = "[groups.all]\nmode='fixed'\nmembers=['*']\ntag='v{version}'";
    let start = || npm().tag(&["v3.0.0"]);
    assert_eq!(start().touch("fix: a", "schemas/a.json").tags(config), ["v3.0.1"; 3]);
    assert_eq!(start().touch("fix: a", "schemas/a.json").tags(""), [""; 0]);
    let files = [("rust/Cargo.toml", "[package]\nname='a'\nversion='1.0.0'"), ("site/package.json", r#"{"name":"site","private":true}"#)];
    let one = Fixture::new(&files).tag(&["v1.0.0"]);
    assert_eq!(one.clone().touch("fix: a", "install.sh").tags(""), ["v1.0.1"]);
    assert_eq!(one.touch("fix: a", "site/index.js").tags(""), [""; 0]);
}

#[test]
fn a_package_ahead_of_its_leader_is_not_taken_back() {
    let fixture = Fixture::new(&[
        ("a/package.json", r#"{"name":"a","version":"1.0.0"}"#),
        ("b/Cargo.toml", "[package]\nname = 'b'\nversion = '3.0.0'\n"),
    ]);
    let group = "[groups.g]\nmode = 'follows'\nleader = 'a'\nmembers = ['b']\n";
    let refused = fixture.clone().tag(&["a-v1.0.0", "b-v3.0.0"]).touch("fix: x", "a/x.js").try_plan(group).unwrap_err().to_string();
    assert!(refused.contains("`b` was released at 3.0.0") && refused.contains("1.0.1"), "{refused}");
    assert_eq!(fixture.tag(&["a-v3.0.0", "b-v1.0.0"]).touch("fix: x", "a/x.js").tags(group), ["a-v3.0.1", "b-v3.0.1"]);
}

#[test]
fn an_ansible_collection_or_role_is_a_package() {
    let collection = |name: &str, more: &str| format!("namespace: demo\nname: {name}\nversion: 1.0.0\n{more}");
    let files = [
        ("a/galaxy.yml", collection("a", "")),
        ("b/galaxy.yml", collection("b", "dependencies:\n  demo.a: '>=1.0.0'\n  other.c: '*'\n")),
        ("b/roles/x/meta/main.yml", "galaxy_info: {role_name: x}\n".to_owned()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(path, text)| (*path, text.as_str())).collect();
    let plan = Fixture::new(&files).tag(&["demo.a-v1.0.0", "demo.b-v1.0.0"]).touch("feat: x", "a/plugins/modules/x.py").plan("");
    assert_eq!(plan.releases.iter().map(|release| release.tag.as_str()).collect::<Vec<_>>(), ["demo.a-v1.1.0", "demo.b-v1.0.1"]);
    let role = Fixture::new(&[("meta/main.yml", "galaxy_info:\n  description: Greets.\n"), ("tasks/main.yml", "[]")]);
    let plan = role.tag(&["v1.0.0"]).touch("fix: x", "tasks/main.yml").plan("");
    let package = &plan.releases[0].package;
    assert_eq!((package.id.as_str(), package.ecosystem, plan.releases[0].tag.as_str()), ("demo", Ecosystem::GalaxyRole, "v1.0.1"));
}

#[test]
fn internal_and_peer_dependency_bump_policies_are_configurable() {
    let fixture = Fixture::new(&[
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#),
        ("packages/core/package.json", r#"{"name":"core","version":"1.0.0"}"#),
        ("packages/app/package.json", r#"{"name":"app","version":"1.0.0","dependencies":{"core":"workspace:^1.0.0"}}"#),
        ("packages/plugin/package.json", r#"{"name":"plugin","version":"1.0.0","peerDependencies":{"core":"^1.0.0"}}"#),
    ])
    .tag(&["core-v1.0.0", "app-v1.0.0", "plugin-v1.0.0"])
    .touch("fix: core", "packages/core/index.js");

    let default_plan = fixture.plan("");
    assert_eq!(release(&default_plan, "plugin").package.dependencies.get("core"), Some(&sendforth_core::config::Relation::Peer));
    assert_eq!(release(&default_plan, "app").tag, "app-v1.0.1");
    assert_eq!(release(&default_plan, "plugin").tag, "plugin-v1.0.1");

    let minor_plan = fixture.plan("[versioning.dependencies]\ninternal_bump = 'minor'\n");
    assert_eq!(release(&minor_plan, "app").tag, "app-v1.1.0");
    assert_eq!(release(&minor_plan, "plugin").tag, "plugin-v1.1.0");

    let peer_major_plan = fixture.plan("[versioning.dependencies]\npeer_bump = 'major'\n");
    assert_eq!(release(&peer_major_plan, "app").tag, "app-v1.0.1");
    assert_eq!(release(&peer_major_plan, "plugin").tag, "plugin-v2.0.0");
}
