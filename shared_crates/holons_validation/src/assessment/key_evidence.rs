//! Assessment-local historical key associations, without version or head selection.
use crate::AssessmentEvent;
use base_types::MapString;
use core_types::{HolonError, HolonId, TemporaryId};
use holons_core::{
    core_shared_objects::{holon::StagedState, transactions::TransactionContext},
    LineageIdentity, ReadableHolon, StagedReference,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

/// Immutable contextual evidence for one exact effective key in the local HolonSpace.
/// Different keyed entries for one lineage count once; committed history is never released.
#[derive(Debug)]
pub struct KeyEvidence {
    pub(crate) key: MapString,
    saved: BTreeSet<LineageIdentity>,
    live: BTreeSet<LineageIdentity>,
}
impl KeyEvidence {
    pub(crate) fn conflicting_lineages(
        &self,
        subject: &LineageIdentity,
    ) -> BTreeSet<LineageIdentity> {
        self.saved.iter().chain(&self.live).filter(|lineage| *lineage != subject).cloned().collect()
    }
}

/// A subject's lineage paired with the contextual evidence for its effective key.
#[derive(Clone, Debug)]
pub struct KeyClaim {
    pub(crate) evidence: Arc<KeyEvidence>,
    pub(crate) lineage: LineageIdentity,
}

/// Prepares one bounded lookup per distinct key with a claimant in `required`, which holds the
/// candidates whose key must be unique. Every candidate still contributes its live claim, so
/// an enforced subject conflicts with one that is not enforced. Abandoned candidates and
/// intermediate keys reserve nothing.
/// No-op, graph-only, and keyless subjects request no evidence or retrospective key composition.
pub(crate) fn prepare_key_evidence(
    context: &Arc<TransactionContext>,
    candidates: &[StagedReference],
    required: &HashSet<TemporaryId>,
    observer: &mut impl FnMut(AssessmentEvent),
) -> Result<HashMap<TemporaryId, KeyClaim>, HolonError> {
    if required.is_empty() {
        return Ok(HashMap::new());
    }
    let mut by_key: BTreeMap<MapString, Vec<(TemporaryId, LineageIdentity)>> = BTreeMap::new();
    for candidate in candidates {
        if !matches!(
            candidate.staged_state()?,
            StagedState::ForCreate | StagedState::ForUpdateNewVersion
        ) {
            continue;
        }
        let Some(key) = candidate.key()? else { continue };
        let lineage = LineageIdentity::for_reference(&candidate.into(), context)?;
        by_key.entry(key).or_default().push((candidate.temporary_id(), lineage));
    }
    by_key.retain(|_, claims| claims.iter().any(|(claimant, _)| required.contains(claimant)));
    let mut result = HashMap::new();
    for (key, claims) in by_key {
        observer(AssessmentEvent::PreparationOperation {
            operation: "saved_lineage_roots_by_key",
            role: "key-evidence",
            starting: true,
        });
        let saved = context.lookup().get_saved_lineage_roots_by_key(&key);
        observer(AssessmentEvent::PreparationOperation {
            operation: "saved_lineage_roots_by_key",
            role: "key-evidence",
            starting: false,
        });
        let saved =
            saved?.into_iter().map(|root| LineageIdentity::Saved(HolonId::Local(root))).collect();
        let evidence = Arc::new(KeyEvidence {
            live: claims.iter().map(|(_, lineage)| lineage.clone()).collect(),
            key,
            saved,
        });
        for (candidate, lineage) in claims {
            result.insert(candidate, KeyClaim { evidence: evidence.clone(), lineage });
        }
    }
    Ok(result)
}
