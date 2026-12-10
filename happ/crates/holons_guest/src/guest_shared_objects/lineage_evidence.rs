//! Native committed evidence; no descriptor or ordinary navigation dependency.
use crate::persistence_layer::{
    holon_storage::{get_holon, has_visible_holon_delete},
    smartlink::expand_from_source,
};
use core_types::{HolonError, HolonId, LineageId, LocalId};
use holons_core::{lineage_resolution::LineageEvidence, RelationshipReadHint};
use type_names::CoreRelationshipTypeName;

pub(crate) struct NativeLineageEvidence;
impl NativeLineageEvidence {
    fn targets(
        &self,
        id: &LocalId,
        name: CoreRelationshipTypeName,
    ) -> Result<Vec<LocalId>, HolonError> {
        expand_from_source(id, &name.as_relationship_name())?
            .into_iter()
            .map(|link| match link.target_id {
                HolonId::Local(id) => Ok(id),
                _ => Err(HolonError::InvalidState("Lineage topology target must be local".into())),
            })
            .collect()
    }
}
impl LineageEvidence for NativeLineageEvidence {
    fn validate_root(&self, root: &LineageId, _: RelationshipReadHint) -> Result<(), HolonError> {
        let stored = get_holon(root.as_local_id())?
            .ok_or_else(|| HolonError::HolonNotFound(format!("Unknown lineage root {root:?}")))?;
        if stored.version_metadata.lineage_root() != *root
            || stored.version_metadata.lineage_id.is_some()
        {
            return Err(HolonError::InvalidState("Lineage identity is not a root Create".into()));
        }
        Ok(())
    }
    fn successors(
        &self,
        id: &LocalId,
        _: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.targets(id, CoreRelationshipTypeName::Successor)
    }
    fn predecessors(
        &self,
        id: &LocalId,
        _: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.targets(id, CoreRelationshipTypeName::Predecessor)
    }
    fn retracted(&self, id: &LocalId, _: RelationshipReadHint) -> Result<bool, HolonError> {
        has_visible_holon_delete(id)?
            .ok_or_else(|| HolonError::HolonNotFound(format!("Missing lineage version {id:?}")))
    }
}
