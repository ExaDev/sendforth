//! What would stop the installers, the lists of components, the signatures and the images of a release, found before anything is made.

use crate::config::{ArchiveFormat, Build, BuildKind, BuildTarget, ForgeKind, MacFormat, MacSignature, Makes};
use crate::image::{PreparedImage, targets};
use crate::install::{self, InstallScript};
use crate::manifest::Files;
use crate::plan::Plan;
use crate::publishable::Obstacle;
use crate::target::{Os, Target};
use crate::wix;
use std::collections::BTreeMap;

/// Why the files and images of `plan` could not be made, each with the setting that has the problem.
#[must_use]
pub fn obstacles(files: &Files, plan: &Plan) -> Vec<Obstacle> {
    let mut found = Vec::new();
    for (name, build) in &plan.config.build {
        let place = format!("build.{name}");
        found.extend(installers(name, build).into_iter().map(|problem| Obstacle { file: place.clone(), problem }));
        let msi = build.windows.as_ref().is_some_and(|windows| windows.msi.is_some());
        let ids: Vec<(&str, &str)> = plan.packages().collect();
        let package = crate::build::package_of(name, build, &ids).ok();
        let release = plan.releases.iter().find(|release| Some(&release.package.id) == package.as_ref());
        if let Some(release) = release.filter(|release| msi && !wix::holds(&release.version)) {
            let problem = format!("Windows Installer cannot hold the version {}: its numbers end at 255.255.65535", release.version);
            found.push(Obstacle { file: place.clone(), problem });
        }
        let macos_jpackage = build.kind == BuildKind::Jpackage
            && build.targets.iter().any(|entry| Target::parse(entry.triple()).is_ok_and(|target| target.os == Os::Macos));
        if let Some(release) = release.filter(|release| macos_jpackage && release.version.major == 0) {
            let problem = format!("jpackage on macOS cannot hold the version {}: its first number must be at least 1", release.version);
            found.push(Obstacle { file: place.clone(), problem });
        }
        if build.install_scripts.is_some() && !plan.has_release_pages() {
            let problem = "`install_scripts` are files of a release page, and this repository has none".to_owned();
            found.push(Obstacle { file: place.clone(), problem });
        }
        // A hook can make files that are not in the repository.
        if plan.config.hooks.prepared.is_empty() {
            let missing = named(build).into_iter().filter(|path| !files.contains_key(*path));
            found.extend(missing.map(|path| Obstacle { file: place.clone(), problem: format!("{path} is not in the repository") }));
        }
    }
    let mut scripts: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    // One that has no name is found with its build.
    let written = InstallScript::all(plan).unwrap_or_default();
    for script in &written {
        if let Some(other) = scripts.insert((script.tag, script.file.as_str()), script.build) {
            let problem =
                format!("the build `{other}` has an install script called `{}` too; set `install_scripts.name` of one", script.file);
            found.push(Obstacle { file: format!("build.{}", script.build), problem });
        }
    }
    for (name, image) in &plan.config.images {
        let place = format!("images.{name}");
        if let Some(build) = plan.config.build.get(image.build.as_deref().unwrap_or(name))
            && let Err(error) = targets(name, image, build)
        {
            found.push(Obstacle { file: place.clone(), problem: error.to_string() });
            continue;
        }
        if image.names.is_empty() || image.tags.is_empty() {
            found.push(Obstacle { file: place.clone(), problem: "it needs at least one name and one tag".to_owned() });
        }
        if image.dockerfile.is_none() && !image.arguments.is_empty() {
            found.push(Obstacle { file: place.clone(), problem: "`arguments` are for your own `dockerfile`, and it has none".to_owned() });
        }
        if plan.config.hooks.prepared.is_empty() {
            let named = image.dockerfile.iter().chain(image.files.iter().map(|file| &file.source));
            let missing = named.filter(|path| !files.contains_key(*path));
            found.extend(missing.map(|path| Obstacle { file: place.clone(), problem: format!("{path} is not in the repository") }));
        }
    }
    let rendered = PreparedImage::all(plan).and_then(|images| {
        images.iter().try_for_each(|image| {
            image.names()?;
            image.tags()?;
            image.labels()?;
            image.render_all(&image.image.environment)?;
            image.render_all(&image.image.arguments).map(|_| ())
        })
    });
    if let Err(error) = rendered.map_err(|error| error.to_string())
        && !found.iter().any(|obstacle| obstacle.problem == error)
    {
        found.push(Obstacle { file: "images".to_owned(), problem: error });
    }
    let sign = &plan.config.sign;
    if sign.sigstore.as_ref().is_some_and(|sigstore| sigstore.key.is_none() && !sigstore.log) {
        let problem = "a signature without a key is worth nothing without the log, which proves when it was made".to_owned();
        found.push(Obstacle { file: "sign.sigstore".to_owned(), problem });
    }
    if sign.attestations && plan.forge != ForgeKind::Github {
        let problem = "only GitHub keeps statements of where files were built; `sign.sigstore` works with any forge".to_owned();
        found.push(Obstacle { file: "sign.attestations".to_owned(), problem });
    }
    if sign.services.as_ref().is_some_and(|services| services.rekor.is_none() && services.timestamp.is_none()) {
        let problem = "it needs `rekor` or `timestamp`, or nothing proves when a signature was made".to_owned();
        found.push(Obstacle { file: "sign.services".to_owned(), problem });
    }
    found
}

/// The runner of a target, and whether GitHub's name for it says that it has another system than `os`.
fn elsewhere(entry: &BuildTarget, os: Os) -> Option<&str> {
    let BuildTarget::Detailed(detailed) = entry else { return None };
    let own = match os {
        Os::Macos => "macos-",
        Os::Linux => "ubuntu-",
        Os::Windows => "windows-",
    };
    let runner = detailed.runner.as_deref()?;
    (!runner.starts_with(own) && ["macos-", "ubuntu-", "windows-"].iter().any(|system| runner.starts_with(system))).then_some(runner)
}

/// What is wrong with the installers and lists of one build.
#[must_use]
pub fn installers(name: &str, build: &Build) -> Vec<String> {
    let mut problems = Vec::new();
    let on = |os: Os| {
        build.targets.iter().filter(move |entry| Target::parse(entry.triple()).is_ok_and(|target| target.os == os)).collect::<Vec<_>>()
    };
    let compiled = build.makes() == Makes::Programs;
    if !compiled && (build.macos.is_some() || build.windows.is_some()) {
        problems.push("installers hold the binaries that a build compiles, and one of this kind makes none".to_owned());
    }
    if !build.lists_components() && !build.sbom.is_empty() {
        problems.push("`sbom` needs a build of the kind `cargo`, `go` or `maturin`, whose tool says what the result is made of".to_owned());
    }
    if let Some(macos) = &build.macos {
        if macos.formats.contains(&MacFormat::Pkg) && macos.identifier.is_none() {
            problems.push("a `pkg` needs `macos.identifier`, such as `com.example.demo`".to_owned());
        }
        if !macos.install_location.starts_with('/') {
            problems.push(format!("`macos.install_location` is `{}`, which does not start with /", macos.install_location));
        }
        if macos.notarise && macos.signature != MacSignature::DeveloperId {
            problems.push("Apple notarises only what is signed; set `macos.signature` to `developer-id`".to_owned());
        }
        if macos.signature == MacSignature::None && !macos.entitlements.is_empty() {
            problems.push("entitlements are part of a signature; set `macos.signature` to `ad-hoc` or `developer-id`".to_owned());
        }
        let shared = if build.binaries.is_empty() { vec![name] } else { build.binaries.iter().map(String::as_str).collect() };
        let own = build.targets.iter().flat_map(BuildTarget::binaries).map(String::as_str);
        let binaries: Vec<&str> = shared.into_iter().chain(own).collect();
        for other in macos.entitlements.keys().filter(|binary| !binaries.contains(&binary.as_str())) {
            problems.push(format!("`macos.entitlements` names `{other}`, which this build does not make"));
        }
        if let Some(runner) = on(Os::Macos).into_iter().find_map(|entry| elsewhere(entry, Os::Macos)) {
            problems.push(format!("Apple's tools make and sign the macOS files, and {runner} does not have them; use a macOS runner"));
        }
    }
    if let Some(scripts) = &build.install_scripts {
        if !compiled || build.archive.format == Some(ArchiveFormat::None) {
            problems.push("`install_scripts` unpack an archive of programs, and this build makes none".to_owned());
        }
        if let Err(error) = install::names(name, scripts) {
            problems.push(error.to_string());
        }
        let variable = install::variable(name, scripts);
        if variable.starts_with(|first: char| first.is_ascii_digit())
            || variable.is_empty()
            || variable.contains(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        {
            problems.push(format!("`install_scripts.variable` is `{variable}`, which is not the name of a variable"));
        }
    }
    if build.windows.as_ref().is_some_and(|windows| windows.msi.is_some())
        && let Some(runner) = on(Os::Windows).into_iter().find_map(|entry| elsewhere(entry, Os::Windows))
    {
        problems.push(format!("the WiX Toolset makes the installer, and {runner} cannot run it; use a Windows runner"));
    }
    problems
}

/// The files of the repository that the installers of a build need.
fn named(build: &Build) -> Vec<&str> {
    let mut paths: Vec<&str> = Vec::new();
    if let Some(macos) = &build.macos {
        paths.extend(macos.files.iter().map(|file| file.source.as_str()));
        paths.extend(macos.entitlements.values().map(String::as_str));
        paths.extend([&macos.pre_install, &macos.post_install].into_iter().flatten().map(String::as_str));
    }
    if let Some(msi) = build.windows.as_ref().and_then(|windows| windows.msi.as_ref()) {
        paths.extend(msi.files.iter().chain(&msi.source).map(String::as_str));
    }
    paths
}
