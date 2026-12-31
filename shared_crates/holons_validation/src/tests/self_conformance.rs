//! A member definition's own conformance is separate from its usability in a contract.
//!
//! The contract of a declaring type establishes only that its members can be interpreted.
//! Each staged member is assessed against its own meta-type, under its own obligations.
use core_types::{
    CommitValidationViolation, CommitValidationViolationKind, HolonError, ValidationSubjectPath,
};
use holons_core::{HolonReference, StagedReference, WritableHolon};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName as Rule};

use super::support::{bounded_constraint, core_fixture, Fixture};
use crate::assess_commit_candidates;

const META_PROPERTY: &str = "MetaPropertyType.MetaTypeDescriptor";
const META_RELATIONSHIP: &str = "MetaRelationshipType.MetaTypeDescriptor";
const DECLARED: &str = "DeclaredRelationshipType.RelationshipType";
const DECLARING_TYPE: &str = "Book";
const MEMBERS: [&str; 2] = ["Subtitle", "References"];

fn metadata_property(
    fixture: &mut Fixture,
    name: &str,
    declared_on: &[&str],
    value_type: &str,
    required: bool,
) -> Result<(), HolonError> {
    let key = format!("{name}.MetadataProperty");
    fixture
        .node(&key)?
        .with_property_value("TypeName", name)?
        .with_property_value("DefinesInstanceTypeKind", false)?
        .with_property_value("IsValueRequired", required)?;
    fixture.link(&key, R::Extends, "PropertyType.TypeDescriptor")?;
    fixture.link(&key, R::ValueType, value_type)?;
    for descriptor in declared_on {
        fixture.link(descriptor, R::InstanceProperties, &key)?;
    }
    Ok(())
}

fn metadata_relationship(
    fixture: &mut Fixture,
    name: &str,
    declared_on: &str,
    target: &str,
) -> Result<(), HolonError> {
    let key = format!("{name}.MetadataRelationship");
    fixture
        .node(&key)?
        .with_property_value("TypeName", name)?
        .with_property_value("DefinesInstanceTypeKind", false)?
        .with_property_value("MembershipFixedAtFirstCommit", false)?;
    fixture.link(&key, R::Extends, DECLARED)?;
    fixture.link(&key, R::SourceType, declared_on)?;
    fixture.link(&key, R::TargetType, target)?;
    fixture.link(declared_on, R::InstanceRelationships, &key)
}

/// Stages a definition with its category, describer and owning Schema.
fn define(
    fixture: &mut Fixture,
    key: &str,
    parent: &str,
    meta_type: &str,
) -> Result<(), HolonError> {
    fixture.node(key)?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link(key, R::Extends, parent)?;
    fixture.link(key, R::DescribedBy, meta_type)?;
    fixture.link(key, R::ComponentOf, "CoreOwner")
}

/// A holon type declaring one property and one relationship, all conforming. The property
/// and relationship meta-types each govern the optional `Label` and required `Mandatory`.
fn conforming_definitions() -> Result<Fixture, HolonError> {
    let mut fixture = core_fixture()?;
    let root = fixture.nodes["TypeDescriptor"].clone();
    fixture.node(META_PROPERTY)?.remove_related_holons(R::Extends, vec![root])?;
    for (meta, anchor) in
        [(META_PROPERTY, "PropertyType.TypeDescriptor"), (META_RELATIONSHIP, DECLARED)]
    {
        fixture.node(meta)?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.complete_versioning(&[meta])?;
        fixture.link(meta, R::Extends, "MetaTypeDescriptor.HolonType")?;
        if anchor != DECLARED {
            let previous = fixture.nodes["MetaHolonType.MetaTypeDescriptor"].clone();
            fixture.node(anchor)?.remove_related_holons(R::DescribedBy, vec![previous])?;
        }
        fixture.link(anchor, R::DescribedBy, meta)?;
    }
    let metas = [META_PROPERTY, META_RELATIONSHIP];
    metadata_property(&mut fixture, "Label", &metas, "StringValueType.ValueType", false)?;
    metadata_property(&mut fixture, "Mandatory", &metas, "StringValueType.ValueType", true)?;
    metadata_property(
        &mut fixture,
        "MembershipFixedAtFirstCommit",
        &[META_RELATIONSHIP],
        "BooleanValueType.ValueType",
        false,
    )?;
    fixture.node("TypeName.CoreMetadataProperty")?.with_property_value("IsValueRequired", true)?;
    for edge in ["SourceType", "TargetType"] {
        metadata_relationship(&mut fixture, edge, META_RELATIONSHIP, "TypeDescriptor")?;
    }
    fixture.ensure_extends("ConstraintType.HolonType", "HolonType.TypeDescriptor")?;
    metadata_relationship(
        &mut fixture,
        "Constraints",
        "MetaTypeDescriptor.HolonType",
        "ConstraintType.HolonType",
    )?;
    // Authoring a described definition reads the collection policy of each relationship.
    let relationships: Vec<_> = fixture
        .nodes
        .keys()
        .filter(|key| key.ends_with("MetadataRelationship") || *key == "DescribedBy.Relationship")
        .cloned()
        .collect();
    for key in relationships {
        fixture
            .node(&key)?
            .with_property_value("AllowsDuplicates", false)?
            .with_property_value("IsOrdered", false)?;
    }

    define(
        &mut fixture,
        DECLARING_TYPE,
        "HolonType.TypeDescriptor",
        "MetaHolonType.MetaTypeDescriptor",
    )?;
    fixture.complete_versioning(&[DECLARING_TYPE])?;
    define(&mut fixture, "Subtitle", "PropertyType.TypeDescriptor", META_PROPERTY)?;
    fixture.link("Subtitle", R::ValueType, "StringValueType.ValueType")?;
    define_relationship(&mut fixture, "References", DECLARED, DECLARING_TYPE, DECLARING_TYPE)?;
    fixture.link(DECLARING_TYPE, R::InstanceProperties, "Subtitle")?;
    fixture.link(DECLARING_TYPE, R::InstanceRelationships, "References")?;
    for member in MEMBERS {
        fixture.node(member)?.with_property_value("Mandatory", "present")?;
    }
    Ok(fixture)
}

fn define_relationship(
    fixture: &mut Fixture,
    key: &str,
    parent: &str,
    source: &str,
    target: &str,
) -> Result<(), HolonError> {
    define(fixture, key, parent, META_RELATIONSHIP)?;
    fixture.node(key)?.with_property_value("MembershipFixedAtFirstCommit", false)?;
    fixture.link(key, R::SourceType, source)?;
    fixture.link(key, R::TargetType, target)
}

fn staged(fixture: &Fixture, key: &str) -> StagedReference {
    let HolonReference::Staged(reference) = fixture.nodes[key].clone() else { unreachable!() };
    reference
}

/// Findings of the declaring type and its members, assessed together.
fn assess(
    fixture: &Fixture,
    additional: &[&str],
) -> Result<Vec<CommitValidationViolation>, HolonError> {
    let candidates: Vec<_> = [DECLARING_TYPE]
        .iter()
        .chain(&MEMBERS)
        .chain(additional)
        .map(|key| staged(fixture, key))
        .collect();
    Ok(assess_commit_candidates(&fixture.context, &candidates)?.report.violations)
}

/// The rule and subject of each finding.
fn attributed(fixture: &Fixture, findings: &[CommitValidationViolation]) -> Vec<(String, String)> {
    let mut attributed: Vec<_> = findings
        .iter()
        .map(|finding| {
            let identity = match &finding.subject {
                ValidationSubjectPath::Holon { holon_identity }
                | ValidationSubjectPath::Property { holon_identity, .. }
                | ValidationSubjectPath::Value { holon_identity, .. } => holon_identity,
                other => panic!("unexpected subject {other:?}: {finding:#?}"),
            };
            let (key, _) = fixture
                .nodes
                .iter()
                .find(|(_, node)| &node.full_reference_id_string() == identity)
                .expect("known subject");
            (finding.rule_key.clone().unwrap_or_default(), key.clone())
        })
        .collect();
    attributed.sort();
    attributed
}

fn expected(entries: &[(Rule, &str)]) -> Vec<(String, String)> {
    let mut entries: Vec<_> =
        entries.iter().map(|(rule, key)| (rule.as_str().to_string(), key.to_string())).collect();
    entries.sort();
    entries
}

#[test]
fn member_conformance_is_reported_on_the_member_and_never_on_its_declaring_type(
) -> Result<(), HolonError> {
    let fixture = conforming_definitions()?;
    let findings = assess(&fixture, &[])?;
    assert!(findings.is_empty(), "{findings:#?}");
    for member in MEMBERS {
        let mut fixture = conforming_definitions()?;
        let node = &mut fixture.node(member)?;
        node.with_property_value("Undescribed", "value")?
            .with_property_value("Label", 42_i64)?
            .remove_property_value("Mandatory")?;
        assert_eq!(
            attributed(&fixture, &assess(&fixture, &[])?),
            expected(&[
                (Rule::NoUndescribedProperties, member),
                (Rule::BaseValueKindMatchesString, member),
                (Rule::RequiredPropertyPresence, member),
            ]),
            "{member}"
        );
    }
    Ok(())
}

#[test]
fn constraint_violation_on_a_usable_member_reports_only_that_constraint() -> Result<(), HolonError>
{
    for member in MEMBERS {
        let mut fixture = conforming_definitions()?;
        bounded_constraint(
            &mut fixture,
            "ShortLabel",
            "StringLengthConstraint.ConstraintType",
            "StringValueType.ValueType",
            None,
            Some(64),
        )?;
        fixture.node(member)?.with_property_value("Label", "x".repeat(65))?;
        let findings = assess(&fixture, &[])?;
        let [finding] = findings.as_slice() else { panic!("{member}: {findings:#?}") };
        assert!(matches!(finding.kind, CommitValidationViolationKind::ConstraintViolation { .. }));
        assert!(matches!(&finding.subject, ValidationSubjectPath::Value { property, .. }
            if property == "Label"));
        assert_eq!(attributed(&fixture, &findings)[0].1, member);

        fixture
            .node("ShortLabel")?
            .with_property_value("ValidationActivation", super::support::activation("Disabled"))?;
        assert!(assess(&fixture, &[])?.is_empty());
    }
    Ok(())
}

#[test]
fn one_missing_name_breaks_two_obligations_on_two_subjects() -> Result<(), HolonError> {
    for member in MEMBERS {
        let mut fixture = conforming_definitions()?;
        fixture.node(member)?.remove_property_value("TypeName")?;
        assert_eq!(
            attributed(&fixture, &assess(&fixture, &[])?),
            expected(&[
                (Rule::WellFormedEffectiveMemberDefinitions, DECLARING_TYPE),
                (Rule::RequiredPropertyPresence, member),
            ]),
            "{member}"
        );
    }
    Ok(())
}

/// Endpoint usability guards the interpretation of a contract. A relationship descriptor
/// that no contract declares, including every inverse, has no such consumer yet.
#[test]
fn endpoint_usability_covers_only_effective_contract_members() -> Result<(), HolonError> {
    let inverse = "InverseRelationshipType.RelationshipType";
    for parent in [DECLARED, inverse] {
        let mut fixture = conforming_definitions()?;
        fixture.node(inverse)?.with_property_value("DefinesInstanceTypeKind", true)?;
        fixture
            .node(inverse)?
            .with_property_value("IsAbstractType", true)?
            .with_property_value("MembershipFixedAtFirstCommit", false)?;
        fixture.ensure_extends(inverse, "TypeDescriptor")?;
        fixture.link(inverse, R::DescribedBy, META_RELATIONSHIP)?;
        fixture.node("OrdinaryHolon")?;
        define_relationship(&mut fixture, "Uncontracted", parent, DECLARING_TYPE, "OrdinaryHolon")?;
        fixture.node("Uncontracted")?.with_property_value("Mandatory", "present")?;
        let findings = assess(&fixture, &["Uncontracted"])?;
        assert!(findings.is_empty(), "{parent}: {findings:#?}");

        fixture.link(DECLARING_TYPE, R::InstanceRelationships, "Uncontracted")?;
        let findings = assess(&fixture, &["Uncontracted"])?;
        assert!(
            attributed(&fixture, &findings).contains(
                &expected(&[(Rule::WellFormedEffectiveMemberDefinitions, DECLARING_TYPE)])[0]
            ),
            "{parent}: {findings:#?}"
        );
    }
    // Whether a populated target conforms to its endpoint is not assessed.
    assert!(Rule::all().all(|rule| crate::dispatch::registration(rule).code != "DS-OCC-002"));
    Ok(())
}

#[test]
fn repeated_declarations_are_redeclarations_and_never_name_collisions() -> Result<(), HolonError> {
    for (collection, member) in
        [(R::InstanceProperties, "Subtitle"), (R::InstanceRelationships, "References")]
    {
        // Repeated on the declaring type itself, which staging would otherwise deduplicate.
        let mut fixture = conforming_definitions()?;
        fixture
            .node(&format!("{}.CoreMetadataRelationship", collection.as_relationship_name()))?
            .with_property_value("AllowsDuplicates", true)?;
        fixture.link(DECLARING_TYPE, collection.clone(), member)?;
        let findings = assess(&fixture, &[])?;
        assert_eq!(
            attributed(&fixture, &findings),
            expected(&[(Rule::NoInheritedMemberRedeclaration, DECLARING_TYPE)]),
            "{member}"
        );
        assert!(findings[0].message.contains("is declared more than once"), "{findings:#?}");

        // Repeated by a subtype, whose supertype remains valid.
        let mut fixture = conforming_definitions()?;
        define(&mut fixture, "Novel", DECLARING_TYPE, "MetaHolonType.MetaTypeDescriptor")?;
        fixture.complete_versioning(&["Novel"])?;
        fixture.link("Novel", collection, member)?;
        let findings = assess(&fixture, &["Novel"])?;
        assert_eq!(
            attributed(&fixture, &findings),
            expected(&[(Rule::NoInheritedMemberRedeclaration, "Novel")]),
            "{member}"
        );
        assert!(findings[0].message.contains("was declared on both"), "{findings:#?}");
    }
    Ok(())
}

#[test]
fn each_relationship_name_collision_is_reported_once() -> Result<(), HolonError> {
    // A declared pair, a declared member with a navigation-only one, and all three together.
    for (declared, navigation_only) in [(true, false), (false, true), (true, true)] {
        let mut fixture = conforming_definitions()?;
        let mut additional = Vec::new();
        // The inverse index is not authored content, so it belongs to the undescribed root.
        for (key, source, collection, included) in [
            ("OtherReferences", DECLARING_TYPE, R::InstanceRelationships, declared),
            ("IndexedReferences", "TypeDescriptor", R::SourceOf, navigation_only),
        ] {
            if included {
                define_relationship(&mut fixture, key, DECLARED, source, DECLARING_TYPE)?;
                fixture
                    .node(key)?
                    .with_property_value("TypeName", "References")?
                    .with_property_value("Mandatory", "present")?;
                fixture.link(source, collection, key)?;
                additional.push(key);
            }
        }
        let findings = assess(&fixture, &additional)?;
        let collisions = usize::from(declared) + usize::from(navigation_only);
        assert_eq!(
            attributed(&fixture, &findings),
            expected(&vec![(Rule::UniqueSemanticMemberNames, DECLARING_TYPE); collisions]),
            "{findings:#?}"
        );
        // The navigation finding names every claimant, including the declared ones.
        let from_navigation: Vec<_> =
            findings.iter().filter(|f| f.message.contains("distinct definitions")).collect();
        assert_eq!(from_navigation.len(), usize::from(navigation_only));
        if let [finding] = from_navigation[..] {
            for key in additional.iter().chain(&["References"]) {
                let identity = fixture.nodes[*key].reference_id_string();
                assert!(finding.message.contains(&identity), "{key}: {finding:#?}");
            }
        }
    }
    Ok(())
}
