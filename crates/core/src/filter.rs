//! Which commits change something a consumer receives.

use crate::change_file;
use crate::commit::Change;
use crate::config::{self, Ecosystem, UserFacing};
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::Value;

/// Paths that reach no consumer in any ecosystem: tests, repository and editor metadata, lockfiles that a package manager does not ship, and the configuration of lint, format, commit, test and release tools. A path missing here counts as user-facing, because a missed release costs more than an extra patch, so build configuration is left out on purpose.
const NOT_SHIPPED: &[&str] = &[
    "**/*.test.*",
    "**/*.spec.*",
    "**/*_test.go",
    "**/*_test.py",
    "**/test_*.py",
    "**/conftest.py",
    "**/__tests__/**",
    "**/__mocks__/**",
    "**/test/**",
    "**/tests/**",
    "**/benches/**",
    ".husky/**",
    ".vscode/**",
    ".idea/**",
    ".changeset/**",
    ".sendforth/**",
    "**/pnpm-lock.yaml",
    "**/package-lock.json",
    "**/yarn.lock",
    "**/bun.lock",
    "**/bun.lockb",
    "**/uv.lock",
    "**/poetry.lock",
    "**/pubspec.lock",
    "**/deno.lock",
    "**/Podfile.lock",
    "**/.editorconfig",
    "**/.gitignore",
    "**/.gitattributes",
    "**/.eslintrc*",
    "**/.prettierrc*",
    "**/{eslint,prettier,commitlint,lint-staged,stryker,vitest,jest,release}.config.*",
    "**/.releaserc*",
    "**/{rustfmt,.rustfmt,clippy,.clippy,deny,release-plz,cliff,cog}.toml",
];

/// Paths that are documentation everywhere except in a package whose product is Markdown.
const DOCUMENTATION: &[&str] = &["**/*.md", "**/docs/**"];

/// Documentation in a Claude plugin, whose commands, agents and skills are Markdown that ships.
const PLUGIN_DOCUMENTATION: &[&str] = &["**/{README,CHANGELOG,CONTRIBUTING,SECURITY,CODE_OF_CONDUCT}.md", "**/docs/**"];

/// Repository metadata, which is the product only of a repository of actions and reusable workflows.
const REPOSITORY_METADATA: &[&str] = &[".github/**"];

/// A pattern that is not a valid glob.
#[derive(Clone, Debug, thiserror::Error)]
#[error("`{pattern}` is not a valid glob: {source}")]
pub struct GlobError {
    pattern: String,
    source: globset::Error,
}

/// Compiles `patterns`, in which `*` stays within one path segment.
///
/// # Errors
///
/// Fails on the first pattern that is not a valid glob.
pub fn globs<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<GlobSet, GlobError> {
    let mut set = GlobSetBuilder::new();
    let failed = |pattern: &str| {
        let pattern = pattern.to_owned();
        move |source| GlobError { pattern, source }
    };
    for pattern in patterns {
        set.add(GlobBuilder::new(pattern).literal_separator(true).build().map_err(failed(pattern))?);
    }
    set.build().map_err(failed("the whole list"))
}

/// Compiles globs of names, in which `*` stands for any text, slashes included.
///
/// # Errors
///
/// Fails on the first pattern that is not a valid glob.
pub(crate) fn names<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<GlobSet, GlobError> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        set.add(Glob::new(pattern).map_err(|source| GlobError { pattern: pattern.to_owned(), source })?);
    }
    set.build().map_err(|source| GlobError { pattern: "the whole list".to_owned(), source })
}

/// Decides whether a change reaches a consumer of one ecosystem's package.
#[derive(Debug)]
pub struct Filter {
    enabled: bool,
    include: GlobSet,
    exclude: GlobSet,
    not_shipped: GlobSet,
}

impl Filter {
    /// Compiles `rules` with the defaults of `ecosystem`.
    ///
    /// # Errors
    ///
    /// Fails when a configured pattern is not a valid glob.
    pub fn new(rules: &UserFacing, ecosystem: Ecosystem) -> Result<Self, GlobError> {
        let own_files = config::file_names();
        let mut not_shipped = NOT_SHIPPED.to_vec();
        not_shipped.extend(own_files.iter().map(String::as_str));
        not_shipped.extend(if matches!(ecosystem, Ecosystem::ClaudePlugin | Ecosystem::ClaudeMarketplace) {
            PLUGIN_DOCUMENTATION
        } else {
            DOCUMENTATION
        });
        if ecosystem != Ecosystem::Action {
            not_shipped.extend(REPOSITORY_METADATA);
        }
        Ok(Self {
            enabled: rules.enabled,
            include: globs(rules.include.iter().map(String::as_str))?,
            exclude: globs(rules.exclude.iter().map(String::as_str))?,
            not_shipped: globs(not_shipped)?,
        })
    }

    /// Whether `change` reaches a consumer. `include` wins over `exclude`, which wins over the defaults; a manifest left over is judged by what changed inside it.
    #[must_use]
    pub fn accepts(&self, change: &Change) -> bool {
        if !self.enabled || self.include.is_match(&change.path) {
            return true;
        }
        if self.exclude.is_match(&change.path) || self.not_shipped.is_match(&change.path) {
            return false;
        }
        manifest_kind(&change.path).is_none_or(|kind| kind.is_user_facing(change.before.as_deref(), change.after.as_deref()))
    }
}

/// Whether the verdict on `path` depends on its content, so that a [`Change`] to it must carry the text.
#[must_use]
pub fn is_judged_by_content(path: &str) -> bool {
    // A change file counts from the commit that adds it, which is the one without a text before it.
    manifest_kind(path).is_some() || path.ends_with("pnpm-workspace.yaml") || change_file::is_change_file(path)
}

#[derive(Clone, Copy)]
enum ManifestKind {
    Npm,
    Cargo,
    Python,
    Plugin,
    Galaxy,
}

/// The `package.json` fields that change what a consumer installs, or how the package resolves and loads.
const NPM_FIELDS: &[&str] = &[
    "name",
    "dependencies",
    "peerDependencies",
    "peerDependenciesMeta",
    "optionalDependencies",
    "bundleDependencies",
    "bundledDependencies",
    "bin",
    "exports",
    "imports",
    "main",
    "module",
    "types",
    "typings",
    "browser",
    "files",
    "engines",
    "type",
    "sideEffects",
    "os",
    "cpu",
];

/// Where a `Cargo.toml` holds what no consumer sees.
const CARGO_IGNORED: &[&str] = &[
    "/package/version",
    "/package/metadata",
    "/package/publish",
    "/dev-dependencies",
    "/lints",
    "/bench",
    "/test",
    "/example",
    "/workspace/package/version",
    "/workspace/metadata",
    "/workspace/lints",
    "/profile/dev",
    "/profile/test",
    "/profile/bench",
];

/// The `[tool]` tables of a `pyproject.toml` that shape the built distribution.
const PYTHON_BUILD_TOOLS: &[&str] = &["maturin", "setuptools", "setuptools-rust", "poetry", "hatch", "flit", "pdm", "uv"];

fn manifest_kind(path: &str) -> Option<ManifestKind> {
    match path.rsplit('/').next()? {
        "package.json" => Some(ManifestKind::Npm),
        "Cargo.toml" => Some(ManifestKind::Cargo),
        "pyproject.toml" => Some(ManifestKind::Python),
        "galaxy.yml" => Some(ManifestKind::Galaxy),
        "plugin.json" | "marketplace.json" if path.contains(".claude-plugin/") => Some(ManifestKind::Plugin),
        _ => None,
    }
}

impl ManifestKind {
    /// Whether an edit from `before` to `after` changes something a consumer can observe. An added, removed or unreadable manifest does.
    fn is_user_facing(self, before: Option<&str>, after: Option<&str>) -> bool {
        match (before.and_then(|text| self.consumer_view(text)), after.and_then(|text| self.consumer_view(text))) {
            (Some(before), Some(after)) => before != after,
            _ => true,
        }
    }

    /// The part of the manifest a consumer can observe.
    fn consumer_view(self, text: &str) -> Option<Value> {
        match self {
            Self::Npm => {
                let Value::Object(mut fields) = serde_json::from_str(text).ok()? else { return None };
                fields.retain(|field, _| NPM_FIELDS.contains(&field.as_str()));
                Some(Value::Object(fields))
            }
            Self::Cargo => {
                let mut manifest: Value = toml::from_str(text).ok()?;
                CARGO_IGNORED.iter().for_each(|pointer| remove(&mut manifest, pointer));
                Some(manifest)
            }
            Self::Python => {
                let mut manifest: Value = toml::from_str(text).ok()?;
                ["/project/version", "/dependency-groups", "/tool/poetry/version", "/tool/poetry/group"]
                    .iter()
                    .for_each(|pointer| remove(&mut manifest, pointer));
                if let Some(Value::Object(tools)) = manifest.get_mut("tool") {
                    tools.retain(|tool, _| PYTHON_BUILD_TOOLS.contains(&tool.as_str()));
                    if tools.is_empty() {
                        remove(&mut manifest, "/tool");
                    }
                }
                Some(manifest)
            }
            Self::Galaxy => {
                let mut manifest: Value = serde_saphyr::from_str(text).ok()?;
                remove(&mut manifest, "/version");
                Some(manifest)
            }
            Self::Plugin => {
                let mut manifest: Value = serde_json::from_str(text).ok()?;
                remove(&mut manifest, "/version");
                if let Some(Value::Array(plugins)) = manifest.get_mut("plugins") {
                    plugins.iter_mut().for_each(|plugin| remove(plugin, "/version"));
                }
                Some(manifest)
            }
        }
    }
}

/// Removes the member at a JSON pointer, together with any object that this leaves empty.
fn remove(value: &mut Value, pointer: &str) {
    let Some((parent, key)) = pointer.rsplit_once('/') else { return };
    let Some(Value::Object(members)) = value.pointer_mut(parent) else { return };
    members.remove(key);
    if members.is_empty() && !parent.is_empty() {
        remove(value, parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str) -> Change {
        Change { path: path.to_owned(), before: None, after: None }
    }

    fn accepts(rules: &UserFacing, ecosystem: Ecosystem, path: &str) -> bool {
        Filter::new(rules, ecosystem).unwrap().accepts(&change(path))
    }

    fn edit(path: &str, before: &str, after: &str) -> bool {
        let change = Change { path: path.to_owned(), before: Some(before.to_owned()), after: Some(after.to_owned()) };
        Filter::new(&UserFacing::default(), Ecosystem::Cargo).unwrap().accepts(&change)
    }

    #[test]
    fn what_ships_depends_on_the_ecosystem() {
        let rules = UserFacing::default();
        for path in [
            "README.md",
            "src/a.test.ts",
            "crates/a/tests/b.rs",
            ".github/workflows/ci.yml",
            "pnpm-lock.yaml",
            "sendforth.config.toml",
            ".sendforthrc",
            "eslint.config.js",
        ] {
            assert!(!accepts(&rules, Ecosystem::Npm, path), "{path}");
        }
        for path in ["src/a.ts", "tsconfig.json", "crates/sendforth/src/main.rs", "src/sendforth.rs", "Dockerfile"] {
            assert!(accepts(&rules, Ecosystem::Npm, path), "{path}");
        }
        assert!(accepts(&rules, Ecosystem::ClaudePlugin, "plugins/a/skills/b/SKILL.md"));
        assert!(!accepts(&rules, Ecosystem::ClaudePlugin, "plugins/a/README.md"));
        assert!(accepts(&rules, Ecosystem::Action, ".github/workflows/reusable.yml"));
    }

    #[test]
    fn include_wins_over_exclude_which_wins_over_the_defaults() {
        let rules =
            UserFacing { enabled: true, include: vec!["README.md".into()], exclude: vec!["**/*.md".into(), "src/generated/**".into()] };
        assert!(accepts(&rules, Ecosystem::Npm, "README.md"));
        assert!(!accepts(&rules, Ecosystem::Npm, "src/generated/a.ts"));
        assert!(accepts(&UserFacing { enabled: false, ..rules }, Ecosystem::Npm, "tests/a.rs"));
        assert!(Filter::new(&UserFacing { include: vec!["a[".into()], ..UserFacing::default() }, Ecosystem::Npm).is_err());
    }

    #[test]
    fn a_manifest_is_judged_by_what_changed_inside_it() {
        assert!(!edit("package.json", r#"{"version":"1.0.0","scripts":{}}"#, r#"{"version":"1.1.0","scripts":{"a":"b"}}"#));
        assert!(edit("a/package.json", r#"{"dependencies":{"a":"1"}}"#, r#"{"dependencies":{"a":"2"}}"#));
        assert!(!edit(
            "Cargo.toml",
            "[package]\nname='a'\nversion='1.0.0'",
            "[package]\nname='a'\nversion='1.1.0'\n[dev-dependencies]\nb='1'\n[workspace.package]\nversion='1'"
        ));
        assert!(edit("Cargo.toml", "[package]\nname='a'", "[package]\nname='a'\n[features]\nb=[]"));
        assert!(!edit("pyproject.toml", "[project]\nversion='1'", "[project]\nversion='2'\n[tool.ruff]\nline-length=1"));
        assert!(edit("pyproject.toml", "[project]\nname='a'", "[project]\nname='a'\ndependencies=['b']"));
        assert!(!edit("p/.claude-plugin/plugin.json", r#"{"name":"a","version":"1"}"#, r#"{"name":"a","version":"2"}"#));
        assert!(!edit("galaxy.yml", "name: a\nversion: 1.0.0", "name: a\nversion: 1.1.0"));
        assert!(edit("galaxy.yml", "name: a", "name: a\ndependencies: {b.c: '*'}"));
        assert!(edit("package.json", "not json", "{}"));
        assert!(Filter::new(&UserFacing::default(), Ecosystem::Npm).unwrap().accepts(&change("package.json")));
    }
}
