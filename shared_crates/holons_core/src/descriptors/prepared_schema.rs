//! Compact prepared metadata; contains identities and values, never bound handles.
use super::{
    ComputedEffectiveSchema, Descriptor, RelationshipDescriptor, RelationshipDirection,
    TargetBinding,
};
use crate::{HolonReference, ReadableHolon, RelationshipCachePolicy};
use base_types::BaseValue;
use core_types::{HolonError, HolonId, RelationshipName};
use serde::{Deserialize, Serialize};
use type_names::{CoreDefinitionRole, CorePropertyTypeName};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelationshipNavigation {
    Disabled,
    Singular,
    Plural,
}

impl RelationshipNavigation {
    pub(crate) fn from_descriptor(
        relationship: &RelationshipDescriptor,
    ) -> Result<Self, HolonError> {
        Ok(match relationship.effective_cardinality()?.maximum {
            Some(0) => Self::Disabled,
            Some(1) => Self::Singular,
            _ => Self::Plural,
        })
    }

    pub(crate) fn matches(self, singular: Option<bool>) -> bool {
        self != Self::Disabled && singular.is_none_or(|value| value == (self == Self::Singular))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreparedRelationship {
    pub identity: String,
    pub name: RelationshipName,
    /// Scalar projection acquired through RelationshipDescriptor in the construction guest.
    pub policy: RelationshipCachePolicy,
    pub updateable: bool,
    /// Prepared for the complete contract, including members outside type navigation.
    #[serde(default)]
    pub navigation: Option<RelationshipNavigation>,
    /// Restrictive OR lifecycle policy; inverse directions author no membership and carry false.
    /// `None` means the fact was not prepared. Readable malformed declarations retain their error.
    #[serde(default)]
    pub membership_fixed_at_first_commit: Option<Result<bool, HolonError>>,
    /// Local completed physical-target binding of this exact direction.
    #[serde(default)]
    pub target_binding: Option<Result<TargetBinding, HolonError>>,
    /// Local completed `IsDefinitional` value of this exact direction.
    #[serde(default)]
    pub is_definitional: Option<Result<bool, HolonError>>,
}

impl PreparedRelationship {
    /// Prepares relationship facts through the descriptor's existing semantic accessors.
    pub(crate) fn from_descriptor(
        relationship: &RelationshipDescriptor,
    ) -> Result<Self, HolonError> {
        let navigation = RelationshipNavigation::from_descriptor(relationship)?;
        let (derived, membership_fixed_at_first_commit) =
            relationship.policy_with_fixed_membership()?;
        let holon = relationship.holon();
        Ok(Self {
            identity: holon.full_reference_id_string(),
            name: relationship.base_relationship_name()?,
            policy: derived.policy,
            updateable: derived.direction == RelationshipDirection::Declared,
            navigation: Some(navigation),
            membership_fixed_at_first_commit: Some(membership_fixed_at_first_commit),
            target_binding: Some(prepare_target_binding(holon)?),
            is_definitional: Some(prepare_boolean_fact(
                holon,
                CorePropertyTypeName::IsDefinitional,
            )?),
        })
    }

    /// Reads the prepared fixed-membership policy without reinterpreting descriptor properties.
    pub fn membership_fixed_at_first_commit(&self) -> Result<bool, HolonError> {
        prepared_fact(&self.membership_fixed_at_first_commit, "MembershipFixedAtFirstCommit")
    }

    /// Reads the prepared target binding of this exact relationship direction.
    pub fn target_binding(&self) -> Result<TargetBinding, HolonError> {
        prepared_fact(&self.target_binding, "TargetBinding")
    }

    /// Reads the prepared definitional classification of this exact relationship direction.
    pub fn is_definitional(&self) -> Result<bool, HolonError> {
        prepared_fact(&self.is_definitional, "IsDefinitional")
    }

    /// Tests prepared navigation limits and the source's committed state without reading schema.
    /// Missing navigation metadata is an error; inverse navigation requires a committed source.
    pub(crate) fn is_available(
        &self,
        committed: bool,
        singular: Option<bool>,
    ) -> Result<bool, HolonError> {
        let navigation = self.navigation.ok_or_else(|| {
            HolonError::InvalidState("Missing prepared navigation classification".into())
        })?;
        Ok(navigation.matches(singular) && (committed || self.updateable))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreparedSchema {
    /// Strategy classification acquired during construction, including readable defects.
    #[serde(default)]
    pub key_rule_strategy: Option<Result<super::KeyRuleStrategy, super::KeyRuleSelectionDefect>>,
    /// Restrictive HolonType lifecycle permission, computed from the same lineage.
    /// Readable malformed declarations retain their error; storage failures abort preparation.
    #[serde(default)]
    pub instance_deletion_allowed: Option<Result<bool, HolonError>>,
    /// Restrictive HolonType permission to publish successors of instances, with the same
    /// separation of retained declaration errors from aborting read failures.
    #[serde(default)]
    pub instance_versioning_allowed: Option<Result<bool, HolonError>>,
    pub relationships: Vec<PreparedRelationship>,
    pub lineage: Vec<HolonId>,
    pub navigation_origins: Vec<(HolonId, usize, bool)>,
    /// Full source navigation identities, including maximum-zero declarations, aligned with origins.
    pub navigation_members: Vec<HolonId>,
    /// Declaring type and local position, in the same order as each effective product.
    pub origins: Vec<Vec<(HolonId, usize)>>,
}
impl PreparedSchema {
    pub(super) fn compute(computed: &ComputedEffectiveSchema) -> Result<Self, HolonError> {
        let mut prepared = Self {
            instance_deletion_allowed: Some(prepare_instance_deletion_permission(
                &computed.lineage,
            )?),
            instance_versioning_allowed: Some(prepare_instance_versioning_permission(
                &computed.lineage,
            )?),
            ..Self::default()
        };
        prepared.key_rule_strategy = Some(computed.classify_effective_key_rule()?);
        let mut policies = std::collections::HashSet::new();
        let navigation = computed.navigable_relationships()?;
        // A meta-type's explicit declared contract licenses its descriptor
        // instances even when endpoint filtering omits it from that meta-type's
        // own navigation. Policy metadata must retain those exact declarations.
        for occurrence in computed
            .contributions(type_names::CoreRelationshipTypeName::InstanceRelationships)
            .iter()
            .chain(navigation.iter())
        {
            if !policies.insert(occurrence.member.full_reference_id_string()) {
                continue;
            }
            let relationship = RelationshipDescriptor::from_holon(occurrence.member.clone());
            prepared.relationships.push(PreparedRelationship::from_descriptor(&relationship)?);
        }
        if computed.lineage.iter().all(|reference| matches!(reference, HolonReference::Smart(_))) {
            prepared.navigation_members = computed
                .navigable_relationships()?
                .iter()
                .map(|entry| entry.member.holon_id())
                .collect::<Result<_, _>>()?;
            prepared.navigation_origins = computed
                .navigable_relationships()?
                .iter()
                .map(|entry| {
                    Ok((
                        entry.declared_on.holon_id()?,
                        entry.local_position,
                        matches!(
                            entry.source_collection,
                            type_names::CoreRelationshipTypeName::SourceOf
                        ),
                    ))
                })
                .collect::<Result<_, HolonError>>()?;
            prepared.lineage =
                computed.lineage.iter().map(ReadableHolon::holon_id).collect::<Result<_, _>>()?;
            prepared.origins = computed
                .collections
                .iter()
                .map(|collection| {
                    collection
                        .occurrences
                        .iter()
                        .map(|occurrence| {
                            Ok((occurrence.declared_on.holon_id()?, occurrence.local_position))
                        })
                        .collect::<Result<Vec<_>, HolonError>>()
                })
                .collect::<Result<_, _>>()?;
        }
        Ok(prepared)
    }

    pub fn read(reference: &HolonReference) -> Result<Self, HolonError> {
        match reference.property_value(CorePropertyTypeName::PreparedSchema)? {
            Some(base_types::BaseValue::StringValue(value)) => serde_json::from_str(&value.0)
                .map_err(|error| HolonError::InvalidParameter(error.to_string())),
            _ => Err(HolonError::InvalidParameter("Missing prepared schema metadata".into())),
        }
    }
}

/// Computes the restrictive permission without resolving another Extends edge.
/// The outer Result distinguishes operational failures from malformed declaration values.
pub(crate) fn prepare_instance_deletion_permission(
    lineage: &[HolonReference],
) -> Result<Result<bool, HolonError>, HolonError> {
    prepare_restrictive_permission(lineage, CorePropertyTypeName::InstanceDeletionAllowed)
}

/// Computes the restrictive AND of local versioning permissions over a self-first lineage.
pub(crate) fn prepare_instance_versioning_permission(
    lineage: &[HolonReference],
) -> Result<Result<bool, HolonError>, HolonError> {
    prepare_restrictive_permission(lineage, CorePropertyTypeName::InstanceVersioningAllowed)
}

/// A false local value anywhere in the lineage denies; it cannot be relaxed by a descendant.
/// Every local value is read, so a decisive false never hides missing or malformed evidence.
fn prepare_restrictive_permission(
    lineage: &[HolonReference],
    property: CorePropertyTypeName,
) -> Result<Result<bool, HolonError>, HolonError> {
    let mut allowed = true;
    for descriptor in lineage {
        match prepare_boolean_fact(descriptor, property.clone())? {
            Ok(value) => allowed &= value,
            Err(HolonError::EmptyField(_)) => {
                return Ok(Err(HolonError::InvalidState(format!(
                    "{property:?} is missing from a holon type descriptor"
                ))));
            }
            Err(error) => return Ok(Err(error)),
        }
    }
    Ok(Ok(allowed))
}

/// Computes the restrictive OR over a declared relationship's self-first specialization
/// lineage, through the Core declared-relationship root recognized by its role key. A true
/// local value fixes membership and cannot be relaxed by a descendant. Every local value is
/// read: default completion supplies each one, so a missing or malformed value is
/// unestablished evidence wherever it occurs, never an implicit false or hidden by a true.
pub(crate) fn prepare_fixed_membership(
    lineage: &[HolonReference],
) -> Result<Result<bool, HolonError>, HolonError> {
    let mut fixed = false;
    for descriptor in lineage {
        match prepare_boolean_fact(descriptor, CorePropertyTypeName::MembershipFixedAtFirstCommit)?
        {
            Ok(value) => fixed |= value,
            Err(HolonError::EmptyField(_)) => {
                return Ok(Err(HolonError::InvalidState(
                    "MembershipFixedAtFirstCommit is missing from a declared relationship descriptor"
                        .into(),
                )));
            }
            Err(error) => return Ok(Err(error)),
        }
        // A specialization may reuse the root's TypeName; only the role key identifies the root.
        if super::has_role(descriptor, CoreDefinitionRole::DeclaredRelationshipType)? {
            return Ok(Ok(fixed));
        }
    }
    Ok(Err(HolonError::InvalidState(
        "Declared relationship lineage has no DeclaredRelationshipType root".into(),
    )))
}

/// Prepares the local physical-target binding with readable defects retained.
pub(super) fn prepare_target_binding(
    holon: &HolonReference,
) -> Result<Result<TargetBinding, HolonError>, HolonError> {
    prepare_local_fact(holon, CorePropertyTypeName::TargetBinding, "Enum", |value| match value {
        BaseValue::EnumValue(value) => Some(TargetBinding::from_enum_name(value.0 .0.as_str())),
        _ => None,
    })
}

/// Reads one completed local Boolean; the outer Result reports read failures only.
pub(super) fn prepare_boolean_fact(
    holon: &HolonReference,
    property: CorePropertyTypeName,
) -> Result<Result<bool, HolonError>, HolonError> {
    prepare_local_fact(holon, property, "Boolean", |value| match value {
        BaseValue::BooleanValue(value) => Some(Ok(value.0)),
        _ => None,
    })
}

/// Reads one completed local property and classifies readable defects as inner errors.
/// `parse` returns `None` for a value that is not of the `expected` kind.
fn prepare_local_fact<T>(
    holon: &HolonReference,
    property: CorePropertyTypeName,
    expected: &str,
    parse: impl FnOnce(&BaseValue) -> Option<Result<T, HolonError>>,
) -> Result<Result<T, HolonError>, HolonError> {
    Ok(match holon.property_value(property.clone())? {
        Some(value) => parse(&value).unwrap_or_else(|| {
            Err(HolonError::UnexpectedValueType(format!("{value:?}"), expected.into()))
        }),
        None => Err(HolonError::EmptyField(format!("{property:?}"))),
    })
}

/// Distinguishes an unprepared fact from a retained declaration error.
fn prepared_fact<T: Clone>(
    fact: &Option<Result<T, HolonError>>,
    name: &str,
) -> Result<T, HolonError> {
    fact.clone().ok_or_else(|| HolonError::InvalidParameter(format!("Missing prepared {name}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{
        build_context, new_declared_relationship_descriptor_holon, new_holon_type_descriptor,
    };
    use crate::WritableHolon;
    use type_names::CoreRelationshipTypeName as R;

    #[test]
    fn preparation_records_key_rule_strategies_and_selection_defects() -> Result<(), HolonError> {
        use crate::descriptors::test_support::build_key_rule_context;
        use crate::descriptors::{
            resolve_core_descriptor, KeyRuleSelectionDefect, KeyRuleStrategy,
        };

        let context = build_key_rule_context()?;
        for (selection, expected) in [
            (Some("Canonical.NoneRule"), Ok(KeyRuleStrategy::None)),
            (Some("Canonical.TypeNameRule"), Ok(KeyRuleStrategy::TypeName)),
            (Some("NoneRule.KeyRuleType"), Err(KeyRuleSelectionDefect::StrategyDescriptorSelected)),
            (None, Err(KeyRuleSelectionDefect::MissingSelection)),
        ] {
            let mut target = new_holon_type_descriptor(&context, "subject", "Subject")?;
            if let Some(key) = selection {
                target.add_related_holons(
                    R::InstanceKeyRule,
                    vec![resolve_core_descriptor(&context, key)?],
                )?;
            }
            let computed = ComputedEffectiveSchema::resolve(&target.into())?;
            let prepared = PreparedSchema::compute(&computed)?;
            assert_eq!(prepared.key_rule_strategy, Some(expected), "selection {selection:?}");
        }
        Ok(())
    }

    #[test]
    fn deletion_projection_preserves_restriction_and_field_errors() -> Result<(), HolonError> {
        use crate::descriptors::test_support::new_test_holon;
        let context = build_context();
        let mut child = new_test_holon(&context, "child")?;
        let mut parent = new_test_holon(&context, "parent")?;
        child.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, true)?;
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, false)?;
        assert_eq!(
            prepare_instance_deletion_permission(&[child.clone().into(), parent.clone().into()])?,
            Ok(false)
        );
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, true)?;
        assert_eq!(
            prepare_instance_deletion_permission(&[child.clone().into(), parent.clone().into()])?,
            Ok(true)
        );
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, "invalid")?;
        let malformed = prepare_instance_deletion_permission(&[child.into(), parent.into()])?;
        assert!(matches!(malformed, Err(HolonError::UnexpectedValueType(_, _))));
        let missing = new_test_holon(&context, "missing")?;
        assert!(matches!(
            prepare_instance_deletion_permission(&[missing.into()])?,
            Err(HolonError::InvalidState(_))
        ));
        let prepared = PreparedSchema {
            instance_deletion_allowed: Some(malformed.clone()),
            ..Default::default()
        };
        let restored: PreparedSchema =
            serde_json::from_str(&serde_json::to_string(&prepared).unwrap()).unwrap();
        assert_eq!(restored.instance_deletion_allowed, Some(malformed));
        Ok(())
    }

    #[test]
    fn deletion_projection_does_not_cache_operational_errors_as_field_errors(
    ) -> Result<(), HolonError> {
        use crate::descriptors::test_support::build_context_with_read_errors;
        use core_types::{HolonId, LocalId};
        let id = HolonId::Local(LocalId(vec![71; 39]));
        // Even an error shaped like a semantic field failure originated from I/O here.
        let error = HolonError::UnexpectedValueType("backend error".into(), "Boolean".into());
        let context = build_context_with_read_errors(
            vec![],
            Default::default(),
            std::collections::HashMap::from([(id.clone(), error.clone())]),
        );
        let reference = HolonReference::smart_from_id(context.space_read_handle(), id);
        assert_eq!(prepare_instance_deletion_permission(&[reference]), Err(error));
        Ok(())
    }

    /// One local policy declaration in a test lineage.
    #[derive(Clone, Copy, Debug)]
    enum Local {
        Set(bool),
        Missing,
        Malformed,
    }
    use Local::{Malformed, Missing, Set};

    /// Builds a self-first lineage of descriptors carrying the given local declarations.
    fn lineage_with(
        context: &std::sync::Arc<crate::core_shared_objects::transactions::TransactionContext>,
        property: CorePropertyTypeName,
        values: &[Local],
    ) -> Result<Vec<HolonReference>, HolonError> {
        use crate::descriptors::test_support::new_test_holon;
        values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let mut descriptor = new_test_holon(context, &format!("{property:?}-{index}"))?;
                match value {
                    Set(value) => {
                        descriptor.with_property_value(property.clone(), *value)?;
                    }
                    Malformed => {
                        descriptor.with_property_value(property.clone(), "invalid")?;
                    }
                    Missing => {}
                }
                Ok(descriptor.into())
            })
            .collect()
    }

    /// Creates the Core declared-relationship root, recognized by its role key.
    fn declared_root(
        context: &std::sync::Arc<crate::core_shared_objects::transactions::TransactionContext>,
        fixed: bool,
    ) -> Result<crate::TransientReference, HolonError> {
        let mut root = crate::descriptors::test_support::new_declared_relationship_type_descriptor(
            context,
            CoreDefinitionRole::DeclaredRelationshipType.key(),
        )?;
        root.with_property_value(CorePropertyTypeName::MembershipFixedAtFirstCommit, fixed)?;
        Ok(root)
    }

    #[test]
    fn restrictive_permissions_read_every_local_value() -> Result<(), HolonError> {
        let context = build_context();
        for (property, prepare) in [
            (
                CorePropertyTypeName::InstanceDeletionAllowed,
                prepare_instance_deletion_permission
                    as fn(&[HolonReference]) -> Result<Result<bool, HolonError>, HolonError>,
            ),
            (
                CorePropertyTypeName::InstanceVersioningAllowed,
                prepare_instance_versioning_permission,
            ),
        ] {
            for (values, expected) in [
                ([Set(true), Set(true)], Ok(true)),
                ([Set(true), Set(false)], Ok(false)),
                ([Set(false), Set(true)], Ok(false)),
            ] {
                let lineage = lineage_with(&context, property.clone(), &values)?;
                assert_eq!(prepare(&lineage)?, expected, "{property:?} {values:?}");
            }
            // A decisive false must not hide incomplete evidence elsewhere in the lineage.
            for values in [[Set(true), Missing], [Set(false), Missing], [Missing, Set(false)]] {
                let lineage = lineage_with(&context, property.clone(), &values)?;
                let result = prepare(&lineage)?;
                assert!(
                    matches!(result, Err(HolonError::InvalidState(_))),
                    "{values:?} {result:?}"
                );
            }
            for values in [[Set(true), Malformed], [Set(false), Malformed], [Malformed, Set(false)]]
            {
                let lineage = lineage_with(&context, property.clone(), &values)?;
                let result = prepare(&lineage)?;
                assert!(
                    matches!(result, Err(HolonError::UnexpectedValueType(_, ref kind)) if kind == "Boolean"),
                    "{values:?} {result:?}"
                );
            }
        }

        let malformed = prepare_instance_versioning_permission(&lineage_with(
            &context,
            CorePropertyTypeName::InstanceVersioningAllowed,
            &[Malformed],
        )?)?;
        let prepared = PreparedSchema {
            instance_versioning_allowed: Some(malformed.clone()),
            ..Default::default()
        };
        let restored: PreparedSchema =
            serde_json::from_str(&serde_json::to_string(&prepared).unwrap()).unwrap();
        assert_eq!(restored.instance_versioning_allowed, Some(malformed));
        let unprepared: PreparedSchema = serde_json::from_str(
            r#"{"relationships":[],"lineage":[],"navigation_origins":[],"navigation_members":[],"origins":[]}"#,
        )
        .unwrap();
        assert_eq!(unprepared.instance_versioning_allowed, None);
        Ok(())
    }

    #[test]
    fn fixed_membership_reads_every_declaration_through_the_core_root() -> Result<(), HolonError> {
        use crate::descriptors::test_support::{
            new_declared_relationship_type_descriptor, new_test_holon,
        };
        let context = build_context();
        let property = CorePropertyTypeName::MembershipFixedAtFirstCommit;
        let root = declared_root(&context, false)?;
        // Ancestors above the Core root are outside the declared-relationship contract.
        let above_root = new_test_holon(&context, "above")?;
        let with_root = |values: &[Local]| -> Result<Vec<HolonReference>, HolonError> {
            let mut lineage = lineage_with(&context, property.clone(), values)?;
            lineage.push(root.clone().into());
            lineage.push(above_root.clone().into());
            Ok(lineage)
        };
        for (values, expected) in [
            ([Set(false), Set(false)], false),
            ([Set(false), Set(true)], true),
            ([Set(true), Set(false)], true),
            ([Set(true), Set(true)], true),
        ] {
            assert_eq!(prepare_fixed_membership(&with_root(&values)?)?, Ok(expected), "{values:?}");
        }
        // A decisive true must not hide incomplete evidence before the root.
        for values in [[Set(true), Missing], [Set(false), Missing]] {
            let result = prepare_fixed_membership(&with_root(&values)?)?;
            assert!(matches!(result, Err(HolonError::InvalidState(_))), "{values:?} {result:?}");
        }
        for values in [[Set(true), Malformed], [Set(false), Malformed]] {
            let result = prepare_fixed_membership(&with_root(&values)?)?;
            assert!(
                matches!(result, Err(HolonError::UnexpectedValueType(_, _))),
                "{values:?} {result:?}"
            );
        }

        // A specialization reusing the root's TypeName does not end the walk early.
        let mut same_name = new_declared_relationship_type_descriptor(&context, "same-name")?;
        same_name.with_property_value(property.clone(), false)?;
        let mut lineage = lineage_with(&context, property.clone(), &[Set(false)])?;
        lineage.push(same_name.clone().into());
        lineage.extend(with_root(&[Set(true)])?);
        assert_eq!(prepare_fixed_membership(&lineage)?, Ok(true));

        // Without the Core root, even an explicit true is unestablished evidence.
        for rootless in
            [lineage_with(&context, property.clone(), &[Set(true)])?, vec![same_name.into()]]
        {
            let result = prepare_fixed_membership(&rootless)?;
            assert!(matches!(result, Err(HolonError::InvalidState(_))), "{result:?}");
        }
        Ok(())
    }

    #[test]
    fn completed_defaults_are_policy_evidence_while_omissions_are_not() -> Result<(), HolonError> {
        use crate::descriptors::test_support::{
            new_descriptor_holon, new_property_descriptor_holon,
        };
        let context = build_context();
        let boolean = new_holon_type_descriptor(&context, "boolean-value", "Boolean")?;
        let mut meta = new_holon_type_descriptor(&context, "meta", "Meta")?;
        let mut licensed = Vec::new();
        for (property, default) in [
            (CorePropertyTypeName::InstanceVersioningAllowed, true),
            (CorePropertyTypeName::MembershipFixedAtFirstCommit, false),
        ] {
            let mut definition = new_property_descriptor_holon(
                &context,
                &format!("{property:?}-definition"),
                &format!("{property:?}"),
                true,
                boolean.clone().into(),
            )?;
            definition.with_property_value(CorePropertyTypeName::DefaultValue, default)?;
            licensed.push(definition.into());
        }
        meta.add_related_holons(R::InstanceProperties, licensed)?;

        let mut holon_type = new_descriptor_holon(&context, "versioned", "Versioned", "Holon")?;
        let omitted = [HolonReference::from(holon_type.clone())];
        assert!(matches!(
            prepare_instance_versioning_permission(&omitted)?,
            Err(HolonError::InvalidState(_))
        ));
        holon_type.with_descriptor(meta.clone().into())?;
        assert_eq!(prepare_instance_versioning_permission(&[holon_type.into()])?, Ok(true));

        let mut relationship =
            crate::descriptors::test_support::new_declared_relationship_type_descriptor(
                &context,
                CoreDefinitionRole::DeclaredRelationshipType.key(),
            )?;
        let omitted = [HolonReference::from(relationship.clone())];
        assert!(matches!(prepare_fixed_membership(&omitted)?, Err(HolonError::InvalidState(_))));
        relationship.with_descriptor(meta.into())?;
        assert_eq!(prepare_fixed_membership(&[relationship.into()])?, Ok(false));
        Ok(())
    }

    #[test]
    fn staged_and_freshly_computed_types_prepare_the_same_lifecycle_facts() -> Result<(), HolonError>
    {
        use crate::descriptors::test_support::{new_relationship_descriptor_holon, new_test_holon};
        let context = build_context();
        // Staging keeps edges only to committable targets, so ancestors are staged first and
        // both subjects below share them.
        let stage = |holon| -> Result<HolonReference, HolonError> {
            Ok(context.mutation().stage_new_holon(holon)?.into())
        };
        let mut parent = new_holon_type_descriptor(&context, "parent", "Parent")?;
        parent.with_property_value(CorePropertyTypeName::InstanceVersioningAllowed, false)?;
        let parent = stage(parent)?;
        let root = declared_root(&context, true)?;
        let constraint_type = stage(new_holon_type_descriptor(
            &context,
            "cardinality-type",
            "CardinalityConstraint",
        )?)?;
        let mut constraint = new_test_holon(&context, "bounds")?;
        constraint.add_related_holons(R::DescribedBy, vec![constraint_type])?;
        constraint.with_property_value("Minimum", 0i64)?;
        constraint.with_property_value("Maximum", 1i64)?;
        let mut declared = new_relationship_descriptor_holon(
            &context,
            "fixed",
            "Fixed",
            parent.clone(),
            parent.clone(),
        )?;
        declared
            .with_property_value(CorePropertyTypeName::MembershipFixedAtFirstCommit, false)?
            .with_property_value(CorePropertyTypeName::IsDefinitional, true)?
            .with_property_value(
                CorePropertyTypeName::TargetBinding,
                base_types::BaseValue::EnumValue(base_types::MapEnumValue(base_types::MapString(
                    "Lineage".into(),
                ))),
            )?;
        declared.add_related_holons(R::Extends, vec![stage(root)?])?;
        declared.add_related_holons(R::Constraints, vec![stage(constraint)?])?;
        let declared = stage(declared)?;
        let mut subject = new_holon_type_descriptor(&context, "subject", "Subject")?;
        subject.with_property_value(CorePropertyTypeName::InstanceVersioningAllowed, true)?;
        subject.add_related_holons(R::Extends, vec![parent])?;
        subject.add_related_holons(R::InstanceRelationships, vec![declared.clone()])?;

        let facts = |target: HolonReference| -> Result<_, HolonError> {
            let prepared = PreparedSchema::compute(&ComputedEffectiveSchema::resolve(&target)?)?;
            assert_eq!(prepared.relationships.len(), 1);
            let relationship = &prepared.relationships[0];
            Ok((
                prepared.instance_versioning_allowed.clone(),
                relationship.membership_fixed_at_first_commit()?,
                relationship.target_binding()?,
                relationship.is_definitional()?,
            ))
        };
        let fresh = facts(subject.clone().into())?;
        assert_eq!(fresh, (Some(Ok(false)), true, TargetBinding::Lineage, true));
        let staged = context.mutation().stage_new_holon(subject.clone())?;
        assert_eq!(facts(staged.into())?, fresh);
        assert!(RelationshipDescriptor::from_holon(declared).membership_fixed_at_first_commit()?);
        Ok(())
    }

    #[test]
    fn policy_projection_keeps_explicit_contract_members_outside_meta_type_endpoint_lineage(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let endpoint =
            new_holon_type_descriptor(&context, "relationship-root", "RelationshipType")?;
        let mut meta_type =
            new_holon_type_descriptor(&context, "meta-relationship", "MetaRelationshipType")?;
        let mut declared = new_declared_relationship_descriptor_holon(
            &context,
            "source-type",
            "SourceType",
            endpoint.clone().into(),
            endpoint.into(),
        )?;
        declared.with_property_value("IsDefinitional", true)?;
        let constraint_type =
            new_holon_type_descriptor(&context, "cardinality-type", "CardinalityConstraint")?;
        let mut constraint = super::super::test_support::new_test_holon(&context, "bounds")?;
        constraint.add_related_holons(R::DescribedBy, vec![constraint_type.into()])?;
        constraint.with_property_value("Minimum", 0i64)?;
        constraint.with_property_value("Maximum", 1i64)?;
        declared.add_related_holons(R::Constraints, vec![constraint.into()])?;
        meta_type.add_related_holons(R::InstanceRelationships, vec![declared.clone().into()])?;
        let computed = ComputedEffectiveSchema::resolve(&meta_type.into())?;
        assert!(computed.navigable_relationships()?.is_empty());
        let prepared = PreparedSchema::compute(&computed)?;
        assert_eq!(prepared.relationships.len(), 1);
        assert_eq!(
            prepared.relationships[0].identity,
            HolonReference::from(declared).full_reference_id_string()
        );
        assert_eq!(prepared.relationships[0].policy, RelationshipCachePolicy::Reuse);
        assert!(prepared.relationships[0].updateable);
        Ok(())
    }
}
