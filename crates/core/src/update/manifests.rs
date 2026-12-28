//! What manifests ask for from registries, and how to ask for another version in the same form.

use crate::config::Ecosystem;
use crate::document::{Document, DocumentError, Node};
use crate::filter::{self, GlobError};
use crate::manifest::{self, NOT_PACKAGES};
use crate::rewrite;
use crate::update::requirement;
use crate::version;
use semver::Version;
use std::collections::BTreeSet;
use std::ops::Range;

/// How a range is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// As in a `Cargo.toml`, where a bare version allows every compatible one. Poetry's own tables are read the same way.
    Cargo,
    /// As in a `package.json`, where a bare version allows only itself.
    Npm,
    /// As in a list of Python requirements. The text starts with the name.
    Python,
    /// As in a `go.mod`: one version after a `v`.
    Go,
}

/// One thing that a manifest asks a registry for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    /// The name its registry knows it by.
    pub name: String,
    /// The range, or for Python the whole requirement.
    pub text: String,
    /// How the range is written.
    pub form: Form,
    at: Range<usize>,
}

impl Requirement {
    /// Whether the range allows `version`, or `None` when it is in a form that this does not read.
    #[must_use]
    pub fn allows(&self, version: &Version) -> Option<bool> {
        match self.form {
            Form::Cargo => requirement(&self.text).ok().map(|range| range.matches(version)),
            Form::Npm => {
                let mut read = false;
                let allowed = self.text.split("||").any(|part| {
                    let part = part.trim();
                    let exact = part.split('.').count() == 3
                        && part.starts_with(|first: char| first.is_ascii_digit())
                        && !part.contains([' ', 'x', 'X', '*']);
                    let range = requirement(&if exact { format!("={part}") } else { part.to_owned() });
                    read |= range.is_ok();
                    range.is_ok_and(|range| range.matches(version))
                });
                read.then_some(allowed)
            }
            Form::Python => {
                let clauses = python_clauses(&self.text)?;
                let own = numbers(&version::python(version));
                clauses.iter().try_fold(true, |all, (operator, asked)| Some(all && python_allows(operator, asked, own)?))
            }
            Form::Go => Some(false),
        }
    }

    /// The oldest version that the range names, for a manifest without a lockfile.
    #[must_use]
    pub fn floor(&self) -> Option<Version> {
        let ranges = match self.form {
            Form::Python => python_clauses(&self.text)?
                .into_iter()
                .filter(|(operator, _)| !operator.contains(['<', '!']))
                .map(|(_, asked)| asked)
                .collect(),
            Form::Go => return Version::parse(self.text.trim_start_matches('v')).ok(),
            _ => self
                .text
                .split("||")
                .last()?
                .split([',', ' '])
                .filter(|clause| !clause.starts_with(['<', '!']))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        };
        let first = ranges.iter().find(|clause| clause.contains(|c: char| c.is_ascii_digit()))?;
        let bare = first.trim_start_matches(|c: char| !c.is_ascii_digit()).trim_end_matches(['.', '*', 'x', 'X']);
        version::from_python(bare)
    }

    /// The text that asks for `version` in the form that this has, or `None` when the form has no place for it.
    #[must_use]
    pub fn moved(&self, version: &Version) -> Option<String> {
        match self.form {
            Form::Go => Some(format!("v{version}")),
            Form::Python => self.moved_python(version),
            Form::Cargo | Form::Npm => {
                if let Some(bounded) = bounded(&self.text, version, &version.to_string()) {
                    return Some(bounded);
                }
                let operator: String = self.text.chars().take_while(|c| !c.is_ascii_digit()).collect();
                let new = rewrite::retarget(&self.text, version)?;
                Some(match self.text.strip_prefix(&operator).map(|bare| bare.split('.').count()) {
                    Some(parts @ 1..=2) if version.pre.is_empty() && new != self.text => format!("{operator}{}", short(version, parts)),
                    _ => new,
                })
            }
        }
    }

    /// The text that allows `version` and nothing else.
    #[must_use]
    pub fn exact(&self, version: &Version) -> String {
        match self.form {
            Form::Go => format!("v{version}"),
            // Only Poetry's tables are locked this way, and to them a bare version is an exact one.
            Form::Cargo | Form::Npm => version.to_string(),
            Form::Python => {
                let (specification, marker) =
                    self.text.split_once(';').map_or((self.text.as_str(), String::new()), |(before, after)| (before, format!(";{after}")));
                let name = specification.split(['=', '>', '<', '~', '!']).next().unwrap_or(specification).trim_end();
                format!("{name}=={}{marker}", version::python(version))
            }
        }
    }

    fn moved_python(&self, version: &Version) -> Option<String> {
        let clauses = python_clauses(&self.text)?;
        let start = self.text.find(['=', '>', '<', '~', '!'])?;
        let (name, rest) = self.text.split_at(start);
        let (specification, marker) = rest.split_once(';').map_or((rest, String::new()), |(before, after)| (before, format!(";{after}")));
        if let Some(bounded) = bounded(specification.trim_end(), version, &version::python(version)) {
            return Some(format!("{name}{bounded}{marker}"));
        }
        match clauses.as_slice() {
            // `~=1.2` allows every 1.x and `~=1.2.0` only 1.2.x, so the number of parts matters.
            [(operator, asked)] if matches!(operator.as_str(), "~=" | ">=") && version.pre.is_empty() && asked.split('.').count() < 3 => {
                Some(format!("{name}{operator}{}{marker}", short(version, asked.split('.').count().max(2))))
            }
            _ => rewrite::retarget_requirement(&self.text, version),
        }
    }
}

/// The first `parts` numbers of a version.
fn short(version: &Version, parts: usize) -> String {
    [version.major, version.minor, version.patch].iter().take(parts).map(u64::to_string).collect::<Vec<_>>().join(".")
}

/// A range from one version up to the next major one, moved to `version` with its two bounds. `None` for any other range.
fn bounded(range: &str, version: &Version, written: &str) -> Option<String> {
    let clauses: Vec<&str> = range.split([',', ' ']).map(str::trim).filter(|clause| !clause.is_empty()).collect();
    let [lower, upper] = clauses.as_slice() else { return None };
    let (from, to) = (lower.strip_prefix(">=")?, upper.strip_prefix('<')?);
    let next = version::from_python(to).filter(|next| next.minor == 0 && next.patch == 0 && next.pre.is_empty())?;
    version::from_python(from).filter(|from| from.major < next.major)?;
    let separator = range.get(range.find(lower)? + lower.len()..range.rfind('<')?)?;
    let parts = to.split('.').count();
    Some(format!(">={written}{separator}<{}", short(&Version::new(version.major + 1, 0, 0), parts)))
}

/// The conditions of a Python requirement, each an operator and a version. `None` when it has none.
fn python_clauses(requirement: &str) -> Option<Vec<(String, String)>> {
    let specification = requirement.split(';').next()?;
    let clauses = specification.get(specification.find(['=', '>', '<', '~', '!'])?..)?;
    let clause = |clause: &str| {
        let clause = clause.trim().trim_end_matches(')');
        let end = clause.find(|c: char| !matches!(c, '=' | '>' | '<' | '~' | '!')).unwrap_or(clause.len());
        let (operator, asked) = clause.split_at(end);
        (operator.to_owned(), asked.trim().to_owned())
    };
    Some(clauses.split(',').map(clause).collect())
}

fn numbers(text: &str) -> Option<(u64, u64, u64)> {
    let version = version::from_python(text)?;
    Some((version.major, version.minor, version.patch))
}

fn python_allows(operator: &str, asked: &str, own: Option<(u64, u64, u64)>) -> Option<bool> {
    let own = own?;
    if let Some(prefix) = asked.strip_suffix(".*") {
        let parts: Vec<u64> = prefix.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
        let same = parts.iter().zip([own.0, own.1, own.2]).all(|(asked, own)| *asked == own);
        return match operator {
            "==" => Some(same),
            "!=" => Some(!same),
            _ => None,
        };
    }
    let wanted = numbers(asked)?;
    Some(match operator {
        "==" | "===" => own == wanted,
        "!=" => own != wanted,
        ">=" => own >= wanted,
        "<=" => own <= wanted,
        ">" => own > wanted,
        "<" => own < wanted,
        "~=" if asked.split('.').count() < 3 => own >= wanted && own.0 == wanted.0,
        "~=" => own >= wanted && (own.0, own.1) == (wanted.0, wanted.1),
        _ => return None,
    })
}

/// The modules that a `go.mod` names, each with its version, whether it is needed only by others, and the place of the version.
pub(crate) fn go(text: &str) -> impl Iterator<Item = (&str, &str, bool, Range<usize>)> {
    let mut block = false;
    let mut start = 0;
    let lines = text.split_inclusive('\n').map(move |line| {
        let at = start;
        start += line.len();
        (at, line)
    });
    lines.filter_map(move |(at, line)| {
        let (code, comment) = line.split_once("//").unwrap_or((line, ""));
        let words: Vec<&str> = code.split_whitespace().collect();
        let (module, version) = match words.as_slice() {
            ["require", "("] => {
                block = true;
                return None;
            }
            [")"] => {
                block = false;
                return None;
            }
            ["require", module, version] => (*module, *version),
            [module, version] if block => (*module, *version),
            _ => return None,
        };
        let from = at + line.rfind(version)?;
        Some((module, version, comment.trim() == "indirect", from..from + version.len()))
    })
}

/// A tree of a document and the requirements found in it.
struct Search<'a> {
    document: &'a Document,
    found: Vec<Requirement>,
}

impl Search<'_> {
    fn add(&mut self, name: &str, node: Option<&Node>, form: Form) {
        let Some((text, at)) = node.and_then(|node| Some((self.document.scalar(node)?, self.document.place(node)?))) else { return };
        // A path, a tag or another protocol follows its target by itself, and so does a range that allows everything.
        let protocol = form == Form::Npm && (text.contains(':') || text.contains('/'));
        if !protocol && text.contains(|c: char| c.is_ascii_digit()) {
            self.found.push(Requirement { name: name.to_owned(), text: text.to_owned(), form, at });
        }
    }

    fn table(&mut self, table: Option<&Node>, form: Form) {
        for (name, node) in table.into_iter().flat_map(Node::entries) {
            self.add(name, Some(node), form);
        }
    }

    fn cargo(&mut self, root: &Node) {
        let platforms = root.get("target").into_iter().flat_map(Node::entries).map(|(_, target)| target);
        let kinds = ["dependencies", "dev-dependencies", "build-dependencies"];
        let tables = std::iter::once(root).chain(platforms).flat_map(|holder| kinds.iter().filter_map(|kind| holder.get(kind)));
        for (key, dependency) in tables.chain(root.at(&["workspace", "dependencies"])).flat_map(Node::entries) {
            if ["path", "git", "registry", "registry-index"].iter().any(|elsewhere| dependency.get(elsewhere).is_some()) {
                continue;
            }
            let name = dependency.get("package").and_then(|name| self.document.scalar(name)).unwrap_or(key).to_owned();
            self.add(&name, dependency.get("version").or(Some(dependency)), Form::Cargo);
        }
    }

    fn python(&mut self, root: &Node) {
        let groups = root.at(&["project", "optional-dependencies"]).into_iter().chain(root.get("dependency-groups"));
        let lists = groups.flat_map(Node::entries).map(|(_, list)| list);
        let lists = lists.chain(root.at(&["project", "dependencies"])).chain(root.at(&["build-system", "requires"]));
        for (_, node) in lists.flat_map(Node::entries) {
            if let Some(text) = self.document.scalar(node).filter(|text| !text.contains('@')) {
                self.add(&manifest::requirement_name(text), Some(node), Form::Python);
            }
        }
        let groups =
            root.at(&["tool", "poetry", "group"]).into_iter().flat_map(Node::entries).filter_map(|(_, group)| group.get("dependencies"));
        let own = [&["tool", "poetry", "dependencies"][..], &["tool", "poetry", "dev-dependencies"]];
        for (name, node) in groups.chain(own.iter().filter_map(|keys| root.at(keys))).flat_map(Node::entries) {
            // Python itself is no package, and a table without a version leads somewhere else.
            if name != "python" {
                self.add(&manifest::normalise_python(name), node.get("version").or(Some(node)), Form::Cargo);
            }
        }
    }
}

/// What the manifest at `path` asks a registry for.
///
/// # Errors
///
/// Fails when the manifest does not parse.
pub fn requirements(path: &str, text: &str) -> Result<Vec<Requirement>, DocumentError> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == "go.mod" {
        let direct = go(text).filter(|(_, version, indirect, _)| !indirect && Version::parse(version.trim_start_matches('v')).is_ok());
        return Ok(direct
            .map(|(module, version, _, at)| Requirement { name: module.to_owned(), text: version.to_owned(), form: Form::Go, at })
            .collect());
    }
    if name.ends_with(".txt") {
        return Ok(requirement_lines(text));
    }
    let document = Document::read(path, text)?;
    let root = document.root().clone();
    let mut search = Search { document: &document, found: Vec::new() };
    match name {
        "Cargo.toml" => search.cargo(&root),
        "pyproject.toml" => search.python(&root),
        "package.json" => {
            // What a package's peers may be says what its author has tested, and no registry knows that.
            for kind in ["dependencies", "devDependencies", "optionalDependencies"] {
                search.table(root.get(kind), Form::Npm);
            }
        }
        "pnpm-workspace.yaml" => {
            search.table(root.get("catalog"), Form::Npm);
            for (_, catalog) in root.get("catalogs").into_iter().flat_map(Node::entries) {
                search.table(Some(catalog), Form::Npm);
            }
        }
        _ => {}
    }
    Ok(search.found)
}

/// The requirements with one exact version in a requirements file. With hashes, the file is what another tool wrote, and that tool renews it.
fn requirement_lines(text: &str) -> Vec<Requirement> {
    if text.contains("--hash=") {
        return Vec::new();
    }
    let mut start = 0;
    let mut found = Vec::new();
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let requirement = line.split(" #").next().unwrap_or_default().trim();
        if requirement.contains("==") && !requirement.starts_with(['#', '-']) && !requirement.contains(['@', '\\', '*']) {
            let from = at + line.find(requirement).unwrap_or_default();
            let place = from..from + requirement.len();
            found.push(Requirement {
                name: manifest::requirement_name(requirement),
                text: requirement.to_owned(),
                form: Form::Python,
                at: place,
            });
        }
    }
    found
}

/// The text with each requirement replaced by what `new` gives for it.
#[must_use]
pub fn replaced(text: &str, requirements: &[Requirement], new: &dyn Fn(&Requirement) -> Option<String>) -> String {
    let mut changes: Vec<(&Range<usize>, String)> = requirements.iter().filter_map(|found| Some((&found.at, new(found)?))).collect();
    changes.sort_by_key(|(at, _)| std::cmp::Reverse(at.start));
    let mut text = text.to_owned();
    changes.into_iter().for_each(|(at, new)| text.replace_range(at.clone(), &new));
    text
}

/// Manifests that one lockfile covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    /// The kind of dependency.
    pub ecosystem: Ecosystem,
    /// The directory of the lockfile, or of the manifest that has none, from the repository's root; empty for the root.
    pub directory: String,
    /// The lockfile.
    pub lockfile: Option<String>,
    /// The manifests.
    pub manifests: Vec<String>,
}

/// The lockfiles of each kind of dependency. A `go.mod` holds its versions itself.
const LOCKFILES: &[(Ecosystem, &[&str])] = &[
    (Ecosystem::Cargo, &["Cargo.lock"]),
    (Ecosystem::Npm, &["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock"]),
    (Ecosystem::Python, &["uv.lock", "poetry.lock"]),
    (Ecosystem::Go, &["go.mod"]),
];

fn ecosystem_of(name: &str) -> Option<Ecosystem> {
    match name {
        "Cargo.toml" => Some(Ecosystem::Cargo),
        "package.json" | "pnpm-workspace.yaml" => Some(Ecosystem::Npm),
        "pyproject.toml" => Some(Ecosystem::Python),
        "go.mod" => Some(Ecosystem::Go),
        _ if name.starts_with("requirements") && name.ends_with(".txt") => Some(Ecosystem::Python),
        _ => None,
    }
}

/// The projects of a repository with these files, those in the directories of tests, examples and vendored code and in the ones that match `ignore` left out.
///
/// # Errors
///
/// Fails when a glob is not valid.
pub fn projects(paths: &BTreeSet<String>, ignore: &[String]) -> Result<Vec<Project>, GlobError> {
    let ignored = filter::globs(NOT_PACKAGES.iter().copied().chain(ignore.iter().map(String::as_str)))?;
    let mut projects: Vec<Project> = Vec::new();
    for path in paths.iter().filter(|path| !ignored.is_match(path)) {
        let name = path.rsplit('/').next().unwrap_or(path);
        let Some(ecosystem) = ecosystem_of(name) else { continue };
        let names = LOCKFILES.iter().find(|(kind, _)| *kind == ecosystem).map(|(_, names)| *names).unwrap_or_default();
        let own = manifest::parent(path);
        let holder = std::iter::successors(Some(own), |at| (!at.is_empty()).then(|| manifest::parent(at))).find_map(|at| {
            let lockfile = names.iter().filter_map(|name| manifest::join(at, name)).find(|lockfile| paths.contains(lockfile));
            lockfile.map(|lockfile| (at, lockfile))
        });
        // A requirements file is a list of its own, whatever lies beside it.
        let holder = holder.filter(|_| !name.ends_with(".txt"));
        let (directory, lockfile) = holder.map_or((own, None), |(at, lockfile)| (at, Some(lockfile)));
        let known = projects.iter_mut().find(|project| {
            project.ecosystem == ecosystem && project.directory == directory && project.lockfile == lockfile && lockfile.is_some()
        });
        match known {
            Some(project) => project.manifests.push(path.clone()),
            None => projects.push(Project { ecosystem, directory: directory.to_owned(), lockfile, manifests: vec![path.clone()] }),
        }
    }
    Ok(projects)
}
