use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    BOOK_DESCRIPTOR_KEY, BOOK_TO_PERSON_RELATIONSHIP, CITY_DESCRIPTOR_KEY, PERSON_DESCRIPTOR_KEY,
    PERSON_TO_CITY_RELATIONSHIP,
};
use holons_test::{
    DancesTestCase, ExpectedCommitStatus, FixtureHolons, QueryExpectation, QueryInputSpec,
    QueryRoute, TestCaseInit, TestReference,
};
use type_names::{
    holon_type_descriptor_key, operator_type_descriptor_key, value_type_descriptor_key,
    CoreOperatorTypeName, CoreValueTypeName, QueryHolonTypeName, QueryRelationshipTypeName,
};

use super::query_f1_filter_fixture::{query_authoring, PredicateAuthoring, PredicateTypes};
use super::query_qry2_seed_expand_fixture::{instance_properties, lookup_by_key, stage_described};

/// Cities (key, Name) and the people living in them: Alice -> Paris, Bob -> Rome.
const CITY_PARIS_KEY: &str = "QryC2.City.Paris";
const CITY_ROME_KEY: &str = "QryC2.City.Rome";
const PERSON_ALICE_KEY: &str = "QryC2.Person.Alice";
const PERSON_BOB_KEY: &str = "QryC2.Person.Bob";
/// Books, titled by their keys, and their authors: A -> [Alice, Bob], B -> [Bob].
const BOOK_A_KEY: &str = "QryC2.Book.A";
const BOOK_B_KEY: &str = "QryC2.Book.B";

/// Committed queries: `book -> author -> city` ordered by `(city, Name)` then the
/// record's own `Key`; `book -> author` filtered by `(author, Name) Equals "Bob"`;
/// and an `ExtendBindings` with no `SourceBindingName`.
const SAVED_ORDER_QUERY_KEY: &str = "Query.QryC2SavedOrder";
const SAVED_FILTER_QUERY_KEY: &str = "Query.QryC2SavedFilter";
const SAVED_MISSING_SOURCE_QUERY_KEY: &str = "Query.QryC2SavedMissingSource";

/// QRY-C2 (issue #901): variable-qualified selectors on `Filter` and `OrderBy`,
/// on both the direct and QueryDance routes, over committed Book/Person/City
/// data. With `Bind(book) -> ExtendBindings(book, AuthoredBy, author) ->
/// ExtendBindings(author, LivesIn, city)` over [A, B] the records are
/// {A,Alice,Paris}, {A,Bob,Rome}, {B,Bob,Rome}.
///
/// Successes, each a binding collection asserted record by record with the
/// complete three-variable (or two-variable) schema:
/// - `Filter (author, Name) Equals "Bob"` keeps {A,Bob,Rome}, {B,Bob,Rome}; over
///   [B, B] both occurrences survive; over [] the result is empty;
/// - over [B, A], `OrderBy (city, Name)` gives {A,Alice,Paris}, {B,Bob,Rome},
///   {A,Bob,Rome}: Paris moves first and the Rome tie keeps input order;
/// - leaves on `book`, `author` and `city` compose under AnyOf, AllOf and Not with
///   an unqualified `Key` leaf, which keyless records never match;
/// - `OrderBy [(author, Name) Descending, (city, Name), Key]` mixes qualified and
///   unqualified keys;
/// - the committed order and filter queries give the same answers as the
///   transient ones, so a saved definition whose committed `PropertySelector`
///   carries, or omits, the optional `SourceBindingName` is valid.
///
/// Failures: a root qualified `Filter` or `OrderBy` (ordinary or caller-supplied
/// `BindingRecord` input), a qualified `ExtendBindings` target predicate, a
/// qualified `Filter` after `Expand` has ended binding scope, and an unknown
/// variable are `InvalidParameter`; a property the variable's declared type
/// lacks is `DescriptorDeclarationNotFound`; the committed `ExtendBindings` with
/// no source is `EmptyField`. Definition errors fail on empty input.
pub fn query_c2_qualified_selectors_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "query_c2_qualified_selectors",
        "QRY-C2: Filter and OrderBy select bound variables' properties over committed data, \
         through the direct and QueryDance routes",
    );

    test_case.add_load_book_person_inverse_test_schema_step(None)?;

    // --- Commit the Book/Person/City data and the saved definitions ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for the QRY-C2 data and saved definitions".to_string()),
    )?;
    let lookup = |test_case: &mut DancesTestCase, fixture_holons: &mut FixtureHolons, key: &str| {
        lookup_by_key(test_case, &fixture_context, fixture_holons, key)
    };
    let query_key = |name: QueryHolonTypeName| holon_type_descriptor_key(&name.as_holon_name()).0;
    let book_type = lookup(&mut test_case, &mut fixture_holons, BOOK_DESCRIPTOR_KEY)?;
    let person_type = lookup(&mut test_case, &mut fixture_holons, PERSON_DESCRIPTOR_KEY)?;
    let city_type = lookup(&mut test_case, &mut fixture_holons, CITY_DESCRIPTOR_KEY)?;

    let stage = |test_case: &mut DancesTestCase,
                 fixture_holons: &mut FixtureHolons,
                 key: &str,
                 properties: PropertyMap,
                 descriptor: &TestReference,
                 label: &str| {
        stage_described(
            test_case,
            &fixture_context,
            fixture_holons,
            key,
            properties,
            descriptor,
            label,
        )
    };
    let relate = |test_case: &mut DancesTestCase,
                  fixture_holons: &mut FixtureHolons,
                  source: TestReference,
                  relationship: &str,
                  targets: Vec<TestReference>| {
        test_case.add_add_related_holons_step(
            fixture_holons,
            source,
            RelationshipName(MapString(relationship.to_string())),
            targets,
            None,
            Some(format!("Relate --{relationship}--> targets")),
        )
    };

    let paris = stage(
        &mut test_case,
        &mut fixture_holons,
        CITY_PARIS_KEY,
        instance_properties("Name", "Paris"),
        &city_type,
        "City",
    )?;
    let rome = stage(
        &mut test_case,
        &mut fixture_holons,
        CITY_ROME_KEY,
        instance_properties("Name", "Rome"),
        &city_type,
        "City",
    )?;
    let mut people = Vec::new();
    for (key, name, home) in [(PERSON_ALICE_KEY, "Alice", paris), (PERSON_BOB_KEY, "Bob", rome)] {
        let person = stage(
            &mut test_case,
            &mut fixture_holons,
            key,
            instance_properties("Name", name),
            &person_type,
            "Person",
        )?;
        people.push(relate(
            &mut test_case,
            &mut fixture_holons,
            person,
            PERSON_TO_CITY_RELATIONSHIP,
            vec![home],
        )?);
    }
    let [alice, bob] = [people[0].clone(), people[1].clone()];
    for (key, authors) in [(BOOK_A_KEY, vec![alice, bob.clone()]), (BOOK_B_KEY, vec![bob])] {
        let book = stage(
            &mut test_case,
            &mut fixture_holons,
            key,
            instance_properties("Title", key),
            &book_type,
            "Book",
        )?;
        relate(&mut test_case, &mut fixture_holons, book, BOOK_TO_PERSON_RELATIONSHIP, authors)?;
    }

    // Saved definitions, described by the canonical Query types.
    let query_type =
        |test_case: &mut DancesTestCase,
         fixture_holons: &mut FixtureHolons,
         name: QueryHolonTypeName| { lookup(test_case, fixture_holons, &query_key(name)) };
    let saved_types = [
        QueryHolonTypeName::Query,
        QueryHolonTypeName::Bind,
        QueryHolonTypeName::ExtendBindings,
        QueryHolonTypeName::OrderBy,
        QueryHolonTypeName::OrderBySpec,
        QueryHolonTypeName::PropertySelector,
        QueryHolonTypeName::Filter,
        QueryHolonTypeName::ComparisonPredicate,
        QueryHolonTypeName::LiteralOperand,
    ]
    .map(|name| query_type(&mut test_case, &mut fixture_holons, name));
    let [query_t, bind_t, extend_t, order_by_t, spec_t, selector_t, filter_t, comparison_t, literal_t] =
        saved_types.map(|lookup| lookup.expect("canonical Query type"));
    let equals = lookup(
        &mut test_case,
        &mut fixture_holons,
        &operator_type_descriptor_key(&CoreOperatorTypeName::EqualsOperator.as_operator_name().0).0,
    )?;
    let map_string = lookup(
        &mut test_case,
        &mut fixture_holons,
        &value_type_descriptor_key(
            &CoreValueTypeName::MapStringValueType.as_value_name(),
            &CoreValueTypeName::StringValueType,
        )
        .0,
    )?;

    // Stages a chain of expressions linked through `Next`, last first, and a
    // Query rooted at its head.
    let saved_query = |test_case: &mut DancesTestCase,
                       fixture_holons: &mut FixtureHolons,
                       key: &str,
                       chain: Vec<TestReference>|
     -> Result<(), HolonError> {
        let mut successor: Option<TestReference> = None;
        for expression in chain.into_iter().rev() {
            successor = Some(match successor {
                Some(next) => relate(test_case, fixture_holons, expression, "Next", vec![next])?,
                None => expression,
            });
        }
        let query = stage(
            test_case,
            fixture_holons,
            key,
            instance_properties("QueryName", key),
            &query_t,
            "Query",
        )?;
        relate(
            test_case,
            fixture_holons,
            query,
            "RootExpression",
            successor.into_iter().collect(),
        )?;
        Ok(())
    };
    let saved_expression = |test_case: &mut DancesTestCase,
                            fixture_holons: &mut FixtureHolons,
                            key: &str,
                            properties: PropertyMap,
                            descriptor: &TestReference| {
        stage(test_case, fixture_holons, key, properties, descriptor, key)
    };
    // Stages the selector of the owner keyed `owner_key` and relates it; the
    // selector is committed with its owner.
    let with_selector = |test_case: &mut DancesTestCase,
                         fixture_holons: &mut FixtureHolons,
                         owner: TestReference,
                         owner_key: &str,
                         property: &str,
                         variable: Option<&str>|
     -> Result<TestReference, HolonError> {
        let mut properties = instance_properties("PropertyName", property);
        if let Some(variable) = variable {
            properties.extend(instance_properties("SourceBindingName", variable));
        }
        let key = format!("PropertySelector.{owner_key}");
        let selector = stage(test_case, fixture_holons, &key, properties, &selector_t, &key)?;
        relate(test_case, fixture_holons, owner, "Selector", vec![selector])
    };

    // book -> author -> city, ordered by (city, Name) then the record's own Key.
    let bind = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "Bind.QryC2SavedOrder",
        instance_properties("BindingName", "book"),
        &bind_t,
    )?;
    let to_author = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "ExtendBindings.QryC2SavedOrderAuthor",
        extend_properties(Some("book"), BOOK_TO_PERSON_RELATIONSHIP, "author"),
        &extend_t,
    )?;
    let to_city = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "ExtendBindings.QryC2SavedOrderCity",
        extend_properties(Some("author"), PERSON_TO_CITY_RELATIONSHIP, "city"),
        &extend_t,
    )?;
    // Commit validation requires SortDirection and NullPlacement to be present;
    // their descriptor defaults apply only at evaluation.
    let city_name = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "OrderBySpec.QryC2SavedCityName",
        spec_arguments(),
        &spec_t,
    )?;
    let city_name = with_selector(
        &mut test_case,
        &mut fixture_holons,
        city_name,
        "OrderBySpec.QryC2SavedCityName",
        "Name",
        Some("city"),
    )?;
    let record_key = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "OrderBySpec.QryC2SavedRecordKey",
        spec_arguments(),
        &spec_t,
    )?;
    let record_key = with_selector(
        &mut test_case,
        &mut fixture_holons,
        record_key,
        "OrderBySpec.QryC2SavedRecordKey",
        "Key",
        None,
    )?;
    let order_by = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "OrderBy.QryC2Saved",
        PropertyMap::new(),
        &order_by_t,
    )?;
    let order_by = relate(
        &mut test_case,
        &mut fixture_holons,
        order_by,
        "OrderBySpecs",
        vec![city_name, record_key],
    )?;
    saved_query(
        &mut test_case,
        &mut fixture_holons,
        SAVED_ORDER_QUERY_KEY,
        vec![bind, to_author, to_city, order_by],
    )?;

    // book -> author, filtered by (author, Name) Equals "Bob".
    let bind = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "Bind.QryC2SavedFilter",
        instance_properties("BindingName", "book"),
        &bind_t,
    )?;
    let to_author = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "ExtendBindings.QryC2SavedFilterAuthor",
        extend_properties(Some("book"), BOOK_TO_PERSON_RELATIONSHIP, "author"),
        &extend_t,
    )?;
    let mut operand = PropertyMap::new();
    operand.insert("OperandValue".to_property_name(), MapString("Bob".to_string()).to_base_value());
    let operand = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "LiteralOperand.QryC2SavedBob",
        operand,
        &literal_t,
    )?;
    let operand =
        relate(&mut test_case, &mut fixture_holons, operand, "ValueType", vec![map_string])?;
    let leaf = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "ComparisonPredicate.QryC2SavedBob",
        PropertyMap::new(),
        &comparison_t,
    )?;
    let leaf = with_selector(
        &mut test_case,
        &mut fixture_holons,
        leaf,
        "ComparisonPredicate.QryC2SavedBob",
        "Name",
        Some("author"),
    )?;
    let leaf = relate(&mut test_case, &mut fixture_holons, leaf, "Operator", vec![equals])?;
    let leaf = relate(&mut test_case, &mut fixture_holons, leaf, "Operands", vec![operand])?;
    let filter = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "Filter.QryC2SavedBob",
        PropertyMap::new(),
        &filter_t,
    )?;
    let filter = relate(&mut test_case, &mut fixture_holons, filter, "Predicate", vec![leaf])?;
    saved_query(
        &mut test_case,
        &mut fixture_holons,
        SAVED_FILTER_QUERY_KEY,
        vec![bind, to_author, filter],
    )?;

    // The optional shared declaration lets this commit; execution still refuses it.
    let bind = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "Bind.QryC2SavedMissingSource",
        instance_properties("BindingName", "book"),
        &bind_t,
    )?;
    let sourceless = saved_expression(
        &mut test_case,
        &mut fixture_holons,
        "ExtendBindings.QryC2SavedMissingSource",
        extend_properties(None, BOOK_TO_PERSON_RELATIONSHIP, "author"),
        &extend_t,
    )?;
    saved_query(
        &mut test_case,
        &mut fixture_holons,
        SAVED_MISSING_SOURCE_QUERY_KEY,
        vec![bind, sourceless],
    )?;

    test_case.add_commit_step(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        None,
        Some("Commit the QRY-C2 data and saved definitions".to_string()),
    )?;

    // --- Author transient definitions and execute them in a fresh transaction ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for QRY-C2 query execution".to_string()),
    )?;
    let saved = |test_case: &mut DancesTestCase, fixture_holons: &mut FixtureHolons, key: &str| {
        lookup_by_key(test_case, &fixture_context, fixture_holons, key)
    };
    let book_a = saved(&mut test_case, &mut fixture_holons, BOOK_A_KEY)?;
    let book_b = saved(&mut test_case, &mut fixture_holons, BOOK_B_KEY)?;
    let alice = saved(&mut test_case, &mut fixture_holons, PERSON_ALICE_KEY)?;
    let bob = saved(&mut test_case, &mut fixture_holons, PERSON_BOB_KEY)?;
    let paris = saved(&mut test_case, &mut fixture_holons, CITY_PARIS_KEY)?;
    let rome = saved(&mut test_case, &mut fixture_holons, CITY_ROME_KEY)?;
    let saved_order_query = saved(&mut test_case, &mut fixture_holons, SAVED_ORDER_QUERY_KEY)?;
    let saved_filter_query = saved(&mut test_case, &mut fixture_holons, SAVED_FILTER_QUERY_KEY)?;
    let saved_missing_source_query =
        saved(&mut test_case, &mut fixture_holons, SAVED_MISSING_SOURCE_QUERY_KEY)?;
    let bind_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::Bind))?;
    let extend_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::ExtendBindings))?;

    let types = PredicateTypes::look_up(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut authoring = query_authoring(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut author =
        PredicateAuthoring { authoring: &mut authoring, types: &types, prefix: "QryC2" };

    // Each expression is its own transient holon, keyed by `label`.
    let bind = |author: &mut PredicateAuthoring, label: &str| {
        author.authoring.described(
            &format!("Bind.QryC2{label}"),
            instance_properties("BindingName", "book"),
            bind_type.clone(),
        )
    };
    let extend = |author: &mut PredicateAuthoring,
                  label: &str,
                  (source, relationship, target): (&str, &str, &str)| {
        author.authoring.described(
            &format!("ExtendBindings.QryC2{label}"),
            extend_properties(Some(source), relationship, target),
            extend_type.clone(),
        )
    };
    // `Bind(book) -> ExtendBindings(book, AuthoredBy, author) ->
    // ExtendBindings(author, LivesIn, city) -> then`, as a Query.
    let cities_then = |author: &mut PredicateAuthoring,
                       label: &str,
                       then: TestReference|
     -> Result<TestReference, HolonError> {
        let to_city = extend(
            author,
            &format!("{label}City"),
            ("author", PERSON_TO_CITY_RELATIONSHIP, "city"),
        )?;
        let to_city = author.authoring.next(to_city, then)?;
        let to_author = extend(
            author,
            &format!("{label}Author"),
            ("book", BOOK_TO_PERSON_RELATIONSHIP, "author"),
        )?;
        let to_author = author.authoring.next(to_author, to_city)?;
        let root = bind(author, label)?;
        let root = author.authoring.next(root, to_author)?;
        author.query(label, root)
    };
    // `Bind(book) -> then`, as a Query.
    let book_then = |author: &mut PredicateAuthoring,
                     label: &str,
                     then: TestReference|
     -> Result<TestReference, HolonError> {
        let root = bind(author, label)?;
        let root = author.authoring.next(root, then)?;
        author.query(label, root)
    };
    let name_is = |author: &mut PredicateAuthoring, label: &str, variable: &str, name: &str| {
        let (equals, map_string) = (types.equals.clone(), types.map_string.clone());
        author.qualified_compare(
            label,
            variable,
            "Name",
            &equals,
            &map_string,
            MapString(name.to_string()).to_base_value(),
        )
    };

    // Filter (author, Name) Equals "Bob".
    let bob_leaf = name_is(&mut author, "Bob", "author", "Bob")?;
    let bob_filter = author.filter("Bob", bob_leaf)?;
    let bob_query = cities_then(&mut author, "Bob", bob_filter)?;

    // OrderBy (city, Name).
    let city_spec =
        author.authoring.qualified_spec("OrderBySpec.QryC2CityName", "city", "Name", None)?;
    let city_order = author.authoring.order_by("OrderBy.QryC2City", vec![city_spec])?;
    let city_order_query = cities_then(&mut author, "CityOrder", city_order)?;

    // (city = Paris) OR ((book Title ends with B) AND NOT (author = Alice)) OR
    // (record Key contains "x").
    let paris_leaf = name_is(&mut author, "Paris", "city", "Paris")?;
    let (ends_with, map_string) = (types.ends_with.clone(), types.map_string.clone());
    let title_b = author.qualified_compare(
        "TitleB",
        "book",
        "Title",
        &ends_with,
        &map_string,
        MapString("B".to_string()).to_base_value(),
    )?;
    let alice_leaf = name_is(&mut author, "Alice", "author", "Alice")?;
    let not_alice = author.not("NotAlice", vec![alice_leaf])?;
    let b_not_alice = author.all_of("BNotAlice", vec![title_b, not_alice])?;
    let record_key = author.contains("RecordKey", "Key", "x")?;
    let mixed = author.any_of("Mixed", vec![paris_leaf, b_not_alice, record_key])?;
    let mixed_filter = author.filter("Mixed", mixed)?;
    let mixed_query = cities_then(&mut author, "Mixed", mixed_filter)?;

    // OrderBy [(author, Name) Descending, (city, Name), Key].
    let author_desc = author.authoring.qualified_spec(
        "OrderBySpec.QryC2AuthorDesc",
        "author",
        "Name",
        Some("Descending"),
    )?;
    let city_asc =
        author.authoring.qualified_spec("OrderBySpec.QryC2MixedCity", "city", "Name", None)?;
    let key_spec = author.authoring.spec(
        "OrderBySpec.QryC2MixedKey",
        Some(MapString("Key".to_string()).to_base_value()),
        None,
        None,
    )?;
    let mixed_order =
        author.authoring.order_by("OrderBy.QryC2Mixed", vec![author_desc, city_asc, key_spec])?;
    let mixed_order_query = cities_then(&mut author, "MixedOrder", mixed_order)?;

    // Failures.
    let root_title = author.qualified_compare(
        "RootTitle",
        "book",
        "Title",
        &ends_with,
        &map_string,
        MapString("A".to_string()).to_base_value(),
    )?;
    let root_filter = author.filter("Root", root_title)?;
    let root_filter_query = author.query("RootFilter", root_filter)?;
    let root_spec =
        author.authoring.qualified_spec("OrderBySpec.QryC2Root", "book", "Title", None)?;
    let root_order = author.authoring.order_by("OrderBy.QryC2Root", vec![root_spec])?;
    let root_order_query = author.query("RootOrder", root_order)?;

    let target_leaf = name_is(&mut author, "TargetLocal", "book", "x")?;
    let target_local =
        extend(&mut author, "TargetLocal", ("book", BOOK_TO_PERSON_RELATIONSHIP, "author"))?;
    let target_local = author.relate(
        target_local,
        QueryRelationshipTypeName::ExpansionPredicate,
        vec![target_leaf],
    )?;
    let target_local_query = book_then(&mut author, "TargetLocal", target_local)?;

    let after_expand_leaf = author.qualified_compare(
        "AfterExpand",
        "book",
        "Title",
        &ends_with,
        &map_string,
        MapString("A".to_string()).to_base_value(),
    )?;
    let after_expand_filter = author.filter("AfterExpand", after_expand_leaf)?;
    let bound_holons = author.authoring.expand(
        "Expand.QryC2BoundHolon",
        &QueryRelationshipTypeName::BoundHolon.as_relationship_name().to_string(),
    )?;
    let bound_holons = author.authoring.next(bound_holons, after_expand_filter)?;
    let entries = author.authoring.expand(
        "Expand.QryC2Bindings",
        &QueryRelationshipTypeName::Bindings.as_relationship_name().to_string(),
    )?;
    let entries = author.authoring.next(entries, bound_holons)?;
    let after_expand_query = book_then(&mut author, "AfterExpand", entries)?;

    let unknown_leaf = name_is(&mut author, "Unknown", "author", "Bob")?;
    let unknown_filter = author.filter("Unknown", unknown_leaf)?;
    let unknown_query = book_then(&mut author, "Unknown", unknown_filter)?;

    let undeclared_spec =
        author.authoring.qualified_spec("OrderBySpec.QryC2Undeclared", "city", "Title", None)?;
    let undeclared_order =
        author.authoring.order_by("OrderBy.QryC2Undeclared", vec![undeclared_spec])?;
    let undeclared_query = cities_then(&mut author, "Undeclared", undeclared_order)?;

    let variables = |names: &[(&str, &str)]| -> Vec<(String, String)> {
        names.iter().map(|(name, type_name)| (name.to_string(), type_name.to_string())).collect()
    };
    let book_author_city = variables(&[("book", "Book"), ("author", "Person"), ("city", "City")]);
    let book_author = variables(&[("book", "Book"), ("author", "Person")]);
    let rows = |rows: &[&[&TestReference]]| -> Vec<Vec<TestReference>> {
        rows.iter().map(|row| row.iter().map(|holon| (*holon).clone()).collect()).collect()
    };

    for route in [QueryRoute::Direct, QueryRoute::QueryDance] {
        let books = |members: &[&TestReference]| {
            QueryInputSpec::collection("Book", members.iter().map(|book| (*book).clone()).collect())
        };
        let bindings = |variables: &Vec<(String, String)>, records: Vec<Vec<TestReference>>| {
            QueryExpectation::Bindings { variables: variables.clone(), records }
        };

        for (query, input, expected, what) in [
            (
                &bob_query,
                books(&[&book_a, &book_b]),
                bindings(
                    &book_author_city,
                    rows(&[&[&book_a, &bob, &rome], &[&book_b, &bob, &rome]]),
                ),
                "Filter (author, Name) Equals Bob keeps both Bob/Rome records",
            ),
            (
                &bob_query,
                books(&[&book_b, &book_b]),
                bindings(
                    &book_author_city,
                    rows(&[&[&book_b, &bob, &rome], &[&book_b, &bob, &rome]]),
                ),
                "a qualified Filter keeps duplicate record occurrences",
            ),
            (
                &bob_query,
                books(&[]),
                bindings(&book_author_city, Vec::new()),
                "a qualified Filter over empty input keeps the complete schema",
            ),
            (
                &city_order_query,
                books(&[&book_b, &book_a]),
                bindings(
                    &book_author_city,
                    rows(&[
                        &[&book_a, &alice, &paris],
                        &[&book_b, &bob, &rome],
                        &[&book_a, &bob, &rome],
                    ]),
                ),
                "OrderBy (city, Name) moves Paris first and keeps the Rome tie in input order",
            ),
            (
                &mixed_query,
                books(&[&book_a, &book_b]),
                bindings(
                    &book_author_city,
                    rows(&[&[&book_a, &alice, &paris], &[&book_b, &bob, &rome]]),
                ),
                "leaves on three variables compose with an unqualified Key leaf",
            ),
            (
                &mixed_order_query,
                books(&[&book_a, &book_b]),
                bindings(
                    &book_author_city,
                    rows(&[
                        &[&book_a, &bob, &rome],
                        &[&book_b, &bob, &rome],
                        &[&book_a, &alice, &paris],
                    ]),
                ),
                "qualified and unqualified keys order lexicographically with stable ties",
            ),
            (
                &saved_order_query,
                books(&[&book_b, &book_a]),
                bindings(
                    &book_author_city,
                    rows(&[
                        &[&book_a, &alice, &paris],
                        &[&book_b, &bob, &rome],
                        &[&book_a, &bob, &rome],
                    ]),
                ),
                "the committed qualified and unqualified OrderBy specs",
            ),
            (
                &saved_filter_query,
                books(&[&book_a, &book_b]),
                bindings(&book_author, rows(&[&[&book_a, &bob], &[&book_b, &bob]])),
                "the committed qualified Filter",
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

        for (query, input, kind, what) in [
            (
                &root_filter_query,
                books(&[&book_a]),
                HolonErrorKind::InvalidParameter,
                "a root qualified Filter",
            ),
            (
                &root_filter_query,
                QueryInputSpec::collection("BindingRecord", vec![]),
                HolonErrorKind::InvalidParameter,
                "a root qualified Filter over caller-supplied BindingRecord input",
            ),
            (
                &root_order_query,
                books(&[&book_a, &book_b]),
                HolonErrorKind::InvalidParameter,
                "a root qualified OrderBy",
            ),
            (
                &target_local_query,
                books(&[]),
                HolonErrorKind::InvalidParameter,
                "a qualified ExtendBindings target predicate",
            ),
            (
                &after_expand_query,
                books(&[&book_a]),
                HolonErrorKind::InvalidParameter,
                "a qualified Filter after Expand has ended binding scope",
            ),
            (&unknown_query, books(&[]), HolonErrorKind::InvalidParameter, "an unknown variable"),
            (
                &undeclared_query,
                books(&[]),
                HolonErrorKind::DescriptorDeclarationNotFound,
                "a property the variable's declared type lacks",
            ),
            (
                &saved_missing_source_query,
                books(&[&book_a]),
                HolonErrorKind::EmptyField,
                "a committed ExtendBindings with no SourceBindingName",
            ),
        ] {
            test_case.add_execute_query_step(
                query.clone(),
                input,
                route,
                QueryExpectation::Error(kind),
                Some(format!("{what} fails with {kind:?} via {route:?}")),
            )?;
        }
    }

    test_case.finalize(&fixture_context, &fixture_holons)?;

    Ok(test_case)
}

/// The arguments of an ascending, missing-last `OrderBySpec`, every one
/// authored. Its selector is related separately.
fn spec_arguments() -> PropertyMap {
    let mut properties = PropertyMap::new();
    for (name, variant) in [("SortDirection", "Ascending"), ("NullPlacement", "Missing-Last")] {
        properties.insert(
            name.to_property_name(),
            MapEnumValue(MapString(variant.to_string())).to_base_value(),
        );
    }
    properties
}

/// Properties of an `ExtendBindings` definition; `None` omits its source.
fn extend_properties(source: Option<&str>, relationship: &str, target: &str) -> PropertyMap {
    let mut properties = PropertyMap::new();
    for (name, value) in [
        ("SourceBindingName", source),
        ("ExpansionRelationshipName", Some(relationship)),
        ("TargetBindingName", Some(target)),
    ] {
        if let Some(value) = value {
            properties
                .insert(name.to_property_name(), MapString(value.to_string()).to_base_value());
        }
    }
    properties
}
