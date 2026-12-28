//! The manifest of the Swift package, which the release's tag holds at the root of the repository, beside the sources that BoltFFI writes.

use crate::code::{Expression, Type, swift, text};
use crate::release::{FRAMEWORK, Release, digest_of};
use anyhow::Result;
use std::path::Path;

/// The version of Swift's tools that the package needs.
const TOOLS: &str = "5.9";

/// The system's frameworks that the Rust code in the static library calls.
const FRAMEWORKS: [&str; 3] = ["CoreFoundation", "Security", "SystemConfiguration"];

/// The manifest. The digest in it is that of the framework in `files`.
///
/// # Errors
///
/// Fails when the framework is missing.
pub fn manifest(release: &Release, files: &Path) -> Result<String> {
    let list = |values: Vec<Expression>| Expression::List(Type::Any, values);
    let of_text = |value: &str| list(vec![text(value)]);
    let make = |function: &str, values: Vec<Expression>| Expression::Symbol(function.to_owned()).call(values);
    let archive = release.framework();
    let digest = digest_of(files, &archive)?;
    let module = format!("{FRAMEWORK}FFI");
    let binary = format!("{module}Binary");
    let target = |target: &str, needs: &str, path: &str| {
        vec![text(target).named("name"), of_text(needs).named("dependencies"), text(path).named("path")]
    };
    let mut header = target(&module, &binary, "FFI");
    header.push(text("include").named("publicHeadersPath"));
    let mut wrapper = target(FRAMEWORK, &module, "Sources");
    wrapper
        .push(list(FRAMEWORKS.iter().map(|framework| make("linkedFramework", vec![text(*framework)])).collect()).named("linkerSettings"));
    let package = Expression::From("PackageDescription", "Package").call([
        text("sendforth").named("name"),
        list(vec![make("macOS", vec![Expression::Symbol("v13".to_owned())])]).named("platforms"),
        list(vec![make("library", vec![text(FRAMEWORK).named("name"), of_text(FRAMEWORK).named("targets")])]).named("products"),
        list(vec![
            make(
                "binaryTarget",
                vec![text(binary).named("name"), text(release.asset(&archive)).named("url"), text(digest).named("checksum")],
            ),
            make("target", header),
            make("target", wrapper),
        ])
        .named("targets"),
    ]);
    swift::manifest(TOOLS, "package", &package)
}
