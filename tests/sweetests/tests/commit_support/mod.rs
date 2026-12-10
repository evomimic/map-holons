use core_types::OccurrenceId;
use sha2::{Digest, Sha256};

/// Historical Owns key rows use the same occurrence identity when a key is reused.
pub(super) fn owns_key_index_occurrence(key: &str) -> OccurrenceId {
    let mut hasher = Sha256::new();
    hasher.update(b"map-holons:owns-key-index:v1\0");
    hasher.update(key.as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hasher.finalize()[..16]);
    OccurrenceId(bytes)
}
