//! What a registry would refuse, and versions that never reached one.

use crate::support::Fixture;
use sendforth_core::config::Config;
use sendforth_core::packages::Package;
use sendforth_core::plan::plan;
use sendforth_core::publishable::obstacles;

/// What is wrong with the packages of a repository with these files.
fn problems(files: &[(&str, &str)]) -> Vec<String> {
    let config: Config = toml::from_str("[publish.cargo]\n[publish.npm]\n[publish.python]\n[publish.galaxy]").unwrap();
    let repository = Fixture::new(files).repository();
    let plan = plan(&repository, &config).unwrap();
    let packages: Vec<&Package> =
        plan.releases.iter().map(|release| &release.package).chain(plan.unchanged.iter().map(|unchanged| &unchanged.package)).collect();
    let found = obstacles(&repository.files, &packages, &config.publish).unwrap();
    found.into_iter().map(|found| format!("{}: {}", found.file, found.problem)).collect()
}

#[test]
fn a_crate_that_crates_io_refuses_is_found_before_it_is_tagged() {
    let found = problems(&[
        (
            "Cargo.toml",
            "[workspace]\n[workspace.dependencies]\nkept = {path='kept', version='1'}\nbare = {path='bare'}\n[package]\nname='a'\nversion='1.0.0'\nreadme='README.md'\nkeywords=['one','two','three','four','five','six','a-keyword-of-23-letters']\n[dependencies]\nkept.workspace=true\nbare.workspace=true\nfar={git='https://example.com/far'}\n[dev-dependencies]\nbare={path='bare'}",
        ),
        ("kept/Cargo.toml", "[package]\nname='kept'\nversion='1.0.0'\npublish=false"),
        ("bare/Cargo.toml", "[package]\nname='bare'\nversion='1.0.0'\ndescription='B'\nlicense='MIT'"),
    ]);
    let expected = [
        "`description`",
        "`license`",
        "README.md, which does not exist",
        "more than five `keywords`",
        "`a-keyword-of-23-letters`",
        "`bare` has a `path` and no `version`",
        "`far` has a `git` and no `version`",
        "`kept`, which is in this repository and is not published",
    ];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for part in expected {
        assert!(found.iter().any(|problem| problem.starts_with("Cargo.toml: ") && problem.contains(part)), "{part}: {found:#?}");
    }
}

#[test]
fn an_npm_package_nobody_could_install_is_found_before_it_is_tagged() {
    let found = problems(&[
        ("package.json", r#"{"name":"root","private":true,"workspaces":["*"]}"#),
        (
            "a/package.json",
            r#"{"name":"A","version":"1.0.0","dependencies":{"kept":"workspace:^","near":"file:../near","fine":"workspace:^","inside":"file:./inside"},"bundleDependencies":["inside"]}"#,
        ),
        ("kept/package.json", r#"{"name":"kept","private":true}"#),
        ("fine/package.json", r#"{"name":"fine","version":"1.0.0","repository":"o/r"}"#),
    ]);
    let expected = ["`A` is not a name", "`kept`, which is in this repository", "`near` has a `file:` address", "has no `repository`"];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for part in expected {
        assert!(found.iter().any(|problem| problem.starts_with("a/package.json: ") && problem.contains(part)), "{part}: {found:#?}");
    }
}

#[test]
fn a_python_package_that_pypi_refuses_is_found_before_it_is_tagged() {
    let found = problems(&[
        (
            "a/pyproject.toml",
            "[project]\nname='a'\nversion='1.0.0'\nreadme='README.md'\ndependencies=['x @ https://example.com/x.whl', 'My_Kept>=1', 'y>1; python_version > \"3\"']",
        ),
        ("kept/pyproject.toml", "[project]\nname='my-kept'\nversion='1.0.0'\nclassifiers=['Private :: Do Not Upload']"),
    ]);
    let expected = ["`x` is an address", "`my-kept`, which is in this repository", "README.md, which does not exist"];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for part in expected {
        assert!(found.iter().any(|problem| problem.contains(part)), "{part}: {found:#?}");
    }
}

#[test]
fn a_tagged_version_that_its_registry_lacks_is_published_from_its_tag() {
    let files = [
        ("a/package.json", r#"{"name":"a","version":"1.0.0"}"#),
        ("b/package.json", r#"{"name":"b","version":"1.0.0"}"#),
        ("c/package.json", r#"{"name":"c","version":"1.0.0"}"#),
    ];
    let fixture = Fixture::new(&files).tag(&["a-v1.0.0", "b-v1.0.0", "c-v1.0.0"]).touch("fix: a", "a/x.js").touch("fix: b", "b/x.js");
    let mut repository = fixture.tag(&["b-v1.0.1"]).repository();
    repository.absent = vec!["a".to_owned(), "b".to_owned()];
    let plan = plan(&repository, &toml::from_str("[publish.npm]").unwrap()).unwrap();
    // The version of `a` that is missing is followed by a new one, which is what people get.
    let names = |plan: &sendforth_core::plan::Plan| plan.pending().map(|release| release.tag.clone()).collect::<Vec<_>>();
    assert_eq!(names(&plan), ["b-v1.0.1", "a-v1.0.1"]);
    let commit = plan.unpublished[0].commit.clone();
    assert_eq!(commit, repository.head);
    let standing: Vec<String> = plan.standing().iter().map(|release| release.tag.clone()).collect();
    assert_eq!(standing, ["b-v1.0.1", "c-v1.0.0"]);
    let resumed = plan.resumed(&commit);
    assert_eq!((names(&resumed), resumed.unpublished.len()), (vec!["b-v1.0.1".to_owned()], 0));
}

#[test]
fn a_collection_that_galaxy_refuses_is_found_before_it_is_tagged() {
    let good = "namespace: demo\nname: tools\nversion: 1.0.0\nreadme: README.md\nauthors: [A]\nlicense: [MIT]\n";
    assert_eq!(problems(&[("galaxy.yml", good), ("README.md", "")]), [""; 0]);
    let found = problems(&[("galaxy.yml", "namespace: Demo\nname: a__b\nreadme: absent.md\nlicense: [MIT]\nlicense_file: LICENSE\n")]);
    let expected = ["namespace `Demo`", "name `a__b`", "no `version`", "no `authors`", "absent.md, which does not exist", "takes only one"];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for part in expected {
        assert!(found.iter().any(|problem| problem.starts_with("galaxy.yml: ") && problem.contains(part)), "{part}: {found:#?}");
    }
}
