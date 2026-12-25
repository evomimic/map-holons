use holons_prelude::prelude::*;
use holons_test::harness::helpers::{BOOK_DESCRIPTOR_KEY, CITY_DESCRIPTOR_KEY};
use holons_test::{
    DancesTestCase, ExpectedCommitStatus, FixtureHolons, ProjectedType, QueryExpectation,
    QueryInputSpec, QueryRoute, TestCaseInit, TestReference,
};
use type_names::{holon_type_descriptor_key, QueryHolonTypeName};

use super::query_f1_filter_fixture::{query_authoring, PredicateAuthoring, PredicateTypes};
use super::query_qry2_seed_expand_fixture::{instance_properties, lookup_by_key, stage_described};

/// Books: A has both Title and the optional Subtitle; B has only its Title.
const BOOK_A_KEY: &str = "Qry4c.Book.A";
const BOOK_B_KEY: &str = "Qry4c.Book.B";
const CITY_PARIS_KEY: &str = "Qry4c.City.Paris";
const PARIS_POPULATION: i64 = 2_000_000;

/// One projection field: its selector's source `PropertyName`, optional
/// `OutputName`, optional `OutputIsRequired`.
type Field<'a> = (&'a str, Option<&'a str>, Option<bool>);

/// QRY4c (issue #902): single-source `Project` on the direct and QueryDance
/// routes, over committed Book and City data.
///
/// Successes, each a projection asserted row by row on fresh transient holons:
/// - the field example `Title -> BookTitle (OutputIsRequired false), Subtitle`
///   over [A, B]: {BookTitle Atlas, Subtitle Illustrated edition}, {BookTitle Birds};
/// - duplicate input [A, A] yields two distinct outputs; empty input yields an
///   empty result that still records the generated Schema;
/// - continuation over the generated contract: `Filter(BookTitle = Atlas)`,
///   `OrderBy(BookTitle desc) -> Limit 1`, `Distinct` keeping equal-valued
///   outputs, and a second `Project` (two generated Schemas);
/// - `Key -> SourceKey` copies the source key as an ordinary value;
/// - `Bind -> Project(Key -> RecordKey)` selects BindingRecord's own surface;
///   records are keyless, so the output is empty but present;
/// - `City(Name, Population)` reproduces City's whole contract and reuses
///   `City.HolonType` without generating a Schema.
///
/// Failures: a required output whose optional source is missing fails after the
/// Schema is recorded (`EmptyField`); definition errors fail on empty input
/// before any Schema exists — an undeclared property
/// (`DescriptorDeclarationNotFound`), duplicate output names, an inherited `Key`
/// output and an empty `OutputName` (`InvalidParameter`), and a binding-source
/// field (`NotImplemented`); `ExtendBindings` after `Project` finds no binding
/// scope (`InvalidParameter`); a root `Project` requires input
/// (`MissingRequiredRelationship`).
pub fn query_qry4c_projection_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "query_qry4c_projection",
        "QRY4c: Project materializes selected properties into fresh holons over committed data, \
         through the direct and QueryDance routes",
    );

    test_case.add_load_book_person_inverse_test_schema_step(None)?;

    // --- Commit the Book and City data ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for the QRY4c data".to_string()),
    )?;
    let book_type =
        lookup_by_key(&mut test_case, &fixture_context, &mut fixture_holons, BOOK_DESCRIPTOR_KEY)?;
    let city_type =
        lookup_by_key(&mut test_case, &fixture_context, &mut fixture_holons, CITY_DESCRIPTOR_KEY)?;
    for (key, title, subtitle) in
        [(BOOK_A_KEY, "Atlas", Some("Illustrated edition")), (BOOK_B_KEY, "Birds", None)]
    {
        let mut properties = instance_properties("Title", title);
        if let Some(subtitle) = subtitle {
            properties.extend(instance_properties("Subtitle", subtitle));
        }
        stage_described(
            &mut test_case,
            &fixture_context,
            &mut fixture_holons,
            key,
            properties,
            &book_type,
            "Book",
        )?;
    }
    let mut paris = instance_properties("Name", "Paris");
    paris.insert("Population".to_property_name(), MapInteger(PARIS_POPULATION).to_base_value());
    stage_described(
        &mut test_case,
        &fixture_context,
        &mut fixture_holons,
        CITY_PARIS_KEY,
        paris,
        &city_type,
        "City",
    )?;
    test_case.add_commit_step(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        None,
        Some("Commit the QRY4c data".to_string()),
    )?;

    // --- Author transient definitions and execute them in a fresh transaction ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for QRY4c query execution".to_string()),
    )?;
    let saved = |test_case: &mut DancesTestCase, fixture_holons: &mut FixtureHolons, key: &str| {
        lookup_by_key(test_case, &fixture_context, fixture_holons, key)
    };
    let book_a = saved(&mut test_case, &mut fixture_holons, BOOK_A_KEY)?;
    let book_b = saved(&mut test_case, &mut fixture_holons, BOOK_B_KEY)?;
    let paris = saved(&mut test_case, &mut fixture_holons, CITY_PARIS_KEY)?;
    let query_key = |name: QueryHolonTypeName| holon_type_descriptor_key(&name.as_holon_name()).0;
    let projection_types = ProjectionTypes {
        project: saved(
            &mut test_case,
            &mut fixture_holons,
            &query_key(QueryHolonTypeName::Project),
        )?,
        specification: saved(
            &mut test_case,
            &mut fixture_holons,
            &query_key(QueryHolonTypeName::ProjectionSpecification),
        )?,
        field: saved(
            &mut test_case,
            &mut fixture_holons,
            &query_key(QueryHolonTypeName::ProjectionField),
        )?,
    };
    let bind_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::Bind))?;
    let extend_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::ExtendBindings))?;

    let types = PredicateTypes::look_up(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut authoring = query_authoring(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut author =
        PredicateAuthoring { authoring: &mut authoring, types: &types, prefix: "Qry4c" };
    let example_fields: &[Field] =
        &[("Title", Some("BookTitle"), Some(false)), ("Subtitle", None, None)];
    let project = |author: &mut PredicateAuthoring, label: &str, fields: &[Field]| {
        projection_types.project(author, label, fields, None)
    };

    let example = project(&mut author, "Example", example_fields)?;
    let example_query = author.query("Example", example)?;

    let required_subtitle =
        project(&mut author, "RequiredSubtitle", &[("Subtitle", None, Some(true))])?;
    let required_subtitle_query = author.query("RequiredSubtitle", required_subtitle)?;

    let atlas_only = author.equals(
        "AtlasOnly",
        "BookTitle",
        &types.map_string,
        MapString("Atlas".to_string()).to_base_value(),
    )?;
    let atlas_filter = author.filter("AtlasOnly", atlas_only)?;
    let filtered = project(&mut author, "Filtered", example_fields)?;
    let filtered = author.authoring.next(filtered, atlas_filter)?;
    let filter_query = author.query("Filtered", filtered)?;

    let descending = author.authoring.spec(
        "OrderBySpec.Qry4cBookTitle",
        Some(MapString("BookTitle".to_string()).to_base_value()),
        Some(MapEnumValue(MapString("Descending".to_string())).to_base_value()),
        None,
    )?;
    let order_by = author.authoring.order_by("OrderBy.Qry4cBookTitle", vec![descending])?;
    let first = author.authoring.limit("Limit.Qry4cFirst", Some(1))?;
    let order_by = author.authoring.next(order_by, first)?;
    let ordered = project(&mut author, "Ordered", example_fields)?;
    let ordered = author.authoring.next(ordered, order_by)?;
    let ordered_query = author.query("Ordered", ordered)?;

    let distinct = author.authoring.distinct("Distinct.Qry4cAfterProject")?;
    let deduplicated = project(&mut author, "Distinct", example_fields)?;
    let deduplicated = author.authoring.next(deduplicated, distinct)?;
    let distinct_query = author.query("Distinct", deduplicated)?;

    let reprojection = project(&mut author, "Reprojection", &[("BookTitle", Some("Name"), None)])?;
    let reprojected = project(&mut author, "Reprojected", example_fields)?;
    let reprojected = author.authoring.next(reprojected, reprojection)?;
    let reproject_query = author.query("Reprojected", reprojected)?;

    let source_key = project(
        &mut author,
        "SourceKey",
        &[("Key", Some("SourceKey"), None), ("Title", None, None)],
    )?;
    let source_key_query = author.query("SourceKey", source_key)?;

    let record_key = project(&mut author, "RecordKey", &[("Key", Some("RecordKey"), None)])?;
    let bind = author.authoring.described(
        "Bind.Qry4cRecords",
        instance_properties("BindingName", "book"),
        bind_type.clone(),
    )?;
    let bind = author.authoring.next(bind, record_key)?;
    let record_key_query = author.query("RecordKey", bind)?;

    let city_fields: &[Field] = &[("Name", None, None), ("Population", None, None)];
    let whole_city = project(&mut author, "WholeCity", city_fields)?;
    let whole_city_query = author.query("WholeCity", whole_city)?;

    // Failures.
    let mut definition_errors = Vec::new();
    for (label, fields, kind, what) in [
        (
            "Undeclared",
            vec![("Publisher", None, None)],
            HolonErrorKind::DescriptorDeclarationNotFound,
            "a property Book does not declare",
        ),
        (
            "Duplicate",
            vec![("Title", Some("Name"), None), ("Subtitle", Some("Name"), None)],
            HolonErrorKind::InvalidParameter,
            "two fields resolving to one output name",
        ),
        (
            "KeyOutput",
            vec![("Title", Some("Key"), None)],
            HolonErrorKind::InvalidParameter,
            "an output named like the inherited Key",
        ),
        (
            "EmptyName",
            vec![("Title", Some(""), None)],
            HolonErrorKind::InvalidParameter,
            "an empty OutputName",
        ),
    ] {
        let definition = project(&mut author, label, &fields)?;
        definition_errors.push((author.query(label, definition)?, kind, what));
    }
    let qualified = projection_types.project(
        &mut author,
        "Qualified",
        &[("Title", None, None)],
        Some("book"),
    )?;
    definition_errors.push((
        author.query("Qualified", qualified)?,
        HolonErrorKind::NotImplemented,
        "a binding-source field whose selector carries SourceBindingName",
    ));

    let extend = author.authoring.described(
        "ExtendBindings.Qry4cAfterProject",
        extend_properties("book", "AuthoredBy", "author"),
        extend_type,
    )?;
    let scope_end = project(&mut author, "ScopeEnd", &[("Key", Some("RecordKey"), None)])?;
    let scope_end = author.authoring.next(scope_end, extend)?;
    let rebound = author.authoring.described(
        "Bind.Qry4cScopeEnd",
        instance_properties("BindingName", "book"),
        bind_type,
    )?;
    let rebound = author.authoring.next(rebound, scope_end)?;
    let scope_end_query = author.query("ScopeEnd", rebound)?;

    let generated = || ProjectedType::Generated { type_name: "ProjectionResult".to_string() };
    for route in [QueryRoute::Direct, QueryRoute::QueryDance] {
        let books = |members: &[&TestReference]| {
            QueryInputSpec::collection("Book", members.iter().map(|book| (*book).clone()).collect())
        };
        let projected = |rows: Vec<Vec<(String, BaseValue)>>, generated_schemas: usize| {
            QueryExpectation::Projected { element_type: generated(), rows, generated_schemas }
        };
        let atlas =
            || row(&[("BookTitle", text("Atlas")), ("Subtitle", text("Illustrated edition"))]);
        let birds = || row(&[("BookTitle", text("Birds"))]);
        for (query, input, expected, what) in [
            (
                &example_query,
                books(&[&book_a, &book_b]),
                projected(vec![atlas(), birds()], 1),
                "the field example renames Title and omits B's absent Subtitle",
            ),
            (
                &example_query,
                books(&[&book_a, &book_a]),
                projected(vec![atlas(), atlas()], 1),
                "duplicate input occurrences yield distinct outputs",
            ),
            (
                &example_query,
                books(&[]),
                projected(Vec::new(), 1),
                "empty input still generates and records the output contract",
            ),
            (
                &filter_query,
                books(&[&book_a, &book_b, &book_a]),
                projected(vec![atlas(), atlas()], 1),
                "Filter selects BookTitle on the generated contract",
            ),
            (
                &ordered_query,
                books(&[&book_a, &book_b]),
                projected(vec![birds()], 1),
                "OrderBy BookTitle descending, then Limit 1",
            ),
            (
                &distinct_query,
                books(&[&book_a, &book_a]),
                projected(vec![atlas(), atlas()], 1),
                "Distinct keeps equal-valued outputs, which are distinct holons",
            ),
            (
                &reproject_query,
                books(&[&book_a, &book_b]),
                projected(
                    vec![row(&[("Name", text("Atlas"))]), row(&[("Name", text("Birds"))])],
                    2,
                ),
                "a second Project selects from the first one's output",
            ),
            (
                &source_key_query,
                books(&[&book_a, &book_b]),
                projected(
                    vec![
                        row(&[("SourceKey", text(BOOK_A_KEY)), ("Title", text("Atlas"))]),
                        row(&[("SourceKey", text(BOOK_B_KEY)), ("Title", text("Birds"))]),
                    ],
                    1,
                ),
                "a source key is an ordinary projected value",
            ),
            (
                &record_key_query,
                books(&[&book_a]),
                projected(vec![row(&[])], 1),
                "Project over binding records selects BindingRecord's keyless surface",
            ),
            (
                &whole_city_query,
                QueryInputSpec::collection("City", vec![paris.clone()]),
                QueryExpectation::Projected {
                    element_type: ProjectedType::Existing(CITY_DESCRIPTOR_KEY.to_string()),
                    rows: vec![row(&[
                        ("Name", text("Paris")),
                        ("Population", MapInteger(PARIS_POPULATION).to_base_value()),
                    ])],
                    generated_schemas: 0,
                },
                "a projection reproducing City's whole contract reuses City.HolonType",
            ),
        ] {
            test_case.add_execute_query_step(
                query.clone(),
                input,
                route,
                expected,
                Some(format!("{what} via {route:?}")),
            )?;
        }

        test_case.add_execute_query_step(
            required_subtitle_query.clone(),
            books(&[&book_a, &book_b]),
            route,
            QueryExpectation::ErrorAfterGeneratedSchema(HolonErrorKind::EmptyField),
            Some(format!(
                "a required output missing from B fails after its Schema is recorded via {route:?}"
            )),
        )?;
        for (query, kind, what) in &definition_errors {
            test_case.add_execute_query_step(
                query.clone(),
                books(&[]),
                route,
                QueryExpectation::Error(*kind),
                Some(format!("{what} fails on empty input with {kind:?} via {route:?}")),
            )?;
        }
        test_case.add_execute_query_step(
            scope_end_query.clone(),
            books(&[&book_a]),
            route,
            QueryExpectation::Error(HolonErrorKind::InvalidParameter),
            Some(format!("ExtendBindings after Project finds no binding scope via {route:?}")),
        )?;
        test_case.add_execute_query_step(
            example_query.clone(),
            QueryInputSpec::None,
            route,
            QueryExpectation::Error(HolonErrorKind::MissingRequiredRelationship),
            Some(format!("A root Project via {route:?} requires an input collection")),
        )?;
    }

    test_case.finalize(&fixture_context, &fixture_holons)?;
    Ok(test_case)
}

/// The Query descriptors projection definitions are described by.
struct ProjectionTypes {
    project: TestReference,
    specification: TestReference,
    field: TestReference,
}

impl ProjectionTypes {
    /// A transient `Project` over one specification of `fields`, in order. Every
    /// field's selector carries `source_binding_name` when given.
    fn project(
        &self,
        author: &mut PredicateAuthoring,
        label: &str,
        fields: &[Field],
        source_binding_name: Option<&str>,
    ) -> Result<TestReference, HolonError> {
        let mut field_tokens = Vec::with_capacity(fields.len());
        for (position, (property_name, output_name, output_is_required)) in
            fields.iter().enumerate()
        {
            let key = format!("ProjectionField.Qry4c{label}{position}");
            let selector =
                author.authoring.selector(&key, source_binding_name, Some(text(property_name)))?;
            let mut properties = PropertyMap::new();
            if let Some(output_name) = output_name {
                properties.extend(instance_properties("OutputName", output_name));
            }
            if let Some(output_is_required) = output_is_required {
                properties.insert(
                    "OutputIsRequired".to_property_name(),
                    MapBoolean(*output_is_required).to_base_value(),
                );
            }
            let field = author.authoring.described(&key, properties, self.field.clone())?;
            field_tokens.push(author.authoring.relate(
                field,
                "Selector",
                selector,
                format!("{key} --Selector--> its selector"),
            )?);
        }
        let specification = author.authoring.described(
            &format!("ProjectionSpecification.Qry4c{label}"),
            PropertyMap::new(),
            self.specification.clone(),
        )?;
        let specification = author.authoring.relate_all(
            specification,
            "ProjectionFields",
            field_tokens,
            format!("ProjectionSpecification.Qry4c{label} --ProjectionFields--> its fields"),
        )?;
        let project = author.authoring.described(
            &format!("Project.Qry4c{label}"),
            PropertyMap::new(),
            self.project.clone(),
        )?;
        author.authoring.relate(
            project,
            "ProjectionSpecification",
            specification,
            format!("Project.Qry4c{label} --ProjectionSpecification--> its specification"),
        )
    }
}

fn text(value: &str) -> BaseValue {
    MapString(value.to_string()).to_base_value()
}

fn row(values: &[(&str, BaseValue)]) -> Vec<(String, BaseValue)> {
    values.iter().map(|(name, value)| (name.to_string(), value.clone())).collect()
}

/// Properties of an `ExtendBindings` definition.
fn extend_properties(source: &str, relationship: &str, target: &str) -> PropertyMap {
    let mut properties = PropertyMap::new();
    for (name, value) in [
        ("SourceBindingName", source),
        ("ExpansionRelationshipName", relationship),
        ("TargetBindingName", target),
    ] {
        properties.insert(name.to_property_name(), MapString(value.to_string()).to_base_value());
    }
    properties
}
