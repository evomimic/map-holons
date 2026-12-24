//! Agent Spaces domain operations through bound references; no execution authority is granted.
use crate::{
    core_shared_objects::transactions::TransactionContext, HolonReference, ReadableHolon,
    RelationshipReadHint, StagedReference, WritableHolon,
};
use base_types::MapString;
use core_types::HolonError;
use std::sync::Arc;
use type_names::{
    AgentSpaceHolonTypeName, AgentSpacePropertyTypeName, AgentSpaceRelationshipTypeName,
};

/// Descriptive personal names, preserved as supplied and independent of Agent identity.
#[derive(Default)]
pub struct PersonalName {
    pub last_name: Option<MapString>,
    pub first_name: Option<MapString>,
    pub middle_name: Option<MapString>,
}

/// Personal constitution always uses the saved Space adopted at startup.
pub fn current_personal_space(
    context: &Arc<TransactionContext>,
) -> Result<HolonReference, HolonError> {
    match context.get_space_holon()? {
        Some(space @ HolonReference::Smart(_)) => Ok(space),
        _ => Err(HolonError::InvalidState("Startup has not adopted a local HolonSpace".into())),
    }
}

/// Current saved sovereign membership, not proof of historical eligibility or authority.
#[derive(Debug)]
pub enum SovereignAgent {
    Unclaimed,
    Agent(HolonReference),
    Ambiguous,
}

/// Resolve fresh sovereign membership through the Space's bound Reference Layer.
/// Snapshot members before resolving any target to avoid holding a collection lock.
pub fn sovereign_agent(space: &HolonReference) -> Result<SovereignAgent, HolonError> {
    let related = space.related_holons_with_hint(
        AgentSpaceRelationshipTypeName::IsInteriorOf,
        RelationshipReadHint::RequireFresh,
    )?;
    let members = related
        .read()
        .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
        .get_members()
        .clone();
    Ok(match members.as_slice() {
        [] => SovereignAgent::Unclaimed,
        [agent] => SovereignAgent::Agent(agent.clone()),
        _ => SovereignAgent::Ambiguous,
    })
}

/// Stage a keyless PersonAgent and its association with the existing Space.
/// The caller owns authorization, Commit and retention for remediation/resubmission.
pub fn stage_personal_agent(
    context: &Arc<TransactionContext>,
    names: PersonalName,
) -> Result<StagedReference, HolonError> {
    if context.is_bootstrap_provisioning() || !context.staged_references()?.is_empty() {
        return Err(HolonError::InvalidState(
            "Initial PersonAgent creation requires an ordinary empty transaction; retained work must be remediated and resubmitted".into(),
        ));
    }
    let space = current_personal_space(context)?;
    if !matches!(sovereign_agent(&space)?, SovereignAgent::Unclaimed) {
        return Err(HolonError::InvalidState(
            "A sovereign association is already recorded; do not create another PersonAgent".into(),
        ));
    }
    let descriptor = context.lookup().get_saved_holon_by_key(
        &AgentSpaceHolonTypeName::PersonAgent
            .descriptor_key(AgentSpaceHolonTypeName::BioSocialAgent),
    )?;
    let mut transient = context.mutation().new_holon(None)?;
    transient.with_descriptor(descriptor.into())?;
    if let Some(value) = names.last_name {
        transient.with_property_value(AgentSpacePropertyTypeName::LastName, value)?;
    }
    if let Some(value) = names.first_name {
        transient.with_property_value(AgentSpacePropertyTypeName::FirstName, value)?;
    }
    if let Some(value) = names.middle_name {
        transient.with_property_value(AgentSpacePropertyTypeName::MiddleName, value)?;
    }
    let mut person = context.mutation().stage_new_holon(transient)?;
    person.add_related_holons(AgentSpaceRelationshipTypeName::HasInterior, vec![space])?;
    Ok(person)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::{test_support::build_context_from_generated_imports, Descriptor};
    use crate::{
        core_shared_objects::holon::SavedHolon,
        descriptors::test_support::{build_context_with_saved_holons, replace_saved_relationship},
    };
    use base_types::{MapInteger, ToBaseValue};
    use core_types::{HolonId, LocalId, PropertyMap};
    use std::collections::HashMap;
    use type_names::ToRelationshipName;

    /// Saved descriptors and an unclaimed Space; staging still uses the ordinary producer.
    fn personal_context() -> Arc<TransactionContext> {
        let context = build_context_from_generated_imports(&[
            include_str!("../../../generated/json-imports/core/root.json"),
            include_str!("../../../generated/json-imports/core/keyrules.json"),
            include_str!("../../../generated/json-imports/core/property-types.json"),
            include_str!("../../../generated/json-imports/core/relationship-types.json"),
            include_str!("../../../generated/json-imports/core/abstract-value-types.json"),
            include_str!("../../../generated/json-imports/core/concrete-value-types.json"),
            include_str!("../../../generated/json-imports/agent-spaces/schema.json"),
            r#"{"holons":[{"key":"test-space","type":"HolonSpace.HolonType"}]}"#,
        ]);
        let space = context.lookup().get_saved_holon_by_key(&"test-space".into()).unwrap();
        context.set_space_holon_id(space.holon_id()).unwrap();
        context
    }

    #[test]
    fn initial_personal_agent_omits_all_names() {
        let person = stage_personal_agent(&personal_context(), PersonalName::default()).unwrap();
        assert_eq!(person.key().unwrap(), None);
        for property in [
            AgentSpacePropertyTypeName::FirstName,
            AgentSpacePropertyTypeName::MiddleName,
            AgentSpacePropertyTypeName::LastName,
        ] {
            assert_eq!(person.property_value(property).unwrap(), None);
        }
    }

    #[test]
    fn personal_agent_is_keyless_and_preserves_supplied_name_presence_and_values() {
        let mut cases = Vec::new();
        for last in ["Example", "", " \t ", " Example "] {
            cases.push((last, None, None));
        }
        for name in ["Alex", "", " \t ", " Alex "] {
            cases.push(("Example", Some(name), None));
            cases.push(("Example", None, Some(name)));
        }
        cases.push(("Example", Some("Alex"), Some("Marie")));
        cases.push(("Example", Some(""), Some(" \t ")));
        for (last, first, middle) in cases {
            let context = personal_context();
            let person = stage_personal_agent(
                &context,
                PersonalName {
                    last_name: Some(last.into()),
                    first_name: first.map(MapString::from),
                    middle_name: middle.map(MapString::from),
                },
            )
            .unwrap();
            assert_eq!(person.key().unwrap(), None);
            for (property, expected) in [
                (AgentSpacePropertyTypeName::LastName, Some(last)),
                (AgentSpacePropertyTypeName::FirstName, first),
                (AgentSpacePropertyTypeName::MiddleName, middle),
            ] {
                assert_eq!(
                    person.property_value(property).unwrap(),
                    expected.map(ToBaseValue::to_base_value)
                );
            }
            let rule = person.effective_descriptor().unwrap().effective_key_rule().unwrap();
            assert_eq!(
                rule.holon().holon_id().unwrap(),
                context
                    .lookup()
                    .get_saved_holon_by_key(&"Canonical.NoneRule".into())
                    .unwrap()
                    .holon_id()
            );
            let interior =
                person.related_holons(AgentSpaceRelationshipTypeName::HasInterior).unwrap();
            let interior = interior.read().unwrap();
            assert_eq!(interior.get_members().len(), 1);
            assert_eq!(
                interior.get_members()[0].holon_id().unwrap(),
                current_personal_space(&context).unwrap().holon_id().unwrap()
            );
            assert_eq!(context.staged_references().unwrap().len(), 1);
        }
    }

    #[test]
    fn sovereign_observation_refreshes_cached_absence_and_preserves_ambiguity(
    ) -> Result<(), HolonError> {
        let ids: Vec<_> = (1..=3).map(|n| LocalId(vec![n; 39])).collect();
        let context = build_context_with_saved_holons(
            ids.iter()
                .map(|id| SavedHolon::new(id.clone(), PropertyMap::new(), None, MapInteger(1)))
                .collect(),
            HashMap::new(),
        );
        let space_id = HolonId::Local(ids[0].clone());
        let agent_id = HolonId::Local(ids[1].clone());
        let other_id = HolonId::Local(ids[2].clone());
        let space = HolonReference::smart_from_id(context.space_read_handle(), space_id.clone());
        assert!(matches!(sovereign_agent(&space)?, SovereignAgent::Unclaimed));
        let name = AgentSpaceRelationshipTypeName::IsInteriorOf.to_relationship_name();
        replace_saved_relationship(
            &context,
            space_id.clone(),
            name.clone(),
            vec![agent_id.clone()],
        );
        let SovereignAgent::Agent(agent) = sovereign_agent(&space)? else {
            panic!("fresh association")
        };
        assert_eq!(agent.holon_id()?, agent_id);
        replace_saved_relationship(&context, space_id, name, vec![agent_id, other_id]);
        assert!(matches!(sovereign_agent(&space)?, SovereignAgent::Ambiguous));
        Ok(())
    }

    #[test]
    fn unavailable_space_is_not_reported_as_unclaimed() {
        let context = build_context_with_saved_holons(Vec::new(), HashMap::new());
        let missing = HolonReference::smart_from_id(
            context.space_read_handle(),
            HolonId::Local(LocalId(vec![42; 39])),
        );
        assert!(sovereign_agent(&missing).is_err());
    }
}
