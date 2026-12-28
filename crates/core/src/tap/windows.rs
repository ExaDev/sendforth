//! WinGet and Chocolatey packages.

use super::code::{Language, Statement, Value, code, text};
use super::xml::{Element, branch, leaf};
use super::{Asset, Context, Destination, File, Manager, TapError};
use crate::build::Prepared;
use crate::config::{Chocolatey, Listing, Winget};
use crate::target::{Arch, Os, Target};
use crate::wix;
use serde::Serialize;

/// The version of WinGet's manifest format that the files follow. Every version of WinGet that is still supported reads it.
const WINGET_FORMAT: &str = "1.10.0";

/// What the three files of a WinGet package share.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest<'a, T: Serialize> {
    package_identifier: &'a str,
    package_version: &'a str,
    #[serde(flatten)]
    content: T,
    manifest_type: &'static str,
    manifest_version: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Overview<'a> {
    default_locale: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Installation<'a> {
    release_date: String,
    #[serde(rename = "MinimumOSVersion", skip_serializing_if = "Option::is_none")]
    minimum_os_version: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dependencies: Option<Dependencies<'a>>,
    installers: Vec<Installer<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Dependencies<'a> {
    package_dependencies: Vec<Dependency<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Dependency<'a> {
    package_identifier: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Installer<'a> {
    architecture: &'static str,
    installer_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    nested_installer_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    nested_installer_files: Vec<Nested>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'static str>,
    installer_url: &'a str,
    installer_sha256: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    apps_and_features_entries: Vec<Registered<'a>>,
}

impl<'a> Installer<'a> {
    fn new(target: &Target, installer_type: &'static str, asset: &'a Asset) -> Self {
        Self {
            architecture: if target.arch == Arch::Arm64 { "arm64" } else { "x64" },
            installer_type,
            nested_installer_type: None,
            nested_installer_files: Vec::new(),
            scope: None,
            installer_url: &asset.url,
            installer_sha256: asset.sha256.to_uppercase(),
            apps_and_features_entries: Vec::new(),
        }
    }
}

/// How Windows lists what an installer put there, which is how WinGet knows it again.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Registered<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_version: Option<String>,
    upgrade_code: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Nested {
    relative_file_path: String,
    portable_command_alias: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Description<'a> {
    package_locale: &'a str,
    publisher: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publisher_support_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    package_name: &'a str,
    package_url: &'a str,
    license: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    copyright: Option<&'a str>,
    short_description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    moniker: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    tags: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    release_notes_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    installation_notes: Option<&'a str>,
}

impl Winget {
    fn manifest<T: Serialize>(
        &self,
        context: &Context<'_>,
        kind: &'static str,
        file: String,
        content: T,
    ) -> Result<(String, String), TapError> {
        let version = context.version();
        let id = context.needed("id", self.id.as_ref())?;
        let manifest =
            Manifest { package_identifier: id, package_version: &version, content, manifest_type: kind, manifest_version: WINGET_FORMAT };
        let yaml = serde_saphyr::to_string(&manifest).map_err(|error| context.missing(error.to_string()))?;
        let schema = format!("https://aka.ms/winget-manifest.{kind}.{WINGET_FORMAT}.schema.json");
        Ok((format!("{version}/{file}"), format!("# yaml-language-server: $schema={schema}\n\n{yaml}")))
    }
}

impl Manager for Winget {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    /// The first letter of the identifier in lower case, and then its parts.
    fn directory(&self, name: &str) -> String {
        let id = self.id.as_deref().unwrap_or(name);
        let letter: String = id.chars().take(1).flat_map(char::to_lowercase).collect();
        format!("manifests/{letter}/{}", id.replace('.', "/"))
    }

    fn files(&self, _: &str) -> Option<String> {
        Some("**".to_owned())
    }

    fn title(&self, context: &Context<'_>) -> String {
        let kind = if context.release.previous.is_some() { "New version" } else { "New package" };
        format!("{kind}: {} version {}", self.id.as_deref().unwrap_or(context.name), context.version())
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let id = context.needed("id", self.id.as_ref())?;
        let publisher = self.publisher.as_deref().or_else(|| id.split('.').next()).unwrap_or(id);
        let mut jobs: Vec<Prepared<'_>> = context.jobs()?.into_iter().filter(|job| job.target.os == Os::Windows).collect();
        jobs.sort_by_key(|job| job.target.arch);
        let mut installers = Vec::new();
        for job in &jobs {
            let (Some(file), Some(settings)) = (job.msi(), job.build.windows.as_ref().and_then(|windows| windows.msi.as_ref())) else {
                continue;
            };
            // Only the installer that sendforth describes itself is sure to have these names.
            let own = settings.source.is_none();
            let (shown, version) = (wix::version(&job.release.version), context.version());
            installers.push(Installer {
                scope: own.then_some("machine"),
                apps_and_features_entries: vec![Registered {
                    display_name: own.then(|| settings.name.as_deref().unwrap_or(job.name)),
                    publisher: own.then_some(settings.manufacturer.as_str()),
                    display_version: (own && shown != version).then_some(shown),
                    upgrade_code: format!("{{{}}}", settings.upgrade_code.to_uppercase()),
                }],
                ..Installer::new(&job.target, "wix", context.asset(&file)?)
            });
        }
        // The archives stay beside the installers, because WinGet does not change how something is installed when it upgrades it.
        let zipped = jobs.iter().all(|job| job.archive().is_some_and(|name| name.ends_with(".zip")));
        let archives = if installers.is_empty() || zipped { context.needed_archives(&[Os::Windows])? } else { Vec::new() };
        for (job, asset) in archives {
            if !asset.name.ends_with(".zip") {
                return Err(context.missing(format!("WinGet unpacks only zip files, and the release has `{}`", asset.name)));
            }
            let nested = |program: &&str| Nested {
                relative_file_path: job.member(program).replace('/', "\\"),
                portable_command_alias: (*program).to_owned(),
            };
            installers.push(Installer {
                nested_installer_type: Some("portable"),
                nested_installer_files: job.programs().iter().map(nested).collect(),
                ..Installer::new(&job.target, "zip", asset)
            });
        }
        let needs = self.dependencies.iter().map(|id| Dependency { package_identifier: id }).collect::<Vec<_>>();
        let installation = Installation {
            release_date: crate::changelog::date(context.plan.time),
            minimum_os_version: self.minimum_os_version.as_deref(),
            dependencies: (!needs.is_empty()).then_some(Dependencies { package_dependencies: needs }),
            installers,
        };
        let description = Description {
            package_locale: &self.locale,
            publisher,
            publisher_url: self.publisher_url.as_deref(),
            publisher_support_url: self.support_url.as_deref(),
            privacy_url: self.privacy_url.as_deref(),
            author: self.author.as_deref(),
            package_name: self.title.as_deref().unwrap_or(context.name),
            package_url: context.homepage()?,
            license: context.needed_license()?,
            license_url: self.license_url.as_deref(),
            copyright: self.copyright.as_deref(),
            short_description: context.description()?,
            moniker: self.moniker.as_deref(),
            tags: &self.tags,
            release_notes_url: context.page(),
            installation_notes: self.installation_notes.as_deref(),
        };
        let files = vec![
            self.manifest(context, "version", format!("{id}.yaml"), Overview { default_locale: &self.locale })?,
            self.manifest(context, "installer", format!("{id}.installer.yaml"), installation)?,
            self.manifest(context, "defaultLocale", format!("{id}.locale.{}.yaml", self.locale), description)?,
        ];
        context.commit(self, files)
    }
}

impl Manager for Chocolatey {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let id = context.name;
        if self.authors.is_empty() {
            return Err(context.missing("set `authors`"));
        }
        let archives = context.needed_archives(&[Os::Windows])?;
        // Chocolatey knows 32 and 64 bits and no Arm, where Windows runs programs for x86-64 as well.
        let (_, asset) = archives.iter().find(|(job, _)| job.target.arch != Arch::Arm64).ok_or_else(|| {
            context.missing(format!("build.{} has no target for x86-64 Windows, the only one Chocolatey installs", context.build))
        })?;
        if self.require_license_acceptance && self.license_url.is_none() {
            return Err(context.missing("set `license_url`, which `require_license_acceptance` asks the user to agree to"));
        }
        if !asset.name.ends_with(".zip") {
            return Err(context.missing(format!("the release has `{}`, and Chocolatey installs a zip file", asset.name)));
        }
        let optional = |name: &'static str, value: &Option<String>| value.as_ref().map(|value| leaf(name, value));
        let mut metadata = vec![
            leaf("id", id),
            leaf("version", context.version()),
            leaf("title", self.title.as_deref().unwrap_or(id)),
            leaf("authors", self.authors.join(", ")),
            leaf("projectUrl", context.homepage()?),
            leaf("description", context.description()?),
            leaf("summary", context.description()?),
            leaf("tags", if self.tags.is_empty() { id.to_owned() } else { self.tags.join(" ") }),
        ];
        metadata.extend(optional("licenseUrl", &self.license_url));
        metadata.extend(self.require_license_acceptance.then(|| leaf("requireLicenseAcceptance", "true")));
        metadata.extend(optional("docsUrl", &self.docs_url));
        metadata.extend(optional("bugTrackerUrl", &self.bug_tracker_url));
        metadata.extend(optional("iconUrl", &self.icon_url));
        metadata.extend(optional("copyright", &self.copyright));
        metadata.extend(context.page().map(|page| leaf("releaseNotes", page)));
        metadata.extend(context.plan.url.iter().flat_map(|url| [leaf("projectSourceUrl", url), leaf("packageSourceUrl", url)]));
        if !self.dependencies.is_empty() {
            let dependency = |dependency: &crate::config::ChocolateyDependency| -> Element {
                let element = branch("dependency", Vec::new()).with("id", &dependency.id);
                if let Some(version) = &dependency.version { element.with("version", version) } else { element }
            };
            metadata.push(branch("dependencies", self.dependencies.iter().map(dependency).collect()));
        }
        let nuspec = branch("package", vec![branch("metadata", metadata)])
            .with("xmlns", "http://schemas.microsoft.com/packaging/2015/06/nuspec.xsd");
        let arguments = [
            ("PackageName", code("$env:ChocolateyPackageName")),
            ("UnzipLocation", code("$tools")),
            ("Url64bit", text(&asset.url)),
            ("Checksum64", text(&asset.sha256)),
            ("ChecksumType64", text("sha256")),
        ];
        let script = Language::PowerShell.write(&[
            Statement::Assign("ErrorActionPreference".to_owned(), text("Stop")),
            Statement::Assign("tools".to_owned(), code("Split-Path -Parent $MyInvocation.MyCommand.Definition")),
            Statement::Assign(
                "package".to_owned(),
                Value::Table(arguments.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()),
            ),
            Statement::Call("Install-ChocolateyZipPackage".to_owned(), vec![code("@package")]),
        ]);
        let file = |path: String, text: String| File { path, text, executable: false, merged: false };
        // A package follows the Open Packaging Conventions: one file gives the kind of every other, and one names the main one.
        let kind = |extension: &str, kind: &str| branch("Default", Vec::new()).with("Extension", extension).with("ContentType", kind);
        let kinds = branch(
            "Types",
            vec![
                kind("rels", "application/vnd.openxmlformats-package.relationships+xml"),
                kind("nuspec", "application/octet"),
                kind("ps1", "application/octet"),
            ],
        );
        let kinds = kinds.with("xmlns", "http://schemas.openxmlformats.org/package/2006/content-types");
        let relation = branch("Relationship", Vec::new())
            .with("Type", "http://schemas.microsoft.com/packaging/2010/07/manifest")
            .with("Target", format!("/{id}.nuspec"))
            .with("Id", "manifest");
        let relations =
            branch("Relationships", vec![relation]).with("xmlns", "http://schemas.openxmlformats.org/package/2006/relationships");
        let write = |element: &Element| element.document().map_err(|error| context.missing(error.to_string()));
        let files = vec![
            file("[Content_Types].xml".to_owned(), write(&kinds)?),
            file("_rels/.rels".to_owned(), write(&relations)?),
            file(format!("{id}.nuspec"), write(&nuspec)?),
            file("tools/chocolateyInstall.ps1".to_owned(), script),
        ];
        Ok(Destination::Chocolatey { source: self.source.clone(), id: id.to_owned(), files })
    }
}
