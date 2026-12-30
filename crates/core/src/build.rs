//! What the builds of a plan are and what their files are called.

use crate::config::{
    ArchiveFormat, Build, BuildKind, Checksums, Config, Ecosystem, ForgeKind, JvmPackage, LinuxFormat, Listing, MacFormat, Makes,
    PackageSettings, SbomFormat,
};
use crate::pattern::UnknownPlaceholder;
use crate::plan::{Plan, Release, Unpublished};
use crate::plugin::PluginStep;
use crate::tap::sdkman_platforms;
use crate::target::{Arch, Os, Target, UnknownTarget};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One build for one platform, which one CI job runs.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Job {
    /// The build's name in the configuration.
    pub build: String,
    /// The Rust target triple.
    pub target: String,
    /// The label of the CI runner.
    pub runner: String,
    /// The commit to build, when it is not the planned one because the version was tagged before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// What a job made, where only the tool or a plugin itself names its files. `build` writes one beside the files, `upload` attaches it to the draft, and `finalise` checks the draft against it and takes it away.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The tag of the release that the files belong to.
    pub tag: String,
    /// The names of the files.
    pub files: Vec<String>,
}

/// The file of a release that lists the checksum of every other one.
pub const CHECKSUMS: &str = "SHA256SUMS";

/// How the name of every [`Record`] ends.
pub const RECORD: &str = ".files.json";

/// Why a build cannot be planned.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// A target is not known.
    #[error("build.{build}: {source}")]
    Target {
        /// The build.
        build: String,
        /// The reason.
        source: UnknownTarget,
    },
    /// A name holds an unknown placeholder.
    #[error("build.{build}: {source}")]
    Name {
        /// The build.
        build: String,
        /// The reason.
        source: UnknownPlaceholder,
    },
    /// The forge has no runner of a known name for a target.
    #[error(
        "build.{build}: the CI service of this forge has no runner of a known name for `{target}`; write the target as `{{ target = \"{target}\", runner = \"<label>\" }}`"
    )]
    Runner {
        /// The build.
        build: String,
        /// The target.
        target: String,
    },
    /// Nothing says which package a build belongs to.
    #[error("build.{build} belongs to no package: set its `package` to one of {packages}")]
    Package {
        /// The build.
        build: String,
        /// The packages there are.
        packages: String,
    },
    /// The configuration has no build of this name.
    #[error("there is no build named `{0}`")]
    Unknown(String),
}

/// The id of the package that `name` builds, out of the packages `ids` by id and name.
///
/// # Errors
///
/// Fails when the build names no package and none has its name, unless there is only one.
pub fn package_of(name: &str, build: &Build, ids: &[(&str, &str)]) -> Result<String, BuildError> {
    let wanted = build.package.as_deref().unwrap_or(name);
    let found = ids.iter().find(|(id, _)| *id == wanted).or_else(|| ids.iter().find(|(_, known)| *known == wanted));
    match (found, ids) {
        (Some((id, _)), _) => Ok((*id).to_owned()),
        (None, [(id, _)]) if build.package.is_none() => Ok((*id).to_owned()),
        _ => Err(BuildError::Package { build: name.to_owned(), packages: ids.iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ") }),
    }
}

/// The id of the package that the build `name` makes wheels for, if it makes any.
fn wheels_for(config: &Config, name: &str, build: &Build, ids: &[(&str, &str)]) -> Result<Option<String>, BuildError> {
    if build.kind == BuildKind::Maturin {
        return package_of(name, build, ids).map(Some);
    }
    // An npm package is one file for all targets, which another step packs.
    let makes =
        |(key, settings): &(&String, &PackageSettings)| settings.build.as_deref() == Some(name) && !settings.is_for(key, Ecosystem::Npm);
    let Some((key, _)) = config.packages.iter().find(makes) else { return Ok(None) };
    // A package has its kind in its id only when another has its name.
    let bare = key.split_once(':').map_or(key.as_str(), |(_, bare)| bare);
    let found = ids.iter().find(|(id, _)| id == key).or_else(|| ids.iter().find(|(_, known)| *known == bare));
    Ok(found.map(|(id, _)| (*id).to_owned()))
}

/// How many wheels the builds of `config` make at least for the package `id`, which is one for each target.
///
/// # Errors
///
/// Fails when a build belongs to no package.
pub fn wheels(config: &Config, ids: &[(&str, &str)], id: &str) -> Result<usize, BuildError> {
    let mut wheels = 0;
    for (name, build) in &config.build {
        if wheels_for(config, name, build, ids)?.as_deref() == Some(id) {
            wheels += build.targets.len();
        }
    }
    Ok(wheels)
}

/// The build that a package manager's entry called `name` installs: the one it names, the one of its own name, that without the `-bin` which the AUR adds, or the only one.
#[must_use]
pub fn installed<'a>(builds: &'a BTreeMap<String, Build>, named: Option<&'a str>, name: &'a str) -> &'a str {
    let known = |name: &str| builds.get_key_value(name).map(|(name, _)| name.as_str());
    let only = || builds.keys().next().filter(|_| builds.len() == 1).map(String::as_str);
    named.or_else(|| known(name)).or_else(|| known(name.strip_suffix("-bin")?)).or_else(only).unwrap_or(name)
}

/// The jobs that build what `releases` need.
///
/// # Errors
///
/// Fails when a build has an unknown target or one without a runner, or belongs to no package.
pub fn jobs(
    config: &Config,
    forge: ForgeKind,
    ids: &[(&str, &str)],
    releases: &[Release],
    unpublished: &[Unpublished],
) -> Result<Vec<Job>, BuildError> {
    if let Some(missing) =
        config.packages.values().filter_map(|settings| settings.build.as_ref()).find(|name| !config.build.contains_key(*name))
    {
        return Err(BuildError::Unknown(missing.clone()));
    }
    let mut jobs = Vec::new();
    for (name, build) in &config.build {
        let package = package_of(name, build, ids)?;
        let wheels = wheels_for(config, name, build, ids)?;
        for entry in &build.targets {
            let target = Target::parse(entry.triple()).map_err(|source| BuildError::Target { build: name.clone(), source })?;
            let runner = match entry {
                crate::config::BuildTarget::Detailed(detailed) => detailed.runner.clone(),
                crate::config::BuildTarget::Triple(_) => None,
            };
            let releases = releases.iter().any(|release| release.package.id == package);
            // The files of the forge release were made when the version was tagged. Only a wheel goes to a registry.
            let earlier = unpublished.iter().find(|entry| wheels.as_ref() == Some(&entry.release.package.id));
            if releases || earlier.is_some() {
                let runner = runner.or_else(|| target.runner_on(forge).map(str::to_owned));
                jobs.push(Job {
                    build: name.clone(),
                    target: target.triple.clone(),
                    runner: runner.ok_or_else(|| BuildError::Runner { build: name.clone(), target: target.triple.clone() })?,
                    commit: earlier.map(|entry| entry.commit.clone()),
                });
            }
        }
    }
    Ok(jobs)
}

impl Build {
    /// Whether the tool of the build says what its result is made of.
    #[must_use]
    pub const fn lists_components(&self) -> bool {
        matches!(self.kind, BuildKind::Cargo | BuildKind::Go | BuildKind::Maturin)
    }

    /// What the build makes.
    #[must_use]
    pub const fn makes(&self) -> Makes {
        match self.kind {
            BuildKind::Cargo | BuildKind::Go | BuildKind::Zig | BuildKind::Bun | BuildKind::Deno | BuildKind::NativeImage => {
                Makes::Programs
            }
            BuildKind::Jlink => Makes::Tree,
            BuildKind::Jpackage => match self.jvm.package {
                JvmPackage::AppImage => Makes::Tree,
                package => Makes::File(package.as_str()),
            },
            BuildKind::Ko => Makes::File("tar"),
            BuildKind::Maturin | BuildKind::Poetry | BuildKind::SourceRpm | BuildKind::Command => Makes::Unknown,
        }
    }
}

/// A file that a build makes for one package manager, beside its archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bundle {
    /// An `AppImage`.
    AppImage,
    /// A snap.
    Snap,
    /// An archive in the layout that SDKMAN asks for.
    Sdkman,
}

/// A kind of file that people install from, in the order in which a list shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Offer {
    /// A Debian package.
    Deb,
    /// An RPM package.
    Rpm,
    /// An Alpine package.
    Apk,
    /// A macOS installer.
    Pkg,
    /// A Windows Installer file.
    Msi,
    /// A Windows program that installs another.
    Exe,
    /// A macOS disk image.
    Dmg,
    /// An `AppImage`.
    AppImage,
    /// A snap.
    Snap,
    /// An archive that unpacks itself.
    SelfExtracting,
    /// A container image as a file.
    Image,
    /// An archive.
    Archive,
    /// A program by itself.
    Program,
    /// An archive for SDKMAN.
    Sdkman,
}

impl Offer {
    /// What people call it.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Deb => "Debian and Ubuntu",
            Self::Rpm => "Fedora and RHEL",
            Self::Apk => "Alpine",
            Self::Pkg | Self::Msi | Self::Exe => "Installer",
            Self::Dmg => "Disk image",
            Self::AppImage => "AppImage",
            Self::Snap => "Snap",
            Self::SelfExtracting => "Self-extracting archive",
            Self::Image => "Container image",
            Self::Archive => "Archive",
            Self::Program => "Program",
            Self::Sdkman => "SDKMAN",
        }
    }

    /// What a build makes that is one file with this extension.
    fn of(extension: &str) -> Self {
        match extension {
            "deb" => Self::Deb,
            "rpm" => Self::Rpm,
            "dmg" => Self::Dmg,
            "pkg" => Self::Pkg,
            "msi" => Self::Msi,
            "exe" => Self::Exe,
            _ => Self::Image,
        }
    }
}

/// One job with everything that decides its files.
#[derive(Clone, Debug)]
pub struct Prepared<'a> {
    /// The build's name.
    pub name: &'a str,
    /// Its settings.
    pub build: &'a Build,
    /// The release it belongs to.
    pub release: &'a Release,
    /// The platform.
    pub target: Target,
    /// The archive's name without its extension, which is also the directory in it.
    pub stem: String,
    checksums: Checksums,
    /// Whether a plugin adds files to it.
    extended: bool,
    bundles: Vec<(Bundle, &'a str, String)>,
}

impl<'a> Prepared<'a> {
    /// Finds the build `name` for `triple` in a plan.
    ///
    /// # Errors
    ///
    /// Fails when the plan has no such build, or a name in it cannot be written.
    pub fn new(plan: &'a Plan, name: &str, triple: &str) -> Result<Self, BuildError> {
        let unknown = || BuildError::Unknown(name.to_owned());
        let (name, build) = plan.config.build.get_key_value(name).ok_or_else(unknown)?;
        let ids: Vec<(&str, &str)> = plan.packages().collect();
        let package = package_of(name, build, &ids)?;
        let release = plan.versions().find(|release| release.package.id == package).ok_or_else(unknown)?;
        let target = Target::parse(triple).map_err(|source| BuildError::Target { build: name.clone(), source })?;
        let extended = plan.plugins.iter().any(|plugin| plugin.steps.contains(&PluginStep::Build));
        let checksums = plan.config.release.checksums;
        let mut prepared = Self { name, build, release, target, stem: String::new(), checksums, extended, bundles: Vec::new() };
        prepared.stem = prepared.render(&build.archive.name)?;
        if build.makes() == Makes::Programs {
            prepared.bundles = prepared.planned_bundles(&plan.config);
        }
        Ok(prepared)
    }

    /// Fills a name's placeholders with this job's values.
    ///
    /// # Errors
    ///
    /// Fails when the name holds an unknown placeholder.
    pub fn render(&self, pattern: &crate::pattern::Pattern) -> Result<String, BuildError> {
        self.render_as(self.name, pattern)
    }

    /// Fills a name's placeholders with this job's values, with another word for `{name}`.
    ///
    /// # Errors
    ///
    /// Fails when the name holds an unknown placeholder.
    pub fn render_as(&self, name: &str, pattern: &crate::pattern::Pattern) -> Result<String, BuildError> {
        let version = self.release.version.to_string();
        let values = [
            ("name", name),
            ("version", version.as_str()),
            ("target", self.target.triple.as_str()),
            ("os", self.target.os_name()),
            ("arch", self.target.arch_name()),
        ];
        pattern.render(&values).map_err(|source| BuildError::Name { build: self.name.to_owned(), source })
    }

    /// The programs it makes, without their extension.
    #[must_use]
    pub fn programs(&self) -> Vec<&str> {
        let target = self.build.targets.iter().find(|entry| entry.triple() == self.target.triple);
        let own = target.map(crate::config::BuildTarget::binaries).filter(|binaries| !binaries.is_empty());
        let names = own.unwrap_or(&self.build.binaries);
        if names.is_empty() { vec![self.name] } else { names.iter().map(String::as_str).collect() }
    }

    /// The launcher paths inside the archive of a build that makes a directory, such as `jlink` or `jpackage` with `app-image`.
    #[must_use]
    pub fn tree_launchers(&self) -> Vec<String> {
        if self.build.makes() != Makes::Tree {
            return Vec::new();
        }
        let path = match (self.build.kind, self.target.os) {
            (BuildKind::Jlink, Os::Windows) => format!("bin/{}.bat", self.name),
            (BuildKind::Jlink, _) => format!("bin/{}", self.name),
            (BuildKind::Jpackage, Os::Macos) => format!("Contents/MacOS/{}", self.name),
            (BuildKind::Jpackage, Os::Windows) => format!("{}.exe", self.name),
            (BuildKind::Jpackage, Os::Linux) => format!("bin/{}", self.name),
            _ => return Vec::new(),
        };
        vec![path]
    }

    /// The archive's format.
    #[must_use]
    pub fn format(&self) -> ArchiveFormat {
        self.build.archive.format.unwrap_or(if self.target.os == Os::Windows { ArchiveFormat::Zip } else { ArchiveFormat::TarGz })
    }

    /// The archive's file name, or `None` when the build makes no archive.
    #[must_use]
    pub fn archive(&self) -> Option<String> {
        if !matches!(self.build.makes(), Makes::Programs | Makes::Tree) {
            return None;
        }
        match self.format() {
            ArchiveFormat::TarGz => Some(format!("{}.tar.gz", self.stem)),
            ArchiveFormat::Zip => Some(format!("{}.zip", self.stem)),
            ArchiveFormat::None => None,
        }
    }

    /// The name of the one file that a build makes which has neither programs nor a directory.
    #[must_use]
    pub fn file(&self) -> Option<String> {
        if let Makes::File(extension) = self.build.makes() { Some(format!("{}.{extension}", self.stem)) } else { None }
    }

    /// The file name of the archive that unpacks itself, for a target whose systems have a shell.
    #[must_use]
    pub fn self_extracting(&self) -> Option<String> {
        let packed = matches!(self.build.makes(), Makes::Programs | Makes::Tree) && self.target.os != Os::Windows;
        (packed && self.build.self_extracting.is_some()).then(|| format!("{}.run", self.stem))
    }

    /// Whether UPX compresses the job's programs.
    #[must_use]
    pub fn is_compressed(&self) -> bool {
        self.build.upx.as_ref().is_some_and(|upx| {
            if upx.targets.is_empty() {
                self.target.os == Os::Linux || (self.target.os == Os::Windows && self.target.arch == Arch::X64)
            } else {
                upx.targets.contains(&self.target.triple)
            }
        })
    }

    /// The file name of a program that is an asset of its own.
    ///
    /// # Errors
    ///
    /// Fails when the archive's name, which this is made from, holds an unknown placeholder.
    pub fn bare(&self, program: &str) -> Result<String, BuildError> {
        Ok(self.target.program(&self.render_as(program, &self.build.archive.name)?))
    }

    /// Where the archive has a program.
    #[must_use]
    pub fn member(&self, program: &str) -> String {
        let program = self.target.program(program);
        if self.build.archive.directory { format!("{}/{program}", self.stem) } else { program }
    }

    /// The Linux packages it makes, by format and file name.
    #[must_use]
    pub fn linux_packages(&self) -> Vec<(LinuxFormat, String)> {
        let packed = self.target.os == Os::Linux && self.build.makes() == Makes::Programs;
        let Some(settings) = self.build.linux.as_ref().filter(|_| packed) else { return Vec::new() };
        let name = settings.name.as_deref().unwrap_or(self.name);
        let (version, arch, machine) = (&self.release.version, self.target.arch_name(), self.target.machine());
        let file = |format| match format {
            LinuxFormat::Deb => format!("{name}_{version}_{arch}.deb"),
            LinuxFormat::Rpm => format!("{name}-{version}-1.{machine}.rpm"),
            LinuxFormat::Apk => format!("{name}_{version}_{machine}.apk"),
        };
        settings.formats.iter().map(|format| (*format, file(*format))).collect()
    }

    /// The file name of the [`Record`] of what the job made, or `None` when [`Self::assets`] knows that beforehand.
    #[must_use]
    pub fn record(&self) -> Option<String> {
        (self.extended || self.build.makes() == Makes::Unknown).then(|| format!("{}-{}{RECORD}", self.name, self.target.triple))
    }

    /// The files for package managers that `config` asks this job for.
    fn planned_bundles(&self, config: &'a Config) -> Vec<(Bundle, &'a str, String)> {
        let (version, target) = (&self.release.version, &self.target);
        let is_ours = |listing: &Listing, name: &str| installed(&config.build, listing.build.as_deref(), name) == self.name;
        let on_linux = target.os == Os::Linux;
        let images = config.taps.appimage.iter().filter(|(name, settings)| on_linux && is_ours(&settings.listing, name));
        let snaps = config.taps.snap.iter().filter(|(name, settings)| on_linux && is_ours(&settings.listing, name));
        let candidates = config.taps.sdkman.iter().filter(|(name, settings)| {
            settings.asset.is_none() && !sdkman_platforms(target).is_empty() && is_ours(&settings.listing, name)
        });
        let images = images.map(|(name, _)| (Bundle::AppImage, name.as_str(), format!("{name}-{version}-{}.AppImage", target.machine())));
        let snaps = snaps.map(|(name, _)| (Bundle::Snap, name.as_str(), format!("{name}_{version}_{}.snap", target.arch_name())));
        let candidates = candidates.map(|(name, _)| {
            (Bundle::Sdkman, name.as_str(), format!("{name}-{version}-{}-{}-sdkman.zip", target.os_name(), target.arch_name()))
        });
        images.chain(snaps).chain(candidates).collect()
    }

    /// The files it makes for package managers, each with the name of its entry in the configuration.
    #[must_use]
    pub fn bundles(&self) -> &[(Bundle, &'a str, String)] {
        &self.bundles
    }

    /// The macOS installers it makes, by format and file name.
    #[must_use]
    pub fn mac_packages(&self) -> Vec<(MacFormat, String)> {
        let Some(settings) = self.build.macos.as_ref().filter(|_| self.target.os == Os::Macos) else { return Vec::new() };
        let file = |format| match format {
            MacFormat::Pkg => format!("{}.pkg", self.stem),
            MacFormat::Dmg => format!("{}.dmg", self.stem),
        };
        settings.formats.iter().map(|format| (*format, file(*format))).collect()
    }

    /// The file name of the Windows installer, when it makes one.
    #[must_use]
    pub fn msi(&self) -> Option<String> {
        let settings = self.build.windows.as_ref().filter(|_| self.target.os == Os::Windows)?;
        settings.msi.as_ref().map(|_| format!("{}.msi", self.stem))
    }

    /// The lists of components it makes, by format and file name.
    #[must_use]
    pub fn sboms(&self) -> Vec<(SbomFormat, String)> {
        if !self.build.lists_components() {
            return Vec::new();
        }
        self.build.sbom.iter().map(|format| (*format, format!("{}{}", self.stem, format.extension()))).collect()
    }

    /// The names of the files that people install from, without those that say something about another file. Only the tool itself knows those of a wheel, of a source RPM or of a build made by commands.
    #[must_use]
    pub fn installable(&self) -> Vec<String> {
        self.offers().into_iter().map(|(_, name)| name).collect()
    }

    /// The same files, each with what it is.
    #[must_use]
    pub fn offers(&self) -> Vec<(Offer, String)> {
        let mut offers: Vec<(Offer, String)> = match (self.build.makes(), self.archive()) {
            (Makes::Unknown, _) => return Vec::new(),
            (_, Some(archive)) => vec![(Offer::Archive, archive)],
            (Makes::Programs, None) => {
                self.programs().into_iter().filter_map(|program| Some((Offer::Program, self.bare(program).ok()?))).collect()
            }
            (Makes::File(extension), None) => self.file().into_iter().map(|name| (Offer::of(extension), name)).collect(),
            (Makes::Tree, None) => Vec::new(),
        };
        let linux = |format| match format {
            LinuxFormat::Deb => Offer::Deb,
            LinuxFormat::Rpm => Offer::Rpm,
            LinuxFormat::Apk => Offer::Apk,
        };
        let mac = |format| match format {
            MacFormat::Pkg => Offer::Pkg,
            MacFormat::Dmg => Offer::Dmg,
        };
        let bundle = |bundle| match bundle {
            Bundle::AppImage => Offer::AppImage,
            Bundle::Snap => Offer::Snap,
            Bundle::Sdkman => Offer::Sdkman,
        };
        offers.extend(self.linux_packages().into_iter().map(|(format, name)| (linux(format), name)));
        offers.extend(self.self_extracting().map(|name| (Offer::SelfExtracting, name)));
        offers.extend(self.mac_packages().into_iter().map(|(format, name)| (mac(format), name)));
        offers.extend(self.msi().map(|name| (Offer::Msi, name)));
        offers.extend(self.bundles.iter().map(|(kind, _, name)| (bundle(*kind), name.clone())));
        offers
    }

    /// The names of the files that the job makes for the release. Those that only the tool itself knows are not among them.
    #[must_use]
    pub fn assets(&self) -> Vec<String> {
        let mut names = self.installable();
        names.extend(self.sboms().into_iter().map(|(_, name)| name));
        if self.checksums != Checksums::One {
            let sums: Vec<String> = names.iter().map(|name| format!("{name}.sha256")).collect();
            names.extend(sums);
        }
        names
    }
}
