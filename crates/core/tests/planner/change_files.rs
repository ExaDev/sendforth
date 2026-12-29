//! Change files as a source of releases beside commits.

use crate::support::{Fixture, release};
use sendforth_core::notes::document;
use sendforth_core::plan::Cause;
use sendforth_core::version::Bump;

fn two() -> Fixture {
    Fixture::new(&[("a/package.json", r#"{"name":"@s/a"}"#), ("b/package.json", r#"{"name":"b","dependencies":{"@s/a":"1"}}"#)])
        .tag(&["@s/a-v1.0.0", "b-v1.0.0"])
}

#[test]
fn a_change_file_speaks_for_the_commit_that_adds_it() {
    // The commit alone would release a minor version of `a`, and its author says that it is a patch.
    let file = "---\n\"@s/a\": patch\n---\n\nRead *empty* input\n\nIt was refused.\n";
    let fixture = two().commit("feat: accept anything (#4)", &[("a/x.js", "1"), (".changeset/one.md", file)]);
    let plan = fixture.plan("");
    let a = release(&plan, "@s/a");
    assert_eq!((a.version.to_string().as_str(), a.causes.as_slice()), ("1.0.1", &[Cause::ChangeFiles { bump: Bump::Patch }][..]));
    let notes = document(&plan, &plan.units()[0]).unwrap().to_string();
    assert!(notes.starts_with("## Bug fixes\n\n- Read *empty* input ("), "{notes}");
    assert!(notes.contains("issues/4)") && notes.contains("\n\n  It was refused.\n") && !notes.contains("accept anything"), "{notes}");
    assert_eq!(plan.change_files, [".changeset/one.md"]);

    // Another commit still counts for itself, unless the configuration says otherwise.
    let more = fixture.touch("feat: another", "a/y.js");
    assert_eq!(more.tags("")[0], "@s/a-v1.1.0");
    assert_eq!(more.tags("change_files = {with_commits = false}")[0], "@s/a-v1.0.1");
    assert_eq!(more.tags("change_files = {enabled = false}")[0], "@s/a-v1.1.0");
}

#[test]
fn a_file_counts_once_although_nothing_removes_it() {
    let file = |bump: &str| format!("---\n'@s/a': {bump}\n---\n\nOne\n");
    let released = two().commit("chore: a", &[(".changeset/one.md", &file("minor"))]).tag(&["@s/a-v1.1.0", "b-v1.0.1"]);
    assert_eq!(released.tags(""), [""; 0]);
    // An edit is no new change.
    let edited = released.clone().commit("chore: spell", &[(".changeset/one.md", &file("major"))]);
    assert_eq!(edited.tags(""), [""; 0]);
    let next = released.commit("chore: b", &[(".changeset/two.md", &file("minor"))]);
    let plan = next.plan("");
    assert_eq!(plan.releases[0].tag, "@s/a-v1.2.0");
    // Neither file waits for anything any more.
    assert_eq!(plan.change_files, [".changeset/one.md", ".changeset/two.md"]);
}

#[test]
fn a_merge_does_not_repeat_the_file_of_its_branch() {
    let file = "---\ndefault: minor\n---\n\nOne\n";
    let fixture = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"]);
    let main = fixture.repository().head;
    let mut repository = fixture.commit("chore: write it down", &[(".changeset/one.md", file)]).repository();
    let mut merge = repository.commits[0].clone();
    merge.parents = vec![main, merge.id];
    merge.id = "f".repeat(40);
    merge.message = "Merge branch 'x'".to_owned();
    repository.head.clone_from(&merge.id);
    repository.graph.insert(0, sendforth_core::history::Node { id: merge.id.clone(), parents: merge.parents.clone() });
    repository.commits.insert(0, merge);
    let plan = sendforth_core::plan::plan(&repository, &crate::support::configuration("")).unwrap();
    assert_eq!((plan.releases[0].tag.as_str(), plan.releases[0].commits.len()), ("v1.1.0", 1));
}

#[test]
fn a_file_can_choose_a_version_and_excuse_a_dependent() {
    let file = "---\n\"@s/a\":\n  version: 2.0.0\nb:\n  bump: none\n  type: docs\n  caused_by: ['@s/a']\n---\n\nPromote it\n";
    let plan = two().commit("chore: x", &[(".changeset/one.md", file)]).plan("");
    assert_eq!(plan.releases.iter().map(|release| release.tag.as_str()).collect::<Vec<_>>(), ["@s/a-v2.0.0"]);
    assert_eq!(release(&plan, "@s/a").causes, [Cause::ChangeFiles { bump: Bump::Major }]);
    // The note about `b` waits for the next release of `b`, and so does the file.
    assert_eq!(plan.change_files, [""; 0]);

    let old = "---\n'@s/a': {version: 1.0.0}\n---\n\nx\n";
    assert!(
        two().commit("chore: x", &[(".changeset/one.md", old)]).try_plan("").unwrap_err().to_string().contains("ask for a higher version")
    );
}

#[test]
fn a_file_stays_for_as_long_as_the_commit_that_added_it_would_count_without_it() {
    let file = "---\n'@s/a': minor\nb: none\n---\n\nx\n";
    let fixture = two().commit("feat: x", &[("a/x.js", "1"), ("b/x.js", "1"), (".changeset/one.md", file)]);
    let released = |config: &str| fixture.plan(&format!("dependencies = [{{package = 'b', on = '@s/a', relation = 'none'}}]\n{config}"));
    let plan = released("");
    assert_eq!((plan.releases.len(), plan.change_files.as_slice()), (1, &[][..]));
    let both = two().commit("chore: x", &[(".changeset/one.md", "---\n'@s/a': minor\n---\n\nx\n")]);
    assert_eq!(both.plan("").change_files, [".changeset/one.md"]);
    // Release pull requests delete consumed change files too; post-merge plans reconstruct them from history.
    assert_eq!(both.plan("commit = {mode = 'pull-request'}").change_files, [".changeset/one.md"]);
    let later = both.tag(&["@s/a-v1.1.0", "b-v1.0.1"]).touch("fix: y", "a/y.js");
    assert_eq!(later.plan("commit = {mode = 'pull-request'}").change_files, [".changeset/one.md"]);
}

#[test]
fn a_deleted_change_file_is_reconstructed_within_its_packages_release_history() {
    let file = "---\n'@s/a': minor\n---\n\nAdd thing\n";
    let added = two().commit("chore: add change", &[(".changeset/one.md", file)]);
    // Simulate a release pull request commit that deleted `.changeset/one.md` before the tag exists.
    let mut repository = added.repository();
    let release_id = "e".repeat(40);
    let previous = repository.head.clone();
    repository.files.remove(".changeset/one.md");
    repository.graph.insert(0, sendforth_core::history::Node { id: release_id.clone(), parents: vec![previous.clone()] });
    repository.commits.insert(
        0,
        sendforth_core::commit::Commit {
            id: release_id.clone(),
            parents: vec![previous],
            message: "chore(release): @s/a 1.1.0".to_owned(),
            author: "bot".to_owned(),
            time: 0,
            changes: vec![sendforth_core::commit::Change {
                path: ".changeset/one.md".to_owned(),
                before: Some(file.to_owned()),
                after: None,
            }],
        },
    );
    repository.head = release_id.clone();
    let plan = sendforth_core::plan::plan(&repository, &crate::support::configuration("commit = {mode = 'pull-request'}")).unwrap();
    let a = release(&plan, "@s/a");
    assert_eq!(a.version.to_string(), "1.1.0");
    let notes = document(&plan, &plan.units()[0]).unwrap().to_string();
    assert!(notes.contains("Add thing"), "{notes}");

    // Once `@s/a` is tagged at that commit, an unreleased sibling package does not resurrect `@s/a`'s consumed file.
    repository.tags.push(sendforth_core::history::Tag { name: "@s/a-v1.1.0".to_owned(), commit: release_id, planned: None, channel: None });
    let after_tag = sendforth_core::plan::plan(&repository, &crate::support::configuration("commit = {mode = 'pull-request'}")).unwrap();
    assert!(after_tag.releases.is_empty());
    assert!(after_tag.change_files.is_empty(), "{:?}", after_tag.change_files);
}

#[test]
fn a_file_can_name_a_group_and_a_type() {
    let config = "[groups.all]\nmode = 'fixed'\nmembers = ['*', '@s/*']\n[versioning.types]\nsecurity = 'minor'\n[[notes.sections]]\ntitle = 'Security'\ntypes = ['security']\n";
    let plan = two().commit("chore: x", &[(".changeset/one.md", "---\nall: security\n---\n\n# Rotate keys\n")]).plan(config);
    assert_eq!(plan.releases.iter().map(|release| release.version.to_string()).collect::<Vec<_>>(), ["1.1.0", "1.1.0"]);
    assert!(document(&plan, &plan.units()[1]).unwrap().to_string().starts_with("## Security\n\n- Rotate keys ("));
}

#[test]
fn a_breaking_change_is_described_once() {
    let plan = two().commit("chore: x", &[(".changeset/one.md", "---\nb: major\n---\n\nDrop v1\n\nUse v2.\n")]).plan("");
    let notes = document(&plan, &plan.units()[0]).unwrap().to_string();
    assert!(notes.starts_with("## Breaking changes\n\n- Drop v1 (") && notes.matches("Use v2.").count() == 1, "{notes}");
    assert_eq!(notes.matches("Drop v1").count(), 1, "{notes}");
}

#[test]
fn a_file_that_names_nothing_here_stops_the_plan() {
    for (file, problem) in
        [("---\nc: minor\n---\n", "neither a package that is released here nor a group"), ("c: minor\n", "is not a change file")]
    {
        let error = two().commit("chore: x", &[(".changeset/one.md", file)]).try_plan("").unwrap_err().to_string();
        assert!(error.contains(problem) && error.contains(".changeset/one.md"), "{error}");
    }
    assert!(two().commit("docs: x", &[(".changeset/README.md", "# Change files\n")]).try_plan("").is_ok());
}

#[test]
fn a_change_file_leads_through_prereleases_to_the_full_release() {
    let branches = "branches = ['main', {name = 'beta', prerelease = 'beta'}]\n";
    let file = "---\ndefault: {version: 2.0.0}\n---\n\nStart again\n";
    let start = Fixture::new(&[("run.sh", "")]).tag(&["v1.0.0"]);
    let beta = start.switch("beta").commit("chore: x", &[(".changeset/one.md", file)]);
    let plan = beta.plan(branches);
    assert_eq!((plan.releases[0].tag.as_str(), plan.change_files.as_slice()), ("v2.0.0-beta.1", &[][..]));
    let second = beta.tag(&["v2.0.0-beta.1"]);
    assert_eq!(second.tags(branches), [""; 0]);
    let second = second.touch("fix: y", "run.sh");
    assert_eq!(second.tags(branches), ["v2.0.0-beta.2"]);
    let main = second.tag(&["v2.0.0-beta.2"]).switch("main").take("beta");
    let plan = main.plan(branches);
    assert_eq!((plan.releases[0].tag.as_str(), plan.change_files.as_slice()), ("v2.0.0", &[".changeset/one.md".to_owned()][..]));
    assert!(document(&plan, &plan.units()[0]).unwrap().to_string().contains("- Start again ("));
    // A branch that releases nothing does not either because of a file.
    assert_eq!(main.switch("other").tags(branches), [""; 0]);
}

#[test]
fn an_empty_change_file_is_ignored_and_removed_with_the_next_release() {
    let fixture = two().commit("feat: a", &[("a/x.js", "1"), (".changeset/empty.md", "---\n---\n")]);
    let plan = fixture.plan("");
    let a = release(&plan, "@s/a");
    assert_eq!((a.version.to_string().as_str(), a.causes.as_slice()), ("1.1.0", &[Cause::Commits { bump: Bump::Minor }][..]));
    assert_eq!(plan.change_files, [".changeset/empty.md"]);
    let alone = two().commit("chore: nothing", &[(".changeset/empty.md", "---\n---\n")]);
    let plan = alone.plan("");
    assert!(plan.releases.is_empty());
    assert_eq!(plan.change_files, [".changeset/empty.md"]);
}
