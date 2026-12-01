use base_types::positional_string_template::{
    PositionalStringTemplate, TemplateInput, TemplateRenderError,
};
use base_types::{BaseValue, BaseValueKind, MapString};
use core_types::{HolonError, PropertyName, RelationshipName};
use pvl_validation::pvl_limits_v1::MAX_CANONICAL_KEY_BYTES;
use type_names::{
    CoreDefinitionRole, CoreHolonTypeName as H, CorePropertyTypeName as P,
    CoreRelationshipTypeName as R, ToPropertyName, ToRelationshipName,
};

use super::{
    accessor_helpers::related_members, core_roles::record_key, equals_or_extends,
    resolve_core_descriptor_for, same_definition, ComputedEffectiveSchema,
    EffectiveHolonDescriptor, EffectiveVocabulary, KeyRuleResolutionError, KeyRuleSelectionDefect,
    KeyRuleStrategy,
};
use crate::{HolonReference, ReadableHolon};

mod configuration;
pub use configuration::{check_key_rule_configuration, KeyRuleConfigurationDefect};
use configuration::{eligible_declared_input, prepare_format, prepare_pair};

#[cfg(test)]
mod tests;

/// Outcome of composing a semantic key from completed holon state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyComposition {
    Keyed(MapString),
    Keyless,
    Failed(KeyCompositionFailure),
}

/// A readable defect in the inputs to key composition or configuration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyInputDefect {
    Missing,
    Ambiguous { count: usize },
    NotLicensed,
    WrongValueKind { expected: BaseValueKind, actual: BaseValueKind },
    Invalid,
    KeylessTarget,
}

/// Identifies the holon or occurrence supplying a composition input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyInputRole {
    Subject,
    Parent,
    DescribingType,
    RelatedTarget,
}

/// A composition failure diagnosed from readable state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyCompositionFailure {
    Selection(KeyRuleSelectionDefect),
    Configuration(Vec<KeyRuleConfigurationDefect>),
    Input {
        role: KeyInputRole,
        name: String,
        defect: KeyInputDefect,
    },
    MissingTemplateInput {
        position: usize,
    },
    InvalidTemplateInput {
        position: usize,
        kind: BaseValueKind,
    },
    EmptyKey,
    NulInKey,
    OversizedKey {
        max_bytes: usize,
    },
    /// The strategy needs an authored forward declaration from a publishing owner.
    OwnerEvidenceRequired,
}

/// Composes from the subject's effective key rule and explicit inputs without modifying it.
/// An unreadable graph is an error; a readable defect is a composition outcome.
pub fn compose_key(subject: &HolonReference) -> Result<KeyComposition, HolonError> {
    match compose(subject) {
        Ok(composition) => Ok(composition),
        Err(CompositionError::Failure(failure)) => Ok(KeyComposition::Failed(failure)),
        Err(CompositionError::Read(error)) => Err(error),
    }
}

enum CompositionError {
    Failure(KeyCompositionFailure),
    Read(HolonError),
}

impl From<HolonError> for CompositionError {
    fn from(error: HolonError) -> Self {
        Self::Read(error)
    }
}

impl From<KeyCompositionFailure> for CompositionError {
    fn from(failure: KeyCompositionFailure) -> Self {
        Self::Failure(failure)
    }
}

impl From<KeyRuleResolutionError> for CompositionError {
    fn from(error: KeyRuleResolutionError) -> Self {
        match error {
            KeyRuleResolutionError::Selection(defect) => {
                KeyCompositionFailure::Selection(defect).into()
            }
            KeyRuleResolutionError::Read(error) => error.into(),
        }
    }
}

type CompositionResult<T> = Result<T, CompositionError>;

fn compose(subject: &HolonReference) -> CompositionResult<KeyComposition> {
    let describing_type = required_target(subject, R::DescribedBy)?;
    let prepared = if subject.transaction_context().is_some() {
        EffectiveHolonDescriptor::find_for_instance(subject)?
    } else {
        // A saved subject reaches the prepared descriptor through its Space Session.
        EffectiveHolonDescriptor::find_prepared(&describing_type)?
    };
    let schema = match prepared {
        Some(prepared) => ComputedEffectiveSchema::from_prepared(&prepared)?,
        None => ComputedEffectiveSchema::resolve(&describing_type)?,
    };
    let rule = schema.assess_effective_key_rule()?.resolve()?;
    let key = match rule.strategy {
        KeyRuleStrategy::None => return Ok(KeyComposition::Keyless),
        KeyRuleStrategy::TypeName => licensed_string(subject, &schema, P::TypeName)?,
        KeyRuleStrategy::SchemaName => licensed_string(subject, &schema, P::SchemaName)?,
        KeyRuleStrategy::ExtendedType => match extends_parent(subject, &schema)? {
            Some(parent) => qualified_type_key(subject, &schema, &parent)?,
            None => licensed_string(subject, &schema, P::TypeName)?,
        },
        KeyRuleStrategy::DescribedType => {
            require_structural_input(subject, &schema, StructuralInput::DescribedBy)?;
            fixed_key(
                "{0}.{1}",
                [
                    licensed_string(subject, &schema, P::TypeName)?,
                    required_string(&describing_type, KeyInputRole::DescribingType, P::TypeName)?,
                ],
            )?
        }
        KeyRuleStrategy::EnumVariant => enum_variant_key(subject, &schema)?,
        KeyRuleStrategy::Relationship => relationship_key(subject, &schema)?,
        KeyRuleStrategy::ConstraintInstance => {
            constraint_instance_key(subject, &schema, &describing_type)?
        }
        KeyRuleStrategy::Format => prepare_format(&rule.instance)?
            .map_err(KeyCompositionFailure::Configuration)?
            .render(subject, &schema)?,
        KeyRuleStrategy::RelationshipPair => prepare_pair(&rule.instance)?
            .map_err(KeyCompositionFailure::Configuration)?
            .render(subject, &schema)?,
    };
    validate_key_shape(key).map(KeyComposition::Keyed)
}

fn validate_key_shape(key: MapString) -> CompositionResult<MapString> {
    if key.0.is_empty() {
        return Err(KeyCompositionFailure::EmptyKey.into());
    }
    if key.0.contains('\0') {
        return Err(KeyCompositionFailure::NulInKey.into());
    }
    if key.0.len() > MAX_CANONICAL_KEY_BYTES {
        return Err(
            KeyCompositionFailure::OversizedKey { max_bytes: MAX_CANONICAL_KEY_BYTES }.into()
        );
    }
    Ok(key)
}

fn enum_variant_key(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
) -> CompositionResult<MapString> {
    licensed_property(schema, &P::IsAbstractType.as_property_name().0)?;
    if is_abstract(subject, KeyInputRole::Subject)? {
        required_parent_key(subject, schema)
    } else {
        licensed_string(subject, schema, P::TypeName)?;
        Err(KeyCompositionFailure::OwnerEvidenceRequired.into())
    }
}

fn is_abstract(subject: &HolonReference, role: KeyInputRole) -> CompositionResult<bool> {
    match subject.property_value(P::IsAbstractType)? {
        Some(BaseValue::BooleanValue(value)) => Ok(value.0),
        Some(value) => Err(property_failure(
            role,
            P::IsAbstractType,
            KeyInputDefect::WrongValueKind {
                expected: BaseValueKind::Boolean,
                actual: value.kind(),
            },
        )),
        None => Err(property_failure(role, P::IsAbstractType, KeyInputDefect::Missing)),
    }
}

fn extends_parent(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
) -> CompositionResult<Option<HolonReference>> {
    let parents = related_members(subject, R::Extends)?;
    if parents.is_empty() {
        return Ok(None);
    }
    let parent = single_target(&parents, R::Extends)?;
    require_structural_input(subject, schema, StructuralInput::Extends)?;
    Ok(Some(parent.clone()))
}

fn required_parent_key(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
) -> CompositionResult<MapString> {
    let parent = extends_parent(subject, schema)?
        .ok_or_else(|| relationship_failure(R::Extends, KeyInputDefect::Missing))?;
    qualified_type_key(subject, schema, &parent)
}

fn qualified_type_key(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
    parent: &HolonReference,
) -> CompositionResult<MapString> {
    fixed_key(
        "{0}.{1}",
        [
            licensed_string(subject, schema, P::TypeName)?,
            required_string(parent, KeyInputRole::Parent, P::TypeName)?,
        ],
    )
}

fn relationship_key(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
) -> CompositionResult<MapString> {
    let name = licensed_string(subject, schema, P::TypeName)?;
    let sources = related_members(subject, R::SourceType)?;
    let targets = related_members(subject, R::TargetType)?;
    if sources.is_empty() && targets.is_empty() && is_relationship_family_anchor(subject, &name)? {
        return required_parent_key(subject, schema);
    }

    require_structural_input(subject, schema, StructuralInput::SourceType)?;
    require_structural_input(subject, schema, StructuralInput::TargetType)?;
    fixed_key(
        r"({0})-\[{1}\]->({2})",
        [
            stored_related_key(single_target(&sources, R::SourceType)?, R::SourceType)?,
            name,
            stored_related_key(single_target(&targets, R::TargetType)?, R::TargetType)?,
        ],
    )
}

fn is_relationship_family_anchor(
    subject: &HolonReference,
    name: &MapString,
) -> Result<bool, HolonError> {
    for anchor in [H::DeclaredRelationshipType, H::InverseRelationshipType] {
        if name == &anchor.as_holon_name() {
            let key = anchor.descriptor_key(&H::RelationshipType);
            return same_definition(subject, &resolve_core_descriptor_for(subject, &key.0)?);
        }
    }
    Ok(false)
}

fn constraint_instance_key(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
    describing_type: &HolonReference,
) -> CompositionResult<MapString> {
    require_structural_input(subject, schema, StructuralInput::DescribedBy)?;
    let name = licensed_string(subject, schema, P::ConstraintName)?;
    if name.0.is_empty() || name.0.contains('\0') {
        return Err(property_failure(
            KeyInputRole::Subject,
            P::ConstraintName,
            KeyInputDefect::Invalid,
        ));
    }

    let root = resolve_core_descriptor_for(subject, CoreDefinitionRole::ConstraintType.key())?;
    if same_definition(describing_type, &root)?
        || !equals_or_extends(describing_type, &root)?
        || is_abstract(describing_type, KeyInputRole::DescribingType)?
    {
        return Err(relationship_failure(R::DescribedBy, KeyInputDefect::Invalid));
    }
    fixed_key(
        "{0}.{1}",
        [name, required_string(describing_type, KeyInputRole::DescribingType, P::TypeName)?],
    )
}

fn licensed_string(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
    property: P,
) -> CompositionResult<MapString> {
    licensed_property(schema, &property.as_property_name().0)?;
    required_string(subject, KeyInputRole::Subject, property)
}

fn licensed_property(
    schema: &ComputedEffectiveSchema,
    name: &MapString,
) -> CompositionResult<HolonReference> {
    let index = schema.name_index(EffectiveVocabulary::Properties)?;
    let members = index.entries.get(name).map(Vec::as_slice).unwrap_or_default();
    match members {
        [property] => Ok(property.member.clone()),
        [] => Err(property_failure(
            KeyInputRole::Subject,
            PropertyName(name.clone()),
            KeyInputDefect::NotLicensed,
        )),
        many => Err(property_failure(
            KeyInputRole::Subject,
            PropertyName(name.clone()),
            KeyInputDefect::Ambiguous { count: many.len() },
        )),
    }
}

fn licensed_relationship(
    schema: &ComputedEffectiveSchema,
    name: &RelationshipName,
) -> CompositionResult<HolonReference> {
    let index = schema.name_index(EffectiveVocabulary::DeclaredRelationships)?;
    let members = index.entries.get(&name.0).map(Vec::as_slice).unwrap_or_default();
    match members {
        [declaration] => Ok(declaration.member.clone()),
        [] => Err(relationship_failure(name, KeyInputDefect::NotLicensed)),
        many => Err(relationship_failure(name, KeyInputDefect::Ambiguous { count: many.len() })),
    }
}

enum StructuralInput {
    DescribedBy,
    Extends,
    SourceType,
    TargetType,
}

/// Confirms that the subject licenses the Core definition of a fixed structural input.
fn require_structural_input(
    subject: &HolonReference,
    schema: &ComputedEffectiveSchema,
    input: StructuralInput,
) -> CompositionResult<()> {
    let holon_type = H::HolonType.descriptor_key(&H::TypeDescriptor);
    let type_descriptor = H::TypeDescriptor.as_holon_name();
    let relationship_type = H::RelationshipType.descriptor_key(&H::TypeDescriptor);
    let (relationship, source, target) = match input {
        StructuralInput::Extends => (R::Extends, type_descriptor.clone(), type_descriptor),
        StructuralInput::DescribedBy => (R::DescribedBy, holon_type, type_descriptor),
        StructuralInput::SourceType => (R::SourceType, relationship_type, holon_type),
        StructuralInput::TargetType => (R::TargetType, relationship_type, holon_type),
    };
    let name = relationship.as_relationship_name();
    let licensed = licensed_relationship(schema, &name)?;
    let key = relationship.descriptor_key(&source, &target);
    let canonical = resolve_core_descriptor_for(subject, &key.0)?;
    if !same_definition(&licensed, &canonical)? {
        return Err(relationship_failure(&name, KeyInputDefect::NotLicensed));
    }
    if !eligible_declared_input(&canonical)? {
        return Err(relationship_failure(&name, KeyInputDefect::Invalid));
    }
    Ok(())
}

fn required_string(
    subject: &HolonReference,
    role: KeyInputRole,
    property: P,
) -> CompositionResult<MapString> {
    read_string(subject, &property)?.map_err(|defect| property_failure(role, property, defect))
}

fn read_string(
    subject: &HolonReference,
    property: &P,
) -> Result<Result<MapString, KeyInputDefect>, HolonError> {
    Ok(match subject.property_value(property)? {
        Some(BaseValue::StringValue(value)) => Ok(value),
        Some(value) => Err(KeyInputDefect::WrongValueKind {
            expected: BaseValueKind::String,
            actual: value.kind(),
        }),
        None => Err(KeyInputDefect::Missing),
    })
}

fn required_target(subject: &HolonReference, relationship: R) -> CompositionResult<HolonReference> {
    let targets = related_members(subject, relationship.clone())?;
    Ok(single_target(&targets, relationship)?.clone())
}

fn single_target(
    targets: &[HolonReference],
    relationship: impl ToRelationshipName,
) -> CompositionResult<&HolonReference> {
    one_member(targets).map_err(|defect| relationship_failure(relationship, defect))
}

fn one_member(members: &[HolonReference]) -> Result<&HolonReference, KeyInputDefect> {
    match members {
        [member] => Ok(member),
        [] => Err(KeyInputDefect::Missing),
        many => Err(KeyInputDefect::Ambiguous { count: many.len() }),
    }
}

fn stored_related_key(
    target: &HolonReference,
    relationship: impl ToRelationshipName,
) -> CompositionResult<MapString> {
    // An occurrence's smart properties can cache a key. Read the target record itself.
    record_key(target)?.ok_or_else(|| {
        KeyCompositionFailure::Input {
            role: KeyInputRole::RelatedTarget,
            name: relationship.to_relationship_name().to_string(),
            defect: KeyInputDefect::KeylessTarget,
        }
        .into()
    })
}

fn property_failure(
    role: KeyInputRole,
    property: impl ToPropertyName,
    defect: KeyInputDefect,
) -> CompositionError {
    KeyCompositionFailure::Input { role, name: property.to_property_name().to_string(), defect }
        .into()
}

fn relationship_failure(
    relationship: impl ToRelationshipName,
    defect: KeyInputDefect,
) -> CompositionError {
    KeyCompositionFailure::Input {
        role: KeyInputRole::Subject,
        name: relationship.to_relationship_name().to_string(),
        defect,
    }
    .into()
}

fn fixed_key<const N: usize>(source: &str, values: [MapString; N]) -> CompositionResult<MapString> {
    let template =
        PositionalStringTemplate::parse(source).expect("built-in key templates have valid syntax");
    let values = values.map(BaseValue::StringValue);
    render_key(&template, &values.each_ref().map(TemplateInput::Present))
}

fn render_key(
    template: &PositionalStringTemplate,
    inputs: &[TemplateInput<'_>],
) -> CompositionResult<MapString> {
    template.render(inputs, MAX_CANONICAL_KEY_BYTES).map_err(|error| {
        match error {
            TemplateRenderError::Configuration(defects) => KeyCompositionFailure::Configuration(
                defects.into_iter().map(KeyRuleConfigurationDefect::Template).collect(),
            ),
            TemplateRenderError::MissingRequiredInput { position } => {
                KeyCompositionFailure::MissingTemplateInput { position }
            }
            TemplateRenderError::InvalidInput { position, kind } => {
                KeyCompositionFailure::InvalidTemplateInput { position, kind }
            }
            TemplateRenderError::Resource { bound } => {
                KeyCompositionFailure::OversizedKey { max_bytes: bound }
            }
        }
        .into()
    })
}
