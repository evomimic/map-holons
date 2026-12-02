use base_types::positional_string_template::{
    PositionalStringTemplate, TemplateConfigurationDefect, TemplateInput, TemplateSyntaxError,
};
use base_types::{BaseValue, BaseValueKind, MapString};
use core_types::{HolonError, PropertyName};
use type_names::{
    CoreDefinitionRole, CoreHolonTypeName as H, CorePropertyTypeName as P,
    CoreRelationshipTypeName as R,
};

use super::{
    declaring_owner_key, licensed_property, licensed_relationship, one_member, property_failure,
    publishing_candidate, read_string, relationship_failure, render_key, single_target,
    stored_related_key, CompositionResult, KeyCompositionFailure, KeyInputDefect, KeyInputRole,
    KeyRuleResolutionError, KeyRuleSelectionDefect, KeyRuleStrategy,
};
use crate::descriptors::{
    accessor_helpers::related_members, classify_descriptor_lineage, effective_relationship_targets,
    equals_or_extends, resolve_core_descriptor_for, same_definition, ComputedEffectiveSchema,
    DeclaringOwnerView, KeyRuleDescriptor, RelationshipDescriptor, RelationshipDirection,
    ValueDescriptor, ValueDescriptorKind,
};
use crate::{HolonReference, ReadableHolon};

/// A readable defect in the rule instance, independent of any subject.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyRuleConfigurationDefect {
    Selection(KeyRuleSelectionDefect),
    TemplateString(KeyInputDefect),
    Syntax(TemplateSyntaxError),
    Template(TemplateConfigurationDefect),
    MissingTemplateParameters,
    Parameter { position: usize, defect: KeyInputDefect },
    ParameterValueKind { position: usize, kind: ValueDescriptorKind },
    Selector { position: usize, defect: KeyInputDefect },
}

/// Checks a rule instance even when it is unused. Operational reads remain errors.
pub fn check_key_rule_configuration(
    instance: &HolonReference,
) -> Result<Vec<KeyRuleConfigurationDefect>, HolonError> {
    let rule = match KeyRuleDescriptor::from_holon(instance.clone()).resolve() {
        Ok(rule) => rule,
        Err(KeyRuleResolutionError::Selection(defect)) => {
            return Ok(vec![KeyRuleConfigurationDefect::Selection(defect)])
        }
        Err(KeyRuleResolutionError::Read(error)) => return Err(error),
    };
    let configuration = match rule.strategy {
        KeyRuleStrategy::Format => prepare_format(&rule.instance)?,
        KeyRuleStrategy::RelationshipPair => prepare_pair(&rule.instance)?,
        _ => return Ok(Vec::new()),
    };
    Ok(configuration.err().unwrap_or_default())
}

pub(super) enum PreparedConfiguration {
    Format { template: PositionalStringTemplate, parameters: Vec<FormatParameter> },
    Pair { template: PositionalStringTemplate, selectors: [PairSelector; 2] },
}

pub(super) struct FormatParameter {
    property: HolonReference,
    name: MapString,
    kind: BaseValueKind,
}

pub(super) enum PairSelector {
    Declared(HolonReference),
    DeclaringOwner(HolonReference),
}

impl PreparedConfiguration {
    pub(super) fn render(
        self,
        subject: &HolonReference,
        schema: &ComputedEffectiveSchema,
        owners: &impl DeclaringOwnerView,
    ) -> CompositionResult<MapString> {
        match self {
            Self::Format { template, parameters } => {
                let values = parameters
                    .iter()
                    .enumerate()
                    .map(|(index, parameter)| parameter.read(subject, schema, index))
                    .collect::<CompositionResult<Vec<_>>>()?;
                let inputs = values
                    .iter()
                    .map(|value| {
                        value.as_ref().map_or(TemplateInput::Absent, TemplateInput::Present)
                    })
                    .collect::<Vec<_>>();
                render_key(&template, &inputs)
            }
            Self::Pair { template, selectors: [first, second] } => {
                if matches!(first, PairSelector::DeclaringOwner(_))
                    || matches!(second, PairSelector::DeclaringOwner(_))
                {
                    publishing_candidate(subject)?;
                }
                let first = BaseValue::StringValue(first.read_key(subject, schema, owners)?);
                let second = BaseValue::StringValue(second.read_key(subject, schema, owners)?);
                render_key(
                    &template,
                    &[TemplateInput::Present(&first), TemplateInput::Present(&second)],
                )
            }
        }
    }
}

impl FormatParameter {
    fn read(
        &self,
        subject: &HolonReference,
        schema: &ComputedEffectiveSchema,
        position: usize,
    ) -> CompositionResult<Option<BaseValue>> {
        let property = licensed_property(schema, &self.name)?;
        if !same_definition(&property, &self.property)? {
            return Err(property_failure(
                KeyInputRole::Subject,
                PropertyName(self.name.clone()),
                KeyInputDefect::NotLicensed,
            ));
        }
        let value = subject.property_value(PropertyName(self.name.clone()))?;
        if let Some(value) = &value {
            if value.kind() != self.kind {
                return Err(KeyCompositionFailure::InvalidTemplateInput {
                    position,
                    kind: value.kind(),
                }
                .into());
            }
        }
        Ok(value)
    }
}

impl PairSelector {
    fn read_key(
        &self,
        subject: &HolonReference,
        schema: &ComputedEffectiveSchema,
        owners: &impl DeclaringOwnerView,
    ) -> CompositionResult<MapString> {
        let selector = match self {
            Self::Declared(selector) => selector,
            Self::DeclaringOwner(declared) => {
                return declaring_owner_key(owners, publishing_candidate(subject)?, declared)
            }
        };
        let name = RelationshipDescriptor::from_holon(selector.clone()).base_relationship_name()?;
        if !same_definition(&licensed_relationship(schema, &name)?, selector)? {
            return Err(relationship_failure(&name, KeyInputDefect::NotLicensed));
        }
        let members = related_members(subject, &name)?;
        stored_related_key(single_target(&members, &name)?, &name)
    }
}

type ConfigurationResult =
    Result<Result<PreparedConfiguration, Vec<KeyRuleConfigurationDefect>>, HolonError>;

pub(super) fn prepare_format(instance: &HolonReference) -> ConfigurationResult {
    let members = related_members(instance, R::TemplateParameters)?;
    let mut defects = Vec::new();
    let mut kinds = Vec::with_capacity(members.len());
    let mut parameters = Vec::with_capacity(members.len());
    if members.is_empty() {
        defects.push(KeyRuleConfigurationDefect::MissingTemplateParameters);
    } else {
        let property_root =
            resolve_core_descriptor_for(instance, CoreDefinitionRole::PropertyType.key())?;
        let value_root =
            resolve_core_descriptor_for(instance, CoreDefinitionRole::ValueType.key())?;
        for (position, member) in members.into_iter().enumerate() {
            match format_parameter(member, &property_root, &value_root, position)? {
                Ok(parameter) => {
                    kinds.push(parameter.kind);
                    parameters.push(parameter);
                }
                Err(defect) => {
                    // Preserve the position so range and coverage remain checkable.
                    kinds.push(BaseValueKind::String);
                    defects.push(defect);
                }
            }
        }
    }
    let template = checked_template(instance, &kinds, &mut defects)?;
    Ok(match template {
        Some(template) if defects.is_empty() => {
            Ok(PreparedConfiguration::Format { template, parameters })
        }
        _ => Err(defects),
    })
}

fn format_parameter(
    property: HolonReference,
    property_root: &HolonReference,
    value_root: &HolonReference,
    position: usize,
) -> Result<Result<FormatParameter, KeyRuleConfigurationDefect>, HolonError> {
    let fail = |defect| Ok(Err(KeyRuleConfigurationDefect::Parameter { position, defect }));
    if !equals_or_extends(&property, property_root)? {
        return fail(KeyInputDefect::Invalid);
    }
    let name = match read_string(&property, &P::TypeName)? {
        Ok(name) if !name.0.is_empty() => name,
        Ok(_) => return fail(KeyInputDefect::Invalid),
        Err(defect) => return fail(defect),
    };
    let value_types = related_members(&property, R::ValueType)?;
    let value_type = match one_member(&value_types) {
        Ok(value_type) if equals_or_extends(value_type, value_root)? => {
            ValueDescriptor::from_holon(value_type.clone())
        }
        Ok(_) => return fail(KeyInputDefect::Invalid),
        Err(defect) => return fail(defect),
    };
    match value_type.value_kind()? {
        ValueDescriptorKind::BaseValue(kind) => Ok(Ok(FormatParameter { property, name, kind })),
        kind => Ok(Err(KeyRuleConfigurationDefect::ParameterValueKind { position, kind })),
    }
}

pub(super) fn prepare_pair(instance: &HolonReference) -> ConfigurationResult {
    let mut defects = Vec::new();
    let mut selectors = Vec::with_capacity(2);
    for (position, relationship) in
        [R::FirstKeyRelationship, R::SecondKeyRelationship].into_iter().enumerate()
    {
        let members = related_members(instance, relationship)?;
        let selector = match one_member(&members) {
            Ok(member) => prepare_selector(member)?,
            Err(defect) => Err(defect),
        };
        match selector {
            Ok(selector) => selectors.push(selector),
            Err(defect) => defects.push(KeyRuleConfigurationDefect::Selector { position, defect }),
        }
    }
    let template = checked_template(instance, &[BaseValueKind::String; 2], &mut defects)?;
    Ok(match (template, selectors.try_into()) {
        (Some(template), Ok(selectors)) if defects.is_empty() => {
            Ok(PreparedConfiguration::Pair { template, selectors })
        }
        _ => Err(defects),
    })
}

fn checked_template(
    instance: &HolonReference,
    kinds: &[BaseValueKind],
    defects: &mut Vec<KeyRuleConfigurationDefect>,
) -> Result<Option<PositionalStringTemplate>, HolonError> {
    let string = match read_string(instance, &P::TemplateString)? {
        Ok(string) => string,
        Err(defect) => {
            defects.push(KeyRuleConfigurationDefect::TemplateString(defect));
            return Ok(None);
        }
    };
    let template = match PositionalStringTemplate::parse(&string.0) {
        Ok(template) => template,
        Err(error) => {
            defects.push(KeyRuleConfigurationDefect::Syntax(error));
            return Ok(None);
        }
    };
    if let Err(template_defects) = template.check_configuration(kinds) {
        defects.extend(template_defects.into_iter().map(KeyRuleConfigurationDefect::Template));
    }
    Ok(Some(template))
}

fn prepare_selector(
    selector: &HolonReference,
) -> Result<Result<PairSelector, KeyInputDefect>, HolonError> {
    match read_string(selector, &P::TypeName)? {
        Ok(name) if !name.0.is_empty() => {}
        Ok(_) => return Ok(Err(KeyInputDefect::Invalid)),
        Err(defect) => return Ok(Err(defect)),
    }
    let direction = match relationship_direction(selector)? {
        Some(direction) => direction,
        None => return Ok(Err(KeyInputDefect::Invalid)),
    };
    if direction == RelationshipDirection::Declared {
        return Ok(match eligible_declared_input(selector)? {
            true => Ok(PairSelector::Declared(selector.clone())),
            false => Err(KeyInputDefect::Invalid),
        });
    }

    Ok(paired_owner_relationship(selector, &mut |_, _| {})?.map(PairSelector::DeclaringOwner))
}

/// Reads only the selector graph needed to discover declaring-owner demands.
pub(super) fn pair_owner_relationships(
    instance: &HolonReference,
    observe: &mut impl FnMut(R, usize),
) -> Result<Vec<HolonReference>, HolonError> {
    let mut declarations = Vec::new();
    for edge in [R::FirstKeyRelationship, R::SecondKeyRelationship] {
        let members = related_members(instance, edge.clone())?;
        observe(edge, members.len());
        if let Ok(selector) = one_member(&members) {
            if relationship_direction(selector)? == Some(RelationshipDirection::Inverse) {
                if let Ok(declaration) = paired_owner_relationship(selector, observe)? {
                    if !declarations.contains(&declaration) {
                        declarations.push(declaration);
                    }
                }
            }
        }
    }
    Ok(declarations)
}

fn paired_owner_relationship(
    selector: &HolonReference,
    observe: &mut impl FnMut(R, usize),
) -> Result<Result<HolonReference, KeyInputDefect>, HolonError> {
    let owners = related_members(selector, R::TargetType)?;
    observe(R::TargetType, owners.len());
    let owner_type = match one_member(&owners) {
        Ok(owner_type) => owner_type,
        Err(defect) => return Ok(Err(defect)),
    };
    // Use the declared side of the schema pairing. A staged inverse descriptor
    // may have no materialized InverseOf occurrence yet.
    let mut declarations = Vec::new();
    let members = effective_relationship_targets(owner_type, R::InstanceRelationships)?;
    observe(R::InstanceRelationships, members.len());
    for contribution in members {
        let inverses = related_members(&contribution.member, R::HasInverse)?;
        observe(R::HasInverse, inverses.len());
        for inverse in &inverses {
            if same_definition(inverse, selector)? {
                if inverses.len() != 1 {
                    return Ok(Err(KeyInputDefect::Ambiguous { count: inverses.len() }));
                }
                declarations.push(contribution.member);
                break;
            }
        }
    }
    Ok(match one_member(&declarations) {
        Ok(declared)
            if relationship_direction(declared)? == Some(RelationshipDirection::Declared)
                && has_version_bound_definition(declared)? =>
        {
            Ok(declared.clone())
        }
        Ok(_) => Err(KeyInputDefect::Invalid),
        Err(defect) => Err(defect),
    })
}

pub(super) fn eligible_declared_input(selector: &HolonReference) -> Result<bool, HolonError> {
    if !has_version_bound_definition(selector)? {
        return Ok(false);
    }
    RelationshipDescriptor::from_holon(selector.clone()).is_declared_singular()
}

fn relationship_direction(
    selector: &HolonReference,
) -> Result<Option<RelationshipDirection>, HolonError> {
    classify_descriptor_lineage(
        selector,
        &[
            (H::DeclaredRelationshipType.as_holon_name(), RelationshipDirection::Declared),
            (H::InverseRelationshipType.as_holon_name(), RelationshipDirection::Inverse),
        ],
        |name| MapString(format!("{name}.{}", H::RelationshipType.as_holon_name())),
    )
}

pub(super) fn has_version_bound_definition(selector: &HolonReference) -> Result<bool, HolonError> {
    if !matches!(selector.property_value(P::IsDefinitional)?, Some(BaseValue::BooleanValue(value)) if value.0)
    {
        return Ok(false);
    }
    // Completed bootstrap state may represent an enum token as a string.
    Ok(match selector.property_value(P::TargetBinding)? {
        Some(
            BaseValue::EnumValue(base_types::MapEnumValue(value)) | BaseValue::StringValue(value),
        ) => value.0 == "Version",
        _ => false,
    })
}
