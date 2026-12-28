//! Package managers that read YAML or JSON, or take a version through their service: Flatpak, Snap, `AppImage`, Krew, SDKMAN and JBang.

use super::code::{Language, Statement};
use super::xml::{branch, leaf};
use super::{Asset, Context, Destination, File, Manager, TapError, programs};
use crate::build::{Bundle, Prepared};
use crate::config::{AppImage, Confinement, Flatpak, Grade, JBang, Krew, Listing, Sdkman, Snap};
use crate::plan::Plan;
use crate::target::{Arch, Os};
use serde::Serialize;
use std::collections::BTreeMap;

/// The longest summary that the Snap store takes.
const LONGEST_SUMMARY: usize = 78;

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct FlatpakManifest<'a> {
    id: &'a str,
    runtime: &'a str,
    runtime_version: &'a str,
    sdk: &'a str,
    command: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    finish_args: &'a [String],
    modules: Vec<Module<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Module<'a> {
    name: &'a str,
    buildsystem: &'static str,
    build_commands: Vec<String>,
    sources: Vec<Source<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Source<'a> {
    #[serde(rename_all = "kebab-case")]
    Archive {
        only_arches: Vec<&'static str>,
        url: &'a str,
        sha256: &'a str,
        strip_components: u8,
    },
    File {
        path: String,
    },
}

/// A command of one line for a shell.
fn command(name: &str, arguments: &[&str]) -> String {
    let words = arguments.iter().map(|argument| super::code::text(*argument)).collect();
    Language::Shell.write(&[Statement::Call(name.to_owned(), words)]).trim_end().to_owned()
}

impl Manager for Flatpak {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    /// The root of a repository that is there for the application, as those of Flathub are.
    fn directory(&self, _: &str) -> String {
        if self.listing.repository.is_some() { String::new() } else { "flatpak".to_owned() }
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{}.*", self.id.as_deref().unwrap_or(name)))
    }

    fn title(&self, context: &Context<'_>) -> String {
        format!("Update to {}", context.version())
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let id = context.needed("id", self.id.as_ref())?;
        let information = format!("{id}.metainfo.xml");
        let archives = context.needed_archives(&[Os::Linux])?;
        let (shared, others) = programs(&archives);
        let main = shared.first().ok_or_else(|| context.missing("no binary is in the archives of all Linux targets"))?;
        let install = |program: &&str| command("install", &["-Dm755", program, &format!("/app/bin/{program}")]);
        let mut build_commands: Vec<String> = shared.iter().map(install).collect();
        build_commands.extend(others.iter().map(|program| format!("{} || {}", command("test !", &["-e", program]), install(program))));
        build_commands.push(command("install", &["-Dm644", &information, &format!("/app/share/metainfo/{information}")]));
        let mut sources = Vec::new();
        for (job, asset) in &archives {
            sources.push(Source::Archive {
                only_arches: vec![job.target.machine()],
                url: &asset.url,
                sha256: &asset.sha256,
                strip_components: u8::from(job.build.archive.directory),
            });
        }
        sources.push(Source::File { path: information.clone() });
        let manifest = FlatpakManifest {
            id,
            runtime: &self.runtime,
            runtime_version: &self.runtime_version,
            sdk: &self.sdk,
            command: main,
            finish_args: &self.permissions,
            modules: vec![Module { name: context.name, buildsystem: "simple", build_commands, sources }],
        };
        let manifest = serde_saphyr::to_string(&manifest).map_err(|error| context.missing(error.to_string()))?;
        let metainfo = self.metainfo(context, id, &shared)?;
        context.commit(self, vec![(format!("{id}.yml"), manifest), (information, metainfo)])
    }
}

impl Flatpak {
    /// The description of the application that software centres show.
    fn metainfo(&self, context: &Context<'_>, id: &str, programs: &[&str]) -> Result<String, TapError> {
        let owner = context.plan.url.as_deref().and_then(|url| url.rsplit('/').nth(1)).unwrap_or(context.name);
        let developer = self.developer.as_deref().unwrap_or(owner);
        let publisher = id.rsplit_once('.').map_or(id, |(publisher, _)| publisher);
        let release = branch("release", context.page().map(|page| leaf("url", page).with("type", "details")).into_iter().collect());
        let component = branch(
            "component",
            vec![
                leaf("id", id),
                leaf("name", self.title.as_deref().unwrap_or(context.name)),
                leaf("summary", context.description()?),
                leaf("metadata_license", "CC0-1.0"),
                leaf("project_license", context.needed_license()?),
                branch("developer", vec![leaf("name", developer)]).with("id", publisher.to_lowercase()),
                branch("description", vec![leaf("p", format!("{}.", context.description()?))]),
                leaf("url", context.homepage()?).with("type", "homepage"),
                branch("provides", programs.iter().map(|program| leaf("binary", *program)).collect()),
                branch("content_rating", Vec::new()).with("type", "oars-1.1"),
                branch(
                    "releases",
                    vec![release.with("version", context.version()).with("date", crate::changelog::date(context.plan.time))],
                ),
            ],
        );
        component.with("type", "console-application").document().map_err(|error| context.missing(error.to_string()))
    }
}

#[derive(Serialize)]
struct SnapManifest<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    version: String,
    summary: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: Option<&'a str>,
    base: &'a str,
    grade: Grade,
    confinement: Confinement,
    architectures: Vec<&'static str>,
    apps: BTreeMap<&'a str, SnapApp<'a>>,
}

#[derive(Serialize)]
struct SnapApp<'a> {
    command: String,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    plugs: &'a [String],
}

/// What a file that `build` makes says about the application.
fn at_build<'a>(plan: &'a Plan, job: &'a Prepared<'_>, kind: &'static str, name: &'a str, listing: &'a Listing) -> Context<'a> {
    Context { plan, release: job.release, listing, kind, name, build: job.name, assets: Vec::new() }
}

/// The `meta/snap.yaml` of the snap called `name`, whose programs are in `bin`.
///
/// # Errors
///
/// Fails when the application has no description, or one that the store does not take.
pub fn snap_manifest(plan: &Plan, job: &Prepared<'_>, name: &str, settings: &Snap) -> Result<String, TapError> {
    let context = at_build(plan, job, "snap", name, &settings.listing);
    let summary = context.description()?;
    if summary.chars().count() > LONGEST_SUMMARY {
        return Err(context
            .missing(format!("the store takes {LONGEST_SUMMARY} characters of summary at most; set a shorter `listing.description`")));
    }
    let app = |program: &'_ str| SnapApp { command: format!("bin/{program}"), plugs: &settings.plugs };
    let manifest = SnapManifest {
        name,
        title: settings.title.as_deref(),
        version: context.version(),
        summary,
        description: summary,
        license: context.license(),
        base: &settings.base,
        grade: settings.grade,
        confinement: settings.confinement,
        architectures: vec![job.target.arch_name()],
        apps: job.programs().into_iter().map(|program| (program, app(program))).collect(),
    };
    serde_saphyr::to_string(&manifest).map_err(|error| context.missing(error.to_string()))
}

impl Manager for Snap {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let mut snaps = Vec::new();
        for (job, asset) in context.bundles(Bundle::Snap)? {
            snaps.push((job.target.arch_name(), asset.clone()));
        }
        if self.channels.is_empty() {
            return Ok(Destination::Attached);
        }
        Ok(Destination::Snap { address: self.address.clone(), name: context.name.to_owned(), channels: self.channels.clone(), snaps })
    }
}

/// The desktop entry of the `AppImage` called `name`, which starts `program`.
///
/// # Errors
///
/// Fails when the application has no description.
pub fn desktop_entry(plan: &Plan, job: &Prepared<'_>, name: &str, settings: &AppImage, program: &str) -> Result<String, TapError> {
    let context = at_build(plan, job, "appimage", name, &settings.listing);
    // A value ends with its line, and a backslash starts an escape.
    let plain = |value: &str| value.replace('\\', "\\\\").replace('\n', " ");
    let categories: String = settings.categories.iter().map(|category| format!("{category};")).collect();
    let fields = [
        ("Type", "Application".to_owned()),
        ("Name", plain(settings.title.as_deref().unwrap_or(name))),
        ("Comment", plain(context.description()?)),
        ("Exec", program.to_owned()),
        ("Icon", name.to_owned()),
        ("Categories", categories),
        ("Terminal", settings.terminal.to_string()),
        ("X-AppImage-Version", context.version()),
    ];
    let lines: String = fields.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
    Ok(format!("[Desktop Entry]\n{lines}"))
}

impl Manager for AppImage {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        context.bundles(Bundle::AppImage)?;
        Ok(Destination::Attached)
    }
}

impl<'a> Context<'a> {
    /// The files of this kind that the build made for the entry, each with its job.
    fn bundles(&self, kind: Bundle) -> Result<Vec<(Prepared<'a>, &Asset)>, TapError> {
        let mut found = Vec::new();
        for job in self.jobs()? {
            let made = job.bundles().iter().find(|(bundle, name, _)| *bundle == kind && *name == self.name);
            let Some(file) = made.map(|(.., file)| file.clone()) else { continue };
            found.push((job, self.asset(&file)?));
        }
        if found.is_empty() {
            return Err(self.missing(format!(
                "build.{} makes nothing for it, which takes a target it runs on and a tool that compiles programs",
                self.build
            )));
        }
        Ok(found)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KrewPlugin<'a> {
    api_version: &'static str,
    kind: &'static str,
    metadata: Metadata<'a>,
    spec: Spec<'a>,
}

#[derive(Serialize)]
struct Metadata<'a> {
    name: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Spec<'a> {
    version: String,
    homepage: &'a str,
    short_description: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    caveats: Option<&'a str>,
    platforms: Vec<Platform<'a>>,
}

#[derive(Serialize)]
struct Platform<'a> {
    selector: Selector,
    uri: &'a str,
    sha256: &'a str,
    bin: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Selector {
    match_labels: BTreeMap<&'static str, &'static str>,
}

impl Manager for Krew {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, _: &str) -> String {
        "plugins".to_owned()
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{name}.yaml"))
    }

    fn title(&self, context: &Context<'_>) -> String {
        format!("Update {} to v{}", context.name, context.version())
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let mut platforms = Vec::new();
        for (job, asset) in context.needed_archives(&[Os::Macos, Os::Linux, Os::Windows])? {
            let mut match_labels = BTreeMap::from([("os", job.target.os_name())]);
            if job.target.arch != Arch::Universal {
                match_labels.insert("arch", job.target.arch_name());
            }
            let programs = job.programs();
            let plugin = programs.first().ok_or_else(|| context.missing("the build has no binary"))?;
            platforms.push(Platform {
                selector: Selector { match_labels },
                uri: &asset.url,
                sha256: &asset.sha256,
                bin: job.member(plugin),
            });
        }
        let plugin = KrewPlugin {
            api_version: "krew.googlecontainertools.github.com/v1alpha2",
            kind: "Plugin",
            metadata: Metadata { name: context.name },
            spec: Spec {
                version: format!("v{}", context.version()),
                homepage: context.homepage()?,
                short_description: self.short_description.as_deref().map_or_else(|| context.description(), Ok)?,
                description: context.description()?,
                caveats: self.caveats.as_deref(),
                platforms,
            },
        };
        let yaml = serde_saphyr::to_string(&plugin).map_err(|error| context.missing(error.to_string()))?;
        context.commit(self, vec![(format!("{}.yaml", context.name), yaml)])
    }
}

/// The names that SDKMAN has for a target. A universal macOS binary has two, and Windows on Arm none.
pub fn sdkman_platforms(target: &crate::target::Target) -> &'static [&'static str] {
    match (target.os, target.arch) {
        (Os::Macos, Arch::Arm64) => &["MAC_ARM64"],
        (Os::Macos, Arch::X64) => &["MAC_X64"],
        (Os::Macos, Arch::Universal) => &["MAC_ARM64", "MAC_X64"],
        (Os::Linux, Arch::Arm64) => &["LINUX_ARM64"],
        (Os::Linux, _) => &["LINUX_X64"],
        (Os::Windows, Arch::Arm64) => &[],
        (Os::Windows, _) => &["WINDOWS_X64"],
    }
}

impl Manager for Sdkman {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let mut platforms = Vec::new();
        if let Some(asset) = &self.asset {
            let name = asset.render(&[("name", context.name), ("version", &context.version())])?;
            platforms.push(("UNIVERSAL", context.asset(&name)?.clone()));
        } else {
            for (job, asset) in context.bundles(Bundle::Sdkman)? {
                platforms.extend(sdkman_platforms(&job.target).iter().map(|platform| (*platform, asset.clone())));
            }
        }
        let tags = if self.default { vec!["stable".to_owned(), "latest".to_owned()] } else { Vec::new() };
        Ok(Destination::Sdkman { address: self.address.clone(), candidate: context.name.to_owned(), tags, platforms })
    }
}

/// Where JBang looks for aliases in a repository.
const CATALOGUE: &str = "jbang-catalog.json";

#[derive(Serialize)]
struct Catalogue<'a> {
    aliases: BTreeMap<&'a str, Alias<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Alias<'a> {
    script_ref: String,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    main: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    java: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    java_options: &'a [String],
}

impl Manager for JBang {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn files(&self, _: &str) -> Option<String> {
        Some(CATALOGUE.to_owned())
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let script = self.script.as_ref().ok_or_else(|| context.missing("set `script`"))?;
        let script = script.render(&[("name", context.name), ("version", &context.version())])?;
        let alias = Alias {
            // Coordinates have colons, which no asset's name may have.
            script_ref: if script.contains(':') { script } else { context.asset(&script)?.url.clone() },
            description: context.description()?,
            main: self.main.as_deref(),
            java: self.java_version.as_deref(),
            java_options: &self.java_options,
        };
        let catalogue = Catalogue { aliases: BTreeMap::from([(context.name, alias)]) };
        let mut text = serde_json::to_string_pretty(&catalogue).map_err(|error| context.missing(error.to_string()))?;
        text.push('\n');
        context.commit_files(self, vec![File { path: CATALOGUE.to_owned(), text, executable: false, merged: true }])
    }
}
