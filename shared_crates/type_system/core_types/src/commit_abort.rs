//! Error-channel diagnostics for an aborted outer Commit or LoadHolons call.

use crate::{HolonError, TemporaryId};
use serde::{Deserialize, Serialize};

const DISCRIMINATOR: &str = "MAP_COMMIT_ABORT:";
const VERSION: u8 = 1;

/// The failure that prevented local publication, scoped to the invoking transaction.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitAbort {
    version: u8,
    tx_id: u64,
    error: HolonError,
    candidate: Option<TemporaryId>,
}

impl CommitAbort {
    /// Adds the candidate identity to an error propagating from a persistence pass.
    pub fn candidate_error(error: HolonError, candidate: TemporaryId) -> HolonError {
        HolonError::CommitAborted {
            error: Box::new(error),
            candidate: Some(candidate.0.to_string()),
        }
    }

    /// Frames the diagnostic as one ASCII field so guest error display adds no escaping.
    pub fn encode(tx_id: u64, error: HolonError) -> Result<String, serde_json::Error> {
        let (error, candidate) = match error {
            HolonError::CommitAborted { error, candidate } => {
                (*error, candidate.and_then(|id| uuid::Uuid::parse_str(&id).ok()).map(TemporaryId))
            }
            error => (error, None),
        };
        let bytes = serde_json::to_vec(&Self { version: VERSION, tx_id, error, candidate })?;
        Ok(format!("{DISCRIMINATOR}{}", hex::encode(bytes)))
    }

    pub fn decode(message: &str, tx_id: u64) -> Option<HolonError> {
        let encoded = message.strip_prefix(DISCRIMINATOR)?;
        let diagnostic: Self = serde_json::from_slice(&hex::decode(encoded).ok()?).ok()?;
        if diagnostic.version != VERSION || diagnostic.tx_id != tx_id {
            return None;
        }
        Some(HolonError::CommitAborted {
            error: Box::new(diagnostic.error),
            candidate: diagnostic.candidate.map(|id| id.0.to_string()),
        })
    }

    /// Recognizes the outer guest error field in the conductor's Wasmer display envelope.
    /// The pinned runtime emits the WasmError location followed by Guest("…") on its first line.
    pub fn decode_conductor_error(message: &str, tx_id: u64) -> Option<HolonError> {
        let message = message
            .strip_prefix("Wasm runtime error while working with Ribosome: RuntimeError: ")?;
        let mut lines = message.lines();
        let location_and_error = lines.next()?;
        if !lines.all(|line| line.starts_with("    at ")) {
            return None;
        }
        let (location, guest) = location_and_error.split_once(": ")?;
        let (module, line) = location.rsplit_once(':')?;
        if !module.split("::").all(|part| {
            let mut bytes = part.bytes();
            bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
                && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        }) || line.is_empty()
            || !line.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        line.parse::<u32>().ok()?;
        Self::decode(guest.strip_prefix("Guest(\"")?.strip_suffix("\")")?, tx_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_exact_frame_version_and_transaction() {
        let error = HolonError::CommitFailure("quoted \"diagnostic\"\nwith a newline".into());
        let candidate = TemporaryId(uuid::Uuid::from_u128(42));
        let failure = CommitAbort::candidate_error(error, candidate);
        let encoded = CommitAbort::encode(7, failure.clone()).unwrap();
        assert_eq!(CommitAbort::decode(&encoded, 7), Some(failure.clone()));
        assert_eq!(CommitAbort::decode(&encoded, 8), None);
        assert_eq!(CommitAbort::decode(&format!("arbitrary prose {encoded}"), 7), None);
        assert_eq!(CommitAbort::decode(&format!("{encoded}00"), 7), None);
        let wrapper = format!(
            "Wasm runtime error while working with Ribosome: RuntimeError: holons_guest::dances_guest::dance_adapter:17: Guest(\"{encoded}\")"
        );
        assert_eq!(CommitAbort::decode_conductor_error(&wrapper, 7), Some(failure.clone()));
        let relocated =
            wrapper.replace("holons_guest::dances_guest::dance_adapter", "other::guest");
        assert_eq!(CommitAbort::decode_conductor_error(&relocated, 7), Some(failure));
        let prose = wrapper.replace("holons_guest::dances_guest::dance_adapter", "nested error");
        assert_eq!(CommitAbort::decode_conductor_error(&prose, 7), None);
        assert_eq!(CommitAbort::decode_conductor_error(&format!("nested {wrapper}"), 7), None);
        assert_eq!(
            CommitAbort::decode_conductor_error(&format!("{wrapper}\npost-flush error"), 7),
            None
        );

        let unknown = CommitAbort {
            version: VERSION + 1,
            tx_id: 7,
            error: HolonError::CommitFailure("unknown version".into()),
            candidate: None,
        };
        let unknown =
            format!("{DISCRIMINATOR}{}", hex::encode(serde_json::to_vec(&unknown).unwrap()));
        assert_eq!(CommitAbort::decode(&unknown, 7), None);
    }
}
