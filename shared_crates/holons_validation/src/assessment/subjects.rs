//! Binding preparation and subject assessment through exact bound references.
use crate::constraints::values::{assess_subject_constraints, evaluate_value_constraints};
use crate::{
    assessment::{
        obligations::PreparedRuleBinding,
        support::{blocked, path},
    },
    diagnostics::{activation_blocker, finding, rule_finding},
    dispatch::{
        BindingSupport, RuleImplementation, RuleRegistration, SubjectApplicability, SubjectLevel,
    },
    policy::{enforcement_policy, Enforcement, EnforcementPolicy},
    DescriptorRuleProducts, PreparedRuleSubject, ResolvedValidationBinding, RuleOutcome,
    ValidationCollector, ValidationInvocation, ValueValidationContext,
};
use core_types::{
    BaseValue, CommitValidationViolationKind, HolonError, PropertyName, ValidationSubjectPath,
};
use holons_core::{
    core_shared_objects::transactions::TransactionContext, descriptors::resolve_describing_type,
    ContractContributions, DefinitionIdentity, DescribingTypeResolution, Descriptor,
    HolonReference, MemberMinimumApplicability, PropertyDescriptor, ReadableHolon,
    SubjectAbstractness, UniversalDescriptorContract, ValueDescriptor, ValueDescriptorKind,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use type_names::{CoreDefinitionRole, CorePropertyTypeName, CoreValidationRuleName};

/// Role facts for encountered bindings, prepared before assessment consumes packages.
/// Only exact identity/role pairs are retained, not another descriptor closure.
#[derive(Default)]
pub(crate) struct BindingRoleMemo {
    roles: HashMap<(DefinitionIdentity, CoreDefinitionRole), Result<bool, HolonError>>,
    /// Describing families of required executable rules, resolved once per exact version.
    families: HashMap<DefinitionIdentity, Result<DescribingTypeResolution, HolonError>>,
}

impl BindingRoleMemo {
    /// Prepares role inputs for implemented bindings, reusing diagnosed governing lineages.
    #[cfg(test)]
    pub fn prepare<'a>(
        context: &Arc<TransactionContext>,
        bindings: impl IntoIterator<Item = &'a PreparedRuleBinding>,
        diagnoses: &crate::assessment::structural_diagnoses::StructuralDiagnoses,
    ) -> Result<Self, HolonError> {
        let mut memo = Self::default();
        for prepared in bindings {
            memo.prepare_binding(context, prepared, diagnoses)?;
        }
        Ok(memo)
    }

    /// Prepares the compatibility inputs of one binding. Failed reads are retained for the
    /// consumer that needs them. Skipped, blocked, guaranteed and unsupported rules need none.
    pub fn prepare_binding(
        &mut self,
        context: &Arc<TransactionContext>,
        prepared: &PreparedRuleBinding,
        diagnoses: &crate::assessment::structural_diagnoses::StructuralDiagnoses,
    ) -> Result<(), HolonError> {
        let Some(registration) = prepared.executable() else { return Ok(()) };
        let binding = &prepared.binding;
        let family = self
            .families
            .entry(prepared.rule()?.identity.clone())
            .or_insert_with(|| resolve_describing_type(&binding.rule));
        if let Ok(DescribingTypeResolution::Unique(family)) = family {
            let family = family.clone();
            self.prepare_role(context, &family, registration.family, diagnoses)?;
            self.prepare_role(
                context,
                binding.declaring_descriptor.holon(),
                registration.declaring,
                diagnoses,
            )?;
        }
        Ok(())
    }

    /// Checks one required binding's placement on `governing` with prepared role facts.
    /// Preparation of evaluator inputs and dispatch share this decision.
    pub fn compatible(
        &self,
        prepared: &PreparedRuleBinding,
        governing: &HolonReference,
        level: SubjectLevel,
        context: &Arc<TransactionContext>,
        value_kind: impl FnOnce() -> Result<ValueDescriptorKind, HolonError>,
    ) -> Result<bool, HolonError> {
        let Some(registration) = prepared.executable() else { return Ok(false) };
        let family = self
            .families
            .get(&prepared.rule()?.identity)
            .ok_or_else(|| HolonError::InvalidState("Rule family was not prepared".into()))?;
        let DescribingTypeResolution::Unique(family) = family.as_ref().map_err(Clone::clone)?
        else {
            return Ok(false);
        };
        let declaring = prepared.binding.declaring_descriptor.holon();
        if registration.level != level
            || !self.matches(family, registration.family, context)?
            || !self.matches(declaring, registration.declaring, context)?
        {
            return Ok(false);
        }
        if let Some(expected) = registration.native_kind {
            holons_core::assert_reference_transaction_compatible(governing, context)?;
            return Ok(value_kind()? == ValueDescriptorKind::BaseValue(expected));
        }
        Ok(true)
    }

    fn prepare_role(
        &mut self,
        context: &Arc<TransactionContext>,
        reference: &HolonReference,
        role: CoreDefinitionRole,
        diagnoses: &crate::assessment::structural_diagnoses::StructuralDiagnoses,
    ) -> Result<(), HolonError> {
        let identity = DefinitionIdentity::for_reference(reference, context)?;
        self.roles.entry((identity, role)).or_insert_with(|| {
            let diagnosis = diagnoses.get(reference)?;
            match diagnosis.valid_lineage() {
                Some(lineage) => lineage.contains_role_from(reference, role),
                None => Ok(diagnosis.encountered_role(role)),
            }
        });
        Ok(())
    }

    fn matches(
        &self,
        reference: &HolonReference,
        role: CoreDefinitionRole,
        context: &Arc<TransactionContext>,
    ) -> Result<bool, HolonError> {
        let identity = DefinitionIdentity::for_reference(reference, context)?;
        // A failed required read remains operational when its binding is reached.
        self.roles
            .get(&(identity, role))
            .cloned()
            .ok_or_else(|| HolonError::InvalidState("Binding role was not prepared".into()))?
    }
}

pub(crate) struct PreparedBinding {
    prepared: Arc<PreparedRuleBinding>,
    name: CoreValidationRuleName,
    registration: RuleRegistration,
}

impl PreparedBinding {
    fn binding(&self) -> &ResolvedValidationBinding {
        &self.prepared.binding
    }

    #[cfg(test)]
    pub(crate) fn rule(&self) -> &HolonReference {
        &self.binding().rule
    }
}

pub(crate) fn prepare_bindings(
    descriptor: &HolonReference,
    level: SubjectLevel,
    context: &ValueValidationContext,
    roles: &BindingRoleMemo,
    path: &ValidationSubjectPath,
    collector: &mut ValidationCollector,
    packages: &crate::assessment::descriptor_package::DescriptorPackages,
) -> Result<Vec<PreparedBinding>, HolonError> {
    let mut result = Vec::new();
    for prepared in packages.prepared_bindings(descriptor)? {
        let binding = &prepared.binding;
        let rule = prepared.rule()?;
        if rule.enforcement == Enforcement::Skipped {
            continue;
        }
        collector.observations.discovered_rule_keys.insert(rule.key.clone());
        if let Some(defect) = &rule.defect {
            activation_blocker(
                collector,
                path,
                &binding.rule,
                &rule.identity,
                Some(&rule.key),
                binding.declaring_descriptor.holon(),
                defect,
            )?;
        }
        // Only a required rule has looked up its implementation.
        let Some(support) = rule.support() else { continue };
        let (name, registration) = match support {
            BindingSupport::Executable(name, registration) => (name, registration),
            BindingSupport::Guaranteed => continue,
            BindingSupport::Unsupported => {
                finding(
                    collector,
                    CommitValidationViolationKind::UnsupportedValidationRule,
                    Some(rule.key.clone()),
                    path,
                    Some(binding.declaring_descriptor.holon().full_reference_id_string()),
                    "Mandatory validation binding has no registered handler.".into(),
                );
                continue;
            }
        };
        match registration.applicability {
            SubjectApplicability::AnySubject => {}
        }
        let compatible = roles.compatible(prepared, descriptor, level, &context.context, || {
            packages.value_kind(descriptor)
        })?;
        if !compatible {
            finding(
                collector,
                CommitValidationViolationKind::RuleViolation {
                    code: "IncompatibleValidationBinding".into(),
                },
                Some(rule.key.clone()),
                path,
                Some(binding.declaring_descriptor.holon().full_reference_id_string()),
                "The selected rule needs one compatible describing family and a compatible declaring descriptor before dispatch.".into(),
            );
            continue;
        }
        // Keep the first compatible contribution for attribution. Later bindings still
        // undergo discovery and placement checks even when they share an obligation.
        if enforcement_policy(name) == EnforcementPolicy::AlwaysOn
            && result.iter().any(|earlier: &PreparedBinding| earlier.name == name)
        {
            continue;
        }
        result.push(PreparedBinding { prepared: Arc::clone(prepared), name, registration });
    }
    Ok(result)
}

/// Whether a compatible binding requires this rule. Evidence that only its evaluator
/// consumes is prepared and read under this condition.
pub(crate) fn requires(bindings: &[PreparedBinding], rule: CoreValidationRuleName) -> bool {
    bindings.iter().any(|binding| binding.name == rule)
}

/// Selects the first compatible contribution in effective binding order for provenance.
fn attribution(
    bindings: &[PreparedBinding],
    rule: CoreValidationRuleName,
) -> Option<&ResolvedValidationBinding> {
    bindings.iter().find(|prepared| prepared.name == rule).map(PreparedBinding::binding)
}

pub(crate) fn dispatch_schema(
    bindings: &[PreparedBinding],
    products: &crate::SchemaRuleProducts,
    subject: &HolonReference,
    collector: &mut ValidationCollector,
) -> Result<(), HolonError> {
    let rule = CoreValidationRuleName::SchemaDependenciesAcyclic;
    let binding = attribution(bindings, rule);
    dispatch_schema_aggregate(
        rule,
        crate::dispatch::registration(rule),
        binding,
        products,
        subject,
        collector,
    )
}

/// Aggregate execution is required even when no binding supplies attribution.
pub(crate) fn dispatch_schema_aggregate(
    rule: CoreValidationRuleName,
    registration: RuleRegistration,
    binding: Option<&ResolvedValidationBinding>,
    products: &crate::SchemaRuleProducts,
    subject: &HolonReference,
    collector: &mut ValidationCollector,
) -> Result<(), HolonError> {
    let path = path(subject);
    let Some(RuleImplementation::SchemaAggregate(handler)) = registration.implementation else {
        rule_finding(
            collector,
            rule,
            binding,
            &path,
            CommitValidationViolationKind::UnsupportedValidationRule,
            "Required Schema validation has no registered aggregate handler.".into(),
        );
        return Ok(());
    };
    collector.observations.dispatched_rule_keys.insert(rule.as_str().into());
    handler(
        ValidationInvocation::Schema { code: registration.code, binding, path: &path, products },
        collector,
    )
    .map(|_| ())
}

pub(crate) fn dispatch_descriptor(
    bindings: &[PreparedBinding],
    products: &DescriptorRuleProducts,
    subject: &HolonReference,
    collector: &mut ValidationCollector,
) {
    let path = path(subject);
    let mut dispatched = HashSet::new();
    for prepared in bindings {
        if matches!(
            prepared.registration.implementation,
            Some(RuleImplementation::DescriptorProduct)
        ) {
            dispatched.insert(prepared.name);
            products.emit(prepared.name, Some(prepared.binding()), &path, collector);
        }
    }
    // Always On rules report without a binding. A switchable rule needs a required one, so
    // that a disabled or blocked rule cannot report through this route.
    for rule in products.rules_with_findings() {
        if enforcement_policy(rule) == EnforcementPolicy::AlwaysOn && !dispatched.contains(&rule) {
            products.emit(rule, None, &path, collector);
        }
    }
}

fn dispatch_subject(
    bindings: &[PreparedBinding],
    subject: &PreparedRuleSubject,
    path: &ValidationSubjectPath,
    collector: &mut ValidationCollector,
) -> Result<bool, HolonError> {
    let mut native_kind_finding = false;
    for prepared in bindings {
        let Some(RuleImplementation::Subject(handler)) = prepared.registration.implementation
        else {
            continue;
        };
        collector.observations.dispatched_rule_keys.insert(prepared.name.as_str().into());
        if handler(
            ValidationInvocation::Prepared {
                code: prepared.registration.code,
                binding: prepared.binding(),
                path,
                subject,
            },
            collector,
        )? == RuleOutcome::StopValueEvaluation
        {
            native_kind_finding |= prepared.registration.native_kind.is_some();
            break;
        }
    }
    Ok(native_kind_finding)
}

/// Conformance of H through D(H), never through the contract H defines for its instances.
/// The caller has already diagnosed the governing structure and contract vocabulary.
/// Consumes a constructed contract without rediscovering its effective member surface.
pub(crate) fn assess_holon(
    subject: &HolonReference,
    descriptor: &HolonReference,
    contributions: &ContractContributions,
    bindings: &[PreparedBinding],
    key_claim: Option<&crate::assessment::key_evidence::KeyClaim>,
    values: &ValueValidationContext,
    roles: &BindingRoleMemo,
    mut minimums: SubjectMinimums<'_>,
    collector: &mut ValidationCollector,
    packages: &crate::assessment::descriptor_package::DescriptorPackages,
    interpretation: &crate::rules::descriptor::ContractInterpretation,
) -> Result<(), HolonError> {
    let mut names = HashSet::new();
    let mut properties = Vec::new();
    let mut assessed = HashSet::new();
    for member in &contributions.properties {
        // Contract checks report a repeated declaration; it is still one member.
        let identity = DefinitionIdentity::for_reference(&member.member, &values.context)?;
        if !assessed.insert(identity.clone()) {
            continue;
        }
        let property = PropertyDescriptor::from_holon(member.member.clone());
        let name = property.property_name()?;
        if !names.insert(name.clone()) {
            return Err(HolonError::InvalidState(format!(
                "Ambiguous property {name} passed the contract guard"
            )));
        }
        properties.push((name, property, identity));
    }
    let subject_path = path(subject);
    let diagnosis = packages.diagnoses.get(subject)?;
    let lineage = diagnosis.valid_lineage();
    let prepared = PreparedRuleSubject::Holon {
        undescribed_properties: if requires(
            bindings,
            CoreValidationRuleName::NoUndescribedProperties,
        ) {
            subject.undescribed_property_names_in_contract(&names)?
        } else {
            Default::default()
        },
        key_claim: key_claim.cloned(),
        default_declaration: if lineage
            .is_some_and(|lineage| lineage.contains_role(CoreDefinitionRole::PropertyType))
            && (requires(bindings, CoreValidationRuleName::DefaultsRequireRequiredProperties)
                || requires(bindings, CoreValidationRuleName::DefaultValueConformance))
        {
            packages.default_declaration(&packages.diagnoses.identity(subject)?)?.map(|value| {
                crate::DefaultDeclarationAssessment::new(subject, value, values, roles, packages)
            })
        } else {
            None
        },
        enum_members: if lineage
            .is_some_and(|lineage| lineage.contains_role(CoreDefinitionRole::EnumValueType))
            && requires(bindings, CoreValidationRuleName::EnumMemberNamesUnique)
        {
            Some(packages.enum_members(&packages.diagnoses.identity(subject)?)?)
        } else {
            None
        },
    };
    dispatch_subject(bindings, &prepared, &subject_path, collector)?;
    assess_subject_constraints(
        descriptor,
        SubjectLevel::Holon,
        &subject_path,
        collector,
        packages,
    )?;
    let mut declared_names = HashSet::new();
    for member in &contributions.relationships {
        match member.member.property_value(CorePropertyTypeName::TypeName)? {
            Some(core_types::BaseValue::StringValue(name)) => {
                declared_names.insert(name.to_string());
            }
            _ => return Err(HolonError::EmptyField("TypeName".into()).into()),
        }
    }
    let HolonReference::Staged(_) = subject else {
        return Err(HolonError::InvalidState(
            "Commit declaration gate requires a staged subject".into(),
        ));
    };
    let mut authored = subject.all_related_holons()?.iter();
    authored.sort_by_key(|(name, _)| name.to_string());
    for (name, members) in authored {
        if declared_names.contains(&name.to_string()) {
            continue;
        }
        let targets = members
            .read()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
            .get_members()
            .clone();
        for target in targets {
            // Declaredness is assessed per occurrence; no combined graph-only bucket is read.
            finding(
                collector,
                CommitValidationViolationKind::RuleViolation { code: "UndeclaredRelationship".into() },
                None,
                &ValidationSubjectPath::Relationship {
                    source_identity: subject.full_reference_id_string(),
                    name: name.to_string(),
                    target_identity: target.reference_id_string(),
                },
                Some(descriptor.reference_id_string()),
                format!("Populated relationship {name} must be declared by the source's effective descriptor."),
            );
        }
    }
    for (name, property, identity) in properties {
        if interpretation.unusable_properties.contains(&identity) {
            blocked(
                collector,
                subject,
                format!("Property {name} has an unusable descriptor category."),
            );
            continue;
        }
        let result = assess_property(
            subject,
            &name,
            &property,
            values,
            roles,
            &mut minimums,
            collector,
            packages,
            !interpretation.unusable_values.contains(&identity),
        );
        // Each property consumes its exact prepared definition.
        result?;
    }
    minimums.report(bindings, &subject_path, collector);
    Ok(())
}

/// Minimum applicability shared by one subject's absent members. Only the minimum consumes
/// it, so every other check on those members proceeds independently.
pub(crate) struct SubjectMinimums<'a> {
    /// Absent for ordinary holons and descriptors without a meta-type role, which get no
    /// abstract exemption.
    universal: Option<&'a UniversalDescriptorContract>,
    abstractness: SubjectAbstractness<'a>,
    /// Absent members whose minimum cannot be assessed.
    unestablished: Vec<String>,
}

impl<'a> SubjectMinimums<'a> {
    /// Consumes the subject's prepared classification and universal contract.
    pub fn new(
        subject: &'a HolonReference,
        is_descriptor: bool,
        universal: Option<&'a UniversalDescriptorContract>,
    ) -> Self {
        Self {
            universal,
            abstractness: SubjectAbstractness::new(subject, is_descriptor),
            unestablished: Vec::new(),
        }
    }

    fn applicability(
        &self,
        member: &HolonReference,
    ) -> Result<MemberMinimumApplicability, HolonError> {
        match self.universal {
            Some(contract) => contract.member_minimum_applicability(&self.abstractness, member),
            None => Ok(MemberMinimumApplicability::Applies),
        }
    }

    /// Reports the one classification defect behind every unassessed minimum.
    fn report(
        &self,
        bindings: &[PreparedBinding],
        path: &ValidationSubjectPath,
        collector: &mut ValidationCollector,
    ) {
        if self.abstractness.is_evaluated() {
            collector.observations.abstractness_evaluations += 1;
        }
        let Some(defect) = self.abstractness.defect().filter(|_| !self.unestablished.is_empty())
        else {
            return;
        };
        let rule = CoreValidationRuleName::AbstractMemberMinimumEnforcement;
        collector.observations.dispatched_rule_keys.insert(rule.as_str().into());
        rule_finding(
            collector,
            rule,
            attribution(bindings, rule),
            path,
            CommitValidationViolationKind::UnresolvedLocalDependency,
            format!(
                "Cannot establish whether absent members [{}] are required, because the descriptor's IsAbstractType is unusable: {defect}.",
                self.unestablished.join(", ")
            ),
        );
    }
}

fn assess_property(
    subject: &HolonReference,
    name: &PropertyName,
    property: &PropertyDescriptor,
    values: &ValueValidationContext,
    roles: &BindingRoleMemo,
    minimums: &mut SubjectMinimums<'_>,
    collector: &mut ValidationCollector,
    packages: &crate::assessment::descriptor_package::DescriptorPackages,
    value_usable: bool,
) -> Result<(), HolonError> {
    let value = subject.property_value(name)?;
    let path = ValidationSubjectPath::Property {
        holon_identity: subject.full_reference_id_string(),
        name: name.to_string(),
    };
    let bindings = prepare_bindings(
        property.holon(),
        SubjectLevel::Property,
        values,
        roles,
        &path,
        collector,
        packages,
    )?;
    // Requiredness matters only while an absent member's minimum may apply and is enforced.
    // Unestablished applicability is an Always On finding, so it needs requiredness regardless.
    let enforced = requires(&bindings, CoreValidationRuleName::RequiredPropertyPresence);
    let applicability = match value {
        Some(_) => None,
        None => Some(minimums.applicability(property.holon())?),
    }
    .filter(|applicability| {
        enforced || *applicability == MemberMinimumApplicability::Unestablished
    });
    let missing_required = match applicability {
        None | Some(MemberMinimumApplicability::Exempt) => false,
        Some(applicability) => {
            let required = match packages.requiredness(property.holon())? {
                Ok(required) => Some(required),
                Err(reason) => {
                    finding(
                        collector,
                        CommitValidationViolationKind::UnresolvedLocalDependency,
                        None,
                        &path,
                        Some(property.holon().reference_id_string()),
                        format!("Requiredness is unusable: {reason}"),
                    );
                    None
                }
            };
            let unestablished = applicability == MemberMinimumApplicability::Unestablished;
            // A member known to be optional has no minimum, whatever the subject is.
            if unestablished && required != Some(false) {
                minimums.unestablished.push(name.to_string());
            }
            !unestablished && required == Some(true)
        }
    };
    let facts = PreparedRuleSubject::Property {
        missing_required,
        name: name.to_string(),
        descriptor_identity: property.holon().reference_id_string(),
    };
    dispatch_subject(&bindings, &facts, &path, collector)?;
    assess_subject_constraints(
        property.holon(),
        SubjectLevel::Property,
        &path,
        collector,
        packages,
    )?;
    if let Some(value) = value {
        if !value_usable {
            blocked(
                collector,
                subject,
                format!(
                    "Property {} requires one usable ValueType before value assessment.",
                    property.holon().reference_id_string()
                ),
            );
            return Ok(());
        }
        let Some(target) = packages.value_type(property.holon())? else {
            blocked(
                collector,
                subject,
                format!(
                    "Property {} requires one ValueType before value assessment.",
                    property.holon().reference_id_string()
                ),
            );
            return Ok(());
        };
        let descriptor = ValueDescriptor::from_holon(target.clone());
        let path = ValidationSubjectPath::Value {
            holon_identity: subject.full_reference_id_string(),
            property: name.to_string(),
        };
        let rule = CoreValidationRuleName::PropertyValueConformance;
        assess_value(&value, &descriptor, &path, values, roles, collector, packages, rule)?;
        // Population owns non-emptiness, so assessing a default through its declared contract
        // does not repeat it. Array elements are scalars and cannot be empty arrays.
        if matches!(&value, BaseValue::ArrayValue(array) if array.is_empty()) {
            finding(
                collector,
                CommitValidationViolationKind::RuleViolation { code: "EmptyArrayValue".into() },
                Some(rule.as_str().into()),
                &path,
                Some(descriptor.holon().reference_id_string()),
                "Array assignments must be non-empty; omit an unpopulated property.".into(),
            );
        }
    }
    Ok(())
}

pub(crate) fn assess_value(
    value: &BaseValue,
    descriptor: &ValueDescriptor,
    path: &ValidationSubjectPath,
    values: &ValueValidationContext,
    roles: &BindingRoleMemo,
    collector: &mut ValidationCollector,
    packages: &crate::assessment::descriptor_package::DescriptorPackages,
    attributing_rule: CoreValidationRuleName,
) -> Result<(), HolonError> {
    let bindings = prepare_bindings(
        descriptor.holon(),
        SubjectLevel::Value,
        values,
        roles,
        path,
        collector,
        packages,
    )?;
    holons_core::reference_layer::assert_reference_transaction_compatible(
        descriptor.holon(),
        &values.context,
    )?;
    let expected = packages.value_kind(descriptor.holon())?;
    // Preparation applied the same compatibility decision, which includes the enum kind.
    let membership_required = requires(&bindings, CoreValidationRuleName::EnumTokenMembership);
    let facts = PreparedRuleSubject::Value {
        expected: expected.clone(),
        actual: value.kind(),
        enum_membership: match value {
            BaseValue::EnumValue(token) if membership_required => {
                let token = token.to_string();
                let verdict = packages
                    .enum_members(&packages.diagnoses.identity(descriptor.holon())?)?
                    .map(|members| members.membership(&token));
                Some((token, verdict))
            }
            _ => None,
        },
        descriptor_identity: descriptor.holon().reference_id_string(),
    };
    let native_kind_finding = dispatch_subject(&bindings, &facts, path, collector)?;
    let evaluators = assess_subject_constraints(
        descriptor.holon(),
        SubjectLevel::Value,
        path,
        collector,
        packages,
    )?;
    let eligible = match &expected {
        ValueDescriptorKind::BaseValue(kind) => *kind == value.kind(),
        ValueDescriptorKind::AnyBaseValue => true,
        ValueDescriptorKind::ValueArray => matches!(value, BaseValue::ArrayValue(_)),
        ValueDescriptorKind::Unsupported(_) => false,
    };
    if eligible {
        evaluate_value_constraints(
            value,
            path,
            descriptor.holon(),
            &evaluators,
            collector,
            attributing_rule,
        )?;
    } else if expected == ValueDescriptorKind::ValueArray && !native_kind_finding {
        finding(
            collector,
            CommitValidationViolationKind::RuleViolation { code: "BaseValueKindMismatch".into() },
            Some(attributing_rule.as_str().into()),
            path,
            Some(descriptor.holon().reference_id_string()),
            format!("Expected Array, found {}.", value.kind()),
        );
    } else if matches!(expected, ValueDescriptorKind::Unsupported(_))
        || (!native_kind_finding && (!evaluators.is_empty() || membership_required))
    {
        // A required check that cannot interpret this value must not pass silently when no
        // native-kind rule reported the mismatch.
        finding(
            collector,
            CommitValidationViolationKind::UnresolvedLocalDependency,
            None,
            path,
            Some(descriptor.holon().reference_id_string()),
            format!(
                "Value evaluation requires a supported representation: expected {expected:?}, found {:?}.",
                value.kind()
            ),
        );
    }
    if let BaseValue::ArrayValue(array) = value {
        if expected == ValueDescriptorKind::ValueArray {
            let element = match packages.array_element(descriptor.holon()) {
                Ok(element) => element,
                Err(error) => {
                    finding(
                        collector,
                        CommitValidationViolationKind::UnresolvedLocalDependency,
                        None,
                        path,
                        Some(descriptor.holon().reference_id_string()),
                        format!("Array requires one usable ElementValueType: {error}"),
                    );
                    return Ok(());
                }
            };
            let element_kind = packages.value_kind(&element)?;
            if !matches!(element_kind, ValueDescriptorKind::BaseValue(kind) if kind != base_types::BaseValueKind::Array)
            {
                finding(
                    collector,
                    CommitValidationViolationKind::UnresolvedLocalDependency,
                    None,
                    path,
                    Some(element.reference_id_string()),
                    "ElementValueType must select a concrete scalar representation.".into(),
                );
                return Ok(());
            }
            let ValidationSubjectPath::Value { holon_identity, property } = path else {
                return Err(HolonError::InvalidState(
                    "An array value requires a property location".into(),
                ));
            };
            let element_descriptor = ValueDescriptor::from_holon(element);
            for index in 0..array.len() {
                let element_path = ValidationSubjectPath::ArrayElement {
                    holon_identity: holon_identity.clone(),
                    property: property.clone(),
                    index,
                };
                assess_value(
                    &array.element(index).expect("index is within array"),
                    &element_descriptor,
                    &element_path,
                    values,
                    roles,
                    collector,
                    packages,
                    attributing_rule,
                )?;
            }
        }
    }
    Ok(())
}

/// Attributes populated collisions while leaving rejection unconditional in the caller.
/// Returns true when attribution is complete and the generic blocker can be omitted.
pub(crate) fn dispatch_contract_guard(
    bindings: &[PreparedBinding],
    subject: &HolonReference,
    interpretation: &crate::rules::descriptor::ContractInterpretation,
    collector: &mut ValidationCollector,
) -> Result<bool, HolonError> {
    let rule = CoreValidationRuleName::UniquePropertyMemberBinding;
    let binding = attribution(bindings, rule);
    let mut attributed = false;
    for (name, claims) in &interpretation.property_name_collisions {
        if subject.property_value(name.as_str())?.is_none() {
            continue;
        }
        let claimants = claims
            .iter()
            .map(|claim| format!("{} declared on {}", claim.member, claim.declared_on))
            .collect::<Vec<_>>()
            .join(", ");
        rule_finding(
            collector,
            rule,
            binding,
            &path(subject),
            CommitValidationViolationKind::RuleViolation {
                code: crate::dispatch::registration(rule).code.into(),
            },
            format!("Populated property {name} has ambiguous bindings: {claimants}."),
        );
        attributed = true;
    }
    if attributed {
        collector.observations.dispatched_rule_keys.insert(rule.as_str().into());
    }
    Ok(attributed && !interpretation.other_vocabulary_defect)
}
