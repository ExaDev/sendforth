//! Directories reached through FTP.

use super::ssh::parents;
use super::{Store, below, directory, secret, variable};
use crate::digest;
use anyhow::{Context as _, Result, anyhow, ensure};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject as _;
use rustls::{ClientConfig, crypto};
use rustls_platform_verifier::Verifier;
use sendforth_core::config::{FtpEncryption, FtpStore};
use sendforth_core::unit::Unit;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use suppaftp::types::FileType;
use suppaftp::{FtpError, RustlsConnector, RustlsFtpStream, Status};

/// The port of FTP, and the one on which it is encrypted from the start.
const PORTS: (u16, u16) = (21, 990);

/// A directory on a server.
pub struct Ftp {
    settings: FtpStore,
    password: String,
    tls: Arc<ClientConfig>,
}

/// The certificates that a connection trusts: the system's, and those in `file`.
fn trust(file: Option<&str>) -> Result<Arc<ClientConfig>> {
    let mut more = Vec::new();
    if let Some(file) = file {
        for certificate in CertificateDer::pem_file_iter(file).with_context(|| format!("{file} cannot be read"))? {
            more.push(certificate.with_context(|| format!("{file} holds something that is not a certificate"))?);
        }
    }
    let provider = Arc::new(crypto::aws_lc_rs::default_provider());
    let verifier = Verifier::new_with_extra_roots(more, Arc::clone(&provider)).context("the system's certificates cannot be read")?;
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?;
    Ok(Arc::new(builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier)).with_no_client_auth()))
}

fn is_absent(error: &FtpError) -> bool {
    matches!(error, FtpError::UnexpectedResponse(response) if response.status == Status::FileUnavailable)
}

impl Ftp {
    /// The server in the entry `name` of the configuration.
    pub fn open(name: &str, settings: &FtpStore) -> Result<Self> {
        let password = secret(name).with_context(|| format!("{} is not set; it holds the password", variable(name)))?;
        Ok(Self { settings: settings.clone(), password, tls: trust(settings.certificates.as_deref())? })
    }

    /// Does `work` in a session of its own, because a server ends one that waits for long.
    fn session<T>(&self, work: impl FnOnce(&mut RustlsFtpStream) -> Result<T>) -> Result<T> {
        let host = self.settings.host.as_str();
        let connector = || RustlsConnector::from(Arc::clone(&self.tls));
        let (plain, implicit) = PORTS;
        let port = self.settings.port.unwrap_or(if self.settings.encryption == FtpEncryption::Implicit { implicit } else { plain });
        let connected = match self.settings.encryption {
            FtpEncryption::None => RustlsFtpStream::connect((host, port)),
            FtpEncryption::Explicit => RustlsFtpStream::connect((host, port)).and_then(|stream| stream.into_secure(connector(), host)),
            FtpEncryption::Implicit => RustlsFtpStream::connect_secure_implicit((host, port), connector(), host).and_then(|mut stream| {
                // The library encrypts the files either way, but only for explicit encryption does it tell the server to.
                for command in ["PBSZ 0", "PROT P"] {
                    stream.custom_command(command, &[Status::CommandOk])?;
                }
                Ok(stream)
            }),
        };
        let mut stream = connected.with_context(|| format!("no connection to {host}"))?;
        stream
            .login(&self.settings.username, &self.password)
            .with_context(|| format!("{host} does not let {} in", self.settings.username))?;
        stream.transfer_type(FileType::Binary)?;
        let result = work(&mut stream);
        // The work is done, or has failed for a better reason than this could.
        stream.quit().ok();
        result
    }
}

impl Store for Ftp {
    fn place(&self, unit: &Unit<'_>, name: &str) -> Result<String> {
        let path = below(&directory(&self.settings.path, unit)?, name);
        ensure!(!path.contains(['\r', '\n']), "`{path}` cannot be sent");
        Ok(path)
    }

    fn sha256(&self, place: &str) -> Result<Option<String>> {
        self.session(|stream| match stream.size(place) {
            Err(error) if is_absent(&error) => Ok(None),
            Err(error) => Err(error.into()),
            Ok(_) => {
                let read = stream
                    .retr(place, |content| digest::of(content).map_err(|error| FtpError::ConnectionError(std::io::Error::other(error))));
                Ok(Some(read?))
            }
        })
    }

    fn put(&self, place: &str, file: &Path, _: &str) -> Result<()> {
        let size = file.metadata()?.len();
        let part = format!("{place}.part");
        self.session(|stream| {
            for directory in parents(place) {
                match stream.mkdir(directory) {
                    // One that exists is refused in the same way as one that may not be made, which the upload then says.
                    Err(error) if !is_absent(&error) => return Err(error.into()),
                    _ => {}
                }
            }
            stream.put_file(&part, &mut File::open(file)?)?;
            // FTP says nothing about a transfer that was cut short.
            let there = u64::try_from(stream.size(&part)?)?;
            ensure!(there == size, "only {there} of {size} bytes arrived");
            if let Err(error) = stream.rm(place)
                && !is_absent(&error)
            {
                return Err(error.into());
            }
            stream.rename(part.as_str(), place).map_err(|error| anyhow!("{part} arrived and could not get its name: {error}"))
        })
    }
}
