pub mod derived_descriptor;
pub use derived_descriptor::{construct_derived_descriptor, DerivedDescriptor};
pub(crate) mod accessor_helpers;
pub mod command_descriptor;
mod commit_effects;
pub use commit_effects::DescriptorCommitEffects;
mod constraint_applicability;
mod constraint_contributions;
mod contextual_value_type;
mod contract_contributions;
mod core_descriptor_lookup;
mod core_roles;
pub use contextual_value_type::{
    resolve_contextual_value_type, resolve_default_value_type, ContextualValueType,
    ContextualValueTypeFacts,
};
pub mod dance_descriptor;
pub mod dance_response_descriptor;
pub mod declared_relationship_descriptor;
mod declaring_owner;
mod definition_identity;
pub mod descriptor;
pub mod effective_holon_descriptor;
mod effective_schema;
mod prepared_schema;
pub use effective_schema::{
    ComputedEffectiveSchema, EffectiveContribution, EffectiveNameIndex, EffectiveVocabulary,
    RelationshipVocabulary,
};
pub use prepared_schema::{PreparedRelationship, PreparedSchema, RelationshipNavigation};
pub mod effective_relationships;
pub use effective_holon_descriptor::{
    construct_effective_holon_descriptor, EffectiveHolonDescriptor, EffectiveSchemaContribution,
};
pub mod holon_descriptor;
pub mod holon_space_descriptor;
pub mod inheritance;
pub mod inverse_relationship_descriptor;
pub mod inverse_resolution;
mod key_composition;
pub mod key_rule_descriptor;
mod kind_semantics;
pub mod operand_specification;
pub mod operator_category;
pub mod operator_descriptor;
pub mod property_descriptor;
pub mod relationship_descriptor;
mod relationship_endpoints;
pub mod resolved_operator;
#[cfg(test)]
mod schema_contract_tests;
mod schema_ownership;
#[cfg(test)]
mod semantic_products_tests;
pub mod string_matching;
mod structural_diagnosis;
#[cfg(test)]
pub(crate) mod test_support;
pub mod transaction_descriptor;
pub mod type_header;
pub mod type_membership;
mod universal_descriptor_contract;
pub mod value_constraints;
pub mod value_descriptor;
pub mod value_descriptor_subtypes;

pub use command_descriptor::CommandDescriptor;
pub use constraint_applicability::{
    applicable_descriptor_types, constraint_applies_to, constraint_applies_to_lineage,
};
pub use constraint_contributions::ConstraintContributions;
pub use contract_contributions::ContractContributions;
pub use core_descriptor_lookup::resolve_core_descriptor;
pub(crate) use core_descriptor_lookup::resolve_core_descriptor_for;
pub use core_roles::{extends_role, has_role};
pub use dance_descriptor::DanceDescriptor;
pub use dance_response_descriptor::DanceResponseDescriptor;
pub use declared_relationship_descriptor::DeclaredRelationshipDescriptor;
pub use declaring_owner::{
    index_declaring_owners, publishes_new_version, DeclaringOwner, DeclaringOwnerEvidence,
    DeclaringOwnerIncomplete, DeclaringOwnerIndex, DeclaringOwnerView,
};
pub use definition_identity::{lineage_contains, same_definition};
pub use descriptor::Descriptor;
pub(crate) use effective_relationships::bind_relationship_policy;
pub use effective_relationships::{
    effective_relationship_declaration, QualifiedRelationship, SourceResolver,
    UndeterminedNavigation,
};
pub use holon_descriptor::HolonDescriptor;
pub use holon_space_descriptor::HolonSpaceDescriptor;
pub use inheritance::{
    ancestors, classify_relationship_direction, classify_relationship_direction_in_lineage,
    effective_relationship_targets, equals_or_extends, walk_extends_chain,
    EffectiveRelationshipMember, ExtendsIter, RelationshipDirection,
};
pub use inverse_relationship_descriptor::InverseRelationshipDescriptor;
pub use inverse_resolution::resolve_inverse_relationship_name;
pub use key_composition::{
    check_key_rule_configuration, compose_key, compose_key_with_owner_view,
    declaring_owner_relationships, KeyComposition, KeyCompositionFailure, KeyInputDefect,
    KeyInputRole, KeyRuleConfigurationDefect,
};
pub use key_rule_descriptor::{
    KeyRuleDescriptor, KeyRuleResolutionError, KeyRuleSelectionDefect, KeyRuleStrategy,
    ResolvedKeyRule,
};
pub use kind_semantics::{
    DescribingCompatibility, DescriptorKindSemantics, KindResolutionError, RequiredCategory,
};
pub use operand_specification::{OperandSpecification, OperandValueTypeRule};
pub use operator_category::OperatorCategory;
pub use operator_descriptor::OperatorDescriptor;
pub use property_descriptor::{EffectiveValue, PropertyDescriptor};
pub use relationship_descriptor::{EffectiveCardinality, RelationshipDescriptor, TargetBinding};
pub use relationship_endpoints::{
    resolve_relationship_endpoint, resolve_relationship_endpoints, EndpointDeclaration,
    EndpointDefect, EndpointResolution, PreparedEndpoint, PreparedRelationshipEndpoints,
    RelationshipEndpoint,
};
pub use resolved_operator::{OperatorKind, OrderedComparison, ResolvedOperator};
pub use schema_ownership::{
    resolve_schema_ownership, schema_components, schema_dependencies, schema_rules,
    SchemaOwnershipKind, SchemaOwnershipResolution,
};
pub use string_matching::{CaseMatching, LiteralMatch};
pub use structural_diagnosis::{
    resolve_describing_type, DescribingTypeResolution, ExtendsLineageDefect,
    ExtendsLineageDiagnosis, StructuralPrerequisites, ValidExtendsLineage,
};
pub use transaction_descriptor::TransactionDescriptor;
pub use type_header::TypeHeader;
pub use type_membership::{
    classify_descriptor_lineage, classify_holon_type, has_type, require_holon_type,
};
pub use universal_descriptor_contract::{
    MemberMinimumApplicability, SubjectAbstractness, UniversalDescriptorContract,
};
pub use value_descriptor::{ValueDescriptor, ValueDescriptorKind};
pub use value_descriptor_subtypes::{
    EnumValueDescriptor, IntegerValueDescriptor, StringValueDescriptor, ValueArrayDescriptor,
};

#[cfg(test)]
mod reference_semantics_tests;

pub use accessor_helpers::effective_property_value;

pub mod value_kind;
