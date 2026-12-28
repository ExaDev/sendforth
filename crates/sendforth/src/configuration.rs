//! Finds and loads the configuration, in every format and from every place it can be.

use crate::git::Git;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use sendforth_core::config::{self, Config, DATA_EXTENSIONS, Preset, RepositoryPreset, SCRIPT_EXTENSIONS};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// The manifests that may hold the configuration, tried before any other file, with the tables it may be in.
const MANIFESTS: &[(&str, &[&str])] = &[
    ("package.json", &["/sendforth"]),
    ("pyproject.toml", &["/tool/sendforth"]),
    ("Cargo.toml", &["/workspace/metadata/sendforth", "/package/metadata/sendforth"]),
];

/// Where to take the configuration from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// The first file that the search finds.
    #[default]
    Search,
    /// This file, relative to the current directory.
    File(PathBuf),
    /// This text, in JSON, with or without comments, or in YAML.
    Text(String),
}

/// A configuration and where it came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    /// The configuration, with everything it extends merged in.
    pub config: Config,
    /// The file it was found in, relative to the repository's root, or `standard input`. Absent when there is none.
    pub file: Option<String>,
    /// The files that also hold a configuration and were not used.
    pub ignored: Vec<String>,
}

/// Loads the configuration of the repository at `root`.
///
/// # Errors
///
/// Fails when a file does not parse, has an unknown key, or extends something that cannot be read.
pub fn load(root: &Path, source: &Source) -> Result<Loaded> {
    let (value, file, ignored) = match source {
        Source::Search => {
            let mut found = search(root)?.into_iter();
            let Some((file, value)) = found.next() else { return Ok(Loaded::default()) };
            (value, Some(file), found.map(|(file, _)| file).collect())
        }
        Source::File(path) => {
            let value = read(path)?.with_context(|| format!("{} is empty or holds no configuration", path.display()))?;
            (value, Some(path.display().to_string()), Vec::new())
        }
        Source::Text(text) => (parse_plain(text).context("the configuration given as text")?, None, Vec::new()),
    };
    let directory = match source {
        Source::File(path) => path.parent().map(Path::to_owned),
        _ => file.as_deref().and_then(|file| Some(root.join(file).parent()?.to_owned())),
    };
    let origin = Origin::Directory(directory.unwrap_or_else(|| root.to_owned()));
    let name = file.clone().unwrap_or_else(|| "the configuration".to_owned());
    let merged = extend(value, &origin, &mut Vec::new()).with_context(|| name.clone())?;
    // Serde would read a list as the settings in the order they are declared.
    ensure!(merged.is_object(), "{name} must be a table of settings");
    let config = serde_path_to_error::deserialize(merged).map_err(|error| anyhow!("{name}: {}: {}", error.path(), error.inner()))?;
    let file = if matches!(source, Source::Text(_)) { Some("standard input".to_owned()) } else { file };
    Ok(Loaded { config, file, ignored })
}

/// Every place under `root` that holds a configuration, in the order of precedence, with what it holds. Only the first is parsed as a script, because evaluating one runs it.
fn search(root: &Path) -> Result<Vec<(String, Value)>> {
    let mut found: Vec<(String, Value)> = Vec::new();
    let names = MANIFESTS.iter().map(|(name, _)| (*name).to_owned()).chain(config::file_names());
    for name in names.filter(|name| root.join(name).is_file()) {
        let evaluated = found.is_empty() || !is_script(Path::new(&name));
        let value = if evaluated { read(&root.join(&name))? } else { Some(Value::Null) };
        found.extend(value.map(|value| (name, value)));
    }
    Ok(found)
}

fn extension(path: &Path) -> Option<&str> {
    path.extension().and_then(|extension| extension.to_str())
}

fn is_script(path: &Path) -> bool {
    extension(path).is_some_and(|extension| SCRIPT_EXTENSIONS.contains(&extension))
}

/// What the file at `path` configures, or `None` when it is empty or is a manifest without a `sendforth` table.
fn read(path: &Path) -> Result<Option<Value>> {
    if is_script(path) {
        return evaluate(path).map(Some);
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("{} cannot be read", path.display()))?;
    parse(path, &text).with_context(|| path.display().to_string())
}

/// Reads `text` in the format that the name of `path` calls for.
fn parse(path: &Path, text: &str) -> Result<Option<Value>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value: Value = match extension(path) {
        Some("toml") => toml::from_str(text)?,
        Some("json" | "jsonc") => jsonc_parser::parse_to_serde_value(text, &jsonc_parser::ParseOptions::default())?,
        Some("yaml" | "yml") | None => serde_saphyr::from_str(text)?,
        Some(other) => {
            bail!("a configuration cannot be a .{other} file; use one of {}", [DATA_EXTENSIONS, SCRIPT_EXTENSIONS].concat().join(", "))
        }
    };
    let tables = MANIFESTS.iter().find(|(name, _)| path.file_name().is_some_and(|file| file == *name)).map(|(_, tables)| tables);
    let value = match tables {
        Some(tables) => {
            let table: Option<&Value> = tables.iter().find_map(|table| value.pointer(table));
            table.cloned().unwrap_or(Value::Null)
        }
        None => value,
    };
    Ok(Some(value).filter(|value| !value.is_null()))
}

pub(crate) fn parse_plain(text: &str) -> Result<Value> {
    if let Ok(value) = jsonc_parser::parse_to_serde_value::<Value>(text, &jsonc_parser::ParseOptions::default()) {
        return Ok(value);
    }
    Ok(serde_saphyr::from_str(text)?)
}

/// Printed before the configuration, so that whatever the script itself prints is not taken for it.
const MARKER: &str = "sendforth-configuration:";

/// Runs a script with the repository's own runtime and returns what it exports by default. The three runtimes accept the same line of JavaScript.
pub(crate) fn evaluate(path: &Path) -> Result<Value> {
    let path = std::path::absolute(path)?;
    let line = format!(
        "const m = await import((await import('node:url')).pathToFileURL(process.argv.at(-1)).href); let c = m.default; if (typeof c === 'function') c = await c(); console.log('\\n{MARKER}' + JSON.stringify(c ?? null));"
    );
    let runtimes: [(&str, &[&str]); 3] =
        [("node", &["--input-type=module", "--eval"]), ("deno", &["eval", "--ext=js"]), ("bun", &["--eval"])];
    for (runtime, arguments) in runtimes {
        let mut command = Command::new(runtime);
        command
            .args(arguments)
            .arg(&line)
            .arg(&path)
            .current_dir(path.parent().unwrap_or(&path))
            .stdin(Stdio::null())
            .stderr(Stdio::inherit());
        let output = match command.output() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            output => output.with_context(|| format!("{runtime} could not be started"))?,
        };
        ensure!(output.status.success(), "{runtime} could not evaluate {}; Node reads TypeScript from version 22.18", path.display());
        let printed = String::from_utf8(output.stdout).context("the script printed text that is not UTF-8")?;
        let (_, value) = printed.rsplit_once(MARKER).context("the script ended before its configuration was read")?;
        let value: Value = serde_json::from_str(value.trim_end())?;
        ensure!(value.is_object(), "{} must export an object, or a function that returns one, by default", path.display());
        return Ok(value);
    }
    bail!("{} needs Node 22.18 or later, Deno or Bun on the PATH", path.display())
}

/// Where the files named in `extends` are.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
    Directory(PathBuf),
    Repository { repository: String, commit: String, directory: PathBuf },
}

/// Merges everything `value` extends beneath it. `open` holds the presets being read, to find one that extends itself.
fn extend(value: Value, origin: &Origin, open: &mut Vec<String>) -> Result<Value> {
    let Value::Object(mut fields) = value else { bail!("a configuration must be a table of settings") };
    let presets: Vec<Preset> = fields.remove("extends").map(serde_json::from_value).transpose().context("extends")?.unwrap_or_default();
    let mut merged = Value::Object(Map::new());
    for preset in presets {
        let (name, value, origin) = match (&preset, origin) {
            (Preset::File(file), Origin::Directory(directory)) => {
                let path = directory.join(file);
                (path.display().to_string(), read(&path)?, Origin::Directory(path.parent().unwrap_or(directory).to_owned()))
            }
            (Preset::File(file), Origin::Repository { repository, commit, directory }) => fetch(repository, commit, &directory.join(file))?,
            (Preset::Repository(RepositoryPreset { repository, commit, path }), _) => fetch(repository, commit, Path::new(path))?,
        };
        ensure!(!open.contains(&name), "{name} extends itself through {}", open.join(", "));
        open.push(name.clone());
        let value = extend(value.with_context(|| format!("{name} holds no configuration"))?, &origin, open).with_context(|| name)?;
        open.pop();
        merged = config::merge(merged, value);
    }
    Ok(config::merge(merged, Value::Object(fields)))
}

/// Reads a data file at one commit of another repository. A script there is refused, because it would run code that this repository does not hold.
fn fetch(repository: &str, commit: &str, path: &Path) -> Result<(String, Option<Value>, Origin)> {
    ensure!(
        matches!(commit.len(), 40 | 64) && commit.chars().all(|digit| digit.is_ascii_hexdigit()),
        "`{commit}` is not a full commit id, which a preset from another repository needs"
    );
    ensure!(!is_script(path), "{} is a script; a preset from another repository must be a data file", path.display());
    let path = normalise(path)?;
    let url = if repository.contains(':') || repository.starts_with(['/', '.']) {
        repository.to_owned()
    } else {
        format!("https://github.com/{repository}.git")
    };
    let directory = tempfile::tempdir()?;
    let run = |arguments: Vec<OsString>| Git::bare(directory.path()).run(arguments, &[]);
    run(vec!["init".into(), "--quiet".into(), "--bare".into()])?;
    run(["fetch", "--quiet", "--depth=1", "--no-tags", "--end-of-options", &url, commit].map(OsString::from).to_vec())?;
    let object = format!("{commit}:{}", path.to_string_lossy().replace('\\', "/"));
    let text = String::from_utf8(run(vec!["show".into(), "--end-of-options".into(), object.into()])?)?;
    let name = format!("{repository}@{commit}:{}", path.display());
    let origin = Origin::Repository {
        repository: repository.to_owned(),
        commit: commit.to_owned(),
        directory: path.parent().unwrap_or(Path::new("")).to_owned(),
    };
    Ok((name.clone(), parse(&path, &text).with_context(|| name)?, origin))
}

/// Removes `.` and `..` from a path inside a repository.
fn normalise(path: &Path) -> Result<PathBuf> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => normal.push(name),
            Component::CurDir => {}
            Component::ParentDir if normal.pop() => {}
            _ => bail!("{} leads out of its repository", path.display()),
        }
    }
    Ok(normal)
}

/// The JSON Schema of a type, in the draft that editors know best.
#[must_use]
pub fn schema_of<T: JsonSchema>() -> Value {
    SchemaSettings::draft07().into_generator().into_root_schema_for::<T>().to_value()
}

/// The JSON Schema of a configuration file.
#[must_use]
pub fn schema() -> Value {
    schema_of::<Config>()
}
