//! The list of the components in a build, in the SPDX and CycloneDX formats.

use crate::building::{directory, tool};
use crate::credentials;
use anyhow::{Context as _, Result, anyhow, bail};
use cyclonedx_bom::external_models::date_time::DateTime;
use cyclonedx_bom::external_models::normalized_string::NormalizedString;
use cyclonedx_bom::models::bom::{Bom, SpecVersion};
use cyclonedx_bom::models::component::{Classification, Component, Components};
use cyclonedx_bom::models::dependency::{Dependencies, Dependency};
use cyclonedx_bom::models::hash::{Hash, HashAlgorithm, HashValue, Hashes};
use cyclonedx_bom::models::license::{LicenseChoice, Licenses};
use cyclonedx_bom::models::metadata::Metadata;
use cyclonedx_bom::models::tool::Tools;
use sendforth_core::build::Prepared;
use sendforth_core::changelog::timestamp;
use sendforth_core::config::{BuildKind, SbomFormat};
use sendforth_core::manifest::parse;
use sendforth_core::plan::Plan;
use sendforth_core::target::compiled_targets;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Something that a build is made of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Part {
    name: String,
    version: String,
    /// The kind of registry it comes from, as package URLs write it.
    kind: &'static str,
    license: Option<String>,
    /// The digest of the package that the registry has.
    sha256: Option<String>,
    /// The parts it needs, by their places in the list.
    needs: BTreeSet<usize>,
}

/// Everything that a build is made of, and which of it the build itself needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Inventory {
    parts: Vec<Part>,
    direct: BTreeSet<usize>,
}

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<CargoPackage>,
    resolve: CargoResolve,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct CargoPackage {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    source: Option<String>,
    manifest_path: PathBuf,
    targets: Vec<CargoTarget>,
}

#[derive(Deserialize)]
struct CargoTarget {
    name: String,
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct CargoResolve {
    nodes: Vec<CargoNode>,
}

#[derive(Deserialize)]
struct CargoNode {
    id: String,
    deps: Vec<CargoDependency>,
}

#[derive(Deserialize)]
struct CargoDependency {
    pkg: String,
    dep_kinds: Vec<CargoDependencyKind>,
}

#[derive(Deserialize)]
struct CargoDependencyKind {
    kind: Option<String>,
}

#[derive(Default, Deserialize)]
struct CargoLock {
    #[serde(default)]
    package: Vec<LockedPackage>,
}

#[derive(Deserialize)]
struct LockedPackage {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

/// Writes the lists that the job is to make.
pub(crate) fn write(job: &Prepared<'_>, plan: &Plan, root: &Path, programs: &[PathBuf], output: &Path) -> Result<Vec<PathBuf>> {
    let lists = job.sboms();
    if lists.is_empty() {
        return Ok(Vec::new());
    }
    let inventory = match job.build.kind {
        BuildKind::Cargo | BuildKind::Maturin => cargo(job, &directory(job, root))?,
        BuildKind::Go => go(programs)?,
        _ => bail!("the tool of build.{} does not say what its result is made of", job.name),
    };
    let mut made = Vec::new();
    for (format, name) in lists {
        let text = match format {
            SbomFormat::Spdx => spdx(job, plan, &inventory, &name)?,
            SbomFormat::Cyclonedx => cyclonedx(job, plan, &inventory)?,
        };
        let path = output.join(name);
        std::fs::write(&path, text)?;
        made.push(path);
    }
    Ok(made)
}

/// The crates compiled into a job's programs, for its targets and features. What only runs on the machine that builds is left out.
fn cargo(job: &Prepared<'_>, directory: &Path) -> Result<Inventory> {
    let mut manifest = directory.join("Cargo.toml");
    if job.build.kind == BuildKind::Maturin {
        let text = std::fs::read_to_string(directory.join("pyproject.toml"))?;
        let project = parse("pyproject.toml", &text).map_err(anyhow::Error::msg)?;
        if let Some(path) = project.pointer("/tool/maturin/manifest-path").and_then(Value::as_str) {
            manifest = directory.join(path);
        }
    }
    let mut command = Command::new("cargo");
    command.args(["metadata", "--format-version=1", "--locked", "--manifest-path"]).arg(&manifest).current_dir(directory);
    for target in compiled_targets(&job.target.triple) {
        command.args(["--filter-platform", target]);
    }
    if !job.build.features.is_empty() {
        command.args(["--features", &job.build.features.join(",")]);
    }
    command.args(
        job.build
            .arguments
            .iter()
            .map(|argument| argument.as_str())
            .filter(|argument| matches!(*argument, "--no-default-features" | "--all-features")),
    );
    credentials::withhold(&mut command);
    let metadata: CargoMetadata =
        serde_json::from_slice(&tool(&mut command)?).context("cargo described the dependencies in an unknown way")?;
    let lock = std::fs::read_to_string(metadata.workspace_root.join("Cargo.lock")).context("Cargo.lock cannot be read")?;
    let lock: CargoLock = toml::from_str(&lock).context("Cargo.lock is not one")?;
    let programs = job.programs();
    let manifest = manifest.canonicalize()?;
    let is_root = |package: &CargoPackage| match job.build.kind {
        BuildKind::Maturin => package.manifest_path.canonicalize().is_ok_and(|path| path == manifest),
        _ => {
            let is_program =
                |target: &CargoTarget| target.kind.iter().any(|kind| kind == "bin") && programs.contains(&target.name.as_str());
            package.source.is_none() && package.targets.iter().any(is_program)
        }
    };
    let roots: Vec<&str> = metadata.packages.iter().filter(|package| is_root(package)).map(|package| package.id.as_str()).collect();
    if roots.is_empty() {
        bail!("cargo names no package that makes {}", programs.join(", "));
    }
    let nodes: BTreeMap<&str, &CargoNode> = metadata.resolve.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let needs = |id: &str| -> Vec<&str> {
        let normal = |dependency: &&CargoDependency| dependency.dep_kinds.iter().any(|kind| kind.kind.is_none());
        nodes.get(id).into_iter().flat_map(|node| &node.deps).filter(normal).map(|dependency| dependency.pkg.as_str()).collect()
    };
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    let mut pending = roots.clone();
    while let Some(id) = pending.pop() {
        if reached.insert(id) {
            pending.extend(needs(id));
        }
    }
    let packages: Vec<&CargoPackage> = metadata.packages.iter().filter(|package| reached.contains(package.id.as_str())).collect();
    let place: BTreeMap<&str, usize> = packages.iter().enumerate().map(|(index, package)| (package.id.as_str(), index)).collect();
    let parts = packages.iter().map(|package| {
        let locked = lock
            .package
            .iter()
            .find(|locked| locked.name == package.name && locked.version == package.version && locked.source == package.source);
        Part {
            name: package.name.clone(),
            version: package.version.clone(),
            kind: "cargo",
            // Cargo took a slash for "or" before it took SPDX expressions, and old crates still have it.
            license: package.license.as_ref().map(|license| license.replace(" / ", "/").replace('/', " OR ")),
            sha256: locked.and_then(|locked| locked.checksum.clone()),
            needs: needs(&package.id).into_iter().filter_map(|id| place.get(id).copied()).collect(),
        }
    });
    Ok(Inventory { parts: parts.collect(), direct: roots.iter().filter_map(|id| place.get(id).copied()).collect() })
}

/// The modules that Go wrote into the programs when it linked them.
fn go(programs: &[PathBuf]) -> Result<Inventory> {
    let mut parts: Vec<Part> = Vec::new();
    for program in programs {
        let output = tool(Command::new("go").args(["version", "-m"]).arg(program))?;
        for part in modules(&String::from_utf8(output)?) {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
    }
    // Go does not record which module needs which.
    Ok(Inventory { direct: (0..parts.len()).collect(), parts })
}

/// The modules in what `go version -m` prints.
fn modules(text: &str) -> Vec<Part> {
    let part = |name: &str, version: &str| Part { name: name.to_owned(), version: version.to_owned(), kind: "golang", ..Part::default() };
    let mut parts: Vec<Part> = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["dep", name, version, ..] => parts.push(part(name, version)),
            // What the module before it was replaced with. A replacement by a directory has no version of its own.
            ["=>", name, version, ..] if version.starts_with('v') => {
                parts.pop();
                parts.push(part(name, version));
            }
            [.., version] if !line.starts_with('\t') && version.starts_with("go") => {
                parts.push(part("stdlib", version.trim_start_matches("go")));
            }
            _ => {}
        }
    }
    parts
}

impl Part {
    /// The part's address in the form that every package manager shares, where a `+` has to be written as its code.
    fn package_url(&self) -> String {
        format!("pkg:{}/{}@{}", self.kind, self.name, self.version.replace('+', "%2B"))
    }
}

/// An SPDX document, version 2.3.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpdxDocument {
    spdx_version: &'static str,
    data_license: &'static str,
    #[serde(rename = "SPDXID")]
    id: &'static str,
    name: String,
    document_namespace: String,
    creation_info: SpdxCreation,
    packages: Vec<SpdxPackage>,
    relationships: Vec<SpdxRelationship>,
}

#[derive(Serialize)]
struct SpdxCreation {
    created: String,
    creators: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpdxPackage {
    #[serde(rename = "SPDXID")]
    id: String,
    name: String,
    version_info: String,
    download_location: String,
    files_analyzed: bool,
    license_concluded: &'static str,
    license_declared: String,
    copyright_text: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checksums: Vec<SpdxChecksum>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    external_refs: Vec<SpdxReference>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpdxChecksum {
    algorithm: &'static str,
    checksum_value: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpdxReference {
    reference_category: &'static str,
    reference_type: &'static str,
    reference_locator: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpdxRelationship {
    spdx_element_id: String,
    relationship_type: &'static str,
    related_spdx_element: String,
}

/// What a field holds when nobody has said anything about it.
const UNKNOWN: &str = "NOASSERTION";

fn spdx(job: &Prepared<'_>, plan: &Plan, inventory: &Inventory, file: &str) -> Result<Vec<u8>> {
    const BUILD: &str = "SPDXRef-Build";
    let page = plan.url.clone().unwrap_or_else(|| format!("https://spdx.org/spdxdocs/{}", plan.repository));
    let id = |index: usize| format!("SPDXRef-Package-{index}");
    let package = |id: String, name: &str, version: &str, license: Option<&String>| SpdxPackage {
        id,
        name: name.to_owned(),
        version_info: version.to_owned(),
        download_location: UNKNOWN.to_owned(),
        files_analyzed: false,
        license_concluded: UNKNOWN,
        license_declared: license.cloned().unwrap_or_else(|| UNKNOWN.to_owned()),
        copyright_text: UNKNOWN,
        checksums: Vec::new(),
        external_refs: Vec::new(),
    };
    let relation = |from: &str, kind, to: String| SpdxRelationship {
        spdx_element_id: from.to_owned(),
        relationship_type: kind,
        related_spdx_element: to,
    };
    let release = job.release;
    let mut packages = vec![package(BUILD.to_owned(), job.name, &release.version.to_string(), release.package.license.as_ref())];
    let mut relationships = vec![relation("SPDXRef-DOCUMENT", "DESCRIBES", BUILD.to_owned())];
    relationships.extend(inventory.direct.iter().map(|index| relation(BUILD, "DEPENDS_ON", id(*index))));
    for (index, part) in inventory.parts.iter().enumerate() {
        let mut entry = package(id(index), &part.name, &part.version, part.license.as_ref());
        entry.checksums.extend(part.sha256.clone().map(|checksum_value| SpdxChecksum { algorithm: "SHA256", checksum_value }));
        entry.external_refs.push(SpdxReference {
            reference_category: "PACKAGE-MANAGER",
            reference_type: "purl",
            reference_locator: part.package_url(),
        });
        packages.push(entry);
        relationships.extend(part.needs.iter().map(|other| relation(&id(index), "DEPENDS_ON", id(*other))));
    }
    let document = SpdxDocument {
        spdx_version: "SPDX-2.3",
        data_license: "CC0-1.0",
        id: "SPDXRef-DOCUMENT",
        name: job.stem.clone(),
        document_namespace: format!("{page}/releases/download/{}/{file}", release.tag),
        creation_info: SpdxCreation {
            created: timestamp(plan.time),
            creators: vec![format!("Tool: sendforth-{}", env!("CARGO_PKG_VERSION"))],
        },
        packages,
        relationships,
    };
    Ok(serde_json::to_vec_pretty(&document)?)
}

fn cyclonedx(job: &Prepared<'_>, plan: &Plan, inventory: &Inventory) -> Result<Vec<u8>> {
    let release = job.release;
    let licenses = |license: Option<&String>| license.map(|license| Licenses(vec![LicenseChoice::expression(license)]));
    let version = release.version.to_string();
    let reference = |index: usize| -> Result<String> {
        Ok(inventory.parts.get(index).context("a component needs one that is not in the list")?.package_url())
    };
    let mut root = Component::new(Classification::Application, job.name, &version, Some(job.stem.clone()));
    root.licenses = licenses(release.package.license.as_ref());
    root.description = release.package.description.as_deref().map(NormalizedString::new);
    let tool = Component::new(Classification::Application, "sendforth", env!("CARGO_PKG_VERSION"), None);
    let mut components = Vec::new();
    let every = |needs: &BTreeSet<usize>| needs.iter().map(|index| reference(*index)).collect::<Result<Vec<_>>>();
    let mut dependencies =
        vec![Dependency { dependency_ref: job.stem.clone(), dependencies: every(&inventory.direct)?, provides: Vec::new() }];
    for (index, part) in inventory.parts.iter().enumerate() {
        let mut component = Component::new(Classification::Library, &part.name, &part.version, Some(reference(index)?));
        component.purl = part.package_url().parse().ok();
        component.licenses = licenses(part.license.as_ref());
        component.hashes = part.sha256.clone().map(|digest| Hashes(vec![Hash { alg: HashAlgorithm::SHA_256, content: HashValue(digest) }]));
        components.push(component);
        dependencies.push(Dependency { dependency_ref: reference(index)?, dependencies: every(&part.needs)?, provides: Vec::new() });
    }
    let time = DateTime::try_from(timestamp(plan.time)).map_err(|error| anyhow!("the time of the plan is not one: {error}"))?;
    let bom = Bom {
        // Two builds of one commit are the same, and a random serial number would make them differ.
        serial_number: None,
        metadata: Some(Metadata {
            timestamp: Some(time),
            tools: Some(Tools::Object { services: None, components: Some(Components(vec![tool])) }),
            component: Some(root),
            ..Metadata::default()
        }),
        components: Some(Components(components)),
        dependencies: Some(Dependencies(dependencies)),
        ..Bom::default()
    };
    let mut text = Vec::new();
    bom.output_as_json(&mut text, SpecVersion::V1_6).map_err(|error| anyhow!("the list of components cannot be written: {error}"))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modules_of_a_go_program_are_read_with_their_replacements() {
        let text = "demo: go1.26.4\n\tpath\texample.com/demo\n\tmod\texample.com/demo\t(devel)\t\n\tdep\texample.com/a\tv1.0.0\th1:x=\n\tdep\texample.com/b\tv1.0.0\n\t=>\texample.com/c\tv1.2.0\th1:y=\n\tdep\texample.com/d\tv1.0.0\n\t=>\t./d\t(devel)\t\n\tbuild\t-compiler=gc\n";
        let found: Vec<(String, String)> = modules(text).into_iter().map(|part| (part.name, part.version)).collect();
        let expected = [("stdlib", "1.26.4"), ("example.com/a", "v1.0.0"), ("example.com/c", "v1.2.0"), ("example.com/d", "v1.0.0")];
        assert_eq!(found, expected.map(|(name, version)| (name.to_owned(), version.to_owned())));
        assert_eq!(modules(text)[1].package_url(), "pkg:golang/example.com/a@v1.0.0");
    }
}
