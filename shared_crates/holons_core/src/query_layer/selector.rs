//! Property selectors shared by predicate leaves, sort keys and projected fields.
//!
//! A `PropertySelector` holds a required `PropertyName` and an optional
//! `SourceBindingName`. A `ComparisonPredicate`, `OrderBySpec` or
//! `ProjectionField` reaches exactly one through its `Selector` relationship,
//! and [`read`] is the one reader that follows it. A missing or repeated
//! `Selector` is a malformed definition, rejected before any member is read.
//! The selector holds only names, and one selector may serve several owners.
//!
//! A predicate or sort key resolves its selector once, before any member is
//! read, to the declared property contract it selects:
//!
//! - **Unqualified** (no `SourceBindingName`): `PropertyName` resolves on the
//!   input collection's declared `ElementType`. On a binding collection that is
//!   `BindingRecord`'s own effective surface, inherited `Key` included; an
//!   unqualified name never selects a bound variable.
//! - **Qualified**: `SourceBindingName` names a variable of the binding schema
//!   the execution supplies, and `PropertyName` resolves on that variable's
//!   declared type. Member subtypes do not enlarge either surface.
//!
//! Only an execution that owns a binding schema supplies one, so qualification
//! is an error everywhere else: at a root, after binding scope ends, and in
//! every predicate that filters ordinary candidates. Projection refuses a
//! qualified selector until binding-source projection exists. The qualifier is a
//! variable name, never a reference to a holon, entry, or schema variable, so a
//! stored definition resolves afresh in each execution.
//!
//! Reading a qualified value checks the record's shape against the schema
//! through [`bindings::read_record`] and then reads the property on that
//! entry's original bound holon through ordinary reference access. A malformed
//! record is an error, never a missing value.

use base_types::BaseValue;
use core_types::{HolonError, PropertyName};
use type_names::{QueryHolonTypeName, QueryPropertyTypeName, QueryRelationshipTypeName};

use super::bindings::{self, BindingSchema};
use crate::descriptors::accessor_helpers::require_single_related;
use crate::descriptors::{
    require_holon_type, Descriptor, EffectiveHolonDescriptor, HolonDescriptor, ValueDescriptor,
};
use crate::reference_layer::{HolonReference, ReadableHolon};

/// The names an owner's `PropertySelector` carries, read before resolution.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SelectorNames {
    /// The selector's `SourceBindingName`; `None` means unqualified.
    pub(crate) qualifier: Option<String>,
    pub(crate) property_name: PropertyName,
}

/// One selector resolved against its declared type: where to read the value,
/// and the selected property's contract.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedSelector {
    source: SelectorSource,
    property_name: PropertyName,
    required: bool,
    value_type: ValueDescriptor,
}

#[derive(Debug, Clone)]
enum SelectorSource {
    /// The candidate itself.
    Member,
    /// The holon a binding record binds to the variable at `position`.
    Variable { name: String, position: usize },
}

/// Follows the exactly-one `Selector` of `owner` and reads its names.
///
/// No `Selector`, more than one, or a target that is not a `PropertySelector`
/// is an error. The required `PropertyName` must be a string, with no
/// fallback. The optional `SourceBindingName` follows the variable-name rules.
/// Faults on the selector name the owner they belong to. Nothing here depends
/// on input members, so a malformed owner fails on empty input too.
pub(crate) fn read(owner: &HolonReference) -> Result<SelectorNames, HolonError> {
    let selector = require_single_related(owner, QueryRelationshipTypeName::Selector)?;
    require_holon_type(&selector, &QueryHolonTypeName::PropertySelector.as_holon_name())?;
    let qualifier = read_qualifier(&selector).map_err(|error| match error {
        HolonError::InvalidParameter(message) => match selector_label(owner, &selector) {
            Ok(label) => HolonError::InvalidParameter(format!("{label}: {message}")),
            Err(error) => error,
        },
        other => other,
    })?;
    let property_name = match selector.property_value(QueryPropertyTypeName::PropertyName)? {
        Some(BaseValue::StringValue(name)) => PropertyName(name),
        Some(other) => {
            return Err(HolonError::UnexpectedValueType(format!("{other:?}"), "String".to_string()))
        }
        None => {
            return Err(HolonError::EmptyField(format!(
                "{} ({})",
                QueryPropertyTypeName::PropertyName.as_property_name(),
                selector_label(owner, &selector)?
            )))
        }
    };
    Ok(SelectorNames { qualifier, property_name })
}

/// Names `selector` as the `Selector` of `owner`, for error messages.
fn selector_label(owner: &HolonReference, selector: &HolonReference) -> Result<String, HolonError> {
    Ok(format!(
        "{} {} of {}",
        selector.summarize()?,
        QueryRelationshipTypeName::Selector.as_relationship_name(),
        owner.summarize()?
    ))
}

/// Reads the optional `SourceBindingName` of `selector`. Absent means
/// unqualified; a present value must be a string that satisfies the
/// variable-name rules. It is never normalized and never treated as absent.
fn read_qualifier(selector: &HolonReference) -> Result<Option<String>, HolonError> {
    match selector.property_value(QueryPropertyTypeName::SourceBindingName)? {
        None => Ok(None),
        Some(BaseValue::StringValue(name)) => {
            bindings::validate_variable_name(&name.0)?;
            Ok(Some(name.0))
        }
        Some(other) => {
            Err(HolonError::UnexpectedValueType(format!("{other:?}"), "String".to_string()))
        }
    }
}

/// Resolves the selector names that `owner` carries, as [`read`] returns them.
///
/// Unqualified, the property is looked up on `element_type`. Qualified, the
/// variable is looked up by exact name in `scope`, and the property on its
/// declared type. A qualifier without a scope, an unknown variable, and an
/// undeclared property are errors; no member is read.
pub(crate) fn resolve(
    owner: &HolonReference,
    qualifier: Option<String>,
    property_name: PropertyName,
    element_type: &HolonDescriptor,
    scope: Option<&BindingSchema>,
) -> Result<ResolvedSelector, HolonError> {
    let (source, selected_type) = match qualifier {
        None => (SelectorSource::Member, element_type.holon().clone()),
        Some(name) => {
            let Some(scope) = scope else {
                return Err(HolonError::InvalidParameter(format!(
                    "{} qualifies {property_name} by {} {name:?}, but no input binding schema is in \
                     scope; only Filter and OrderBy after Bind or ExtendBindings select bound variables",
                    owner.summarize()?,
                    QueryPropertyTypeName::SourceBindingName.as_property_name()
                )));
            };
            let Some((position, declared_type)) = scope.variable(&name) else {
                return Err(HolonError::InvalidParameter(format!(
                    "{} names {} {name:?}, which is not in scope",
                    owner.summarize()?,
                    QueryPropertyTypeName::SourceBindingName.as_property_name()
                )));
            };
            (SelectorSource::Variable { name, position }, declared_type.holon().clone())
        }
    };
    let property = EffectiveHolonDescriptor::acquire(selected_type)?
        .get_property_by_name(property_name.clone())?;
    Ok(ResolvedSelector {
        source,
        property_name,
        required: property.is_required()?,
        value_type: property.value_type()?,
    })
}

impl ResolvedSelector {
    /// The selected property's declared ValueType.
    pub(crate) fn value_type(&self) -> &ValueDescriptor {
        &self.value_type
    }

    /// The selected value on `candidate`: `Some` when present, `None` when
    /// absent and the declaration is optional. Absence of a required property
    /// is an `EmptyField` error. The value's representation is not checked
    /// here; each consumer checks it against its own domain.
    pub(crate) fn value(&self, candidate: &mut Candidate) -> Result<Option<BaseValue>, HolonError> {
        let value = match &self.source {
            SelectorSource::Member => candidate.member.property_value(&self.property_name)?,
            SelectorSource::Variable { position, .. } => {
                candidate.bound_holon(*position)?.property_value(&self.property_name)?
            }
        };
        match value {
            None if self.required => Err(HolonError::EmptyField(self.field_label())),
            value => Ok(value),
        }
    }

    fn field_label(&self) -> String {
        match &self.source {
            SelectorSource::Member => self.property_name.to_string(),
            SelectorSource::Variable { name, .. } => {
                format!("{} (binding variable {name:?})", self.property_name)
            }
        }
    }
}

/// One member being evaluated or ordered.
///
/// Its record shape is read at most once, on the first qualified read, and
/// shared by every qualified selector applied to this member. Nothing is kept
/// beyond the member, so no read is reused across members or invocations.
pub(crate) struct Candidate<'a> {
    member: &'a HolonReference,
    scope: Option<&'a BindingSchema>,
    bound: Option<Vec<HolonReference>>,
}

impl<'a> Candidate<'a> {
    pub(crate) fn new(member: &'a HolonReference, scope: Option<&'a BindingSchema>) -> Self {
        Self { member, scope, bound: None }
    }

    /// The holon bound at `position`, after checking the record against the
    /// schema the selector was resolved with.
    fn bound_holon(&mut self, position: usize) -> Result<&HolonReference, HolonError> {
        if self.bound.is_none() {
            let Some(scope) = self.scope else {
                // Resolution only yields a variable selector from a scope, and
                // its consumer evaluates with that same scope.
                return Err(HolonError::InvalidParameter(format!(
                    "a variable-qualified selector was evaluated on {} without its binding schema",
                    self.member.summarize()?
                )));
            };
            self.bound = Some(bindings::read_record(self.member, scope)?);
        }
        Ok(&self.bound.as_ref().expect("read above")[position])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::build_context;
    use crate::query_layer::bindings::test_support::{
        raw_record, record, schema, stage_binding_types,
    };
    use crate::query_layer::predicate_test_support::{
        canonical_type, flag, number, text, PredicateWorld,
    };
    use crate::reference_layer::WritableHolon;
    use type_names::QueryHolonTypeName as Q;

    struct World {
        predicates: PredicateWorld,
        scope: BindingSchema,
        record_type: HolonDescriptor,
    }

    /// A `[book, other]` schema over the predicate world's Book type, and the
    /// canonical `BindingRecord` type the world stages.
    fn world() -> World {
        let context = build_context();
        stage_binding_types(&context);
        let predicates = PredicateWorld::new(context);
        let scope = schema(
            &predicates.context,
            &[("book", &predicates.book), ("novel", &predicates.novel)],
        );
        let record_type =
            PredicateWorld::descriptor(&canonical_type(&predicates.context, "BindingRecord"));
        World { predicates, scope, record_type }
    }

    /// A leaf owner whose one selector names `Title`, qualified by `qualifier`
    /// as its `SourceBindingName` when one is given.
    fn owner(world: &World, qualifier: Option<BaseValue>) -> HolonReference {
        let mut values = vec![(QueryPropertyTypeName::PropertyName, text("Title"))];
        if let Some(qualifier) = qualifier {
            values.push((QueryPropertyTypeName::SourceBindingName, qualifier));
        }
        owner_with(world, vec![world.predicates.selector_with(&values)])
    }

    /// A leaf owner relating exactly `selectors` through `Selector`.
    fn owner_with(world: &World, selectors: Vec<HolonReference>) -> HolonReference {
        let mut owner = world.predicates.described("owner", Q::ComparisonPredicate);
        if !selectors.is_empty() {
            owner.add_related_holons(QueryRelationshipTypeName::Selector, selectors).unwrap();
        }
        owner.into()
    }

    #[test]
    fn a_qualifier_is_absent_or_a_valid_variable_name() {
        let world = world();
        assert_eq!(
            read(&owner(&world, None)).unwrap(),
            SelectorNames { qualifier: None, property_name: PropertyName("Title".into()) }
        );
        assert_eq!(
            read(&owner(&world, Some(text("book")))).unwrap().qualifier,
            Some("book".into())
        );
        for invalid in ["", "a.b", "a b"] {
            let error = read(&owner(&world, Some(text(invalid)))).unwrap_err();
            assert!(
                matches!(&error, HolonError::InvalidParameter(m)
                    if m.contains("variable name") && m.contains("Selector of")),
                "{invalid:?}: unexpected error: {error:?}"
            );
        }
        let error = read(&owner(&world, Some(flag(true)))).unwrap_err();
        assert!(
            matches!(error, HolonError::UnexpectedValueType(..)),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn an_owner_has_exactly_one_property_selector() {
        let world = world();
        let p = &world.predicates;
        let title = || p.selector_with(&[(QueryPropertyTypeName::PropertyName, text("Title"))]);

        let error = read(&owner_with(&world, vec![])).unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Selector"),
            "unexpected error: {error:?}"
        );
        let error = read(&owner_with(&world, vec![title(), title()])).unwrap_err();
        assert!(
            matches!(&error, HolonError::MultipleRelatedHolons { relationship, count: 2, .. }
                if relationship == "Selector"),
            "unexpected error: {error:?}"
        );
        let not_a_selector: HolonReference = p.described("literal", Q::LiteralOperand).into();
        let error = read(&owner_with(&world, vec![not_a_selector])).unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, .. }
                if expected == "PropertySelector"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn a_selector_property_name_is_a_required_string() {
        let world = world();
        let p = &world.predicates;
        let error = read(&owner_with(&world, vec![p.selector_with(&[])])).unwrap_err();
        assert!(
            matches!(&error, HolonError::EmptyField(field)
                if field.starts_with("PropertyName (") && field.contains("Selector of")),
            "unexpected error: {error:?}"
        );
        let numeric = p.selector_with(&[(QueryPropertyTypeName::PropertyName, number(7))]);
        let error = read(&owner_with(&world, vec![numeric])).unwrap_err();
        assert!(
            matches!(error, HolonError::UnexpectedValueType(..)),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn one_selector_may_serve_several_owners() {
        let world = world();
        let shared = world.predicates.selector_with(&[
            (QueryPropertyTypeName::PropertyName, text("Title")),
            (QueryPropertyTypeName::SourceBindingName, text("book")),
        ]);
        let first = owner_with(&world, vec![shared.clone()]);
        let second = owner_with(&world, vec![shared]);
        let expected = SelectorNames {
            qualifier: Some("book".into()),
            property_name: PropertyName("Title".into()),
        };
        assert_eq!(read(&first).unwrap(), expected);
        assert_eq!(read(&second).unwrap(), expected);
        for leaf in [&first, &second] {
            resolve(
                leaf,
                expected.qualifier.clone(),
                expected.property_name.clone(),
                &world.record_type,
                Some(&world.scope),
            )
            .expect("each owner resolves the shared selector");
        }
    }

    #[test]
    fn an_unqualified_selector_resolves_on_the_element_type_only() {
        let world = world();
        let leaf = owner(&world, None);
        // BindingRecord's inherited Key is selectable; a bound variable's Title is not.
        let error = resolve(
            &leaf,
            None,
            PropertyName("Title".into()),
            &world.record_type,
            Some(&world.scope),
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Title"),
            "unexpected error: {error:?}"
        );
        let book = PredicateWorld::descriptor(&world.predicates.book);
        resolve(&leaf, None, PropertyName("Title".into()), &book, None).unwrap();
    }

    #[test]
    fn a_qualified_selector_resolves_on_the_variable_declared_type() {
        let world = world();
        let leaf = owner(&world, None);
        let resolve_on = |variable: &str, property: &str| {
            resolve(
                &leaf,
                Some(variable.to_string()),
                PropertyName(property.into()),
                &world.record_type,
                Some(&world.scope),
            )
        };
        resolve_on("book", "Title").expect("Title is declared on Book");
        resolve_on("novel", "Title").expect("Title is inherited by Novel");
        resolve_on("novel", "Narrator").expect("Narrator is declared on Novel");
        // Book members may be Novels, but the declared type decides.
        let error = resolve_on("book", "Narrator").unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Narrator"),
            "unexpected error: {error:?}"
        );
        for unknown in ["Book", "author"] {
            let error = resolve_on(unknown, "Title").unwrap_err();
            assert!(
                matches!(&error, HolonError::InvalidParameter(m) if m.contains("not in scope")),
                "{unknown:?}: unexpected error: {error:?}"
            );
        }
    }

    #[test]
    fn a_qualified_selector_without_scope_is_refused() {
        let world = world();
        let book = PredicateWorld::descriptor(&world.predicates.book);
        let error = resolve(
            &owner(&world, None),
            Some("book".to_string()),
            PropertyName("Title".into()),
            &book,
            None,
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(m) if m.contains("SourceBindingName")),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn qualified_values_are_read_from_the_bound_holon_and_records_are_checked_once() {
        let world = world();
        let p = &world.predicates;
        let atlas = p.member("atlas", &p.book, &[("Title", text("Atlas"))]);
        let saga = p.member("saga", &p.novel, &[("Title", text("Saga"))]);
        let leaf = owner(&world, None);
        let title_of = |variable: &str| {
            resolve(
                &leaf,
                Some(variable.to_string()),
                PropertyName("Title".into()),
                &world.record_type,
                Some(&world.scope),
            )
            .unwrap()
        };
        let (book_title, novel_title) = (title_of("book"), title_of("novel"));

        let bound = record(&p.context, &world.scope, vec![atlas, saga]);
        let mut candidate = Candidate::new(&bound, Some(&world.scope));
        assert_eq!(book_title.value(&mut candidate).unwrap(), Some(text("Atlas")));
        assert_eq!(novel_title.value(&mut candidate).unwrap(), Some(text("Saga")));

        // Malformed records are errors, never missing values.
        let wrong_name = raw_record(
            &p.context,
            vec![("book", vec![bound.clone()]), ("Novel", vec![bound.clone()])],
        );
        let mut candidate = Candidate::new(&wrong_name, Some(&world.scope));
        let error = book_title.value(&mut candidate).unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(m) if m.contains("expects \"novel\"")),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn required_absence_names_the_variable() {
        let world = world();
        let p = &world.predicates;
        let untitled = p.member("untitled", &p.book, &[]);
        let bound = record(&p.context, &world.scope, vec![untitled.clone(), untitled]);
        let title = resolve(
            &owner(&world, None),
            Some("book".to_string()),
            PropertyName("Title".into()),
            &world.record_type,
            Some(&world.scope),
        )
        .unwrap();
        let error = title.value(&mut Candidate::new(&bound, Some(&world.scope))).unwrap_err();
        assert!(
            matches!(&error, HolonError::EmptyField(field) if field == "Title (binding variable \"book\")"),
            "unexpected error: {error:?}"
        );
    }
}
