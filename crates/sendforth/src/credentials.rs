//! The secrets that steps take from the environment, which is the only place they are read from.

use crate::{announcing, delivering};
use anyhow::{Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sendforth_core::config::{Config, MacFormat, MacSignature};
use std::process::Command;

/// The certificate that signs macOS programs, and its password.
pub(crate) const APPLE_CERTIFICATE: [&str; 2] = ["APPLE_CERTIFICATE_P12", "APPLE_CERTIFICATE_PASSWORD"];
/// The certificate that signs macOS installer packages, when it is in a file of its own.
pub(crate) const APPLE_INSTALLER: [&str; 2] = ["APPLE_INSTALLER_CERTIFICATE_P12", "APPLE_INSTALLER_CERTIFICATE_PASSWORD"];
/// The key for Apple's notary service, its id and its issuer.
pub(crate) const APPLE_NOTARY: [&str; 3] = ["APPLE_NOTARY_KEY", "APPLE_NOTARY_KEY_ID", "APPLE_NOTARY_ISSUER_ID"];
/// An OpenPGP secret key and its passphrase.
pub(crate) const GPG: [&str; 2] = ["GPG_PRIVATE_KEY", "GPG_PASSPHRASE"];
/// A minisign secret key and its password.
pub(crate) const MINISIGN: [&str; 2] = ["MINISIGN_PRIVATE_KEY", "MINISIGN_PASSWORD"];
/// A cosign private key and its password.
pub(crate) const COSIGN: [&str; 2] = ["COSIGN_PRIVATE_KEY", "COSIGN_PASSWORD"];

/// The two parts of a user token of Maven Central.
pub(crate) const MAVEN_CENTRAL: [&str; 2] = ["MAVEN_CENTRAL_USERNAME", "MAVEN_CENTRAL_PASSWORD"];
/// The SSH key of an account at the AUR.
pub(crate) const AUR: [&str; 1] = ["AUR_SSH_PRIVATE_KEY"];
/// The key for a Chocolatey feed.
pub(crate) const CHOCOLATEY: [&str; 1] = ["CHOCOLATEY_API_KEY"];
/// The account of an SDKMAN vendor.
pub(crate) const SDKMAN: [&str; 2] = ["SDKMAN_VENDOR_EMAIL", "SDKMAN_VENDOR_PASSWORD"];
/// What `snapcraft export-login` wrote.
pub(crate) const SNAPCRAFT: [&str; 1] = ["SNAPCRAFT_STORE_CREDENTIALS"];

/// The value of a variable that is set and not empty, as a workflow sets one whose secret does not exist.
pub(crate) fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Fails unless every one of these variables is set, and names all that are not.
pub(crate) fn require(names: &[&str], purpose: &str) -> Result<()> {
    let missing: Vec<&str> = names.iter().copied().filter(|name| variable(name).is_none()).collect();
    if !missing.is_empty() {
        bail!("{purpose} needs {}, which this job does not have; nothing was made", missing.join(", "));
    }
    Ok(())
}

/// The bytes of a secret that is a file: the text itself, or its Base64.
pub(crate) fn file(value: &str) -> Vec<u8> {
    let compact: String = value.split_whitespace().collect();
    STANDARD.decode(compact).unwrap_or_else(|_| value.as_bytes().to_vec())
}

/// The starts of the names of variables that hold a secret for one of several servers.
const PREFIXES: &[&str] = &[announcing::SECRETS, delivering::SECRETS];

/// Whether the variable holds a secret of this program's own steps.
fn is_own(name: &str) -> bool {
    let named = [
        &APPLE_CERTIFICATE[..],
        &APPLE_INSTALLER,
        &APPLE_NOTARY,
        &GPG,
        &MINISIGN,
        &COSIGN,
        &MAVEN_CENTRAL,
        &AUR,
        &CHOCOLATEY,
        &SDKMAN,
        &SNAPCRAFT,
    ]
    .concat();
    named.contains(&name) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Keeps the secrets of this program's own steps from a tool that has no use for them, such as a compiler that runs the build scripts of every dependency.
pub(crate) fn withhold(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(is_own) {
            command.env_remove(name);
        }
    }
}

/// The secrets that each step needs and this process does not have, and the permissions, for a person to compare with the workflow.
pub(crate) fn absent(config: &Config) -> Vec<String> {
    let mut needed: Vec<(String, Vec<&str>)> = Vec::new();
    for (name, build) in &config.build {
        let Some(macos) = &build.macos else { continue };
        let mut names = Vec::new();
        if macos.signature == MacSignature::DeveloperId {
            names.extend(APPLE_CERTIFICATE);
        }
        if macos.notarise {
            names.extend(APPLE_NOTARY);
        }
        let step = format!("`build` of the macOS targets of {name}");
        let installer = macos.signature == MacSignature::DeveloperId && macos.formats.contains(&MacFormat::Pkg);
        needed.push((if installer { format!("{step}, with an installer certificate,") } else { step }, names));
    }
    if config.publish.maven.is_some() {
        needed.push(("`publish maven`".to_owned(), MAVEN_CENTRAL.into_iter().chain(GPG.first().copied()).collect()));
    }
    let taps = &config.taps;
    for (step, used, names) in [
        ("`tap aur`", !taps.aur.is_empty(), &AUR[..]),
        ("`tap chocolatey`", !taps.chocolatey.is_empty(), &CHOCOLATEY),
        ("`tap sdkman`", !taps.sdkman.is_empty(), &SDKMAN),
        ("`tap snap`", !taps.snap.is_empty(), &SNAPCRAFT),
    ] {
        needed.push((step.to_owned(), if used { names.to_vec() } else { Vec::new() }));
    }
    let uploads = delivering::needed(&config.uploads);
    needed.push(("`deliver`".to_owned(), uploads.iter().map(String::as_str).collect()));
    let channels = announcing::needed(&config.announce);
    needed.push(("`announce`".to_owned(), channels.iter().map(String::as_str).collect()));
    let mut names = Vec::new();
    if config.sign.gpg.is_some() {
        names.extend(GPG.first());
    }
    if config.sign.minisign {
        names.extend(MINISIGN.first());
    }
    let key = config.sign.sigstore.as_ref().and_then(|sigstore| sigstore.key.as_deref());
    names.extend(key.and_then(|key| key.strip_prefix("env://")));
    needed.push(("`sign`".to_owned(), names));
    let absent = needed.into_iter().filter_map(|(step, names)| {
        let names: Vec<&str> = names.into_iter().filter(|name| variable(name).is_none()).collect();
        (!names.is_empty()).then(|| format!("the job that runs {step} needs {}, which is not set here", names.join(", ")))
    });
    let mut notes: Vec<String> = absent.collect();
    let keyless = config.sign.sigstore.as_ref().is_some_and(|sigstore| sigstore.key.is_none());
    if keyless || config.sign.attestations {
        notes.push("the job that runs `sign` needs the permission `id-token: write`".to_owned());
    }
    if config.sign.attestations {
        notes.push("the job that runs `sign` needs the permission `attestations: write`".to_owned());
    }
    if !config.images.is_empty() {
        let names = config.images.values().flat_map(|image| &image.names).map(|name| name.as_str()).collect::<Vec<_>>().join(", ");
        notes.push(format!("the job that runs `image` needs a credential that can push to {names}"));
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compiler_gets_no_secret_of_a_later_step() {
        for name in ["GPG_PASSPHRASE", "SENDFORTH_UPLOAD_MIRROR", "SENDFORTH_ANNOUNCE_CHAT"] {
            assert!(is_own(name), "{name}");
        }
        assert!(!is_own("PATH") && !is_own("SENDFORTH_VERSION"));
    }

    #[test]
    fn a_secret_file_is_text_or_base64() {
        assert_eq!(file("aGVs\nbG8=\n"), b"hello");
        assert_eq!(file("-----BEGIN KEY-----\nabc\n"), b"-----BEGIN KEY-----\nabc\n");
    }

    #[test]
    fn a_missing_secret_is_named_with_the_step_that_needs_it() {
        let config: Config = toml::from_str(
            "[build.demo.macos]\nsignature = 'developer-id'\nnotarise = true\nformats = ['pkg']\n[sign]\nattestations = true\n[sign.gpg]\n[sign.sigstore]\nkey = 'env://SENDFORTH_TEST_NO_SUCH_KEY'\n[images.demo]\nnames = ['example.com/demo']\n[publish.maven]\n[taps.aur.demo-bin]\n[taps.sdkman.demo]\n[uploads.mirror]\nkind = 'ftp'\nhost = 'example.com'\nusername = 'demo'\n[announce.channels.chat]\nkind = 'slack'\n",
        )
        .unwrap();
        let notes = absent(&config).join("\n");
        for name in [
            "APPLE_CERTIFICATE_P12",
            "APPLE_NOTARY_ISSUER_ID",
            "installer certificate",
            "GPG_PRIVATE_KEY",
            "`tap aur` needs AUR_SSH_PRIVATE_KEY",
            "SDKMAN_VENDOR_PASSWORD",
            "`publish maven` needs MAVEN_CENTRAL_USERNAME",
            "`deliver` needs SENDFORTH_UPLOAD_MIRROR",
            "`announce` needs SENDFORTH_ANNOUNCE_CHAT",
            "SENDFORTH_TEST_NO_SUCH_KEY",
            "id-token",
            "example.com/demo",
        ] {
            assert!(notes.contains(name), "{notes}");
        }
        let error = require(&["SENDFORTH_TEST_NO_SUCH_KEY"], "signing").unwrap_err().to_string();
        assert!(error.contains("SENDFORTH_TEST_NO_SUCH_KEY"), "{error}");
    }
}
