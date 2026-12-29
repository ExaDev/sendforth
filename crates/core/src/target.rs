//! What a Rust target triple says about the platform.

use crate::config::ForgeKind;

/// The operating system of a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Os {
    /// macOS.
    Macos,
    /// Linux.
    Linux,
    /// Windows.
    Windows,
}

impl Os {
    /// The name that people know it by.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Macos => "macOS",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }
}

/// The processor architecture of a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Arch {
    /// 64-bit Arm.
    Arm64,
    /// 64-bit x86.
    X64,
    /// Both of a Mac's, in one file.
    Universal,
}

/// The name that stands for a macOS binary with both architectures.
pub const UNIVERSAL_MACOS: &str = "universal-apple-darwin";

/// The two targets that a universal macOS binary joins.
pub const MACOS_TARGETS: [&str; 2] = ["aarch64-apple-darwin", "x86_64-apple-darwin"];

/// A target that sendforth has no names or runner for.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is not a target that can be built for; the architecture must be aarch64, x86_64 or universal, and the system macOS, Linux or Windows"
)]
pub struct UnknownTarget(String);

/// A platform that a build compiles for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The Rust target triple.
    pub triple: String,
    /// The operating system.
    pub os: Os,
    /// The architecture.
    pub arch: Arch,
}

impl Target {
    /// Reads a triple.
    ///
    /// # Errors
    ///
    /// Fails when the triple names another architecture or operating system than those above.
    pub fn parse(triple: &str) -> Result<Self, UnknownTarget> {
        let unknown = || UnknownTarget(triple.to_owned());
        let arch = match triple.split('-').next() {
            Some("aarch64") => Arch::Arm64,
            Some("x86_64") => Arch::X64,
            Some("universal") if triple == UNIVERSAL_MACOS => Arch::Universal,
            _ => return Err(unknown()),
        };
        let os = if triple.ends_with("-apple-darwin") {
            Os::Macos
        } else if triple.contains("-linux-") {
            Os::Linux
        } else if triple.contains("-windows-") {
            Os::Windows
        } else {
            return Err(unknown());
        };
        Ok(Self { triple: triple.to_owned(), os, arch })
    }

    /// GitHub's runner that compiles this target without a cross-compiler.
    #[must_use]
    pub const fn runner(&self) -> &'static str {
        match (self.os, self.arch) {
            (Os::Macos, Arch::X64) => "macos-15-intel",
            (Os::Macos, _) => "macos-15",
            (Os::Linux, Arch::Arm64) => "ubuntu-24.04-arm",
            (Os::Linux, _) => "ubuntu-24.04",
            (Os::Windows, Arch::Arm64) => "windows-11-arm",
            (Os::Windows, _) => "windows-2025",
        }
    }

    /// The runner that compiles this target in the CI service of a forge, or `None` when its label is whatever the people who run the forge chose.
    #[must_use]
    pub const fn runner_on(&self, forge: ForgeKind) -> Option<&'static str> {
        match (forge, self.os, self.arch) {
            (ForgeKind::Github | ForgeKind::Git, ..) => Some(self.runner()),
            (ForgeKind::Gitlab, Os::Linux, Arch::Arm64) => Some("saas-linux-small-arm64"),
            (ForgeKind::Gitlab, Os::Linux, _) => Some("saas-linux-small-amd64"),
            // GitLab's own macOS runners are Apple silicon, whose toolchain compiles for both.
            (ForgeKind::Gitlab, Os::Macos, _) => Some("saas-macos-medium-m1"),
            (ForgeKind::Gitlab, Os::Windows, Arch::X64) => Some("saas-windows-medium-amd64"),
            _ => None,
        }
    }

    /// The operating system's name in file names and in Go.
    #[must_use]
    pub const fn os_name(&self) -> &'static str {
        match self.os {
            Os::Macos => "darwin",
            Os::Linux => "linux",
            Os::Windows => "windows",
        }
    }

    /// The architecture's name in file names, in Go and in Debian packages.
    #[must_use]
    pub const fn arch_name(&self) -> &'static str {
        match self.arch {
            Arch::Arm64 => "arm64",
            Arch::X64 => "amd64",
            Arch::Universal => "all",
        }
    }

    /// The architecture's name in RPM and Alpine packages.
    #[must_use]
    pub const fn machine(&self) -> &'static str {
        match self.arch {
            Arch::Arm64 => "aarch64",
            Arch::X64 => "x86_64",
            Arch::Universal => "noarch",
        }
    }

    /// The file name of the program `name`.
    #[must_use]
    pub fn program(&self, name: &str) -> String {
        if self.os == Os::Windows { format!("{name}.exe") } else { name.to_owned() }
    }
}

/// The macOS targets that a universal binary joins, or the target alone.
#[must_use]
pub fn compiled_targets(triple: &str) -> Vec<&str> {
    if triple == UNIVERSAL_MACOS { MACOS_TARGETS.to_vec() } else { vec![triple] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_triple_says_what_to_build_on_and_how_files_are_named() {
        for (triple, runner, os, arch, program) in [
            ("aarch64-apple-darwin", "macos-15", "darwin", "arm64", "a"),
            ("x86_64-apple-darwin", "macos-15-intel", "darwin", "amd64", "a"),
            ("universal-apple-darwin", "macos-15", "darwin", "all", "a"),
            ("x86_64-unknown-linux-musl", "ubuntu-24.04", "linux", "amd64", "a"),
            ("aarch64-unknown-linux-gnu", "ubuntu-24.04-arm", "linux", "arm64", "a"),
            ("x86_64-pc-windows-msvc", "windows-2025", "windows", "amd64", "a.exe"),
        ] {
            let target = Target::parse(triple).unwrap();
            assert_eq!((target.runner(), target.os_name(), target.arch_name(), target.program("a").as_str()), (runner, os, arch, program));
        }
        let mac = Target::parse("x86_64-apple-darwin").unwrap();
        assert_eq!((mac.runner_on(ForgeKind::Gitlab), mac.runner_on(ForgeKind::Forgejo)), (Some("saas-macos-medium-m1"), None));
        assert!(Target::parse("wasm32-unknown-unknown").is_err());
        assert!(Target::parse("universal-pc-windows-msvc").is_err());
    }
}
