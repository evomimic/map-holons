//! Prepared descriptor facts and their fixed rule handlers.
//!
//! Preparation is split by family so a structural finding survives an unavailable
//! kind or contract product. Commit orchestration supplies one product set per
//! subject and supplies exact referenced definitions to these methods.

use std::collections::BTreeMap;

use base_types::BaseValue;
use core_types::{CommitValidationViolationKind, HolonError};
use holons_core::{
    descriptors::{
        same_definition, ContractContributions, DescriptorKindSemantics, EndpointDefect,
        ExtendsLineageDefect, KindResolutionError, RelationshipEndpoint, StructuralPrerequisites,
    },
    HolonReference, ReadableHolon,
};
use type_names::{
    CoreDefinitionRole, CorePropertyTypeName, CoreRelationshipTypeName, CoreValidationRuleName,
};

use crate::diagnostics::rule_finding;
use crate::{ResolvedValidationBinding, ValidationCollector};

#[derive(Clone, Copy, Debug)]
enum DiagnosticKind {
    Violation,
    UnresolvedDependency,
}

#[derive(Clone, Debug)]
struct PreparedDiagnostic {
    kind: DiagnosticKind,
    message: String,
}

/// One distinct property definition claiming a semantic name in a contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PropertyNameClaim {
    pub member: holons_core::DefinitionIdentity,
    pub declared_on: holons_core::DefinitionIdentity,
}

/// Usability facts are independent of contract acceptance and scoped to their consumers.
#[derive(Clone)]
pub(crate) struct ContractInterpretation {
    pub vocabulary_usable: bool,
    pub other_vocabulary_defect: bool,
    pub property_name_collisions: BTreeMap<String, Vec<PropertyNameClaim>>,
    pub unusable_properties: std::collections::HashSet<holons_core::DefinitionIdentity>,
    pub unusable_values: std::collections::HashSet<holons_core::DefinitionIdentity>,
}
impl Default for ContractInterpretation {
    fn default() -> Self {
        Self {
            vocabulary_usable: true,
            other_vocabulary_defect: false,
            property_name_collisions: BTreeMap::new(),
            unusable_properties: Default::default(),
            unusable_values: Default::default(),
        }
    }
}

/// Findings prepared from kernel products, keyed by their canonical rule identity.
/// Each rule translates only its own entries into the common finding model.
/// Prepare each family once per subject, using the same unchanged input
/// snapshot that supplied its kernel products. Discard the products on a read error.
#[derive(Clone)]
pub struct DescriptorRuleProducts {
    diagnoses: std::sync::Arc<crate::assessment::structural_diagnoses::StructuralDiagnoses>,
    diagnostics: BTreeMap<CoreValidationRuleName, Vec<PreparedDiagnostic>>,
}

impl DescriptorRuleProducts {
    pub(crate) fn new(
        diagnoses: std::sync::Arc<crate::assessment::structural_diagnoses::StructuralDiagnoses>,
    ) -> Self {
        Self { diagnoses, diagnostics: BTreeMap::new() }
    }
    fn diagnose(
        &self,
        member: &HolonReference,
    ) -> Result<std::sync::Arc<holons_core::ExtendsLineageDiagnosis>, HolonError> {
        self.diagnoses.get(member)
    }

    pub(crate) fn violation(&mut self, rule: CoreValidationRuleName, message: String) {
        self.diagnostics
            .entry(rule)
            .or_default()
            .push(PreparedDiagnostic { kind: DiagnosticKind::Violation, message });
    }

    pub(crate) fn unresolved(&mut self, rule: CoreValidationRuleName, message: String) {
        self.diagnostics
            .entry(rule)
            .or_default()
            .push(PreparedDiagnostic { kind: DiagnosticKind::UnresolvedDependency, message });
    }

    /// Translate every drained subject-lineage defect, independently of classification.
    /// A rootless non-root holon is not a descriptor by kernel classification;
    /// incompatible meta-type selection is handled separately by DS-KIND-005.
    /// Structural preparation diagnoses the governing descriptor separately.
    pub fn prepare_structure(&mut self, prerequisites: &StructuralPrerequisites) {
        use CoreValidationRuleName::*;
        let lineage = &prerequisites.subject_lineage;
        for defect in &lineage.defects {
            match defect {
                ExtendsLineageDefect::MultipleParents { subject, count } => self.violation(
                    AtMostOneDirectParent,
                    format!(
                        "Holon {} has {count} direct Extends parents; retain at most one.",
                        subject.reference_id_string()
                    ),
                ),
                ExtendsLineageDefect::Cycle { path, repeated_descriptor } => self.violation(
                    AcyclicExtendsLineage,
                    format!(
                        "Extends lineage repeats {repeated_descriptor} after [{}]; remove the cyclic parent edge.",
                        path.iter().map(|member| member.reference_id_string()).collect::<Vec<_>>().join(" -> ")
                    ),
                ),
                ExtendsLineageDefect::WrongTermination { terminal } => self.violation(
                    ExtendsLineageTerminatesAtTypeDescriptor,
                    format!(
                        "Parented Extends lineage terminates at {} instead of {}; connect it to the TypeDescriptor role.",
                        terminal.reference_id_string(),
                        CoreDefinitionRole::TypeDescriptor.key()
                    ),
                ),
                ExtendsLineageDefect::RootHasParent => self.violation(
                    UniqueTypeDescriptorRoot,
                    format!(
                        "The {} role has an Extends parent; remove that edge.",
                        CoreDefinitionRole::TypeDescriptor.key()
                    ),
                ),
            }
        }
    }

    /// Read only graph-derived kind products after structural diagnosis.
    /// Descriptor-only checks use the kernel's classification; universal
    /// compatibility checks still apply to ordinary holons.
    pub fn prepare_kind(
        &mut self,
        prerequisites: &StructuralPrerequisites,
        roots: &DescriptorKindSemantics,
    ) -> Result<(), HolonError> {
        use CoreValidationRuleName::*;
        let Some(subject_lineage) = prerequisites.subject_lineage.valid_lineage() else {
            return Ok(());
        };
        let subject = (subject_lineage.subject()).clone();
        let is_descriptor = roots.is_descriptor(subject_lineage)?;
        // Reuse the diagnosed lineage: a concrete property is a leaf definition,
        // while abstract property families may still specialize one another.
        if let Some(parent) = subject_lineage.members().get(1) {
            if subject_lineage.contains_role_from(parent, CoreDefinitionRole::PropertyType)? {
                match parent.property_value(CorePropertyTypeName::IsAbstractType)? {
                    Some(BaseValue::BooleanValue(value)) if value.0 => {}
                    Some(BaseValue::BooleanValue(_)) => self.violation(
                        AbstractPropertyParent,
                        format!(
                            "Descriptor {} extends concrete property {}; only abstract property descriptors may be extended.",
                            subject.reference_id_string(), parent.reference_id_string()
                        ),
                    ),
                    _ => self.unresolved(
                        AbstractPropertyParent,
                        format!(
                            "Cannot establish whether property parent {} is abstract; a local Boolean IsAbstractType value is required.",
                            parent.reference_id_string()
                        ),
                    ),
                }
            }
        }

        if is_descriptor {
            let local_anchor = match subject
                .property_value(CorePropertyTypeName::DefinesInstanceTypeKind)?
            {
                Some(BaseValue::BooleanValue(value)) => Some(value.0),
                None => {
                    self.violation(LocalInstanceKindAnchorDesignation, format!(
                        "Descriptor {} lacks its local Boolean DefinesInstanceTypeKind designation.",
                        subject.reference_id_string()
                    ));
                    None
                }
                Some(value) => {
                    self.violation(LocalInstanceKindAnchorDesignation, format!(
                        "Descriptor {} has local DefinesInstanceTypeKind with value kind {:?}; a Boolean is required.",
                        subject.reference_id_string(),
                        value.kind(),
                    ));
                    None
                }
            };
            if local_anchor == Some(true) {
                match subject.property_value(CorePropertyTypeName::IsAbstractType)? {
                    Some(BaseValue::BooleanValue(value)) if value.0 => {}
                    other => {
                        let actual = match other {
                            Some(BaseValue::BooleanValue(value)) => format!("Boolean {}", value.0),
                            Some(value) => format!("{:?}", value.kind()),
                            None => "no value".into(),
                        };
                        self.violation(
                            InstanceKindAnchorsAreAbstract,
                            format!(
                                "Instance-kind anchor {} must have IsAbstractType true; found {actual}.",
                                subject.reference_id_string()
                            ),
                        );
                    }
                }
            }
            // A missing or malformed local designation is already diagnosed and
            // cannot be treated as a reliable nearest-kind result.
            if local_anchor.is_some() {
                let kind = match roots.assess_instance_type_kind(subject_lineage) {
                    Ok(kind) => Some(kind),
                    Err(KindResolutionError::InvalidDesignation { descriptor, .. }) => {
                        self.unresolved(TypeDescriptorRootKindException, format!(
                            "Descriptor {} depends on descriptor {} with an invalid local instance-kind designation.",
                            subject.reference_id_string(), descriptor.reference_id_string()
                        ));
                        None
                    }
                    Err(KindResolutionError::Read(error)) => return Err(error),
                };
                if let Some(kind) = kind {
                    let is_root =
                        subject_lineage.subject_has_role(CoreDefinitionRole::TypeDescriptor);
                    if (is_root && kind.is_some()) || (!is_root && kind.is_none()) {
                        self.violation(TypeDescriptorRootKindException, format!(
                            "Descriptor {} has instance kind {:?}; only TypeDescriptor {} may have none.",
                            subject.reference_id_string(),
                            kind.as_ref().map(|kind| kind.reference_id_string()),
                            CoreDefinitionRole::TypeDescriptor.key()
                        ));
                    }
                }
            }
        }
        if let Some((_, governing_lineage)) = prerequisites.valid_lineages() {
            if is_descriptor != roots.is_meta_type(governing_lineage)? {
                self.violation(DescriptorMetaTypeCorrespondence, format!(
                    "Holon {} has incompatible descriptor/meta-type correspondence with its direct describer.",
                    subject.reference_id_string()
                ));
            }
        }
        let compatibility = match roots.assess_describing_lineages_compatible(prerequisites) {
            Ok(compatibility) => compatibility,
            Err(KindResolutionError::InvalidDesignation { descriptor, .. }) => {
                self.unresolved(
                    DescribingCategoryCompatibility,
                    format!(
                        "Holon {} depends on descriptor {} with an invalid instance-kind designation.",
                        subject.reference_id_string(), descriptor.reference_id_string()
                    ),
                );
                return Ok(());
            }
            Err(KindResolutionError::Read(error)) => return Err(error),
        };
        if let Some(compatibility) = compatibility {
            match compatibility.category_matches {
                Some(true) => {}
                Some(false) => self.violation(DescribingCategoryCompatibility, format!(
                    "Holon {} uses a describing type outside its graph-derived required category.",
                    subject.reference_id_string()
                )),
                None => self.unresolved(DescribingCategoryCompatibility, format!(
                    "Holon {} cannot resolve the required describing category because its instance-kind anchor has no unique direct describer.",
                    subject.reference_id_string()
                )),
            }
        }
        Ok(())
    }

    /// Reads the describing type's abstractness for a subject whose bindings require it to be
    /// concrete. No other rule consumes this product.
    pub(crate) fn prepare_concrete_describing_type(
        &mut self,
        prerequisites: &StructuralPrerequisites,
    ) -> Result<(), HolonError> {
        use CoreValidationRuleName::ConcreteDescribingType;
        let Some((_, governing_lineage)) = prerequisites.valid_lineages() else { return Ok(()) };
        let describing_type = governing_lineage.subject();
        match describing_type.property_value(CorePropertyTypeName::IsAbstractType)? {
            Some(BaseValue::BooleanValue(value)) if value.0 => self.violation(
                ConcreteDescribingType,
                format!(
                    "Describing type {} must be concrete.",
                    describing_type.reference_id_string()
                ),
            ),
            Some(BaseValue::BooleanValue(_)) => {}
            _ => self.unresolved(
                ConcreteDescribingType,
                "Describing-type abstractness is unusable.".into(),
            ),
        }
        Ok(())
    }

    /// Assess the contract defined by this descriptor, preserving additive
    /// contribution identity and provenance before name normalization.
    ///
    /// DS-CONTRACT-003 covers these structural fields: required singular `TypeName` on
    /// each member; required singular `ValueType` on property members; and
    /// required singular `SourceType` and `TargetType` on relationship members, each
    /// selecting a structurally valid descriptor, whether abstract or concrete.
    /// Optional scalar fields are singular by the property map representation.
    /// Constraint declaration configuration is checked by the Schema-scoped
    /// constraint declaration assessment, not here.
    /// This establishes only that members can be interpreted. Default, key, value, inverse,
    /// endpoint compatibility, collection and occurrence policies are assessed elsewhere.
    pub fn prepare_contract(
        &mut self,
        contributions: &ContractContributions,
        kind_roots: &DescriptorKindSemantics,
    ) -> Result<(), HolonError> {
        self.prepare_contract_interpretation(contributions, kind_roots).map(|_| ())
    }

    fn prepare_contract_interpretation(
        &mut self,
        contributions: &ContractContributions,
        kind_roots: &DescriptorKindSemantics,
    ) -> Result<ContractInterpretation, HolonError> {
        let mut interpretation = ContractInterpretation::default();
        self.prepare_namespace(
            &contributions.properties,
            &MemberNamespace { name: "property", expected_kind: CoreDefinitionRole::PropertyType },
            kind_roots,
            &mut interpretation,
        )?;
        self.prepare_namespace(
            &contributions.relationships,
            &MemberNamespace {
                name: "relationship",
                expected_kind: CoreDefinitionRole::DeclaredRelationshipType,
            },
            kind_roots,
            &mut interpretation,
        )?;
        Ok(interpretation)
    }

    /// Validates a lossless projection without constructing any transient result graph.
    pub(crate) fn prepare_effective_schema(
        &mut self,
        projection: &holons_core::descriptors::ComputedEffectiveSchema,
        kind_roots: &DescriptorKindSemantics,
    ) -> Result<ContractInterpretation, HolonError> {
        use holons_core::descriptors::EffectiveVocabulary;
        use CoreValidationRuleName::*;
        let interpretation =
            self.prepare_contract_interpretation(&projection.contract_contributions(), kind_roots)?;
        for source in [
            CoreRelationshipTypeName::AffordsDance,
            CoreRelationshipTypeName::AffordsCommand,
            CoreRelationshipTypeName::Constraints,
            CoreRelationshipTypeName::ValidationBindings,
        ] {
            let mut seen = Vec::<&HolonReference>::new();
            for entry in projection.contributions(source.clone()) {
                let mut repeated = false;
                for prior in &seen {
                    if same_definition(prior, &entry.member)? {
                        repeated = true;
                        break;
                    }
                }
                if repeated {
                    self.violation(NoInheritedMemberRedeclaration, format!("Repeated {source:?} member {} at {} local position {}; remove the later declaration.", entry.member.reference_id_string(), entry.declared_on.reference_id_string(), entry.local_position));
                }
                seen.push(&entry.member);
            }
        }
        // Derived property/value payloads have no HolonType navigation vocabulary.
        if self.diagnoses.existing(&projection.target)?.is_some_and(|d| {
            d.encountered_role(CoreDefinitionRole::PropertyType)
                || d.encountered_role(CoreDefinitionRole::ValueType)
        }) {
            return Ok(interpretation);
        }
        for (vocabulary, role) in [
            (EffectiveVocabulary::Dances, CoreDefinitionRole::DanceType),
            (EffectiveVocabulary::Commands, CoreDefinitionRole::CommandType),
            (EffectiveVocabulary::Relationships, CoreDefinitionRole::RelationshipType),
        ] {
            if matches!(vocabulary, EffectiveVocabulary::Relationships)
                && !projection.defines_holon_instances()?
            {
                continue;
            }
            let index = if matches!(vocabulary, EffectiveVocabulary::Relationships) {
                let navigation = projection.relationship_vocabulary()?;
                self.report_undetermined_navigation(navigation.undetermined);
                navigation.index
            } else {
                projection.name_index(vocabulary)?
            };
            let mut named_entries = index.entries.iter().collect::<Vec<_>>();
            named_entries.sort_by(|left, right| left.0.cmp(right.0));
            for (name, occurrences) in &named_entries {
                // Repeating one definition is a redeclaration, not a name collision.
                let mut definitions = std::collections::HashSet::new();
                let mut claimants = Vec::new();
                for entry in occurrences.iter() {
                    if definitions.insert(self.diagnoses.identity(&entry.member)?) {
                        claimants.push(entry);
                    }
                }
                // `prepare_namespace` has already compared declared relationships with each
                // other. Navigation adds only the collisions of members it discovered.
                let already_reported = matches!(vocabulary, EffectiveVocabulary::Relationships)
                    && claimants.iter().all(|entry| {
                        !matches!(entry.source_collection, CoreRelationshipTypeName::SourceOf)
                    });
                if claimants.len() < 2 || already_reported {
                    continue;
                }
                let origins = claimants
                    .iter()
                    .map(|entry| {
                        format!(
                            "{} declared on {} at local position {}",
                            entry.member.reference_id_string(),
                            entry.declared_on.reference_id_string(),
                            entry.local_position
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                self.violation(
                    UniqueSemanticMemberNames,
                    format!(
                        "Effective {} name {} is claimed by {} distinct definitions: {}.",
                        vocabulary.label(),
                        name,
                        claimants.len(),
                        origins
                    ),
                );
            }
            for entry in &index.unnamed {
                // `prepare_namespace` has already reported unnamed declared relationships.
                if matches!(
                    entry.source_collection,
                    CoreRelationshipTypeName::InstanceRelationships
                ) {
                    continue;
                }
                self.violation(WellFormedEffectiveMemberDefinitions, format!("Effective {} member {} at {} position {} requires a non-empty string TypeName.", vocabulary.label(), entry.member.reference_id_string(), entry.declared_on.reference_id_string(), entry.local_position));
            }
            if matches!(vocabulary, EffectiveVocabulary::Relationships) {
                // Declared members were checked by prepare_contract. Classify only
                // additional index-discovered navigation candidates here.
                for entry in named_entries
                    .iter()
                    .flat_map(|(_, entries)| entries.iter())
                    .chain(index.unnamed.iter())
                {
                    if matches!(entry.source_collection, CoreRelationshipTypeName::SourceOf) {
                        let diagnosis = self.diagnoses.existing(&entry.member)?;
                        let direction = match diagnosis.as_ref().and_then(|d| d.valid_lineage()) {
                            Some(lineage) => {
                                holons_core::descriptors::classify_relationship_direction_in_lineage(
                                    lineage,
                                )
                            }
                            None => holons_core::descriptors::classify_relationship_direction(
                                &entry.member,
                            ),
                        };
                        match direction {
                            Ok(_) => {},
                            Err(HolonError::WrongDescriptorKind { .. }) => self.violation(ContractMemberKindCompatibility, format!("Navigation candidate {} has no declared/inverse relationship category.", entry.member.reference_id_string())),
                            Err(error) => return Err(error),
                        }
                    }
                }
                continue;
            }
            if !index.entries.is_empty() || !index.unnamed.is_empty() {
                for entry in named_entries
                    .iter()
                    .flat_map(|(_, entries)| entries.iter())
                    .chain(index.unnamed.iter())
                {
                    let diagnosis = self.diagnoses.existing(&entry.member)?;
                    let compatible = match diagnosis.as_ref().and_then(|d| d.valid_lineage()) {
                        Some(lineage) => lineage.contains_role(role),
                        None => holons_core::descriptors::extends_role(&entry.member, role)?,
                    };
                    if !compatible {
                        self.violation(ContractMemberKindCompatibility, format!("Effective {} member {} declared on {} has an incompatible descriptor category.", vocabulary.label(), entry.member.reference_id_string(), entry.declared_on.reference_id_string()));
                    }
                }
            }
        }
        // Configured constraint and binding conformance remains owned by the
        // existing declaration/readiness and ordinary subject validators.
        Ok(interpretation)
    }

    /// An unusable source declaration on a member outside the declared contract leaves name
    /// uniqueness unestablished. It is not a defect of this contract's own members, whose
    /// endpoints `prepare_namespace` has already checked.
    fn report_undetermined_navigation(
        &mut self,
        undetermined: &[holons_core::descriptors::UndeterminedNavigation],
    ) {
        for entry in undetermined {
            let candidate = &entry.contribution;
            if !matches!(candidate.source_collection, CoreRelationshipTypeName::SourceOf) {
                continue;
            }
            self.unresolved(
                CoreValidationRuleName::UniqueSemanticMemberNames,
                format!(
                    "Cannot establish whether relationship {}, indexed on {} at local position {}, belongs to the effective navigation vocabulary: it requires exactly one SourceType target; found {}.",
                    candidate.member.reference_id_string(),
                    candidate.declared_on.reference_id_string(),
                    candidate.local_position,
                    entry.source.occurrences()
                ),
            );
        }
    }

    fn prepare_namespace(
        &mut self,
        contributions: &[holons_core::EffectiveRelationshipMember],
        definition: &MemberNamespace,
        kind_roots: &DescriptorKindSemantics,
        interpretation: &mut ContractInterpretation,
    ) -> Result<(), HolonError> {
        use CoreValidationRuleName::*;
        let namespace = definition.name;
        let mut prior_members: Vec<(HolonReference, HolonReference)> = Vec::new();
        let mut names: Vec<(String, HolonReference, HolonReference)> = Vec::new();
        for contribution in contributions {
            let member = contribution.member.clone();
            let declared_on = contribution.declared_on.clone();
            let mut first_owner = None;
            for (prior, owner) in &prior_members {
                if same_definition(prior, &member)? {
                    first_owner = Some(owner);
                    break;
                }
            }
            if let Some(first_owner) = first_owner {
                let repetition = if same_definition(first_owner, &declared_on)? {
                    format!(
                        "is declared more than once on {}; remove the repeated declaration",
                        declared_on.reference_id_string()
                    )
                } else {
                    format!(
                        "was declared on both {} and {}; remove the later contribution",
                        first_owner.reference_id_string(),
                        declared_on.reference_id_string()
                    )
                };
                self.violation(
                    NoInheritedMemberRedeclaration,
                    format!(
                        "Effective {namespace} member {} {repetition}.",
                        member.reference_id_string()
                    ),
                );
                // Name collisions require distinct member definitions; this identity's
                // repetition was reported above.
                continue;
            }
            prior_members.push((member.clone(), declared_on.clone()));
            match member.property_value(CorePropertyTypeName::TypeName)? {
                Some(BaseValue::StringValue(name)) if !name.0.is_empty() => {
                    if let Some((_, prior, first_owner)) =
                        names.iter().find(|(prior_name, _, _)| prior_name == &name.0)
                    {
                        interpretation.vocabulary_usable = false;
                        if matches!(definition.expected_kind, CoreDefinitionRole::PropertyType) {
                            let claims = interpretation
                                .property_name_collisions
                                .entry(name.0.clone())
                                .or_default();
                            if claims.is_empty() {
                                claims.push(PropertyNameClaim {
                                    member: self.diagnoses.identity(prior)?,
                                    declared_on: self.diagnoses.identity(first_owner)?,
                                });
                            }
                            claims.push(PropertyNameClaim {
                                member: self.diagnoses.identity(&member)?,
                                declared_on: self.diagnoses.identity(&declared_on)?,
                            });
                        } else {
                            interpretation.other_vocabulary_defect = true;
                        }
                        self.violation(UniqueSemanticMemberNames, format!(
                            "Distinct {namespace} members {} and {} claim semantic name {}; declared on {} and {}, respectively.",
                            prior.reference_id_string(), member.reference_id_string(), name.0,
                            first_owner.reference_id_string(), declared_on.reference_id_string()
                        ));
                    } else {
                        names.push((name.0, member.clone(), declared_on.clone()));
                    }
                }
                other => {
                    interpretation.vocabulary_usable = false;
                    interpretation.other_vocabulary_defect = true;
                    let actual = other
                        .as_ref()
                        .map(|value| format!("{:?}", value.kind()))
                        .unwrap_or_else(|| "no value".into());
                    self.violation(WellFormedEffectiveMemberDefinitions, format!(
                        "Effective {namespace} member {} declared on {} requires one non-empty string TypeName; found {actual}.",
                        member.reference_id_string(), declared_on.reference_id_string()
                    ));
                }
            }
            let member_usable =
                self.check_member_kind(&member, definition.expected_kind, namespace, kind_roots)?;
            if !member_usable {
                if matches!(definition.expected_kind, CoreDefinitionRole::PropertyType) {
                    interpretation.unusable_properties.insert(self.diagnoses.identity(&member)?);
                }
                if self.diagnose(&member)?.is_untraversable() {
                    continue;
                }
            }
            if matches!(definition.expected_kind, CoreDefinitionRole::PropertyType) {
                let edge = CoreRelationshipTypeName::ValueType;
                let targets = crate::assessment::support::targets(&member, edge.clone())?;
                self.require_one_target(&member, edge.clone(), namespace, targets.len());
                let usable = match targets.as_slice() {
                    [target] => self.check_member_kind(
                        target,
                        CoreDefinitionRole::ValueType,
                        &format!("{namespace} {} target", edge.as_relationship_name()),
                        kind_roots,
                    )?,
                    _ => false,
                };
                if !usable {
                    interpretation.unusable_values.insert(self.diagnoses.identity(&member)?);
                }
            } else {
                // Navigation evidence never stands in for a member's authored endpoints.
                let endpoints = self.diagnoses.relationship_endpoints(&member)?;
                for endpoint in RelationshipEndpoint::ALL {
                    // Checks that consume a defective endpoint must stop at this guard;
                    // the member's other checks are independent of it.
                    if let Err(defect) = endpoints.endpoint(endpoint).usable() {
                        self.report_endpoint_defect(&member, &declared_on, endpoint, defect);
                    }
                }
            }
        }
        Ok(())
    }

    /// DS-CONTRACT-003 requires each authored endpoint to select one valid descriptor.
    fn report_endpoint_defect(
        &mut self,
        member: &HolonReference,
        declared_on: &HolonReference,
        endpoint: RelationshipEndpoint,
        defect: &EndpointDefect,
    ) {
        let (declaration, reason) = match defect {
            EndpointDefect::Missing => {
                return self.require_one_target(member, endpoint.relationship(), "relationship", 0)
            }
            EndpointDefect::Ambiguous(declarations) => {
                return self.require_one_target(
                    member,
                    endpoint.relationship(),
                    "relationship",
                    declarations.len(),
                )
            }
            EndpointDefect::NotDescriptor(declaration) => {
                (declaration, "it is not a descriptor".to_string())
            }
            EndpointDefect::UnusableLineage(declaration, diagnosis) => {
                let reasons: Vec<_> = diagnosis
                    .defects
                    .iter()
                    .map(|defect| match defect {
                        ExtendsLineageDefect::MultipleParents { subject, count } => {
                            format!("{} has {count} parents", subject.reference_id_string())
                        }
                        ExtendsLineageDefect::Cycle { repeated_descriptor, .. } => {
                            format!("it repeats {repeated_descriptor}")
                        }
                        ExtendsLineageDefect::WrongTermination { terminal } => {
                            format!("it terminates at {}", terminal.reference_id_string())
                        }
                        ExtendsLineageDefect::RootHasParent => {
                            "its TypeDescriptor root has a parent".into()
                        }
                    })
                    .collect();
                (declaration, format!("its Extends lineage is unusable ({})", reasons.join("; ")))
            }
        };
        self.violation(
            CoreValidationRuleName::WellFormedEffectiveMemberDefinitions,
            format!(
                "Effective relationship member {} declared on {} requires a descriptor as its {} target; {} cannot be used because {reason}.",
                member.reference_id_string(),
                declared_on.reference_id_string(),
                endpoint.relationship().as_relationship_name(),
                declaration.reference.reference_id_string(),
            ),
        );
    }

    fn require_one_target(
        &mut self,
        member: &HolonReference,
        relationship: CoreRelationshipTypeName,
        namespace: &str,
        found: usize,
    ) {
        if found != 1 {
            self.violation(
                CoreValidationRuleName::WellFormedEffectiveMemberDefinitions,
                format!(
                    "Effective {namespace} member {} requires exactly one {} target; found {found}.",
                    member.reference_id_string(),
                    relationship.as_relationship_name(),
                ),
            );
        }
    }

    fn check_member_kind(
        &mut self,
        member: &HolonReference,
        expected: CoreDefinitionRole,
        role: &str,
        roots: &DescriptorKindSemantics,
    ) -> Result<bool, HolonError> {
        let diagnosis = self.diagnose(member)?;
        let Some(lineage) = diagnosis.valid_lineage() else {
            self.unresolved(
                CoreValidationRuleName::ContractMemberKindCompatibility,
                format!(
                    "Cannot classify {role} {} until its Extends lineage is corrected.",
                    member.reference_id_string()
                ),
            );
            return Ok(false);
        };
        let kind = match roots.assess_instance_type_kind(lineage) {
            Ok(kind) => kind,
            Err(KindResolutionError::InvalidDesignation { descriptor, .. }) => {
                self.unresolved(
                    CoreValidationRuleName::ContractMemberKindCompatibility,
                    format!(
                        "Cannot classify {role} {} until descriptor {} has a valid instance-kind designation.",
                        member.reference_id_string(), descriptor.reference_id_string()
                    ),
                );
                return Ok(false);
            }
            Err(KindResolutionError::Read(error)) => return Err(error),
        };
        let compatible = match kind {
            Some(kind) => {
                // The anchor's suffix is already diagnosed; classify it without another walk.
                lineage.contains_role_from(&kind, expected)?
            }
            None => false,
        };
        if !compatible {
            self.violation(
                CoreValidationRuleName::ContractMemberKindCompatibility,
                format!(
                    "{role} {} must have an InstanceTypeKind equal to or specializing {}.",
                    member.reference_id_string(),
                    expected.key()
                ),
            );
        }
        Ok(compatible)
    }

    pub(crate) fn append(&mut self, other: Self) {
        for (rule, diagnostics) in other.diagnostics {
            self.diagnostics.entry(rule).or_default().extend(diagnostics);
        }
    }

    pub(crate) fn has_findings(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    /// Preserve canonical rule order for diagnostics without a compatible binding.
    pub(crate) fn rules_with_findings(&self) -> impl Iterator<Item = CoreValidationRuleName> + '_ {
        self.diagnostics.keys().copied()
    }

    /// A missing binding affects provenance only. Unusable inputs remain dependencies.
    pub(crate) fn emit(
        &self,
        rule: CoreValidationRuleName,
        binding: Option<&ResolvedValidationBinding>,
        path: &core_types::ValidationSubjectPath,
        collector: &mut ValidationCollector,
    ) {
        collector.observations.dispatched_rule_keys.insert(rule.as_str().into());
        for diagnostic in self.diagnostics.get(&rule).into_iter().flatten() {
            let kind = match diagnostic.kind {
                DiagnosticKind::Violation => CommitValidationViolationKind::RuleViolation {
                    code: crate::dispatch::registration(rule).code.into(),
                },
                DiagnosticKind::UnresolvedDependency => {
                    CommitValidationViolationKind::UnresolvedLocalDependency
                }
            };
            rule_finding(collector, rule, binding, path, kind, diagnostic.message.clone());
        }
    }
}

/// One effective member collection and the descriptor category its members must have.
struct MemberNamespace {
    name: &'static str,
    expected_kind: CoreDefinitionRole,
}
