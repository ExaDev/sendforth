//! The source of a Windows Installer file, in the language of the WiX Toolset.

use quick_xml::Writer;
use quick_xml::events::{BytesDecl, Event};
use semver::Version;
use std::io;

/// What a Windows installer puts on a machine.
#[derive(Clone, Copy, Debug)]
pub struct Product<'a> {
    /// The product's name, and that of its directory.
    pub name: &'a str,
    /// Who makes it.
    pub manufacturer: &'a str,
    /// One sentence about it.
    pub description: Option<&'a str>,
    /// Its version.
    pub version: &'a Version,
    /// What Windows knows it by in every version.
    pub upgrade_code: &'a str,
    /// Whether its directory goes on the `PATH` of every user.
    pub path: bool,
    /// The names of its files, a program first. WiX finds them in the directory that its variable `Binaries` names.
    pub files: &'a [String],
}

/// The version of an installer, which has only three numbers. A prerelease has those of its release.
#[must_use]
pub fn version(version: &Version) -> String {
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

/// Whether Windows Installer can hold the version.
#[must_use]
pub fn holds(version: &Version) -> bool {
    version.major <= 255 && version.minor <= 255 && version.patch <= 65_535
}

/// The WiX source of an installer for every user of a machine.
///
/// # Errors
///
/// Never fails in practice, because it writes to memory.
pub fn source(product: &Product<'_>) -> io::Result<Vec<u8>> {
    let mut xml = Writer::new_with_indent(Vec::new(), ' ', 2);
    let version = version(product.version);
    let newer = format!("A newer version of {} is already installed.", product.name);
    let ids: Vec<(String, String)> = (0..product.files.len()).map(|index| (format!("Component{index}"), format!("File{index}"))).collect();
    xml.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    xml.create_element("Wix").with_attribute(("xmlns", "http://wixtoolset.org/schemas/v4/wxs")).write_inner_content(|xml| {
        let package = xml.create_element("Package").with_attributes([
            ("Name", product.name),
            ("Manufacturer", product.manufacturer),
            ("Version", version.as_str()),
            ("UpgradeCode", product.upgrade_code),
            ("Scope", "perMachine"),
        ]);
        package.write_inner_content(|xml| {
            if let Some(description) = product.description {
                xml.create_element("SummaryInformation").with_attribute(("Description", description)).write_empty()?;
            }
            // A release has the same three numbers as its prereleases, and must replace them.
            let upgrade = [("AllowSameVersionUpgrades", "yes"), ("DowngradeErrorMessage", newer.as_str())];
            xml.create_element("MajorUpgrade").with_attributes(upgrade).write_empty()?;
            xml.create_element("MediaTemplate").with_attribute(("EmbedCab", "yes")).write_empty()?;
            xml.create_element("StandardDirectory").with_attribute(("Id", "ProgramFiles64Folder")).write_inner_content(|xml| {
                let directory = [("Id", "INSTALLFOLDER"), ("Name", product.name)];
                xml.create_element("Directory").with_attributes(directory).write_inner_content(|xml| {
                    for (index, (file, (component, id))) in product.files.iter().zip(&ids).enumerate() {
                        let place = [("Id", component.as_str()), ("Guid", "*")];
                        xml.create_element("Component").with_attributes(place).write_inner_content(|xml| {
                            let source = format!("$(Binaries)\\{file}");
                            let file = [("Id", id.as_str()), ("Name", file.as_str()), ("Source", source.as_str()), ("KeyPath", "yes")];
                            xml.create_element("File").with_attributes(file).write_empty()?;
                            if index == 0 && product.path {
                                let path = [
                                    ("Id", "Path"),
                                    ("Name", "PATH"),
                                    ("Value", "[INSTALLFOLDER]"),
                                    ("Part", "last"),
                                    ("Action", "set"),
                                    ("System", "yes"),
                                ];
                                xml.create_element("Environment").with_attributes(path).write_empty()?;
                            }
                            Ok(())
                        })?;
                    }
                    Ok(())
                })?;
                Ok(())
            })?;
            let feature = [("Id", "Main"), ("Title", product.name), ("Level", "1")];
            xml.create_element("Feature").with_attributes(feature).write_inner_content(|xml| {
                for (component, _) in &ids {
                    xml.create_element("ComponentRef").with_attribute(("Id", component.as_str())).write_empty()?;
                }
                Ok(())
            })?;
            Ok(())
        })?;
        Ok(())
    })?;
    Ok(xml.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_installer_names_its_files_and_replaces_a_prerelease_with_its_release() {
        let release = Version::parse("1.2.3-rc.1").unwrap();
        let product = Product {
            name: "A & B",
            manufacturer: "Example",
            description: Some("Text"),
            version: &release,
            upgrade_code: "6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f",
            path: true,
            files: &["a.exe".to_owned(), "LICENSE".to_owned()],
        };
        let text = String::from_utf8(source(&product).unwrap()).unwrap();
        for part in [
            r#"Name="A &amp; B""#,
            r#"Version="1.2.3""#,
            r#"AllowSameVersionUpgrades="yes""#,
            r#"Source="$(Binaries)\LICENSE""#,
            r#"<ComponentRef Id="Component1"/>"#,
        ] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        assert_eq!(text.matches("<Environment").count(), 1);
        assert!(!String::from_utf8(source(&Product { path: false, ..product }).unwrap()).unwrap().contains("<Environment"));
        assert!(holds(&release) && !holds(&Version::new(256, 0, 0)) && !holds(&Version::new(1, 0, 70_000)));
    }
}
