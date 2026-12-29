//! Runs git and reads a repository out of it.

use crate::forge::place::{locate, service};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use base64::Engine as _;
use sendforth_core::channel::Tip;
use sendforth_core::commit::{Change, Commit};
use sendforth_core::config::{CommitMode, Config, ForgeKind};
use sendforth_core::history::{Node, Tag};
use sendforth_core::plan::{self, Repository};
use sendforth_core::{filter, manifest};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The object id git writes for a side of a change that does not exist.
const ABSENT: &str = "0000000000000000000000000000000000000000";

/// The trailer in the message of a release's tag that holds the commit the release was planned at.
pub(crate) const PLANNED: &str = "Planned-At";

/// The trailer in the message of a release's tag that holds the channel it was made for.
pub(crate) const CHANNEL: &str = "Channel";

/// The trailer in the message of a release pull request's commit marking it as written by sendforth.
pub(crate) const PROPOSED: &str = "Sendforth-Release";

/// A repository on disk.
#[derive(Clone, Debug)]
pub struct Git {
    directory: PathBuf,
    /// Settings that git gets through its environment, because other users of the machine can read a command's arguments.
    settings: Vec<(String, String)>,
}

/// A file to commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Whether it is a program. A file that is one already stays one.
    pub executable: bool,
}

/// A second working tree of a repository, at another commit.
#[derive(Debug)]
pub struct Checkout {
    repository: Git,
    git: Git,
    // Held because dropping it removes the files.
    _directory: tempfile::TempDir,
}

impl Checkout {
    /// The working tree.
    #[must_use]
    pub const fn git(&self) -> &Git {
        &self.git
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        // What stays behind when this fails is a record of a directory that no longer exists, which git removes by itself later.
        self.repository.run([OsStr::new("worktree"), "remove".as_ref(), "--force".as_ref(), self.git.directory.as_ref()], &[]).ok();
    }
}

impl Git {
    /// The repository that holds `directory`.
    ///
    /// # Errors
    ///
    /// Fails when git is not installed or the directory is not in a repository.
    pub fn open(directory: &Path) -> Result<Self> {
        let git = Self { directory: directory.to_owned(), settings: Vec::new() };
        // A bare repository has no top level, and is read all the same.
        let root = if git.text(["rev-parse", "--is-bare-repository"])? == "true" {
            directory.to_owned()
        } else {
            PathBuf::from(git.text(["rev-parse", "--show-toplevel"])?)
        };
        Ok(Self { directory: root, settings: Vec::new() })
    }

    /// The bare repository that is, or is about to be, `directory`.
    #[must_use]
    pub(crate) fn bare(directory: &Path) -> Self {
        Self { directory: directory.to_owned(), settings: Vec::new() }
    }

    /// The same repository, with a token for what it does at `host`, an address such as `https://github.com`.
    #[must_use]
    pub(crate) fn with_token(mut self, host: &str, token: &str) -> Self {
        let credential = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
        let name = format!("http.{host}/.extraheader");
        // Git sends every header it is configured with. An empty one first forgets the credential that a workflow's checkout left there.
        self.settings.push((name.clone(), String::new()));
        self.settings.push((name, format!("authorization: basic {credential}")));
        self
    }

    /// The same repository, which reaches SSH servers with the key in the file `key`. It trusts only the servers in the file `hosts`, or whichever answers first when there is none.
    #[must_use]
    pub(crate) fn with_key(mut self, key: &Path, hosts: Option<&Path>) -> Self {
        let quoted = |path: &Path| format!("'{}'", path.display().to_string().replace('\\', "/"));
        let trust = hosts.map_or_else(
            || "StrictHostKeyChecking=accept-new".to_owned(),
            |hosts| format!("StrictHostKeyChecking=yes -o UserKnownHostsFile={}", quoted(hosts)),
        );
        self.settings.push((
            "core.sshCommand".to_owned(),
            format!("ssh -F none -i {} -o IdentitiesOnly=yes -o BatchMode=yes -o {trust}", quoted(key)),
        ));
        self
    }

    /// Checks out a commit in a temporary directory of its own, which goes away with the result.
    ///
    /// # Errors
    ///
    /// Fails when the commit does not exist.
    pub fn checkout(&self, commit: &str) -> Result<Checkout> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("checkout");
        self.run([OsStr::new("worktree"), "add".as_ref(), "--detach".as_ref(), root.as_ref(), commit.as_ref()], &[])?;
        // The system may give the directory a second name. Tools compare paths, so this one is the name that git finds.
        let git = Self { settings: self.settings.clone(), ..Self::open(&root)? };
        Ok(Checkout { repository: self.clone(), git, _directory: directory })
    }

    /// The repository's root.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// A git command in this repository, whose output does not depend on the user's settings or language.
    pub fn command<I: AsRef<OsStr>>(&self, arguments: impl IntoIterator<Item = I>) -> Command {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.directory).args([
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "log.showRoot=true",
        ]);
        if !self.settings.is_empty() {
            command.env("GIT_CONFIG_COUNT", self.settings.len().to_string());
        }
        for (index, (name, value)) in self.settings.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{index}"), name).env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
        command.args(arguments).env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
        command
    }

    /// Runs git with `input` and returns what it prints.
    ///
    /// # Errors
    ///
    /// Fails with git's own message when git fails.
    pub fn run<I: AsRef<OsStr>>(&self, arguments: impl IntoIterator<Item = I>, input: &[u8]) -> Result<Vec<u8>> {
        run(self.command(arguments), input)
    }

    /// Runs git and returns its output as text, without the final newline.
    ///
    /// # Errors
    ///
    /// Fails when git fails or prints something that is not UTF-8.
    pub fn text<I: AsRef<OsStr>>(&self, arguments: impl IntoIterator<Item = I>) -> Result<String> {
        let output = String::from_utf8(self.run(arguments, &[])?).context("git printed text that is not UTF-8")?;
        Ok(output.trim_end_matches(['\n', '\r']).to_owned())
    }

    /// Reads everything a plan needs from `revision`.
    ///
    /// # Errors
    ///
    /// Fails when the clone is shallow, when git fails, or when the packages cannot be determined.
    pub fn repository(&self, revision: &str, config: &Config, surroundings: &Surroundings) -> Result<Repository> {
        self.ensure_whole()?;
        let head = self.text(["rev-parse", "--verify", "--end-of-options", &format!("{revision}^{{commit}}")])?;
        let url = self.address();
        let located = url.map(|url| locate(&config.forge, &url)).transpose()?;
        let (forge, url) = located.map_or((ForgeKind::Git, None), |(forge, url)| (forge, Some(url)));
        let name = self.name(url.as_deref())?;
        let names: Vec<String> = config.branches.iter().map(|branch| branch.settings().name).collect();
        let named = filter::globs(names.iter().map(String::as_str))?;
        let mut branches = if names.is_empty() { Vec::new() } else { self.tips()? };
        branches.retain(|tip| named.is_match(&tip.name) || names.contains(&tip.name));
        let heads: Vec<&str> = std::iter::once(head.as_str()).chain(branches.iter().map(|tip| tip.head.as_str())).collect();
        let graph = self.graph(&heads)?;
        let mut tags = self.tags()?;
        self.attach(&mut tags, &graph, config.commit.mode);
        let files = self.files(&head)?;
        // The commits of a release made from this very commit are needed too, to finish it.
        let before: Vec<Tag> = tags.iter().filter(|tag| tag.planned.as_ref() != Some(&head)).cloned().collect();
        let branch = self.text(["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().or_else(|| surroundings.branch.clone());
        let time = surroundings.time;
        let (commits, absent) = (Vec::new(), Vec::new());
        let (requests, added, semver_breaking) = (Vec::new(), Vec::new(), Vec::new());
        let unread = Repository {
            name,
            url,
            forge,
            branch,
            head,
            time,
            graph,
            tags: before,
            branches,
            commits,
            files,
            absent,
            requests,
            added,
            semver_breaking,
        };
        let commits = self.commits(&plan::unreleased(&unread, config)?)?;
        Ok(Repository { tags, commits, ..unread })
    }

    /// The repository at `HEAD` with the commits of every tag in its graph, and when each tag was made, in seconds since the Unix epoch.
    ///
    /// # Errors
    ///
    /// Fails when the clone is shallow, when git fails, or when the packages cannot be determined.
    pub fn archive(&self, config: &Config, surroundings: &Surroundings) -> Result<(Repository, BTreeMap<String, i64>)> {
        let mut repository = self.repository("HEAD", config, surroundings)?;
        repository.graph = self.graph(&[&repository.head, "--tags"])?;
        let listing = self.text(["for-each-ref", "refs/tags", "--format=%(creatordate:unix) %(refname:strip=2)"])?;
        let times =
            listing.lines().filter_map(|line| line.split_once(' ')).filter_map(|(time, tag)| Some((tag.to_owned(), time.parse().ok()?)));
        Ok((repository, times.collect()))
    }

    /// The names of the remote's tags.
    ///
    /// # Errors
    ///
    /// Fails when the remote cannot be reached.
    pub fn remote_tags(&self, remote: &str) -> Result<BTreeSet<String>> {
        let listing = self.text(["ls-remote", "--tags", "--refs", remote])?;
        Ok(listing.lines().filter_map(|line| Some(line.split_once("\trefs/tags/")?.1.to_owned())).collect())
    }

    /// Checks that the clone has the whole history.
    ///
    /// # Errors
    ///
    /// Fails when the clone is shallow, or when git fails.
    pub fn ensure_whole(&self) -> Result<()> {
        ensure!(
            self.text(["rev-parse", "--is-shallow-repository"])? == "false",
            "this clone is shallow, so its history and tags are incomplete; run `git fetch --unshallow --tags`, or set `fetch-depth: 0` for actions/checkout"
        );
        Ok(())
    }

    /// The repository's name: the last part of its web address `url`, or else its directory's.
    ///
    /// # Errors
    ///
    /// Fails when it has neither.
    pub fn name(&self, url: Option<&str>) -> Result<String> {
        let name = url.and_then(|url| url.rsplit('/').next()).map(str::to_owned);
        name.or_else(|| self.directory.file_stem().map(|name| name.to_string_lossy().into_owned())).context("the repository has no name")
    }

    /// The names of the tags, the one made last first.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn tag_names(&self) -> Result<Vec<String>> {
        let listing = self.text(["for-each-ref", "refs/tags", "--sort=-creatordate", "--format=%(refname:strip=2)"])?;
        Ok(listing.lines().map(str::to_owned).collect())
    }

    /// The web address of the remote `origin`, or `None` when it has none.
    #[must_use]
    pub fn address(&self) -> Option<String> {
        // The first form has the user's `insteadOf` rules applied, which can lead to a path on this machine.
        let remotes = [&["remote", "get-url", "origin"][..], &["config", "--get", "remote.origin.url"]];
        remotes.into_iter().find_map(|command| web_address(&self.text(command).ok()?))
    }

    /// The newest commit of each branch of the remote `origin`, as the last fetch found it.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn tips(&self) -> Result<Vec<Tip>> {
        let listing = self.text(["for-each-ref", "--format=%(objectname) %(refname:lstrip=3)", "refs/remotes/origin"])?;
        let tips = listing.lines().filter_map(|line| line.split_once(' ')).filter(|(_, name)| *name != "HEAD");
        Ok(tips.map(|(head, name)| Tip { name: name.to_owned(), head: head.to_owned() }).collect())
    }

    /// Every commit reachable from any of `heads`, newest first.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn graph(&self, heads: &[&str]) -> Result<Vec<Node>> {
        let listing = self.text(["rev-list", "--parents"].iter().chain(heads))?;
        let node = |line: &str| {
            let mut ids = line.split(' ').map(str::to_owned);
            Some(Node { id: ids.next()?, parents: ids.collect() })
        };
        Ok(listing.lines().filter_map(node).collect())
    }

    /// Every tag that leads to a commit.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn tags(&self) -> Result<Vec<Tag>> {
        let listing = self.text([
            "for-each-ref",
            "refs/tags",
            &format!(
                "--format=%(objecttype) %(objectname) %(*objecttype) %(*objectname) %(refname:strip=2) %(contents:trailers:key={PLANNED},valueonly,separator=%2C)%00%(contents:trailers:key={CHANNEL},valueonly,separator=%2C)"
            ),
        ])?;
        let tag = |line: &str| {
            let fields: Vec<&str> = line.splitn(6, ' ').collect();
            let (id, name, trailers) = match fields.as_slice() {
                ["commit", id, _, _, name, _] => (id, name, "\0"),
                ["tag", _, "commit", id, name, trailers] => (id, name, *trailers),
                _ => return None,
            };
            let (planned, channel) = trailers.split_once('\0')?;
            let given = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
            Some(Tag { name: (*name).to_owned(), commit: (*id).to_owned(), planned: given(planned), channel: given(channel) })
        };
        Ok(listing.lines().filter_map(tag).collect())
    }

    /// Moves each tag that is on a release commit beside this history to the commit of the history that the release was made from. The tag of another branch's release stays where it is.
    fn attach(&self, tags: &mut [Tag], graph: &[Node], mode: CommitMode) {
        let known: BTreeSet<&str> = graph.iter().map(|node| node.id.as_str()).collect();
        for tag in tags.iter_mut().filter(|tag| !known.contains(tag.commit.as_str())) {
            // A tag that sendforth did not make may still be on a commit made beside the branch.
            let source = match &tag.planned {
                None if mode == CommitMode::Detached => self.commit_of(&format!("{}^", tag.commit)),
                planned => planned.clone(),
            };
            if let Some(source) = source.filter(|source| known.contains(source.as_str())) {
                tag.commit = source;
            }
        }
    }

    /// The commit at which the release of this tag of the remote was planned, when sendforth made the tag.
    ///
    /// # Errors
    ///
    /// Fails when the remote does not have the tag.
    pub fn planned_at(&self, remote: &str, tag: &str) -> Result<Option<String>> {
        self.run(["fetch", "--quiet", "--no-tags", remote, &format!("refs/tags/{tag}")], &[])?;
        // A tag with no message of its own is a commit, and has none of these lines that sendforth wrote.
        let Ok(text) = self.text(["cat-file", "tag", "FETCH_HEAD"]) else { return Ok(None) };
        Ok(text.lines().find_map(|line| Some(line.strip_prefix(PLANNED)?.strip_prefix(": ")?.to_owned())))
    }

    /// The commit of the branch that the release of this tag of the remote was made from.
    ///
    /// # Errors
    ///
    /// Fails when the remote does not have the tag.
    pub fn released_from(&self, remote: &str, tag: &str) -> Result<String> {
        let planned = self.planned_at(remote, tag)?;
        planned.or_else(|| self.commit_of("FETCH_HEAD")).with_context(|| format!("the tag {tag} leads to no commit"))
    }

    /// The files at `revision`, with the text of those that package discovery reads.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn files(&self, revision: &str) -> Result<BTreeMap<String, Option<String>>> {
        let listing = self.run(["ls-tree", "-r", "-z", revision], &[])?;
        let mut files = BTreeMap::new();
        let mut wanted = BTreeMap::new();
        for entry in listing.split(|byte| *byte == 0).filter(|entry| !entry.is_empty()) {
            let entry = String::from_utf8_lossy(entry);
            let (description, path) = entry.split_once('\t').context("git printed a tree entry without a path")?;
            let fields: Vec<&str> = description.split(' ').collect();
            // A symbolic link or a submodule is a path, but its object is not the file's text.
            if let ["100644" | "100755", _, id] = fields.as_slice()
                && manifest::is_read(path)
            {
                wanted.insert(path.to_owned(), (*id).to_owned());
            }
            files.insert(path.to_owned(), None);
        }
        let texts = self.blobs(wanted.values().cloned().collect())?;
        for (path, id) in wanted {
            files.insert(path, texts.get(&id).cloned());
        }
        Ok(files)
    }

    /// The details of these commits.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn commits(&self, ids: &[String]) -> Result<Vec<Commit>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let arguments = [
            "log",
            "--no-walk=unsorted",
            "--stdin",
            "--no-renames",
            "--raw",
            "--no-abbrev",
            "-z",
            "--diff-merges=first-parent",
            "--format=%H%x00%P%x00%an%x00%ct%x00%B%x00",
        ];
        let output = self.run(arguments, ids.join("\n").as_bytes())?;
        let mut fields = output.split(|byte| *byte == 0).map(String::from_utf8_lossy).peekable();
        let mut commits = Vec::with_capacity(ids.len());
        let mut sides: Vec<(usize, usize, String, String)> = Vec::new();
        while let Some(id) = fields.next() {
            let id = id.trim_start_matches('\n');
            if id.is_empty() {
                continue;
            }
            let mut field =
                || fields.next().map(|field| field.into_owned()).with_context(|| format!("git printed an incomplete record for {id}"));
            let (parents, author, time, message) = (field()?, field()?, field()?, field()?);
            let mut changes = Vec::new();
            while fields.peek().is_some_and(|next| next.is_empty()) {
                fields.next();
            }
            while let Some(change) = fields.next_if(|next| next.trim_start_matches('\n').starts_with(':')) {
                let path = fields.next().context("git printed a change without a path")?.into_owned();
                if filter::is_judged_by_content(&path)
                    && let [_, _, before, after, _] = change.split(' ').collect::<Vec<_>>().as_slice()
                {
                    sides.push((commits.len(), changes.len(), (*before).to_owned(), (*after).to_owned()));
                }
                changes.push(Change { path, before: None, after: None });
            }
            commits.push(Commit {
                id: id.to_owned(),
                parents: parents.split(' ').filter(|parent| !parent.is_empty()).map(str::to_owned).collect(),
                message,
                author,
                time: time.parse().with_context(|| format!("commit {id} has no date"))?,
                changes,
            });
        }
        let wanted: BTreeSet<String> =
            sides.iter().flat_map(|(_, _, before, after)| [before.clone(), after.clone()]).filter(|id| id != ABSENT).collect();
        let texts = self.blobs(wanted)?;
        for (commit, change, before, after) in sides {
            if let Some(change) = commits.get_mut(commit).and_then(|commit| commit.changes.get_mut(change)) {
                change.before = texts.get(&before).cloned();
                change.after = texts.get(&after).cloned();
            }
        }
        Ok(commits)
    }

    /// The commit a revision names, or `None` when it names none.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn commit_of(&self, revision: &str) -> Option<String> {
        self.text(["rev-parse", "--quiet", "--verify", "--end-of-options", &format!("{revision}^{{commit}}")]).ok()
    }

    /// The commits that these references of the remote lead to. A reference that does not exist is left out.
    ///
    /// # Errors
    ///
    /// Fails when the remote cannot be reached.
    pub fn remote(&self, remote: &str, references: &[String]) -> Result<BTreeMap<String, String>> {
        // An annotated tag is listed twice, the second time with `^{}` and the commit.
        let peeled = references.iter().map(|reference| format!("{reference}^{{}}"));
        let arguments = ["ls-remote", remote].into_iter().map(str::to_owned).chain(references.iter().cloned()).chain(peeled);
        let listing = self.text(arguments)?;
        let mut found = BTreeMap::new();
        for line in listing.lines() {
            let Some((id, name)) = line.split_once('\t') else { continue };
            match name.strip_suffix("^{}") {
                Some(name) => {
                    found.insert(name.to_owned(), id.to_owned());
                }
                None => {
                    found.entry(name.to_owned()).or_insert_with(|| id.to_owned());
                }
            }
        }
        Ok(found)
    }

    /// The files that `revision` changed since it left `base`.
    ///
    /// # Errors
    ///
    /// Fails when one of them names no commit, or the two have no commit in common.
    pub fn changed_since(&self, base: &str, revision: &str) -> Result<BTreeSet<String>> {
        let commit = |name: &str| self.commit_of(name).with_context(|| format!("`{name}` is no commit here; fetch it first"));
        let (base, revision) = (commit(base)?, commit(revision)?);
        let from = self.text(["merge-base", &base, &revision]).context("the two have no commit in common")?;
        // Without renames, a file that moved from one package to another counts for both.
        let listing = self.run(["diff", "--name-only", "--no-renames", "-z", &from, &revision], &[])?;
        Ok(paths(&listing))
    }

    /// The tracked files that differ from `HEAD`, staged or not.
    ///
    /// # Errors
    ///
    /// Fails when git fails.
    pub fn changed(&self) -> Result<BTreeSet<String>> {
        let listing = self.run(["diff", "--name-only", "-z", "HEAD"], &[])?;
        Ok(paths(&listing))
    }

    /// Makes a commit on `parent` with the files of the working tree at `paths`, without touching the index or any branch, and returns its id.
    ///
    /// # Errors
    ///
    /// Fails when git fails, or when it has no author to commit as.
    pub fn commit_files(&self, parent: &str, paths: &BTreeSet<String>, message: &str, author: &Author) -> Result<String> {
        let contents = paths
            .iter()
            .map(|path| {
                let full = self.directory.join(path);
                let bytes = full.exists().then(|| std::fs::read(&full)).transpose()?;
                Ok((path.clone(), bytes.map(|bytes| Content { bytes, executable: false })))
            })
            .collect::<Result<BTreeMap<String, Option<Content>>>>()?;
        self.commit_contents(Some(parent), &contents, message, author)
    }

    /// Makes a commit on `parent`, or the first commit of a repository, with these files and without those that have no content. Returns its id.
    ///
    /// # Errors
    ///
    /// Fails when git fails, or when it has no author to commit as.
    pub fn commit_contents(
        &self,
        parent: Option<&str>,
        contents: &BTreeMap<String, Option<Content>>,
        message: &str,
        author: &Author,
    ) -> Result<String> {
        let index = tempfile::tempdir()?;
        let index = index.path().join("index");
        let with_index = |arguments: &[&str], input: &[u8]| {
            let mut command = self.command(arguments);
            command.env("GIT_INDEX_FILE", &index);
            run(command, input)
        };
        with_index(&["read-tree", parent.unwrap_or("--empty")], &[])?;
        for (path, content) in contents {
            let Some(content) = content else {
                with_index(&["update-index", "--force-remove", "--", path], &[])?;
                continue;
            };
            // `--path` applies the repository's own line-ending rules, as `git add` would.
            let blob = String::from_utf8(self.run(["hash-object", "-w", "--stdin", "--path", path], &content.bytes)?)?;
            let existing = String::from_utf8(with_index(&["ls-files", "--stage", "--", path], &[])?)?;
            let mode = if content.executable { Some("100755") } else { existing.split(' ').next().filter(|mode| !mode.is_empty()) };
            let mode = mode.unwrap_or("100644");
            with_index(&["update-index", "--add", "--cacheinfo", mode, blob.trim(), path], &[])?;
        }
        let tree = String::from_utf8(with_index(&["write-tree"], &[])?)?;
        let mut command =
            self.command(["commit-tree", tree.trim(), "-F", "-"].into_iter().chain(parent.into_iter().flat_map(|parent| ["-p", parent])));
        author.apply(&mut command);
        Ok(String::from_utf8(run(command, message.as_bytes())?)?.trim().to_owned())
    }

    /// Makes an annotated tag, replacing a local one of the same name that was never pushed. `trailers` are the names and values that its message ends with.
    ///
    /// # Errors
    ///
    /// Fails when git fails, or when it has no author to tag as.
    pub fn tag(&self, name: &str, commit: &str, trailers: &[(&str, &str)], author: &Author) -> Result<()> {
        // Each message is a paragraph, and git reads trailers from the last one.
        let trailers = trailers.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join("\n");
        let messages = [format!("--message={name}")].into_iter().chain((!trailers.is_empty()).then(|| format!("--message={trailers}")));
        let arguments = ["tag", "--force", "--annotate"].map(str::to_owned).into_iter().chain(messages);
        let mut command = self.command(arguments.chain(["--", name, commit].map(str::to_owned)));
        author.apply(&mut command);
        run(command, &[]).map(|_| ())
    }

    /// Pushes these updates to a remote so that all of them happen or none does.
    ///
    /// # Errors
    ///
    /// Fails when the remote refuses any of them.
    pub fn push(&self, remote: &str, updates: &[String]) -> Result<()> {
        let arguments = ["push", "--atomic", "--porcelain", remote].into_iter().map(str::to_owned).chain(updates.iter().cloned());
        self.run(arguments, &[]).map(|_| ())
    }

    /// Moves a branch of a remote to `commit`, or removes it, unless it is no longer at `expected`.
    ///
    /// # Errors
    ///
    /// Fails when the branch is elsewhere, or the remote refuses.
    pub fn replace(&self, remote: &str, branch: &str, commit: Option<&str>, expected: Option<&str>) -> Result<()> {
        // An empty value stands for a branch that does not exist yet.
        let lease = format!("--force-with-lease=refs/heads/{branch}:{}", expected.unwrap_or_default());
        let update = format!("{}:refs/heads/{branch}", commit.unwrap_or_default());
        self.run(["push", "--quiet", &lease, remote, &update], &[]).map(|_| ())
    }

    /// What a commit does to each file: the content before and after, by id. Two commits on different parents with the same answer change the same files in the same way.
    ///
    /// # Errors
    ///
    /// Fails when the commit does not exist.
    pub fn change_of(&self, commit: &str) -> Result<String> {
        self.text(["diff-tree", "-r", "--no-commit-id", "--no-renames", "--raw", "--no-abbrev", commit])
    }

    /// The text of these blobs, by id. A partial clone fetches the missing ones in one request.
    fn blobs(&self, ids: BTreeSet<String>) -> Result<HashMap<String, String>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let request = ids.iter().flat_map(|id| [id.as_str(), "\n"]).collect::<String>();
        self.fetch_missing(&request)?;
        let mut child = self
            .command(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("git could not be started")?;
        let mut input = child.stdin.take().context("git has no standard input")?;
        let mut output = BufReader::new(child.stdout.take().context("git has no standard output")?);
        let texts = std::thread::scope(|scope| {
            // Written from another thread, because git blocks once the output that nobody reads fills the pipe.
            let writer = scope.spawn(move || input.write_all(request.as_bytes()));
            let mut texts = HashMap::new();
            for id in &ids {
                let mut header = String::new();
                output.read_line(&mut header)?;
                let size = header
                    .trim_end()
                    .rsplit(' ')
                    .next()
                    .and_then(|size| size.parse().ok())
                    .with_context(|| format!("git cannot read {id}: {}", header.trim_end()))?;
                let mut text = Vec::new();
                output.by_ref().take(size).read_to_end(&mut text)?;
                output.read_exact(&mut [0])?;
                texts.insert(id.clone(), String::from_utf8_lossy(&text).into_owned());
            }
            writer.join().map_err(|_| anyhow!("the thread that writes to git stopped"))??;
            Ok::<_, anyhow::Error>(texts)
        })?;
        ensure!(child.wait()?.success(), "git cat-file failed");
        Ok(texts)
    }

    /// Fetches what a partial clone lacks of the requested objects, which git would otherwise fetch one at a time.
    fn fetch_missing(&self, request: &str) -> Result<()> {
        let Some(remote) = self.text(["config", "--get-regexp", r"^remote\..*\.promisor$", "true"]).ok() else { return Ok(()) };
        let Some(remote) = remote.split(' ').next().and_then(|key| key.strip_prefix("remote.")?.strip_suffix(".promisor")) else {
            return Ok(());
        };
        let mut check = self.command(["cat-file", "--batch-check"]);
        check.env("GIT_NO_LAZY_FETCH", "1");
        let present = String::from_utf8(run(check, request.as_bytes())?)?;
        let missing: String = present.lines().filter_map(|line| line.strip_suffix(" missing")).flat_map(|id| [id, "\n"]).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let arguments = [
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--recurse-submodules=no",
            "--filter=blob:none",
            "--stdin",
            remote,
        ];
        self.run(arguments, missing.as_bytes()).map(|_| ())
    }
}

/// The paths in a listing that ends each with a zero byte.
fn paths(listing: &[u8]) -> BTreeSet<String> {
    listing.split(|byte| *byte == 0).filter(|path| !path.is_empty()).map(|path| String::from_utf8_lossy(path).into_owned()).collect()
}

/// Runs a command with `input` and returns what it prints.
fn run(mut command: Command, input: &[u8]) -> Result<Vec<u8>> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().context("git could not be started; is it installed?")?;
    let mut stdin = child.stdin.take().context("git has no standard input")?;
    let output = std::thread::scope(|scope| {
        // The result does not matter: when git stops reading early, its exit status and message say why.
        scope.spawn(move || stdin.write_all(input).ok());
        child.wait_with_output()
    })?;
    if !output.status.success() {
        let arguments: Vec<_> = command.get_args().skip(8).take(2).map(OsStr::to_string_lossy).collect();
        bail!("git {} failed: {}", arguments.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

/// Who a commit or tag is by.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Author(Option<(String, String)>);

impl Author {
    /// The configured author, or the one git has, or the CI service's own account where git has none.
    #[must_use]
    pub fn choose(git: &Git, name: Option<&str>, email: Option<&str>) -> Self {
        if let (Some(name), Some(email)) = (name, email) {
            return Self(Some((name.to_owned(), email.to_owned())));
        }
        let known = git.text(["config", "user.email"]).is_ok() || std::env::var_os("GIT_AUTHOR_EMAIL").is_some();
        let account = |name: &str, email: &str| Some((name.to_owned(), email.to_owned()));
        Self(match service() {
            _ if known => None,
            Some(ForgeKind::Github) => account("github-actions[bot]", "41898282+github-actions[bot]@users.noreply.github.com"),
            // These are the names that the two give to what their own jobs do.
            Some(ForgeKind::Forgejo) => account("forgejo-actions", "noreply@forgejo.org"),
            Some(ForgeKind::Gitea) => account("gitea-actions", "teabot@gitea.io"),
            // GitLab has no account for a job, and says who started it.
            Some(ForgeKind::Gitlab) => std::env::var("GITLAB_USER_NAME").ok().zip(std::env::var("GITLAB_USER_EMAIL").ok()),
            Some(ForgeKind::Git) | None => None,
        })
    }

    fn apply(&self, command: &mut Command) {
        if let Some((name, email)) = &self.0 {
            command.envs([
                ("GIT_AUTHOR_NAME", name),
                ("GIT_COMMITTER_NAME", name),
                ("GIT_AUTHOR_EMAIL", email),
                ("GIT_COMMITTER_EMAIL", email),
            ]);
        }
    }
}

/// What a plan takes from outside the repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surroundings {
    /// The branch a CI service says it is building, for a checkout with no branch. In the run of a pull request it is the one that the pull request merges into, so that the plan is the one that merging it would give.
    pub branch: Option<String>,
    /// The time, in seconds since the Unix epoch.
    pub time: i64,
}

impl Surroundings {
    /// Reads the clock and the CI service's variables.
    ///
    /// # Errors
    ///
    /// Fails when the clock is set before 1970.
    pub fn read() -> Result<Self> {
        let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let base = set("GITHUB_BASE_REF").or_else(|| set("CI_MERGE_REQUEST_TARGET_BRANCH_NAME"));
        let built = || set("GITHUB_REF_NAME").filter(|_| std::env::var("GITHUB_REF_TYPE").is_ok_and(|kind| kind == "branch"));
        let branch = base.or_else(built).or_else(|| set("CI_COMMIT_BRANCH"));
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).context("the clock is set before 1970")?;
        Ok(Self { branch, time: time.as_secs().try_into()? })
    }
}

/// The web address of the repository a remote leads to, without credentials, or `None` for a path on this machine.
#[must_use]
pub fn web_address(remote: &str) -> Option<String> {
    let (host, path) = match remote.split_once("://") {
        Some(("https" | "http" | "ssh" | "git", rest)) => {
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit('@').next()?;
            // The port of an SSH address is not the port of the web page.
            (if remote.starts_with("http") { host } else { host.split(':').next()? }, path)
        }
        Some(_) => return None,
        None => {
            let (host, path) = remote.split_once(':')?;
            // One letter before a colon is a Windows drive.
            (Some(host.rsplit('@').next()?).filter(|host| host.len() > 1 && !host.contains('/'))?, path)
        }
    };
    let path = path.trim_matches('/');
    Some(format!("https://{host}/{}", path.strip_suffix(".git").unwrap_or(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_becomes_a_web_address_without_credentials() {
        for remote in [
            "https://example.com/o/r.git",
            "https://user:token@example.com/o/r",
            "git@example.com:o/r.git",
            "ssh://git@example.com:2222/o/r.git",
            "example.com:o/r/",
        ] {
            assert_eq!(web_address(remote).as_deref(), Some("https://example.com/o/r"), "{remote}");
        }
        for remote in ["/srv/git/r.git", "../r", "file:///srv/r.git", r"C:\r"] {
            assert_eq!(web_address(remote), None, "{remote}");
        }
    }
}
