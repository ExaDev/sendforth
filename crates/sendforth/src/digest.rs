//! SHA-256 digests of files.

use anyhow::Result;
use sha2::{Digest as _, Sha256};
use std::io::Read;

/// The digest of everything `source` holds, in hexadecimal.
///
/// # Errors
///
/// Fails when the source cannot be read.
pub fn of(mut source: impl Read) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        let Some(part) = buffer.get(..read).filter(|part| !part.is_empty()) else { break };
        hash.update(part);
    }
    Ok(hex(&hash.finalize()))
}

/// Bytes in hexadecimal.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
