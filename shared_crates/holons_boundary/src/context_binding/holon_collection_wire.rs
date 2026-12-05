use crate::HolonReferenceWire;
use base_types::MapString;
use core_types::HolonError;
use holons_core::core_shared_objects::transactions::TransactionContext;
use holons_core::{CollectionState, HolonCollection, HolonCollectionReadGuard, OccurrenceId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
pub struct HolonCollectionWire {
    pub state: CollectionState,
    pub members: Vec<HolonReferenceWire>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence_ids: Option<Vec<OccurrenceId>>,
    pub keyed_index: BTreeMap<MapString, usize>,
}

impl HolonCollectionWire {
    pub fn bind(self, context: &Arc<TransactionContext>) -> Result<HolonCollection, HolonError> {
        // Validate that keyed_index does not contain out-of-bounds indices.
        // This protects runtime code from panics and makes corrupted or malicious
        // wire data fail deterministically.
        //
        // NOTE: We intentionally do *not* validate that keyed_index keys match
        // the member holons' derived keys here. That stronger invariant may be
        // added later once key derivation is guaranteed to be cheap and
        // transaction-safe during bind.
        for (key, index) in &self.keyed_index {
            if *index >= self.members.len() {
                return Err(HolonError::InvalidWireFormat {
                    wire_type: "HolonCollectionWire".to_string(),
                    reason: format!(
                        "keyed_index out of bounds: key={:?} index={} members_len={}",
                        key,
                        index,
                        self.members.len()
                    ),
                });
            }
        }

        // Bind members (tx_id validation happens inside HolonReferenceWire::bind).
        let mut members = Vec::with_capacity(self.members.len());
        for member_wire in self.members {
            members.push(member_wire.bind(context)?);
        }

        HolonCollection::try_from_parts(self.state, members, self.occurrence_ids, self.keyed_index)
    }

    /// Rebinds all collection members to a different transaction context,
    /// bypassing tx_id validation. Delegates to each member's
    /// [`HolonReferenceWire::rebind`]. The caller is responsible for ensuring
    /// that the referenced identities are valid in the target context.
    pub fn rebind(self, context: &Arc<TransactionContext>) -> Result<HolonCollection, HolonError> {
        for (key, index) in &self.keyed_index {
            if *index >= self.members.len() {
                return Err(HolonError::InvalidWireFormat {
                    wire_type: "HolonCollectionWire".to_string(),
                    reason: format!(
                        "keyed_index out of bounds: key={:?} index={} members_len={}",
                        key,
                        index,
                        self.members.len()
                    ),
                });
            }
        }

        let mut members = Vec::with_capacity(self.members.len());
        for member_wire in self.members {
            members.push(member_wire.rebind(context)?);
        }

        HolonCollection::try_from_parts(self.state, members, self.occurrence_ids, self.keyed_index)
    }

    /// Summarizes this wire collection without context_binding.
    pub fn summarize(&self) -> String {
        format!(
            "HolonCollectionWire {{ state: {}, members: {}, keyed_index: {} }}",
            self.state,
            self.members.len(),
            self.keyed_index.len(),
        )
    }
}

impl From<&HolonCollection> for HolonCollectionWire {
    fn from(collection: &HolonCollection) -> Self {
        let members = collection.get_members().iter().map(HolonReferenceWire::from).collect();

        Self {
            state: collection.get_state(),
            members,
            occurrence_ids: collection.occurrence_ids().map(<[_]>::to_vec),
            keyed_index: collection.keyed_index(),
        }
    }
}

/// Projects through the restricted surface without first cloning a runtime collection.
impl From<&HolonCollectionReadGuard<'_>> for HolonCollectionWire {
    fn from(collection: &HolonCollectionReadGuard<'_>) -> Self {
        Self {
            state: collection.get_state(),
            members: collection.get_members().iter().map(HolonReferenceWire::from).collect(),
            occurrence_ids: collection.occurrence_ids().map(<[_]>::to_vec),
            keyed_index: collection.keyed_index(),
        }
    }
}

impl From<HolonCollection> for HolonCollectionWire {
    fn from(collection: HolonCollection) -> Self {
        HolonCollectionWire::from(&collection)
    }
}
