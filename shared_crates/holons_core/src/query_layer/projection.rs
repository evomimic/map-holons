//! `Project` — single-source projection for QueryCore.
//!
//! A `Project` relates exactly one `ProjectionSpecification`, whose ordered
//! `ProjectionFields` each select one source property by `PropertyName`, with an
//! optional `OutputName` and an optional `OutputIsRequired` override. Projection is
//! a materialization boundary: each input occurrence becomes one new transient
//! output holon, in input order, and equal values are never merged.
//!
//! Execution has three phases, each completed before the next begins:
//!
//! 1. [`resolve_definition`] checks the caller's definition against the input's
//!    declared `ElementType`, before any member is read, so an invalid definition
//!    fails even for empty input. Source names resolve on the declared type's
//!    effective surface; a member subtype never adds or rebinds a selectable name.
//!    An absent `OutputName` resolves to the source member name, and an absent
//!    `OutputIsRequired` to the source requiredness; explicit `false` is an
//!    override, not absence. Resolved output names must be unique and must not
//!    collide with a property every output type inherits, such as `Key`.
//! 2. [`build_output_contract`] determines the output type. The input type is
//!    reused when the projection reproduces its whole contract; otherwise one
//!    transient `Schema` is generated holding a concrete `ProjectionResult`
//!    HolonType and an independent PropertyType for each field whose name or
//!    requiredness differs from its source. Unchanged fields reuse the source
//!    PropertyType, and every generated PropertyType keeps the source's exact
//!    `ValueType`. These descriptors are ordinary transient holons with semantic
//!    keys composed by the shared key-rule machinery, `ComponentOf` their Schema,
//!    which `DependsOn` the owners of the external definitions they reference.
//!    They are correct by construction: constructor tests establish their
//!    structure, and execution does not revalidate the generated graph.
//! 3. [`materialize`] reads each selected value through ordinary property reads.
//!    A missing required source value fails, even under an optional output; a
//!    missing optional source value fails under a required output and is otherwise
//!    omitted. No default is ever substituted, and present values are copied
//!    unchanged, without re-evaluating their ValueType's constraints. Output holons
//!    are keyless, carry no reference to their source, and are described by
//!    attaching `DescribedBy` directly, so no default is populated into them.
//!
//! Each field names its source property through its exactly-one `Selector`,
//! read with [`super::selector::read`]. The binding-source form (a selector
//! carrying `SourceBindingName`) belongs to the correlated-composition
//! extension and is refused here with `NotImplemented`.

use std::collections::HashSet;
use std::sync::Arc;

use base_types::{BaseValue, MapString};
use core_types::{HolonError, PropertyName, RelationshipName};
use type_names::{
    CoreDefinitionRole, CorePropertyTypeName, CoreRelationshipTypeName, QueryHolonTypeName,
    QueryPropertyTypeName, QueryRelationshipTypeName,
};

use super::selector;
use crate::core_shared_objects::transactions::TransactionContext;
use crate::descriptors::accessor_helpers::{related_members, require_single_related};
use crate::descriptors::{
    compose_key, require_holon_type, resolve_core_descriptor, resolve_schema_ownership, Descriptor,
    EffectiveHolonDescriptor, HolonDescriptor, KeyComposition, PropertyDescriptor,
    RelationshipDescriptor, SchemaOwnershipKind, SchemaOwnershipResolution,
};
use crate::reference_layer::{HolonReference, ReadableHolon, TransientReference, WritableHolon};

/// Local TypeName of every generated output HolonType.
const OUTPUT_TYPE_NAME: &str = "ProjectionResult";

/// A projection definition checked against its input's declared type.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedProjection {
    /// The input's declared type descriptor.
    input_type: HolonReference,
    fields: Vec<ResolvedField>,
}

/// One field: the selected source declaration and its resolved output contract.
#[derive(Debug, Clone)]
struct ResolvedField {
    /// The selected source PropertyType on the input type's effective surface.
    source: HolonReference,
    /// The source declaration's exact ValueType.
    value_type: HolonReference,
    source_name: PropertyName,
    source_required: bool,
    output_name: PropertyName,
    output_required: bool,
}

impl ResolvedField {
    /// Whether the source declaration is itself the output declaration.
    fn reuses_source(&self) -> bool {
        self.output_name == self.source_name && self.output_required == self.source_required
    }
}

/// The output contract of one projection step.
#[derive(Debug, Clone)]
pub(crate) struct OutputContract {
    output_type: HolonReference,
    /// The Schema owning the generated descriptors; `None` when the input type is reused.
    generated_schema: Option<HolonReference>,
}

impl OutputContract {
    /// The declared `ElementType` of the projected collection.
    pub(crate) fn output_type(&self) -> HolonDescriptor {
        HolonDescriptor::from_holon(self.output_type.clone())
    }

    /// The generated Schema to record as `GeneratedSchema`, if one was generated.
    pub(crate) fn generated_schema(&self) -> Option<&HolonReference> {
        self.generated_schema.as_ref()
    }
}

/// The effective surface every generated output type inherits from its base.
struct BaseSurface {
    property_names: HashSet<PropertyName>,
    relationship_names: HashSet<RelationshipName>,
}

impl BaseSurface {
    fn resolve(context: &Arc<TransactionContext>) -> Result<Self, HolonError> {
        let base = EffectiveHolonDescriptor::acquire(resolve_core_descriptor(
            context,
            CoreDefinitionRole::HolonType.key(),
        )?)?;
        Ok(Self {
            property_names: base
                .instance_properties()?
                .iter()
                .map(PropertyDescriptor::property_name)
                .collect::<Result<_, _>>()?,
            relationship_names: base
                .navigable_relationships()?
                .iter()
                .map(RelationshipDescriptor::base_relationship_name)
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Checks the `Project` definition `expression` against `input_type` and resolves
/// each field's source declaration and output contract. Reads no input member.
pub(crate) fn resolve_definition(
    context: &Arc<TransactionContext>,
    expression: &HolonReference,
    input_type: &HolonDescriptor,
) -> Result<ResolvedProjection, HolonError> {
    let specification =
        require_single_related(expression, QueryRelationshipTypeName::ProjectionSpecification)?;
    require_holon_type(
        &specification,
        &QueryHolonTypeName::ProjectionSpecification.as_holon_name(),
    )?;
    let field_holons =
        related_members(&specification, QueryRelationshipTypeName::ProjectionFields)?;
    if field_holons.is_empty() {
        return Err(HolonError::InvalidParameter(format!(
            "Project {} has a ProjectionSpecification with no ProjectionFields; at least one is required",
            expression.summarize()?
        )));
    }

    let source_surface = EffectiveHolonDescriptor::acquire(input_type.holon().clone())?;
    let base = BaseSurface::resolve(context)?;
    let mut output_names = HashSet::new();
    let mut fields = Vec::with_capacity(field_holons.len());
    for field in &field_holons {
        let resolved = resolve_field(field, &source_surface)?;
        if base.property_names.contains(&resolved.output_name) {
            return Err(HolonError::InvalidParameter(format!(
                "ProjectionField {} outputs {}, which conflicts with the inherited {} declaration of every output type",
                field.summarize()?,
                resolved.output_name,
                resolved.output_name
            )));
        }
        if !output_names.insert(resolved.output_name.clone()) {
            return Err(HolonError::InvalidParameter(format!(
                "Project {} outputs {} more than once; resolved output names must be unique",
                expression.summarize()?,
                resolved.output_name
            )));
        }
        fields.push(resolved);
    }
    Ok(ResolvedProjection { input_type: input_type.holon().clone(), fields })
}

fn resolve_field(
    field: &HolonReference,
    source_surface: &EffectiveHolonDescriptor,
) -> Result<ResolvedField, HolonError> {
    require_holon_type(field, &QueryHolonTypeName::ProjectionField.as_holon_name())?;
    let names = selector::read(field)?;
    if let Some(variable) = names.qualifier {
        return Err(HolonError::NotImplemented(format!(
            "binding-source projection: the selector of ProjectionField {} carries {} {variable:?}",
            field.summarize()?,
            QueryPropertyTypeName::SourceBindingName.as_property_name()
        )));
    }
    let source = source_surface.get_property_by_name(names.property_name)?;
    let source_name = source.property_name()?;
    let source_required = source.is_required()?;
    let value_type = source.value_type()?.holon().clone();

    let output_name = match field.property_value(QueryPropertyTypeName::OutputName)? {
        None => source_name.clone(),
        Some(BaseValue::StringValue(name)) => {
            let name = PropertyName(name);
            validate_output_name(field, &name)?;
            name
        }
        Some(other) => {
            return Err(HolonError::UnexpectedValueType(format!("{other:?}"), "String".to_string()))
        }
    };
    let output_required = match field.property_value(QueryPropertyTypeName::OutputIsRequired)? {
        None => source_required,
        Some(BaseValue::BooleanValue(required)) => required.0,
        Some(other) => {
            return Err(HolonError::UnexpectedValueType(
                format!("{other:?}"),
                "Boolean".to_string(),
            ))
        }
    };
    Ok(ResolvedField {
        source: source.holon().clone(),
        value_type,
        source_name,
        source_required,
        output_name,
        output_required,
    })
}

/// An explicit output name is a property member name: nonempty, and valid under
/// the shared property-name representation rules. It is never normalized.
fn validate_output_name(field: &HolonReference, name: &PropertyName) -> Result<(), HolonError> {
    pvl_validation::validate_property_name(name).map_err(|violation| {
        HolonError::InvalidParameter(format!(
            "ProjectionField {} has an invalid {} {:?}: {violation}",
            field.summarize().unwrap_or_default(),
            QueryPropertyTypeName::OutputName.as_property_name(),
            name.0 .0
        ))
    })
}

/// Determines the output type of `projection`: the input type when it fits the
/// whole output contract, otherwise a newly generated transient contract.
///
/// `execution` is the generating `QueryExpressionExecution`; it names the
/// generated Schema and is never modified here.
pub(crate) fn build_output_contract(
    context: &Arc<TransactionContext>,
    execution: &HolonReference,
    projection: &ResolvedProjection,
) -> Result<OutputContract, HolonError> {
    if input_type_fits(context, projection)? {
        return Ok(OutputContract {
            output_type: projection.input_type.clone(),
            generated_schema: None,
        });
    }
    let builder = DescriptorBuilder::resolve(context)?;
    let mut schema = builder.new_schema(execution)?;
    let schema_reference: HolonReference = schema.clone().into();

    // External definitions the generated constituents reference, in first-use order.
    let mut external = vec![builder.meta_holon_type.clone(), builder.holon_type_base.clone()];
    let mut instance_properties = Vec::with_capacity(projection.fields.len());
    for field in &projection.fields {
        if field.reuses_source() {
            external.push(field.source.clone());
            instance_properties.push(field.source.clone());
        } else {
            external.extend([
                builder.meta_property_type.clone(),
                builder.property_type_base.clone(),
                field.value_type.clone(),
            ]);
            instance_properties.push(builder.new_property_type(&schema_reference, field)?);
        }
    }
    let output_type = builder.new_output_type(&schema_reference, instance_properties)?;
    let dependencies = schema_dependencies(&external)?;
    if !dependencies.is_empty() {
        schema.add_related_holons(CoreRelationshipTypeName::DependsOn, dependencies)?;
    }
    assign_semantic_key(&mut schema)?;

    // Ordinary preparation: successors acquire this same effective product.
    EffectiveHolonDescriptor::acquire(output_type.clone())?;
    Ok(OutputContract { output_type, generated_schema: Some(schema_reference) })
}

/// Whether the input type is itself the output contract: every field selects an
/// unchanged source declaration, the fields cover every property the type adds to
/// its base, and the type is concrete, keyless and requires no relationship
/// beyond those its base requires — so a fresh, relationship-free, keyless holon
/// holding exactly the selected values conforms to it.
fn input_type_fits(
    context: &Arc<TransactionContext>,
    projection: &ResolvedProjection,
) -> Result<bool, HolonError> {
    if !projection.fields.iter().all(ResolvedField::reuses_source) {
        return Ok(false);
    }
    if HolonDescriptor::from_holon(projection.input_type.clone()).header().is_abstract_type()? {
        return Ok(false);
    }
    let surface = EffectiveHolonDescriptor::acquire(projection.input_type.clone())?;
    if !surface.effective_key_rule()?.is_keyless()? {
        return Ok(false);
    }
    let base = BaseSurface::resolve(context)?;
    let own_properties: HashSet<PropertyName> = surface
        .instance_properties()?
        .iter()
        .map(PropertyDescriptor::property_name)
        .collect::<Result<HashSet<_>, _>>()?
        .difference(&base.property_names)
        .cloned()
        .collect();
    let selected: HashSet<PropertyName> =
        projection.fields.iter().map(|field| field.source_name.clone()).collect();
    if selected != own_properties {
        return Ok(false);
    }
    for relationship in surface.navigable_relationships()? {
        if base.relationship_names.contains(&relationship.base_relationship_name()?) {
            continue;
        }
        if relationship.effective_cardinality()?.minimum > 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The describing types and abstract bases of generated descriptors, resolved
/// once per step.
struct DescriptorBuilder {
    context: Arc<TransactionContext>,
    schema_type: HolonReference,
    meta_holon_type: HolonReference,
    holon_type_base: HolonReference,
    meta_property_type: HolonReference,
    property_type_base: HolonReference,
}

impl DescriptorBuilder {
    fn resolve(context: &Arc<TransactionContext>) -> Result<Self, HolonError> {
        let role = |role: CoreDefinitionRole| resolve_core_descriptor(context, role.key());
        Ok(Self {
            context: context.clone(),
            schema_type: role(CoreDefinitionRole::Schema)?,
            meta_holon_type: role(CoreDefinitionRole::MetaHolonType)?,
            holon_type_base: role(CoreDefinitionRole::HolonType)?,
            meta_property_type: role(CoreDefinitionRole::MetaPropertyType)?,
            property_type_base: role(CoreDefinitionRole::PropertyType)?,
        })
    }

    /// A transient Schema named after the generating execution's identity.
    fn new_schema(&self, execution: &HolonReference) -> Result<TransientReference, HolonError> {
        let mut schema = self.new_described(&self.schema_type)?;
        schema
            .with_property_value(
                CorePropertyTypeName::SchemaName,
                format!("{OUTPUT_TYPE_NAME} schema for {}", execution.reference_id_string()),
            )?
            .with_property_value(
                CorePropertyTypeName::Description,
                "Transient schema generated by a Project query step for its output contract.",
            )?;
        Ok(schema)
    }

    /// An independent concrete PropertyType declaring `field`'s output name and
    /// requiredness over the source's exact ValueType.
    fn new_property_type(
        &self,
        schema: &HolonReference,
        field: &ResolvedField,
    ) -> Result<HolonReference, HolonError> {
        let mut property = self.new_type_descriptor(
            &self.meta_property_type,
            &self.property_type_base,
            &field.output_name.0,
            &format!("Projected output property {}.", field.output_name),
            schema,
        )?;
        property
            .with_property_value(CorePropertyTypeName::IsValueRequired, field.output_required)?
            .add_related_holons(
                CoreRelationshipTypeName::ValueType,
                vec![field.value_type.clone()],
            )?;
        assign_semantic_key(&mut property)?;
        Ok(property.into())
    }

    /// The concrete output HolonType declaring `instance_properties` in field order.
    fn new_output_type(
        &self,
        schema: &HolonReference,
        instance_properties: Vec<HolonReference>,
    ) -> Result<HolonReference, HolonError> {
        let mut output_type = self.new_type_descriptor(
            &self.meta_holon_type,
            &self.holon_type_base,
            &MapString(OUTPUT_TYPE_NAME.to_string()),
            "Projected output holon type.",
            schema,
        )?;
        output_type.add_related_holons(
            CoreRelationshipTypeName::InstanceProperties,
            instance_properties,
        )?;
        assign_semantic_key(&mut output_type)?;
        Ok(output_type.into())
    }

    fn new_type_descriptor(
        &self,
        describing_type: &HolonReference,
        base: &HolonReference,
        type_name: &MapString,
        description: &str,
        schema: &HolonReference,
    ) -> Result<TransientReference, HolonError> {
        let mut descriptor = self.new_described(describing_type)?;
        descriptor
            .with_property_value(CorePropertyTypeName::TypeName, type_name.clone())?
            .with_property_value(CorePropertyTypeName::DisplayName, type_name.clone())?
            .with_property_value(CorePropertyTypeName::Description, description)?
            .with_property_value(CorePropertyTypeName::IsAbstractType, false)?
            .add_related_holons(CoreRelationshipTypeName::Extends, vec![base.clone()])?
            .add_related_holons(CoreRelationshipTypeName::ComponentOf, vec![schema.clone()])?;
        Ok(descriptor)
    }

    /// A keyless transient described by `describing_type`. Descriptor metadata takes
    /// its ordinary defaults; the semantic key is assigned once the holon is complete.
    fn new_described(
        &self,
        describing_type: &HolonReference,
    ) -> Result<TransientReference, HolonError> {
        let mut holon = self.context.mutation().new_holon(None)?;
        holon.with_descriptor(describing_type.clone())?;
        Ok(holon)
    }
}

/// Writes the key composed by the holon's effective key rule.
///
/// The holon was created keyless, so its transient identity stays pool-local and
/// independent of the key: repeated executions with equal descriptor names never
/// collide, and nothing identifies a generated definition by key lookup.
fn assign_semantic_key(holon: &mut TransientReference) -> Result<(), HolonError> {
    match compose_key(&holon.clone().into())? {
        KeyComposition::Keyed(key) => {
            holon.with_property_value(CorePropertyTypeName::Key, key)?;
            Ok(())
        }
        KeyComposition::Keyless => Ok(()),
        KeyComposition::Failed(failure) => Err(HolonError::InvalidParameter(format!(
            "generated projection descriptor {} has no composable key: {failure:?}",
            holon.reference_id_string()
        ))),
    }
}

/// The distinct schemas owning `external` definitions, in first-use order. An
/// unowned definition, such as a caller-authored transient type, contributes no
/// dependency; any other ownership defect fails construction.
fn schema_dependencies(external: &[HolonReference]) -> Result<Vec<HolonReference>, HolonError> {
    let mut owners: Vec<HolonReference> = Vec::new();
    for definition in external {
        match resolve_schema_ownership(definition, SchemaOwnershipKind::Component)? {
            SchemaOwnershipResolution::OwnedBy(owner) => {
                if !owners.contains(&owner) {
                    owners.push(owner);
                }
            }
            SchemaOwnershipResolution::Missing => {}
            defect => {
                return Err(HolonError::InvalidParameter(format!(
                "projection cannot depend on {}: its schema ownership is defective ({defect:?})",
                definition.summarize()?
            )))
            }
        }
    }
    Ok(owners)
}

/// One new output holon per `members` occurrence, in order, under `contract`.
///
/// All occurrences are constructed before any is returned; the first read or
/// presence failure propagates.
pub(crate) fn materialize(
    context: &Arc<TransactionContext>,
    members: &[HolonReference],
    projection: &ResolvedProjection,
    contract: &OutputContract,
) -> Result<Vec<HolonReference>, HolonError> {
    let mut outputs = Vec::with_capacity(members.len());
    for member in members {
        let mut values = Vec::with_capacity(projection.fields.len());
        for field in &projection.fields {
            match member.property_value(&field.source_name)? {
                Some(value) => values.push((field.output_name.clone(), value)),
                None if field.source_required => {
                    return Err(HolonError::EmptyField(format!(
                        "{} (required by the source type) on {}",
                        field.source_name,
                        member.summarize()?
                    )))
                }
                None if field.output_required => {
                    return Err(HolonError::EmptyField(format!(
                        "{} (required projected output from {}) on {}",
                        field.output_name,
                        field.source_name,
                        member.summarize()?
                    )))
                }
                None => {}
            }
        }
        outputs.push(new_output(context, contract, values)?);
    }
    Ok(outputs)
}

/// A keyless output holon described by the output type, holding exactly `values`.
/// `DescribedBy` is attached directly rather than through `with_descriptor`, so no
/// descriptor default is populated into projected data.
fn new_output(
    context: &Arc<TransactionContext>,
    contract: &OutputContract,
    values: Vec<(PropertyName, BaseValue)>,
) -> Result<HolonReference, HolonError> {
    let mut output = context.mutation().new_holon(None)?;
    output.add_related_holons(
        CoreRelationshipTypeName::DescribedBy,
        vec![contract.output_type.clone()],
    )?;
    for (name, value) in values {
        output.with_property_value(name, value)?;
    }
    Ok(output.into())
}

#[cfg(test)]
mod tests {
    use base_types::{MapEnumValue, MapInteger};
    use type_names::{CoreHolonTypeName, CoreOperatorTypeName};

    use super::*;
    use crate::descriptors::accessor_helpers::optional_single_related;
    use crate::descriptors::accessor_helpers::require_string;
    use crate::descriptors::test_support::build_context_from_generated_imports;
    use crate::descriptors::ValueDescriptor;
    use crate::query_layer::authoring::{
        new_bind, new_comparison_predicate, new_extend_bindings, new_filter, new_literal_operand,
        new_project, new_projection_field, new_projection_specification,
    };
    use crate::query_layer::query_core::{
        FocalSpaceReference, HolonCollectionReference, QueryExecution, QueryReference,
    };

    /// Core, Query and the Book/Person test schema, loaded as saved holons with
    /// their authored ownership, so constructed descriptors meet real owners.
    const IMPORTS: &[&str] = &[
        include_str!("../../../../generated/json-imports/core/root.json"),
        include_str!("../../../../generated/json-imports/core/keyrules.json"),
        include_str!("../../../../generated/json-imports/core/property-types.json"),
        include_str!("../../../../generated/json-imports/core/relationship-types.json"),
        include_str!("../../../../generated/json-imports/core/abstract-value-types.json"),
        include_str!("../../../../generated/json-imports/core/concrete-value-types.json"),
        include_str!("../../../../generated/json-imports/core/operator-types.json"),
        include_str!("../../../../generated/json-imports/core/value-constraint-types.json"),
        include_str!("../../../../generated/json-imports/query/schema.json"),
        include_str!("../../../../generated/json-imports/test/book-person-inverse.json"),
    ];
    const CORE_SCHEMA: &str = "MAP Core Schema-v0.0.14";
    const BOOK_SCHEMA: &str = "BookAuthorInverseSchema";
    const STRING_VALUE_TYPE: &str = "MapStringValueType.StringValueType";

    type Field<'a> = (&'a str, Option<&'a str>, Option<bool>);

    struct World {
        context: Arc<TransactionContext>,
    }

    /// One completed or failed invocation: its result and its step records.
    struct Run {
        result: Result<HolonCollectionReference, HolonError>,
        instance: HolonReference,
        steps: Vec<HolonReference>,
    }

    impl Run {
        fn members(&self) -> Vec<HolonReference> {
            match &self.result {
                Ok(result) => result.members().unwrap(),
                Err(error) => panic!("the run should succeed: {error:?}"),
            }
        }

        fn element_type(&self) -> HolonReference {
            self.result.as_ref().unwrap().element_type().unwrap().holon().clone()
        }

        fn error(&self) -> &HolonError {
            self.result.as_ref().expect_err("the run should fail")
        }

        fn generated_schema(&self, step: usize) -> Option<HolonReference> {
            optional_single_related(&self.steps[step], QueryRelationshipTypeName::GeneratedSchema)
                .unwrap()
        }

        fn step_result(&self, step: usize) -> Option<HolonReference> {
            optional_single_related(&self.steps[step], QueryRelationshipTypeName::Result).unwrap()
        }

        fn status(&self, step: usize) -> String {
            match self.steps[step].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap() {
                Some(BaseValue::EnumValue(MapEnumValue(variant))) => variant.0,
                other => panic!("unexpected status {other:?}"),
            }
        }

        /// The step failed during definition checks: no schema, no result.
        fn assert_definition_failure(&self) {
            assert_eq!(self.status(0), "Failed");
            assert!(self.generated_schema(0).is_none(), "no schema after a definition failure");
            assert!(self.step_result(0).is_none());
        }
    }

    impl World {
        fn new() -> Self {
            Self { context: build_context_from_generated_imports(IMPORTS) }
        }

        fn saved(&self, key: &str) -> HolonReference {
            self.context.lookup().get_saved_holon_by_key(&key.into()).unwrap().into()
        }

        /// A keyless instance of `holon_type`, described without default population.
        fn instance(
            &self,
            holon_type: &HolonReference,
            values: &[(&str, BaseValue)],
        ) -> HolonReference {
            let mut holon = self.context.mutation().new_holon(None).unwrap();
            holon
                .add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![holon_type.clone()])
                .unwrap();
            for (name, value) in values {
                holon.with_property_value(*name, value.clone()).unwrap();
            }
            holon.into()
        }

        fn book(&self, title: Option<&str>, subtitle: Option<&str>) -> HolonReference {
            let mut values = Vec::new();
            if let Some(title) = title {
                values.push(("Title", text(title)));
            }
            if let Some(subtitle) = subtitle {
                values.push(("Subtitle", text(subtitle)));
            }
            self.instance(&self.saved("Book.HolonType"), &values)
        }

        fn collection(
            &self,
            element_type: &HolonReference,
            members: Vec<HolonReference>,
        ) -> HolonCollectionReference {
            let mut collection = self.context.mutation().new_holon(None).unwrap();
            collection
                .with_descriptor(
                    self.saved(
                        &CoreHolonTypeName::HolonCollection
                            .descriptor_key(&CoreHolonTypeName::HolonType)
                            .0,
                    ),
                )
                .unwrap();
            collection
                .add_related_holons(
                    CoreRelationshipTypeName::ElementType,
                    vec![element_type.clone()],
                )
                .unwrap();
            if !members.is_empty() {
                collection
                    .add_related_holons(CoreRelationshipTypeName::CollectionMembers, members)
                    .unwrap();
            }
            HolonCollectionReference::new(collection.into()).unwrap()
        }

        fn books(&self, members: Vec<HolonReference>) -> HolonCollectionReference {
            self.collection(&self.saved("Book.HolonType"), members)
        }

        fn field(&self, (name, output, required): Field) -> HolonReference {
            new_projection_field(&self.context, name, output, required).unwrap().into()
        }

        /// A field relating exactly `selectors` and carrying exactly `values`,
        /// for malformed definitions.
        fn raw_field(
            &self,
            selectors: Vec<HolonReference>,
            values: &[(&str, BaseValue)],
        ) -> HolonReference {
            let field = self.instance(&self.saved("ProjectionField.HolonType"), values);
            if !selectors.is_empty() {
                let HolonReference::Transient(mut transient) = field.clone() else {
                    unreachable!("instances are transient")
                };
                transient
                    .add_related_holons(QueryRelationshipTypeName::Selector, selectors)
                    .unwrap();
            }
            field
        }

        /// A selector carrying exactly `values`, for malformed definitions.
        fn raw_selector(&self, values: &[(&str, BaseValue)]) -> HolonReference {
            self.instance(&self.saved("PropertySelector.HolonType"), values)
        }

        /// An unqualified selector naming `property`.
        fn selector(&self, property: &str) -> HolonReference {
            self.raw_selector(&[("PropertyName", text(property))])
        }

        fn project_over(&self, fields: Vec<HolonReference>) -> TransientReference {
            let specification = new_projection_specification(&self.context, fields).unwrap();
            new_project(&self.context, specification.into()).unwrap()
        }

        fn project(&self, fields: &[Field]) -> TransientReference {
            self.project_over(fields.iter().map(|field| self.field(*field)).collect())
        }

        /// A keyed query expression of `type_key` with `values`, described without
        /// defaults. Keyed like the authoring constructors' definitions: QueryCore's
        /// `Next`-cycle guard compares abbreviated reference ids, which keyless
        /// transients share.
        fn expression(&self, type_key: &str, values: &[(&str, BaseValue)]) -> TransientReference {
            let mut holon =
                self.context.mutation().new_holon(Some(MapString(type_key.into()))).unwrap();
            holon
                .add_related_holons(
                    CoreRelationshipTypeName::DescribedBy,
                    vec![self.saved(type_key)],
                )
                .unwrap();
            for (name, value) in values {
                holon.with_property_value(*name, value.clone()).unwrap();
            }
            holon
        }

        /// A transient concrete HolonType extending `parent`, declaring `properties`.
        fn holon_type(
            &self,
            name: &str,
            parent: &str,
            properties: Vec<HolonReference>,
        ) -> HolonReference {
            let mut holon_type = self.context.mutation().new_holon(None).unwrap();
            holon_type.with_descriptor(self.saved("MetaHolonType.MetaTypeDescriptor")).unwrap();
            holon_type
                .with_property_value(CorePropertyTypeName::TypeName, name)
                .unwrap()
                .with_property_value(CorePropertyTypeName::IsAbstractType, false)
                .unwrap()
                .add_related_holons(CoreRelationshipTypeName::Extends, vec![self.saved(parent)])
                .unwrap()
                .add_related_holons(CoreRelationshipTypeName::InstanceProperties, properties)
                .unwrap();
            holon_type.into()
        }

        /// A transient, unowned string PropertyType.
        fn property_type(
            &self,
            name: &str,
            required: bool,
            default: Option<&str>,
        ) -> HolonReference {
            let mut property = self.context.mutation().new_holon(None).unwrap();
            property.with_descriptor(self.saved("MetaPropertyType.MetaTypeDescriptor")).unwrap();
            property
                .with_property_value(CorePropertyTypeName::TypeName, name)
                .unwrap()
                .with_property_value(CorePropertyTypeName::IsAbstractType, false)
                .unwrap()
                .with_property_value(CorePropertyTypeName::IsValueRequired, required)
                .unwrap()
                .add_related_holons(
                    CoreRelationshipTypeName::Extends,
                    vec![self.saved("PropertyType.TypeDescriptor")],
                )
                .unwrap()
                .add_related_holons(
                    CoreRelationshipTypeName::ValueType,
                    vec![self.saved(STRING_VALUE_TYPE)],
                )
                .unwrap();
            if let Some(default) = default {
                property.with_property_value(CorePropertyTypeName::DefaultValue, default).unwrap();
            }
            property.into()
        }

        fn begin(
            &self,
            steps: &[&TransientReference],
            input: Option<HolonCollectionReference>,
        ) -> Result<QueryExecution, HolonError> {
            for pair in steps.windows(2) {
                pair[0]
                    .clone()
                    .add_related_holons(
                        QueryRelationshipTypeName::Next,
                        vec![pair[1].clone().into()],
                    )
                    .unwrap();
            }
            let mut query = self.context.mutation().new_holon(None).unwrap();
            query.with_descriptor(self.saved("Query.HolonType")).unwrap();
            query
                .add_related_holons(
                    QueryRelationshipTypeName::RootExpression,
                    vec![steps[0].clone().into()],
                )
                .unwrap();
            let space = self.instance(&self.saved("HolonSpace.HolonType"), &[]);
            QueryReference::new(query.into()).unwrap().begin_execution(
                &self.context,
                FocalSpaceReference::new(space).unwrap(),
                input,
                Vec::new(),
            )
        }

        /// Runs the chain `steps` over `input`.
        fn run(&self, steps: &[&TransientReference], input: HolonCollectionReference) -> Run {
            let execution = self.begin(steps, Some(input)).unwrap();
            let instance: HolonReference = execution.instance().clone().into();
            let result = execution.run();
            let steps = related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions)
                .unwrap();
            Run { result, instance, steps }
        }
    }

    fn text(value: &str) -> BaseValue {
        BaseValue::StringValue(MapString(value.to_string()))
    }

    fn values_of(holon: &HolonReference) -> Vec<(String, BaseValue)> {
        let mut values: Vec<_> = holon
            .into_model()
            .unwrap()
            .property_map
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect();
        values.sort_by(|left, right| left.0.cmp(&right.0));
        values
    }

    fn row(values: &[(&str, &str)]) -> Vec<(String, BaseValue)> {
        let mut row: Vec<_> =
            values.iter().map(|(name, value)| (name.to_string(), text(value))).collect();
        row.sort_by(|left, right| left.0.cmp(&right.0));
        row
    }

    fn rows(members: &[HolonReference]) -> Vec<Vec<(String, BaseValue)>> {
        members.iter().map(values_of).collect()
    }

    fn described_by(holon: &HolonReference) -> HolonReference {
        require_single_related(holon, CoreRelationshipTypeName::DescribedBy).unwrap()
    }

    fn single(holon: &HolonReference, relationship: CoreRelationshipTypeName) -> HolonReference {
        require_single_related(holon, relationship).unwrap()
    }

    fn instance_properties(holon_type: &HolonReference) -> Vec<HolonReference> {
        related_members(holon_type, CoreRelationshipTypeName::InstanceProperties).unwrap()
    }

    fn string(holon: &HolonReference, property: CorePropertyTypeName) -> String {
        require_string(holon, property).unwrap().0
    }

    fn is_required(property: &HolonReference) -> bool {
        PropertyDescriptor::from_holon(property.clone()).is_required().unwrap()
    }

    fn owner(descriptor: &HolonReference) -> Option<HolonReference> {
        match resolve_schema_ownership(descriptor, SchemaOwnershipKind::Component).unwrap() {
            SchemaOwnershipResolution::OwnedBy(owner) => Some(owner),
            SchemaOwnershipResolution::Missing => None,
            other => panic!("unexpected ownership {other:?}"),
        }
    }

    fn the_field_example(world: &World) -> TransientReference {
        world.project(&[("Title", Some("BookTitle"), Some(false)), ("Subtitle", None, None)])
    }

    #[test]
    fn the_field_example_projects_into_fresh_holons_in_input_order() {
        let world = World::new();
        let a = world.book(Some("Atlas"), Some("Illustrated edition"));
        let b = world.book(Some("Birds"), None);
        let before = (values_of(&a), values_of(&b));
        let run = world.run(&[&the_field_example(&world)], world.books(vec![a.clone(), b.clone()]));

        let members = run.members();
        assert_eq!(
            rows(&members),
            vec![
                row(&[("BookTitle", "Atlas"), ("Subtitle", "Illustrated edition")]),
                row(&[("BookTitle", "Birds")])
            ]
        );
        assert_ne!(members[0], members[1]);
        for member in &members {
            assert!(*member != a && *member != b, "outputs are new holons");
            assert_eq!(described_by(member), run.element_type());
            assert_eq!(member.key().unwrap(), None, "outputs are keyless");
            assert!(related_members(member, "AuthoredBy").unwrap().is_empty());
        }
        assert_eq!((values_of(&a), values_of(&b)), before, "sources are unchanged");

        let output_type = run.element_type();
        assert_eq!(
            output_type.key().unwrap(),
            Some(MapString("ProjectionResult.HolonType".into()))
        );
        let properties = instance_properties(&output_type);
        assert_ne!(
            properties[0],
            world.saved("Title.PropertyType"),
            "BookTitle is a new declaration"
        );
        assert_eq!(string(&properties[0], CorePropertyTypeName::TypeName), "BookTitle");
        assert!(!is_required(&properties[0]));
        assert_eq!(properties[1], world.saved("Subtitle.PropertyType"), "Subtitle is reused");
        assert!(run.generated_schema(0).is_some());
        assert!(optional_single_related(
            &run.steps[0],
            QueryRelationshipTypeName::ResultBindingSchema
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn output_requiredness_defaults_to_the_source_and_explicit_values_override_it() {
        let world = World::new();
        let untitled = || world.books(vec![world.book(None, Some("Untitled"))]);
        // A missing required source fails under every output override.
        for required in [None, Some(false), Some(true)] {
            let run =
                world.run(&[&world.project(&[("Title", Some("BookTitle"), required)])], untitled());
            assert!(
                matches!(run.error(), HolonError::EmptyField(name) if name.starts_with("Title")),
                "{required:?}: {:?}",
                run.error()
            );
        }
        // A missing optional source fails only under an explicitly required output.
        let birds = || world.books(vec![world.book(Some("Birds"), None)]);
        let run = world.run(&[&world.project(&[("Subtitle", None, Some(true))])], birds());
        assert!(
            matches!(run.error(), HolonError::EmptyField(name) if name.starts_with("Subtitle"))
        );
        for required in [None, Some(false)] {
            let run = world.run(&[&world.project(&[("Subtitle", None, required)])], birds());
            assert_eq!(rows(&run.members()), vec![row(&[])]);
        }

        // Unchanged requiredness reuses the source declaration; a change, including
        // an explicit false, declares a new one.
        let atlas = || world.books(vec![world.book(Some("Atlas"), Some("Maps"))]);
        let declared = |fields: &[Field]| {
            let run = world.run(&[&world.project(fields)], atlas());
            instance_properties(&run.element_type()).remove(0)
        };
        assert_eq!(
            declared(&[("Title", None, Some(true)), ("Subtitle", Some("S"), None)]),
            world.saved("Title.PropertyType")
        );
        let optional_title = declared(&[("Title", None, Some(false))]);
        assert_ne!(optional_title, world.saved("Title.PropertyType"));
        assert!(!is_required(&optional_title));
        let required_subtitle = declared(&[("Subtitle", None, Some(true))]);
        assert_ne!(required_subtitle, world.saved("Subtitle.PropertyType"));
        assert!(is_required(&required_subtitle));
    }

    #[test]
    fn defaults_never_supply_projected_values() {
        let world = World::new();
        let label = world.property_type("Label", true, Some("fallback"));
        let gadget_type = world.holon_type("Gadget", "HolonType.TypeDescriptor", vec![label]);
        let unlabelled = world.collection(&gadget_type, vec![world.instance(&gadget_type, &[])]);
        for required in [None, Some(false)] {
            let run = world
                .run(&[&world.project(&[("Label", Some("Name"), required)])], unlabelled.clone());
            assert!(
                matches!(run.error(), HolonError::EmptyField(name) if name.starts_with("Label")),
                "{required:?}"
            );
        }

        // Attaching an output's describing type populates no default, even for a
        // required declaration that has one.
        let contract = OutputContract { output_type: gadget_type, generated_schema: None };
        let output = new_output(&world.context, &contract, Vec::new()).unwrap();
        assert_eq!(values_of(&output), Vec::new());
    }

    #[test]
    fn definitions_are_checked_before_any_member_is_read() {
        let world = World::new();
        type Check = fn(&HolonError) -> bool;
        let integer = BaseValue::IntegerValue(MapInteger(1));
        let mut cases: Vec<(&str, TransientReference, Check)> = vec![
            (
                "no fields",
                {
                    let specification =
                        world.instance(&world.saved("ProjectionSpecification.HolonType"), &[]);
                    new_project(&world.context, specification).unwrap()
                },
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("no ProjectionFields")),
            ),
            ("no specification", world.expression("Project.HolonType", &[]), |e| {
                matches!(e, HolonError::MissingRequiredRelationship { .. })
            }),
            (
                "two specifications",
                {
                    let mut project = world.project(&[("Title", None, None)]);
                    let other = new_projection_specification(
                        &world.context,
                        vec![world.field(("Subtitle", None, None))],
                    )
                    .unwrap();
                    project
                        .add_related_holons(
                            QueryRelationshipTypeName::ProjectionSpecification,
                            vec![other.into()],
                        )
                        .unwrap();
                    project
                },
                |e| matches!(e, HolonError::MultipleRelatedHolons { .. }),
            ),
            (
                "a field of the wrong type",
                {
                    let mut specification =
                        world.expression("ProjectionSpecification.HolonType", &[]);
                    specification
                        .add_related_holons(
                            QueryRelationshipTypeName::ProjectionFields,
                            vec![world.book(Some("Atlas"), None)],
                        )
                        .unwrap();
                    new_project(&world.context, specification.into()).unwrap()
                },
                |e| matches!(e, HolonError::WrongDescriptorKind { .. }),
            ),
            (
                "no Selector",
                world.project_over(vec![world.raw_field(vec![], &[])]),
                |e| matches!(e, HolonError::MissingRequiredRelationship { relationship, .. } if relationship == "Selector"),
            ),
            (
                "two Selectors",
                world.project_over(vec![
                    world.raw_field(vec![world.selector("Title"), world.selector("Subtitle")], &[])
                ]),
                |e| matches!(e, HolonError::MultipleRelatedHolons { relationship, .. } if relationship == "Selector"),
            ),
            (
                "no PropertyName",
                world.project_over(vec![world.raw_field(vec![world.raw_selector(&[])], &[])]),
                |e| matches!(e, HolonError::EmptyField(name) if name.starts_with("PropertyName (")),
            ),
            (
                "a non-string PropertyName",
                world.project_over(vec![world.raw_field(
                    vec![world.raw_selector(&[("PropertyName", integer.clone())])],
                    &[],
                )]),
                |e| matches!(e, HolonError::UnexpectedValueType(..)),
            ),
            (
                "a non-string OutputName",
                world.project_over(vec![world
                    .raw_field(vec![world.selector("Title")], &[("OutputName", integer.clone())])]),
                |e| matches!(e, HolonError::UnexpectedValueType(..)),
            ),
            (
                "a non-Boolean OutputIsRequired",
                world.project_over(vec![world.raw_field(
                    vec![world.selector("Title")],
                    &[("OutputIsRequired", text("yes"))],
                )]),
                |e| matches!(e, HolonError::UnexpectedValueType(..)),
            ),
            ("an undeclared property", world.project(&[("Publisher", None, None)]), |e| {
                matches!(e, HolonError::DescriptorDeclarationNotFound { .. })
            }),
            (
                "a binding-source field",
                world.project_over(vec![world.raw_field(
                    vec![world.raw_selector(&[
                        ("PropertyName", text("Title")),
                        ("SourceBindingName", text("book")),
                    ])],
                    &[],
                )]),
                |e| matches!(e, HolonError::NotImplemented(m) if m.contains("SourceBindingName")),
            ),
            (
                "an inherited Key output",
                world.project(&[("Title", Some("Key"), None)]),
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("inherited")),
            ),
            (
                "Key under its own name",
                world.project(&[("Key", None, None)]),
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("inherited")),
            ),
            (
                "duplicate output names",
                world.project(&[("Title", Some("Name"), None), ("Subtitle", Some("Name"), None)]),
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("more than once")),
            ),
            (
                "a fallback colliding with an explicit name",
                world.project(&[("Title", Some("Subtitle"), None), ("Subtitle", None, None)]),
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("more than once")),
            ),
        ];
        for invalid in ["", " Title", "Title ", "Ti\ttle"] {
            cases.push(("an invalid OutputName", world.project(&[("Title", Some(invalid), None)]),
                |e| matches!(e, HolonError::InvalidParameter(m) if m.contains("invalid OutputName"))));
        }
        for (case, project, expected) in cases {
            let run = world.run(&[&project], world.books(Vec::new()));
            assert!(expected(run.error()), "{case}: unexpected {:?}", run.error());
            run.assert_definition_failure();
        }

        // Selectors resolve on the declared type, even when every member is a subtype
        // declaring the name.
        let genre = world.property_type("Genre", false, None);
        let novel_type = world.holon_type("Novel", "Book.HolonType", vec![genre]);
        let novel =
            world.instance(&novel_type, &[("Title", text("Emma")), ("Genre", text("Romance"))]);
        let run = world.run(&[&world.project(&[("Genre", None, None)])], world.books(vec![novel]));
        assert!(matches!(run.error(), HolonError::DescriptorDeclarationNotFound { .. }));
        run.assert_definition_failure();
    }

    #[test]
    fn a_root_project_requires_an_input_collection() {
        let world = World::new();
        let error = world.begin(&[&the_field_example(&world)], None).unwrap_err();
        assert!(matches!(error, HolonError::MissingRequiredRelationship { .. }), "{error:?}");
    }

    #[test]
    fn generated_descriptors_are_ordinary_components_of_one_transient_schema() {
        let world = World::new();
        let run = world
            .run(&[&the_field_example(&world)], world.books(vec![world.book(Some("Atlas"), None)]));
        let schema = run.generated_schema(0).unwrap();
        let output_type = run.element_type();
        let book_title = instance_properties(&output_type).remove(0);

        assert_eq!(described_by(&schema), world.saved("Schema.HolonType"));
        let schema_name = string(&schema, CorePropertyTypeName::SchemaName);
        assert!(schema_name.starts_with("ProjectionResult schema for "), "{schema_name}");
        assert_eq!(schema.key().unwrap(), Some(MapString(schema_name)));
        let dependencies = related_members(&schema, CoreRelationshipTypeName::DependsOn).unwrap();
        assert_eq!(dependencies, vec![world.saved(CORE_SCHEMA), world.saved(BOOK_SCHEMA)]);

        assert_eq!(described_by(&output_type), world.saved("MetaHolonType.MetaTypeDescriptor"));
        assert_eq!(
            single(&output_type, CoreRelationshipTypeName::Extends),
            world.saved("HolonType.TypeDescriptor")
        );
        assert_eq!(string(&output_type, CorePropertyTypeName::TypeName), "ProjectionResult");
        assert!(!HolonDescriptor::from_holon(output_type.clone())
            .header()
            .is_abstract_type()
            .unwrap());
        assert_eq!(owner(&output_type), Some(schema.clone()));

        assert_eq!(described_by(&book_title), world.saved("MetaPropertyType.MetaTypeDescriptor"));
        assert_eq!(
            single(&book_title, CoreRelationshipTypeName::Extends),
            world.saved("PropertyType.TypeDescriptor")
        );
        assert_eq!(
            single(&book_title, CoreRelationshipTypeName::ValueType),
            world.saved(STRING_VALUE_TYPE)
        );
        assert_eq!(book_title.key().unwrap(), Some(MapString("BookTitle.PropertyType".into())));
        assert_eq!(book_title.property_value(CorePropertyTypeName::DefaultValue).unwrap(), None);
        assert_eq!(owner(&book_title), Some(schema.clone()));
        assert_eq!(
            owner(&world.saved("Subtitle.PropertyType")),
            Some(world.saved(BOOK_SCHEMA)),
            "reused descriptors keep their owner"
        );

        for descriptor in [&schema, &output_type, &book_title] {
            assert_eq!(
                compose_key(descriptor).unwrap(),
                KeyComposition::Keyed(descriptor.key().unwrap().unwrap())
            );
        }
        for member in run.members() {
            assert_eq!(compose_key(&member).unwrap(), KeyComposition::Keyless);
        }
    }

    #[test]
    fn unowned_source_declarations_add_no_schema_dependency() {
        let world = World::new();
        let gadget_type = world.holon_type(
            "Gadget",
            "HolonType.TypeDescriptor",
            vec![world.property_type("Label", false, None)],
        );
        let input = world
            .collection(&gadget_type, vec![world.instance(&gadget_type, &[("Label", text("x"))])]);
        let run = world
            .run(&[&world.project(&[("Label", None, None), ("Label", Some("Copy"), None)])], input);
        let schema = run.generated_schema(0).unwrap();
        assert_eq!(
            related_members(&schema, CoreRelationshipTypeName::DependsOn).unwrap(),
            vec![world.saved(CORE_SCHEMA)]
        );
        assert_eq!(rows(&run.members()), vec![row(&[("Label", "x"), ("Copy", "x")])]);
    }

    #[test]
    fn a_projection_reproducing_a_whole_keyless_type_reuses_it_without_a_schema() {
        let world = World::new();
        let city_type = world.saved("City.HolonType");
        let paris = world.instance(
            &city_type,
            &[
                ("Name", text("Paris")),
                ("Population", BaseValue::IntegerValue(MapInteger(2_000_000))),
            ],
        );
        let cities = || world.collection(&city_type, vec![paris.clone()]);

        let run = world
            .run(&[&world.project(&[("Population", None, None), ("Name", None, None)])], cities());
        assert_eq!(run.element_type(), city_type);
        assert!(run.generated_schema(0).is_none());
        let output = run.members().remove(0);
        assert_ne!(output, paris);
        assert_eq!(described_by(&output), city_type);
        assert_eq!(values_of(&output), values_of(&paris));

        for fields in [
            vec![("Name", None, None)],
            vec![("Name", Some("CityName"), None), ("Population", None, None)],
            vec![("Name", None, Some(true)), ("Population", None, None)],
        ] {
            let run = world.run(&[&world.project(&fields)], cities());
            assert_ne!(run.element_type(), city_type, "{fields:?}");
            assert!(run.generated_schema(0).is_some(), "{fields:?}");
        }
    }

    #[test]
    fn copied_values_keep_their_value_type_without_revalidation() {
        let world = World::new();
        // ShortText's ValueType allows at most five characters; the enum variant is undeclared.
        let book = world.instance(
            &world.saved("Book.HolonType"),
            &[
                ("Title", text("Atlas")),
                ("ShortText", text("far too long")),
                (
                    "PublicationStatus",
                    BaseValue::EnumValue(MapEnumValue(MapString("Pulped".into()))),
                ),
            ],
        );
        let run = world.run(
            &[&world
                .project(&[("ShortText", Some("Blurb"), None), ("PublicationStatus", None, None)])],
            world.books(vec![book]),
        );
        let output = run.members().remove(0);
        assert_eq!(output.property_value("Blurb").unwrap(), Some(text("far too long")));
        assert_eq!(
            output.property_value("PublicationStatus").unwrap(),
            Some(BaseValue::EnumValue(MapEnumValue(MapString("Pulped".into()))))
        );
        let blurb = instance_properties(&run.element_type()).remove(0);
        assert_eq!(
            single(&blurb, CoreRelationshipTypeName::ValueType),
            world.saved("ShortText.MapStringValueType")
        );
    }

    #[test]
    fn the_generated_schema_is_recorded_once_complete_and_kept_when_materialization_fails() {
        let world = World::new();
        let run = world.run(&[&the_field_example(&world)], world.books(Vec::new()));
        assert!(run.members().is_empty());
        assert_eq!(run.status(0), "Complete");
        assert!(run.generated_schema(0).is_some(), "an empty projection records its schema");
        assert_eq!(
            run.element_type().key().unwrap(),
            Some(MapString("ProjectionResult.HolonType".into()))
        );

        let birds = world.books(vec![world.book(Some("Birds"), None)]);
        let run = world.run(&[&world.project(&[("Subtitle", None, Some(true))])], birds.clone());
        assert!(matches!(run.error(), HolonError::EmptyField(_)));
        assert_eq!(run.status(0), "Failed");
        assert!(run.generated_schema(0).is_some(), "a completed schema survives a member failure");
        assert!(run.step_result(0).is_none());
        assert!(optional_single_related(&run.instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_none());

        // A failing successor leaves its completed predecessor inspectable.
        let run = world.run(
            &[&the_field_example(&world), &world.project(&[("Subtitle", None, Some(true))])],
            birds,
        );
        assert_eq!((run.status(0), run.status(1)), ("Complete".to_string(), "Failed".to_string()));
        assert!(run.step_result(0).is_some() && run.generated_schema(0).is_some());
        assert!(run.step_result(1).is_none() && run.generated_schema(1).is_some());
        assert_ne!(run.generated_schema(0), run.generated_schema(1));
    }

    #[test]
    fn each_execution_generates_its_own_contract_and_definitions_stay_unchanged() {
        let world = World::new();
        let atlas = world.book(Some("Atlas"), Some("Maps"));
        let as_label = world.project(&[("Title", Some("Label"), None)]);
        let specification = require_single_related(
            &as_label.clone().into(),
            QueryRelationshipTypeName::ProjectionSpecification,
        )
        .unwrap();
        let fields =
            related_members(&specification, QueryRelationshipTypeName::ProjectionFields).unwrap();
        let snapshot = || {
            (
                values_of(&as_label.clone().into()),
                values_of(&specification),
                fields.iter().map(values_of).collect::<Vec<_>>(),
                related_members(&specification, QueryRelationshipTypeName::ProjectionFields)
                    .unwrap(),
            )
        };
        let before = snapshot();

        let first = world.run(&[&as_label], world.books(vec![atlas.clone()]));
        let again = world.run(&[&as_label], world.books(vec![atlas.clone()]));
        let other = world.run(
            &[&world.project(&[("Subtitle", Some("Label"), None)])],
            world.books(vec![atlas.clone()]),
        );
        let schemas =
            [first.generated_schema(0), again.generated_schema(0), other.generated_schema(0)];
        let types = [first.element_type(), again.element_type(), other.element_type()];
        for (left, right) in [(0, 1), (0, 2), (1, 2)] {
            assert_ne!(schemas[left], schemas[right]);
            assert_ne!(types[left], types[right]);
            assert_eq!(
                types[left].key().unwrap(),
                types[right].key().unwrap(),
                "equal diagnostic names"
            );
        }
        let label_of = |run: &Run| instance_properties(&run.element_type()).remove(0);
        assert!(is_required(&label_of(&first)) && !is_required(&label_of(&other)));
        assert_eq!(rows(&other.members()), vec![row(&[("Label", "Maps")])]);
        assert_eq!(snapshot(), before);
        assert_eq!(values_of(&atlas), row(&[("Subtitle", "Maps"), ("Title", "Atlas")]));
    }

    #[test]
    fn a_source_key_is_an_ordinary_projected_value() {
        let world = World::new();
        let mut keyed =
            world.context.mutation().new_holon(Some(MapString("Book.Atlas".into()))).unwrap();
        keyed
            .add_related_holons(
                CoreRelationshipTypeName::DescribedBy,
                vec![world.saved("Book.HolonType")],
            )
            .unwrap();
        keyed.with_property_value("Title", "Atlas").unwrap();
        let run = world.run(
            &[&world.project(&[("Key", Some("SourceKey"), None), ("Title", None, None)])],
            world.books(vec![keyed.into()]),
        );
        let output = run.members().remove(0);
        assert_eq!(values_of(&output), row(&[("SourceKey", "Book.Atlas"), ("Title", "Atlas")]));
        assert_eq!(output.key().unwrap(), None);
    }

    #[test]
    fn authored_fields_keep_absence_and_order() {
        let world = World::new();
        let explicit = world.field(("Title", Some("BookTitle"), Some(false)));
        let defaulted = world.field(("Subtitle", None, None));
        assert_eq!(
            explicit.property_value(QueryPropertyTypeName::OutputIsRequired).unwrap(),
            Some(BaseValue::BooleanValue(false.into()))
        );
        for absent in [QueryPropertyTypeName::OutputName, QueryPropertyTypeName::OutputIsRequired] {
            assert_eq!(defaulted.property_value(absent).unwrap(), None);
        }
        let specification: HolonReference = new_projection_specification(
            &world.context,
            vec![explicit.clone(), defaulted.clone(), explicit.clone()],
        )
        .unwrap()
        .into();
        assert_eq!(
            related_members(&specification, QueryRelationshipTypeName::ProjectionFields).unwrap(),
            vec![explicit.clone(), defaulted, explicit]
        );
        let members = specification
            .related_holons(QueryRelationshipTypeName::ProjectionFields)
            .unwrap()
            .snapshot()
            .unwrap();
        let ids = members.occurrence_ids().expect("ordered fields carry occurrence identity");
        assert_eq!(ids.len(), 3);
        assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2]);
        assert!(matches!(
            new_projection_specification(&world.context, Vec::new()),
            Err(HolonError::InvalidParameter(_))
        ));
    }

    /// A transient type declaring a string `BookTitle`, used only to author
    /// predicates by name before the generated output type exists.
    fn book_title_predicate(world: &World, operand: &str) -> HolonReference {
        let authoring_type = world.holon_type(
            "Authoring",
            "HolonType.TypeDescriptor",
            vec![world.property_type("BookTitle", false, None)],
        );
        let operand = new_literal_operand(
            &world.context,
            &ValueDescriptor::from_holon(world.saved(STRING_VALUE_TYPE)),
            text(operand),
        )
        .unwrap();
        new_comparison_predicate(
            &world.context,
            &HolonDescriptor::from_holon(authoring_type),
            "BookTitle",
            CoreOperatorTypeName::EqualsOperator,
            vec![operand.into()],
        )
        .unwrap()
        .into()
    }

    #[test]
    fn ordinary_expressions_continue_over_the_generated_contract() {
        let world = World::new();
        let a = world.book(Some("Atlas"), Some("Illustrated edition"));
        let b = world.book(Some("Birds"), None);
        let input = || world.books(vec![a.clone(), b.clone(), a.clone()]);
        let titles = |run: &Run| {
            run.members()
                .iter()
                .map(|member| member.property_value("BookTitle").unwrap())
                .collect::<Vec<_>>()
        };
        let title = |value: &str| Some(text(value));

        let filter = new_filter(&world.context, book_title_predicate(&world, "Atlas")).unwrap();
        let run = world.run(&[&the_field_example(&world), &filter], input());
        assert_eq!(titles(&run), vec![title("Atlas"), title("Atlas")]);
        assert_eq!(
            run.element_type(),
            run.step_result(0).map(|r| single(&r, CoreRelationshipTypeName::ElementType)).unwrap()
        );

        let mut spec = world.expression(
            "OrderBySpec.HolonType",
            &[
                (
                    "SortDirection",
                    BaseValue::EnumValue(MapEnumValue(MapString("Descending".into()))),
                ),
                (
                    "NullPlacement",
                    BaseValue::EnumValue(MapEnumValue(MapString("Missing-Last".into()))),
                ),
            ],
        );
        spec.add_related_holons(
            QueryRelationshipTypeName::Selector,
            vec![world.selector("BookTitle")],
        )
        .unwrap();
        let mut order_by = world.expression("OrderBy.HolonType", &[]);
        order_by
            .add_related_holons(QueryRelationshipTypeName::OrderBySpecs, vec![spec.clone().into()])
            .unwrap();
        let run = world.run(&[&the_field_example(&world), &order_by], input());
        assert_eq!(titles(&run), vec![title("Birds"), title("Atlas"), title("Atlas")]);

        let skip = world
            .expression("Skip.HolonType", &[("SkipCount", BaseValue::IntegerValue(MapInteger(1)))]);
        let limit = world.expression(
            "Limit.HolonType",
            &[("LimitCount", BaseValue::IntegerValue(MapInteger(1)))],
        );
        let run = world.run(&[&the_field_example(&world), &skip, &limit], input());
        assert_eq!(titles(&run), vec![title("Birds")]);

        // Equal-valued outputs are distinct holons.
        let distinct = world.expression("Distinct.HolonType", &[]);
        let run = world.run(&[&the_field_example(&world), &distinct], input());
        assert_eq!(run.members().len(), 3);

        let reproject = world.project(&[("BookTitle", Some("Name"), None)]);
        let run = world.run(&[&the_field_example(&world), &reproject], input());
        assert_eq!(
            rows(&run.members()),
            vec![row(&[("Name", "Atlas")]), row(&[("Name", "Birds")]), row(&[("Name", "Atlas")])]
        );
        assert_ne!(run.generated_schema(0), run.generated_schema(1));

        // The inherited DescribedBy channel leads back to the generated type.
        let expand = world
            .expression("Expand.HolonType", &[("ExpansionRelationshipName", text("DescribedBy"))]);
        let run = world.run(&[&the_field_example(&world), &expand], input());
        let output_type =
            single(&run.step_result(0).unwrap(), CoreRelationshipTypeName::ElementType);
        assert_eq!(
            run.members(),
            vec![output_type.clone(), output_type.clone(), output_type.clone()]
        );

        // A new binding scope types its variable by the generated output type.
        let bind = new_bind(&world.context, "row").unwrap();
        let run = world.run(&[&the_field_example(&world), &bind], input());
        assert_eq!(run.members().len(), 3);
        let schema =
            optional_single_related(&run.steps[1], QueryRelationshipTypeName::ResultBindingSchema)
                .unwrap()
                .unwrap();
        let variable = related_members(&schema, QueryRelationshipTypeName::BindingVariables)
            .unwrap()
            .remove(0);
        let output_type =
            single(&run.step_result(0).unwrap(), CoreRelationshipTypeName::ElementType);
        assert_eq!(
            require_single_related(&variable, QueryRelationshipTypeName::VariableType).unwrap(),
            output_type
        );
    }

    #[test]
    fn project_ends_binding_scope() {
        let world = World::new();
        let books = || world.books(vec![world.book(Some("Atlas"), None)]);

        // Unqualified fields select BindingRecord's own surface; records are keyless.
        let bind = new_bind(&world.context, "book").unwrap();
        let run = world.run(&[&bind, &world.project(&[("Key", Some("RecordKey"), None)])], books());
        assert_eq!(rows(&run.members()), vec![row(&[])]);
        assert!(optional_single_related(
            &run.steps[1],
            QueryRelationshipTypeName::ResultBindingSchema
        )
        .unwrap()
        .is_none());

        let bind = new_bind(&world.context, "book").unwrap();
        let run = world.run(&[&bind, &world.project(&[("Title", None, None)])], books());
        assert!(matches!(run.error(), HolonError::DescriptorDeclarationNotFound { .. }));

        let bind = new_bind(&world.context, "book").unwrap();
        let extend =
            new_extend_bindings(&world.context, "book", "AuthoredBy", "author", None).unwrap();
        let run = world
            .run(&[&bind, &world.project(&[("Key", Some("RecordKey"), None)]), &extend], books());
        assert!(
            matches!(run.error(), HolonError::InvalidParameter(m) if m.contains("binding schema")),
            "{:?}",
            run.error()
        );
    }
}
