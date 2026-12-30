//! Checks the public API of Rust library crates against their last released commit with `cargo-semver-checks`.

use crate::git::Git;
use anyhow::{Context as _, Result, bail};
use sendforth_core::channel;
use sendforth_core::config::{Config, Ecosystem, PackageSettings};
use sendforth_core::packages::Package;
use sendforth_core::plan::{self, Repository, SemverBreaking};
use std::path::Path;
use std::process::Command;

/// Runs `cargo-semver-checks` for every enabled Rust library crate that has a previous release before `HEAD`, and records breaking changes on `repository.semver_breaking`.
///
/// # Errors
///
/// Fails when `cargo-semver-checks` is missing or cannot spawn, when it exits with a status other than 0 or 1, or when package metadata cannot be read.
pub(crate) fn check(git: &Git, repository: &mut Repository, config: &Config) -> Result<()> {
    repository.semver_breaking.clear();
    if !channel::is_listed(repository, config)? {
        return Ok(());
    }
    let last = plan::last_releases(repository, config)?;
    for (package, previous) in last {
        if package.ecosystem != Ecosystem::Cargo {
            continue;
        }
        let overrides = package_settings(config, &package).and_then(|settings| settings.semver_check.as_ref());
        let enabled = overrides.and_then(|settings| settings.enabled).unwrap_or(config.semver_check.enabled);
        if !enabled || !is_library_crate(repository, &package)? {
            continue;
        }
        let Some(previous) = previous else { continue };
        if previous.commit == repository.head {
            continue;
        }
        let Some(manifest_rel) = package.manifest.as_deref() else { continue };
        let features = overrides.and_then(|settings| settings.features.as_deref()).unwrap_or(&config.semver_check.features);
        let report = check_package(git.directory(), &package, manifest_rel, &previous.commit, features)?;
        if let Some(report) = report {
            repository.semver_breaking.push(SemverBreaking { package: package.id, report });
        }
    }
    Ok(())
}

/// Finds the configuration overrides for `package`, if any.
fn package_settings<'a>(config: &'a Config, package: &Package) -> Option<&'a PackageSettings> {
    let prefixed = format!("{}:{}", package.ecosystem.as_str(), package.name);
    let compatible = |settings: &&PackageSettings| settings.ecosystem.is_none_or(|ecosystem| ecosystem == package.ecosystem);
    config
        .packages
        .get(&package.id)
        .or_else(|| config.packages.get(&prefixed))
        .or_else(|| config.packages.get(&package.name).filter(compatible))
}

/// Whether `package` exposes a Rust library target (`lib`, `rlib` or `dylib`).
fn is_library_crate(repository: &Repository, package: &Package) -> Result<bool> {
    let Some(manifest_rel) = package.manifest.as_deref() else { return Ok(false) };
    let Some(text) = repository.files.get(manifest_rel).and_then(Option::as_deref) else {
        return Ok(false);
    };
    let manifest: toml::Value = toml::from_str(text).with_context(|| format!("{manifest_rel} cannot be read as TOML"))?;
    if let Some(lib) = manifest.get("lib").and_then(toml::Value::as_table) {
        let Some(types) = lib.get("crate-type").and_then(toml::Value::as_array) else { return Ok(true) };
        return Ok(types.iter().filter_map(toml::Value::as_str).any(|kind| matches!(kind, "lib" | "rlib" | "dylib")));
    }
    let lib_rs = if package.directory.is_empty() { "src/lib.rs".to_owned() } else { format!("{}/src/lib.rs", package.directory) };
    Ok(repository.files.contains_key(&lib_rs))
}

/// Builds the feature-selection arguments for one `cargo-semver-checks` invocation.
fn feature_arguments(features: &[String]) -> Vec<String> {
    let has_default = features.iter().any(|feature| feature == "default");
    let others: Vec<&str> = features.iter().filter(|feature| feature.as_str() != "default").map(String::as_str).collect();
    let mut arguments = Vec::new();
    if has_default {
        arguments.push("--default-features".to_owned());
    } else {
        arguments.push("--no-default-features".to_owned());
    }
    if !others.is_empty() {
        arguments.push("--features".to_owned());
        arguments.push(others.join(","));
    }
    arguments
}

/// Runs `cargo-semver-checks` once per configured feature set (or once with no extra feature flags when `features` is empty).
fn check_package(
    directory: &Path,
    package: &Package,
    manifest_rel: &str,
    baseline_rev: &str,
    features: &[Vec<String>],
) -> Result<Option<String>> {
    let manifest_path = directory.join(manifest_rel);
    if features.is_empty() {
        return run_once(directory, package, &manifest_path, baseline_rev, &[]);
    }
    let multiple = features.len() > 1;
    let mut reports = Vec::new();
    for set in features {
        let extra = feature_arguments(set);
        if let Some(body) = run_once(directory, package, &manifest_path, baseline_rev, &extra)? {
            if multiple {
                let label = if set.is_empty() { "(none)".to_owned() } else { set.join(", ") };
                reports.push(format!("Features: {label}\n\n{body}"));
            } else {
                reports.push(body);
            }
        }
    }
    Ok((!reports.is_empty()).then(|| reports.join("\n\n")))
}

/// Resolves `cargo-semver-checks` on `PATH`, accepting `.exe`, `.cmd` and `.bat` on Windows.
fn command_program() -> std::ffi::OsString {
    #[cfg(windows)]
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            for name in ["cargo-semver-checks.exe", "cargo-semver-checks.cmd", "cargo-semver-checks.bat"] {
                let candidate = directory.join(name);
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
    }
    std::ffi::OsString::from("cargo-semver-checks")
}

/// Invokes `cargo-semver-checks check-release` once and returns `Some(report)` when exit code is 1, `None` when exit code is 0, and an error otherwise.
fn run_once(directory: &Path, package: &Package, manifest_path: &Path, baseline_rev: &str, extra: &[String]) -> Result<Option<String>> {
    let mut command = Command::new(command_program());
    command
        .current_dir(directory)
        .args(["check-release", "--manifest-path"])
        .arg(manifest_path)
        .args(["--package", &package.published_name, "--baseline-rev", baseline_rev])
        .args(extra);
    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!(
                "`cargo-semver-checks` was not found on PATH; install it or disable `semver_check.enabled` for `{}`",
                package.id
            )
        } else {
            anyhow::Error::new(error).context(format!("cannot run `cargo-semver-checks` for `{}`", package.id))
        }
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    match output.status.code() {
        Some(0) => Ok(None),
        Some(1) => {
            let body = match (stdout.is_empty(), stderr.is_empty()) {
                (false, false) => format!("{stdout}\n\n{stderr}"),
                (false, true) => stdout,
                (true, false) => stderr,
                (true, true) => "cargo-semver-checks reported breaking changes without details.".to_owned(),
            };
            Ok(Some(body))
        }
        _ => {
            let details = if stderr.is_empty() { stdout } else { stderr };
            if details.is_empty() {
                bail!("`cargo-semver-checks` failed for `{}` ({})", package.id, output.status);
            }
            bail!("`cargo-semver-checks` failed for `{}` ({}): {details}", package.id, output.status);
        }
    }
}
