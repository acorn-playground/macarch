//! SHA-256: how discs and ROMs are known, in save states, the library and
//! the lists of known dumps.

use sha2::{Digest, Sha256};

/// The digest, in lower case hex.
pub fn hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}
