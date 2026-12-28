//! The settings that only some kinds of build have.

use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The tool that compiles a build.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BuildKind {
    /// `cargo build`.
    #[default]
    Cargo,
    /// `go build`.
    Go,
    /// `zig build`, for the project's own `build.zig`. It must take its target from `standardTargetOptions`.
    Zig,
    /// `bun build --compile`, which makes one program of a script in JavaScript or TypeScript and Bun.
    Bun,
    /// `deno compile`, which does the same with Deno.
    Deno,
    /// `maturin build`, which makes a Python wheel.
    Maturin,
    /// `poetry build`, which makes a Python wheel and a source distribution. Neither depends on the platform, so one target is enough.
    Poetry,
    /// `ko build`, which makes a container image of a Go program without Docker, as a file that `docker load` reads. The target must be a Linux one.
    Ko,
    /// `rpmbuild -bs`, which makes a source RPM of the repository and a spec file. It does not depend on the platform, so one Linux target is enough.
    SourceRpm,
    /// `jlink`, which makes a directory with a Java runtime that holds only the modules an application needs.
    Jlink,
    /// `jpackage`, which makes a Java application with its own runtime, as a directory or as an installer.
    Jpackage,
    /// `native-image` of GraalVM, which compiles a Java application to a program that needs no runtime.
    NativeImage,
    /// The commands in `run`.
    Command,
}

/// What a kind of build makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Makes {
    /// Programs, which go into an archive and into packages.
    Programs,
    /// A directory, which goes into an archive as it is.
    Tree,
    /// One file, with the archive's name and this extension.
    File(&'static str),
    /// Files that only the tool can name.
    Unknown,
}

/// What `jpackage` makes.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum JvmPackage {
    /// A directory with the application, which goes into an archive.
    #[default]
    AppImage,
    /// A package for Debian and Ubuntu.
    Deb,
    /// A package for Fedora, RHEL and openSUSE.
    Rpm,
    /// A macOS disk image.
    Dmg,
    /// A macOS installer.
    Pkg,
    /// A Windows installer package.
    Msi,
    /// A Windows installer program.
    Exe,
}

impl JvmPackage {
    /// The name that `jpackage` has for it, which is also the extension of its file.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppImage => "app-image",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Dmg => "dmg",
            Self::Pkg => "pkg",
            Self::Msi => "msi",
            Self::Exe => "exe",
        }
    }
}

/// A Java application, for the kinds that make one ready to run. The commands in the build's `run` come first, to compile its modules or its jar. Paths are from the build's directory, and take the placeholders of the archive's name.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Jvm {
    /// The module that holds the application's main class. The kind `jlink` needs one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// The main class. What the module or the jar says when left out, except for `jlink` with a module that names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_class: Option<String>,
    /// Modules to include besides those that the application's own needs, such as `jdk.crypto.ec`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<String>,
    /// The directories and jars to find modules in. The JDK's own are always found.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub module_path: Vec<Pattern>,
    /// The jar of an application that is not a module. For `jpackage`, everything beside it is packed too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jar: Option<Pattern>,
    /// What `jpackage` makes.
    pub package: JvmPackage,
}

/// How hard UPX tries.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Upx {
    /// The level, from 1, the fastest, to 9. What UPX finds best when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 9))]
    pub level: Option<u8>,
    /// Whether to use LZMA, which makes smaller programs that start slower.
    pub lzma: bool,
    /// Whether to try every method, which takes long.
    pub brute: bool,
    /// The targets whose programs to compress. Those for Linux, and for Windows on x86, when left out, because UPX makes none that macOS runs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
}

/// An archive that unpacks itself and runs a script, made with makeself from the files of the archive. It is made for each Linux and macOS target, with the archive's name and the extension `run`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelfExtracting {
    /// The shell script to run in the unpacked directory, from the repository's root. It gets the arguments that its user gives after two hyphens.
    pub script: String,
    /// What it says it is while it unpacks. The package's description when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// How it is compressed.
    #[serde(default)]
    pub compression: SelfExtractingCompression,
    /// More arguments for makeself, such as `--needroot`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
}

/// How a self-extracting archive is compressed. Its user needs the program that unpacks it.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SelfExtractingCompression {
    /// With gzip.
    #[default]
    Gzip,
    /// With bzip2.
    Bzip2,
    /// With xz.
    Xz,
    /// With Zstandard.
    Zstd,
    /// Not at all.
    None,
}
