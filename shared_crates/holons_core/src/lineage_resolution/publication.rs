use crate::core_shared_objects::{holon::state::StagedState, transactions::TransactionContext};
use crate::{LineageIdentity, StagedReference};
use core_types::{HolonError, HolonId, LineageId};
use std::{collections::HashSet, sync::Arc};

/// Captures affected existing roots before a Commit can replace staged state.
/// Retained committed nodes may still have unfinished topology writes. Pure
/// graph-only domain changes do not invalidate independent settlement.
pub fn publication_lineages(
    context: &Arc<TransactionContext>,
    references: &[StagedReference],
) -> Result<HashSet<LineageId>, HolonError> {
    let mut roots = HashSet::new();
    for reference in references {
        let (state, source) = reference.staged_state_and_source()?;
        let publishes_version = match state {
            StagedState::ForUpdateNewVersion => true,
            StagedState::Committed(id) => source.as_ref() != Some(&id),
            _ => false,
        };
        if publishes_version {
            if let LineageIdentity::Saved(HolonId::Local(root)) =
                LineageIdentity::for_reference(&reference.clone().into(), context)?
            {
                roots.insert(LineageId(root));
            }
        }
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core_shared_objects::{Holon, SavedHolon},
        descriptors::test_support::{
            build_context_with_saved_holons, new_test_holon, stage_update_snapshot,
        },
    };
    use core_types::{LocalId, PropertyMap};
    #[test]
    fn graph_only_completion_does_not_become_an_evolutionary_publication() -> Result<(), HolonError>
    {
        let source = LocalId(vec![1; 39]);
        let successor = LocalId(vec![2; 39]);
        let root = LocalId(vec![3; 39]);
        let context = build_context_with_saved_holons(
            [source.clone(), successor.clone()]
                .into_iter()
                .map(|id| {
                    SavedHolon::new(
                        id,
                        PropertyMap::new(),
                        Some(root.clone()),
                        base_types::MapInteger(1),
                    )
                })
                .collect(),
            Default::default(),
        );
        for evolutionary in [false, true] {
            let staged = stage_update_snapshot(
                &context,
                source.clone(),
                new_test_holon(&context, "publication")?,
            )?;
            {
                let rc = staged.get_holon_to_commit(&context)?;
                let mut guard = rc.write().unwrap();
                let Holon::Staged(holon) = &mut *guard else {
                    panic!("staged");
                };
                holon.note_relationship_mutation(evolutionary)?;
            }
            let expected = if evolutionary {
                HashSet::from([LineageId(root.clone())])
            } else {
                HashSet::new()
            };
            assert_eq!(publication_lineages(&context, &[staged.clone()])?, expected);
            {
                let rc = staged.get_holon_to_commit(&context)?;
                let mut guard = rc.write().unwrap();
                let Holon::Staged(holon) = &mut *guard else {
                    panic!("staged");
                };
                holon.to_committed(if evolutionary {
                    successor.clone()
                } else {
                    source.clone()
                })?;
            }
            assert_eq!(
                publication_lineages(&context, &[staged])?,
                expected,
                "retained retry must preserve the original publication kind"
            );
        }
        Ok(())
    }
}
