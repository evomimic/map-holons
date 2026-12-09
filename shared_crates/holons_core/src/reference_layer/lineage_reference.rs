use crate::core_shared_objects::space_read_handle::SpaceReadHandle;
use crate::{HolonReference, RelationshipReadHint, SmartReference};
use core_types::{HolonError, HolonId};

/// Immutable root affiliation. Unknown evidence is an error, never Unaffiliated.
#[derive(Clone, Debug)]
pub enum EuAffiliation {
    /// Authoritatively established absence of an EU association.
    Unaffiliated,
    /// The owning EU lineage, independently of adopted configuration.
    Affiliated(LineageReference),
}
/// An adopted exact EU configuration and its explicit lineage selections.
/// This is an operational input, not a second persisted configuration model.
#[derive(Clone, Debug)]
pub struct AdoptedEuConfiguration {
    /// The exact EU version adopted by the utilization context.
    pub configuration: SmartReference,
    /// Authoritative selected versions; omitted lineages are excluded.
    pub selections: Vec<(LineageReference, SmartReference)>,
}
/// A standalone lineage capability. It deliberately implements neither holon
/// read/write traits nor a new HolonReference variant.
#[derive(Clone, Debug)]
pub struct LineageReference {
    pub(crate) root: HolonId,
    pub(crate) space: SpaceReadHandle,
}
impl LineageReference {
    /// Derives identity from the exact saved record without selecting a version.
    pub fn from_exact(reference: &SmartReference) -> Result<Self, HolonError> {
        Ok(Self { root: reference.lineage_root_id()?, space: reference.space_read_handle() })
    }
    /// Reads root-only authoritative eligibility in this reference's access context.
    pub fn affiliation(&self) -> Result<EuAffiliation, HolonError> {
        self.space.lineage_affiliation(&self.root)
    }
    /// Selects an exact pinned reference. A later refresh never retargets it.
    pub fn resolve(
        &self,
        configuration: Option<&AdoptedEuConfiguration>,
        freshness: RelationshipReadHint,
    ) -> Result<Option<HolonReference>, HolonError> {
        self.space.resolve_lineage(self, configuration, freshness)
    }
    pub(crate) fn same_lineage(&self, other: &Self) -> bool {
        self.root == other.root && self.space.same_space(&other.space)
    }
}
