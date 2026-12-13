//! Correlated composition for QueryCore: binding records, `Bind`, and
//! `ExtendBindings`.
//!
//! A binding collection declares `BindingRecord` as its `ElementType`. Each
//! member is one transient `BindingRecord`: the complete set of bindings for
//! one match, as ordered `BindingEntry` holons that each pair a `VariableName`
//! with the **original** bound holon through `BoundHolon`. Nothing is cloned and
//! no bound holon is mutated. Every record is a fresh holon with its own
//! reference identity, even when another record holds the same assignments.
//!
//! The variables in scope, and the declared type of each, are a
//! [`BindingSchema`]: execution-local state resolved from definitions and
//! declared types, never from members, so validation is complete even for an
//! empty collection. QueryCore publishes a step's schema as its
//! `ResultBindingSchema`, together with its `Result`, only when the step
//! completes.
//!
//! Variable names are case-sensitive, nonempty, and contain neither dots nor
//! whitespace. They are compared exactly as written and never normalized the
//! way relationship names are. Rebinding an in-scope name is an error.
//!
//! Records, entries, schemas and variables are keyless transient holons: a
//! transient key is pool bookkeeping, and colliding keys would make each
//! insertion probe every earlier version.

use std::sync::Arc;

use base_types::MapString;
use core_types::{HolonError, RelationshipName};
use type_names::{
    holon_type_descriptor_key, QueryHolonTypeName, QueryPropertyTypeName,
    QueryRelationshipTypeName, ToRelationshipName,
};

use super::element_type;
use super::predicate::{self, ResolvedPredicate};
use super::query_core::HolonCollectionReference;
use crate::core_shared_objects::transactions::TransactionContext;
use crate::descriptors::accessor_helpers::{
    optional_single_related, related_members, require_single_related, require_string,
};
use crate::descriptors::{equals_or_extends, resolve_core_descriptor, Descriptor, HolonDescriptor};
use crate::reference_layer::{HolonReference, ReadableHolon, TransientReference, WritableHolon};

/// The members, declared element type, and binding schema a correlated step
/// produces.
pub(crate) type BindingStepOutput = (Vec<HolonReference>, HolonDescriptor, BindingSchema);

/// The ordered variables in scope for a binding collection, each with its
/// declared holon type, together with the transient `BindingSchema` holon that
/// records them.
#[derive(Debug, Clone)]
pub(crate) struct BindingSchema {
    holon: HolonReference,
    variables: Vec<BindingVariable>,
}

#[derive(Debug, Clone)]
struct BindingVariable {
    name: String,
    /// The declared type's descriptor holon.
    declared_type: HolonReference,
}

impl BindingSchema {
    /// Records `variables`, in order, as a new transient `BindingSchema` holon.
    fn create(
        context: &Arc<TransactionContext>,
        variables: Vec<BindingVariable>,
    ) -> Result<Self, HolonError> {
        let variable_type = canonical_descriptor(context, QueryHolonTypeName::BindingVariable)?;
        let mut variable_holons = Vec::with_capacity(variables.len());
        for variable in &variables {
            let mut holon = new_described(context, &variable_type)?;
            holon
                .with_property_value(
                    QueryPropertyTypeName::VariableName,
                    MapString(variable.name.clone()),
                )?
                .add_related_holons(
                    QueryRelationshipTypeName::VariableType,
                    vec![variable.declared_type.clone()],
                )?;
            variable_holons.push(holon.into());
        }
        let mut schema = new_described(
            context,
            &canonical_descriptor(context, QueryHolonTypeName::BindingSchema)?,
        )?;
        // Ordered membership carries occurrence identity, as staged ordered relationships do.
        schema.prepare_relationship_occurrence_identity(
            &QueryRelationshipTypeName::BindingVariables.to_relationship_name(),
        )?;
        schema.add_related_holons(QueryRelationshipTypeName::BindingVariables, variable_holons)?;
        Ok(Self { holon: schema.into(), variables })
    }

    /// A new schema: these variables in order, then `name` typed `declared_type`.
    fn extended(
        &self,
        context: &Arc<TransactionContext>,
        name: String,
        declared_type: HolonReference,
    ) -> Result<Self, HolonError> {
        let mut variables = self.variables.clone();
        variables.push(BindingVariable { name, declared_type });
        Self::create(context, variables)
    }

    /// The transient `BindingSchema` holon, linked as `ResultBindingSchema`.
    pub(crate) fn holon(&self) -> &HolonReference {
        &self.holon
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.variables.iter().position(|variable| variable.name == name)
    }

    /// The variable named exactly `name`: its position, which is also its entry
    /// position in every record of this schema, and its declared type.
    pub(crate) fn variable(&self, name: &str) -> Option<(usize, HolonDescriptor)> {
        self.position(name).map(|position| {
            (position, HolonDescriptor::from_holon(self.variables[position].declared_type.clone()))
        })
    }
}

/// Checks the variable-name rules: nonempty, with neither dots nor whitespace.
/// Names are never normalized.
pub(crate) fn validate_variable_name(name: &str) -> Result<(), HolonError> {
    if name.is_empty() || name.contains('.') || name.chars().any(char::is_whitespace) {
        return Err(HolonError::InvalidParameter(format!(
            "binding variable name {name:?} must be nonempty and contain neither dots nor whitespace"
        )));
    }
    Ok(())
}

/// `Bind`: turns `input` into a binding collection with one variable.
///
/// The name is checked, and the input must not already be a binding
/// collection, before any member is read. The result schema binds `BindingName`
/// at the input's declared `ElementType`; each input occurrence, duplicates
/// included, becomes one new record, in order.
pub(crate) fn bind(
    context: &Arc<TransactionContext>,
    input: &HolonCollectionReference,
    expression: &HolonReference,
) -> Result<BindingStepOutput, HolonError> {
    let name = read_variable_name(expression, QueryPropertyTypeName::BindingName)?;
    let element_type = input.element_type()?;
    let record_types = RecordTypes::resolve(context)?;
    if equals_or_extends(element_type.holon(), &record_types.record)? {
        return Err(HolonError::InvalidParameter(format!(
            "Bind {} cannot consume a binding collection (ElementType {}); use ExtendBindings to add a variable",
            expression.summarize()?,
            element_type.holon().summarize()?
        )));
    }
    let schema = BindingSchema::create(
        context,
        vec![BindingVariable { name, declared_type: element_type.holon().clone() }],
    )?;

    let members = input
        .members()?
        .into_iter()
        .map(|member| record_types.new_record(context, &schema, vec![member]))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((members, record_types.record_descriptor(), schema))
}

/// `ExtendBindings`: navigates from one bound variable and binds each
/// qualifying target as a new variable.
///
/// Successor-only: without an input binding schema it is `InvalidParameter`.
/// Before any member is read it checks the names, resolves the source
/// variable, refuses a target name already in scope, resolves the relationship
/// (declared or inverse) on the source variable's declared type, and validates
/// the attached `ExpansionPredicate` against that relationship's target type.
///
/// Each input record, in order, is read through the input schema's shape check;
/// its source holon is navigated through ordinary reference access, and each
/// qualifying target, in traversal order, yields one new record binding every
/// input variable as before plus the target. A record with no qualifying target
/// is dropped. Input records are never modified, and records that bind the
/// same source holon are never merged.
pub(crate) fn extend_bindings(
    context: &Arc<TransactionContext>,
    input: &HolonCollectionReference,
    input_schema: Option<&BindingSchema>,
    expression: &HolonReference,
) -> Result<BindingStepOutput, HolonError> {
    let Some(input_schema) = input_schema else {
        return Err(HolonError::InvalidParameter(format!(
            "ExtendBindings {} requires a binding collection input with a binding schema",
            expression.summarize()?
        )));
    };
    // The declaration is optional because it is shared with selector qualifiers;
    // ExtendBindings requires it, for transient and saved definitions alike.
    let source_name = read_variable_name(expression, QueryPropertyTypeName::SourceBindingName)?;
    let relationship_name = RelationshipName(require_string(
        expression,
        QueryPropertyTypeName::ExpansionRelationshipName,
    )?);
    let target_name = read_variable_name(expression, QueryPropertyTypeName::TargetBindingName)?;

    let Some(source_position) = input_schema.position(&source_name) else {
        return Err(HolonError::InvalidParameter(format!(
            "ExtendBindings {} names source variable {source_name:?}, which is not in scope",
            expression.summarize()?
        )));
    };
    if input_schema.position(&target_name).is_some() {
        return Err(HolonError::InvalidParameter(format!(
            "ExtendBindings {} rebinds variable {target_name:?}, which is already in scope",
            expression.summarize()?
        )));
    }
    let source_type =
        HolonDescriptor::from_holon(input_schema.variables[source_position].declared_type.clone());
    let target_type = element_type::expansion_target_type(&source_type, &relationship_name)?;
    // The predicate filters ordinary targets, not records, so it gets no binding
    // scope: a qualified leaf in it is refused even though variables are in scope.
    let predicate =
        optional_single_related(expression, QueryRelationshipTypeName::ExpansionPredicate)?
            .map(|predicate| predicate::validate(&predicate, &target_type))
            .transpose()?;
    let schema = input_schema.extended(context, target_name, target_type.holon().clone())?;
    let record_types = RecordTypes::resolve(context)?;

    let mut members = Vec::new();
    for record in input.members()? {
        let bound = read_record(&record, input_schema)?;
        for target in qualifying_targets(&bound[source_position], &relationship_name, &predicate)? {
            let mut extended = bound.clone();
            extended.push(target);
            members.push(record_types.new_record(context, &schema, extended)?);
        }
    }
    Ok((members, record_types.record_descriptor(), schema))
}

fn qualifying_targets(
    source: &HolonReference,
    relationship_name: &RelationshipName,
    predicate: &Option<ResolvedPredicate>,
) -> Result<Vec<HolonReference>, HolonError> {
    let targets = related_members(source, relationship_name)?;
    match predicate {
        Some(predicate) => predicate::filter(&targets, predicate),
        None => Ok(targets),
    }
}

/// The bound holons of `record`, in `schema` order, after checking its shape:
/// one entry per schema variable, in order, with matching `VariableName`s, and
/// exactly one `BoundHolon` each. A malformed record is an error, never an
/// empty match.
pub(crate) fn read_record(
    record: &HolonReference,
    schema: &BindingSchema,
) -> Result<Vec<HolonReference>, HolonError> {
    let entries = related_members(record, QueryRelationshipTypeName::Bindings)?;
    if entries.len() != schema.variables.len() {
        return Err(HolonError::InvalidParameter(format!(
            "BindingRecord {} has {} entries; its binding schema has {} variables",
            record.summarize()?,
            entries.len(),
            schema.variables.len()
        )));
    }
    let mut bound = Vec::with_capacity(entries.len());
    for (entry, variable) in entries.iter().zip(&schema.variables) {
        let name = require_string(entry, QueryPropertyTypeName::VariableName)?;
        if name.0 != variable.name {
            return Err(HolonError::InvalidParameter(format!(
                "BindingRecord {} binds {:?} where its binding schema expects {:?}",
                record.summarize()?,
                name.0,
                variable.name
            )));
        }
        bound.push(require_single_related(entry, QueryRelationshipTypeName::BoundHolon)?);
    }
    Ok(bound)
}

/// The record and entry descriptors, resolved once per step rather than per
/// record.
struct RecordTypes {
    record: HolonReference,
    entry: HolonReference,
}

impl RecordTypes {
    fn resolve(context: &Arc<TransactionContext>) -> Result<Self, HolonError> {
        Ok(Self {
            record: canonical_descriptor(context, QueryHolonTypeName::BindingRecord)?,
            entry: canonical_descriptor(context, QueryHolonTypeName::BindingEntry)?,
        })
    }

    fn record_descriptor(&self) -> HolonDescriptor {
        HolonDescriptor::from_holon(self.record.clone())
    }

    /// A new record binding `schema`'s variables, in order, to `bound`.
    fn new_record(
        &self,
        context: &Arc<TransactionContext>,
        schema: &BindingSchema,
        bound: Vec<HolonReference>,
    ) -> Result<HolonReference, HolonError> {
        debug_assert_eq!(schema.variables.len(), bound.len());
        let mut entries = Vec::with_capacity(bound.len());
        for (variable, holon) in schema.variables.iter().zip(bound) {
            let mut entry = new_described(context, &self.entry)?;
            entry
                .with_property_value(
                    QueryPropertyTypeName::VariableName,
                    MapString(variable.name.clone()),
                )?
                .add_related_holons(QueryRelationshipTypeName::BoundHolon, vec![holon])?;
            entries.push(entry.into());
        }
        let mut record = new_described(context, &self.record)?;
        record.prepare_relationship_occurrence_identity(
            &QueryRelationshipTypeName::Bindings.to_relationship_name(),
        )?;
        record.add_related_holons(QueryRelationshipTypeName::Bindings, entries)?;
        Ok(record.into())
    }
}

/// Reads a required variable-name property and checks the variable-name rules.
fn read_variable_name(
    expression: &HolonReference,
    property: QueryPropertyTypeName,
) -> Result<String, HolonError> {
    let name = require_string(expression, property)?.0;
    validate_variable_name(&name)?;
    Ok(name)
}

fn canonical_descriptor(
    context: &Arc<TransactionContext>,
    type_name: QueryHolonTypeName,
) -> Result<HolonReference, HolonError> {
    resolve_core_descriptor(context, &holon_type_descriptor_key(&type_name.as_holon_name()).0)
}

fn new_described(
    context: &Arc<TransactionContext>,
    descriptor: &HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut holon = context.mutation().new_holon(None)?;
    holon.with_descriptor(descriptor.clone())?;
    Ok(holon)
}

/// Binding schemas and records for unit tests outside this module, built through
/// the same constructors execution uses.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::descriptors::test_support::new_holon_type_descriptor;

    /// Stages the four canonical binding descriptors the runtime resolves by key.
    pub(crate) fn stage_binding_types(context: &Arc<TransactionContext>) {
        for type_name in ["BindingRecord", "BindingEntry", "BindingSchema", "BindingVariable"] {
            let descriptor =
                new_holon_type_descriptor(context, &format!("{type_name}.HolonType"), type_name)
                    .unwrap();
            context.mutation().stage_new_holon(descriptor).unwrap();
        }
    }

    /// A schema binding `variables`, in order, each to its declared type.
    pub(crate) fn schema(
        context: &Arc<TransactionContext>,
        variables: &[(&str, &HolonReference)],
    ) -> BindingSchema {
        BindingSchema::create(
            context,
            variables
                .iter()
                .map(|(name, declared_type)| BindingVariable {
                    name: name.to_string(),
                    declared_type: (*declared_type).clone(),
                })
                .collect(),
        )
        .unwrap()
    }

    /// A well-formed record binding `schema`'s variables, in order, to `bound`.
    pub(crate) fn record(
        context: &Arc<TransactionContext>,
        schema: &BindingSchema,
        bound: Vec<HolonReference>,
    ) -> HolonReference {
        RecordTypes::resolve(context).unwrap().new_record(context, schema, bound).unwrap()
    }

    /// A record whose entries are `(VariableName, BoundHolons)` exactly as given,
    /// so its shape can disagree with any schema.
    pub(crate) fn raw_record(
        context: &Arc<TransactionContext>,
        entries: Vec<(&str, Vec<HolonReference>)>,
    ) -> HolonReference {
        let types = RecordTypes::resolve(context).unwrap();
        let mut entry_holons = Vec::new();
        for (name, bound) in entries {
            let mut entry = new_described(context, &types.entry).unwrap();
            entry.with_property_value(QueryPropertyTypeName::VariableName, name).unwrap();
            if !bound.is_empty() {
                entry.add_related_holons(QueryRelationshipTypeName::BoundHolon, bound).unwrap();
            }
            entry_holons.push(entry.into());
        }
        let mut record = new_described(context, &types.record).unwrap();
        if !entry_holons.is_empty() {
            record.add_related_holons(QueryRelationshipTypeName::Bindings, entry_holons).unwrap();
        }
        record.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{build_context, new_holon_type_descriptor};

    struct World {
        context: Arc<TransactionContext>,
        types: RecordTypes,
        schema: BindingSchema,
        first: HolonReference,
        second: HolonReference,
    }

    /// A two-variable schema `[book, author]` with canonical binding types.
    fn world() -> World {
        let context = build_context();
        for type_name in ["BindingRecord", "BindingEntry", "BindingSchema", "BindingVariable"] {
            let descriptor =
                new_holon_type_descriptor(&context, &format!("{type_name}.HolonType"), type_name)
                    .unwrap();
            context.mutation().stage_new_holon(descriptor).unwrap();
        }
        let element: HolonReference =
            new_holon_type_descriptor(&context, "Element.HolonType", "Element").unwrap().into();
        let schema = BindingSchema::create(
            &context,
            ["book", "author"]
                .map(|name| BindingVariable {
                    name: name.to_string(),
                    declared_type: element.clone(),
                })
                .to_vec(),
        )
        .unwrap();
        let types = RecordTypes::resolve(&context).unwrap();
        let first = context.mutation().new_holon(None).unwrap().into();
        let second = context.mutation().new_holon(None).unwrap().into();
        World { context, types, schema, first, second }
    }

    impl World {
        fn entry(&self, name: &str, bound: Vec<HolonReference>) -> HolonReference {
            let mut entry = new_described(&self.context, &self.types.entry).unwrap();
            entry.with_property_value(QueryPropertyTypeName::VariableName, name).unwrap();
            if !bound.is_empty() {
                entry.add_related_holons(QueryRelationshipTypeName::BoundHolon, bound).unwrap();
            }
            entry.into()
        }

        fn record(&self, entries: Vec<HolonReference>) -> HolonReference {
            let mut record = new_described(&self.context, &self.types.record).unwrap();
            if !entries.is_empty() {
                record.add_related_holons(QueryRelationshipTypeName::Bindings, entries).unwrap();
            }
            record.into()
        }
    }

    #[test]
    fn a_built_record_reads_back_in_schema_order() {
        let world = world();
        let record = world
            .types
            .new_record(
                &world.context,
                &world.schema,
                vec![world.first.clone(), world.second.clone()],
            )
            .unwrap();
        assert_eq!(
            read_record(&record, &world.schema).unwrap(),
            vec![world.first.clone(), world.second.clone()]
        );
        // Ordered binding memberships carry one distinct occurrence identity per member.
        for (holon, relationship) in [
            (&record, QueryRelationshipTypeName::Bindings),
            (world.schema.holon(), QueryRelationshipTypeName::BindingVariables),
        ] {
            let members = holon.related_holons(relationship).unwrap().snapshot().unwrap();
            let ids = members.occurrence_ids().expect("ordered membership has occurrence ids");
            assert_eq!(ids.len(), 2);
            assert_ne!(ids[0], ids[1]);
        }
    }

    #[test]
    fn malformed_records_are_errors_never_empty_matches() {
        let world = world();
        let (first, second) = (world.first.clone(), world.second.clone());
        let cases: Vec<(&str, HolonReference, fn(&HolonError) -> bool)> = vec![
            (
                "missing entry",
                world.record(vec![world.entry("book", vec![first.clone()])]),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("1 entries")),
            ),
            (
                "extra entry",
                world.record(vec![
                    world.entry("book", vec![first.clone()]),
                    world.entry("author", vec![second.clone()]),
                    world.entry("city", vec![second.clone()]),
                ]),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("3 entries")),
            ),
            (
                "reordered entries",
                world.record(vec![
                    world.entry("author", vec![second.clone()]),
                    world.entry("book", vec![first.clone()]),
                ]),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("expects \"book\"")),
            ),
            (
                "wrong variable name",
                world.record(vec![
                    world.entry("book", vec![first.clone()]),
                    world.entry("Author", vec![second.clone()]),
                ]),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("expects \"author\"")),
            ),
            (
                "no bound holon",
                world.record(vec![
                    world.entry("book", vec![first.clone()]),
                    world.entry("author", Vec::new()),
                ]),
                |e| matches!(e, HolonError::MissingRequiredRelationship { .. }),
            ),
            (
                "two bound holons",
                world.record(vec![
                    world.entry("book", vec![first.clone()]),
                    world.entry("author", vec![first.clone(), second.clone()]),
                ]),
                |e| matches!(e, HolonError::MultipleRelatedHolons { .. }),
            ),
        ];
        for (case, record, expected) in cases {
            let error = read_record(&record, &world.schema).unwrap_err();
            assert!(expected(&error), "{case}: unexpected error: {error:?}");
        }
    }

    #[test]
    fn variable_names_are_nonempty_without_dots_or_whitespace() {
        for valid in ["book", "Book", "book_2", "été"] {
            validate_variable_name(valid).unwrap();
        }
        for invalid in ["", "a.b", "a b", "a\tb", " book", "book\n"] {
            assert!(
                matches!(validate_variable_name(invalid), Err(HolonError::InvalidParameter(_))),
                "{invalid:?} must be refused"
            );
        }
    }
}
