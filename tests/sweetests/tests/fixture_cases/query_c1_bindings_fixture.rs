use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    BOOK_DESCRIPTOR_KEY, BOOK_TO_PERSON_RELATIONSHIP, CITY_DESCRIPTOR_KEY, PERSON_DESCRIPTOR_KEY,
    PERSON_TO_BOOK_REL_INVERSE, PERSON_TO_CITY_RELATIONSHIP,
};
use holons_test::{
    DancesTestCase, ExpectedCommitStatus, FixtureHolons, QueryExpectation, QueryInputSpec,
    QueryRoute, TestCaseInit, TestReference,
};
use type_names::{
    holon_type_descriptor_key, CoreRelationshipTypeName, QueryHolonTypeName,
    QueryRelationshipTypeName,
};

use super::query_f1_filter_fixture::{query_authoring, PredicateAuthoring, PredicateTypes};
use super::query_qry2_seed_expand_fixture::{instance_properties, lookup_by_key, stage_described};

/// People, with the cities they live in: Alice -> [Paris, Lyon], Bob -> [Rome],
/// Carol -> [Lyon].
const PERSON_ALICE_KEY: &str = "QryC1.Person.Alice";
const PERSON_BOB_KEY: &str = "QryC1.Person.Bob";
const PERSON_CAROL_KEY: &str = "QryC1.Person.Carol";
/// (key, Name, Population)
const CITIES: [(&str, &str, i64); 3] = [
    ("QryC1.City.Paris", "Paris", 2_000_000),
    ("QryC1.City.Lyon", "Lyon", 500_000),
    ("QryC1.City.Rome", "Rome", 2_800_000),
];
/// Books and their authors: A -> [Alice, Bob], B -> [Bob], C -> [Carol], D -> none.
const BOOK_A_KEY: &str = "QryC1.Book.A";
const BOOK_B_KEY: &str = "QryC1.Book.B";
const BOOK_C_KEY: &str = "QryC1.Book.C";
const BOOK_D_KEY: &str = "QryC1.Book.D";

/// A committed `Bind(book) -> ExtendBindings(book, AuthoredBy, author)` chain.
const SAVED_BIND_KEY: &str = "Bind.QryC1Saved";
const SAVED_EXTEND_KEY: &str = "ExtendBindings.QryC1Saved";
const SAVED_QUERY_KEY: &str = "Query.QryC1Saved";

/// QRY-C1 (issue #889): binding records, `Bind`, and `ExtendBindings`, on both
/// the direct and QueryDance routes, over committed Book/Person/City data.
///
/// Successes, each a binding collection asserted record by record:
/// - the three-variable example `Bind(book) -> ExtendBindings(book, AuthoredBy,
///   author) -> ExtendBindings(author, LivesIn, city; Population > 1,000,000)`
///   over [A, B, C, D]: {A, Alice, Paris}, {A, Bob, Rome}, {B, Bob, Rome}. Lyon
///   fails the target-local predicate, so Carol's and Alice's Lyon records are
///   dropped, and D has no author;
/// - the committed two-step chain over [A, B, D]: {A, Alice}, {A, Bob}, {B, Bob};
/// - `Limit 1` and `Skip 1` after `author` count record occurrences;
/// - `Distinct` after `author` over [A, A] keeps all four equal-assignment
///   records;
/// - the exact example over [A, B]; over [C] every traversal is filtered out, so
///   the result is empty but still carries the complete schema;
/// - `Skip` over empty input still publishes the schema;
/// - the inverse name `AuthorOf` from Alice: {Alice, A};
/// - `Bind -> Expand(Bindings) -> Expand(BoundHolon)` over [A, B] navigates the
///   fixed record surface back to [A, B], ending binding scope;
/// - unqualified selectors resolve on `BindingRecord`'s effective surface:
///   `Filter(Key contains ...)` is valid, and keyless records have no `Key`, so
///   nothing matches; `OrderBy(Key)` ties every record, so [B, A] keeps its order;
///   `Expand(DescribedBy)` yields each record's descriptor.
///
/// Failures: `Bind` over a binding collection, a root `ExtendBindings`, rebinding,
/// an unknown source variable, an invalid variable name, `ExtendBindings` after
/// `Expand`, a mid-chain failure, and an `OrderBySpec` qualified by
/// `SourceBindingName` are `InvalidParameter`; a relationship the
/// source variable's type lacks, and Filter and OrderBy selectors naming a property
/// `BindingRecord` does not declare, are `DescriptorDeclarationNotFound`. Definition errors fail on empty input.
pub fn query_c1_bindings_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "query_c1_bindings",
        "QRY-C1: Bind and ExtendBindings build binding records over committed data, through the \
         direct and QueryDance routes",
    );

    test_case.add_load_book_person_inverse_test_schema_step(None)?;

    // --- Commit the Book/Person/City data and the saved chain ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for the QRY-C1 data and saved definitions".to_string()),
    )?;
    let lookup = |test_case: &mut DancesTestCase, fixture_holons: &mut FixtureHolons, key: &str| {
        lookup_by_key(test_case, &fixture_context, fixture_holons, key)
    };
    let book_type = lookup(&mut test_case, &mut fixture_holons, BOOK_DESCRIPTOR_KEY)?;
    let person_type = lookup(&mut test_case, &mut fixture_holons, PERSON_DESCRIPTOR_KEY)?;
    let city_type = lookup(&mut test_case, &mut fixture_holons, CITY_DESCRIPTOR_KEY)?;
    let query_key = |name: QueryHolonTypeName| holon_type_descriptor_key(&name.as_holon_name()).0;
    let query_type =
        lookup(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::Query))?;
    let bind_type =
        lookup(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::Bind))?;
    let extend_type = lookup(
        &mut test_case,
        &mut fixture_holons,
        &query_key(QueryHolonTypeName::ExtendBindings),
    )?;

    let mut cities = Vec::new();
    for (key, name, population) in CITIES {
        let mut properties = instance_properties("Name", name);
        properties.insert("Population".to_property_name(), MapInteger(population).to_base_value());
        cities.push(stage_described(
            &mut test_case,
            &fixture_context,
            &mut fixture_holons,
            key,
            properties,
            &city_type,
            "City",
        )?);
    }
    let [paris, lyon, rome] = [cities[0].clone(), cities[1].clone(), cities[2].clone()];

    let mut people = Vec::new();
    for (key, name, homes) in [
        (PERSON_ALICE_KEY, "Alice", vec![paris, lyon.clone()]),
        (PERSON_BOB_KEY, "Bob", vec![rome]),
        (PERSON_CAROL_KEY, "Carol", vec![lyon]),
    ] {
        let person = stage_described(
            &mut test_case,
            &fixture_context,
            &mut fixture_holons,
            key,
            instance_properties("Name", name),
            &person_type,
            "Person",
        )?;
        people.push(test_case.add_add_related_holons_step(
            &mut fixture_holons,
            person,
            RelationshipName(MapString(PERSON_TO_CITY_RELATIONSHIP.to_string())),
            homes,
            None,
            Some(format!("{key} --LivesIn--> its cities")),
        )?);
    }
    let [alice, bob, carol] = [people[0].clone(), people[1].clone(), people[2].clone()];

    for (key, authors) in [
        (BOOK_A_KEY, vec![alice, bob.clone()]),
        (BOOK_B_KEY, vec![bob]),
        (BOOK_C_KEY, vec![carol]),
        (BOOK_D_KEY, vec![]),
    ] {
        let book = stage_described(
            &mut test_case,
            &fixture_context,
            &mut fixture_holons,
            key,
            instance_properties("Title", key),
            &book_type,
            "Book",
        )?;
        if !authors.is_empty() {
            test_case.add_add_related_holons_step(
                &mut fixture_holons,
                book,
                RelationshipName(MapString(BOOK_TO_PERSON_RELATIONSHIP.to_string())),
                authors,
                None,
                Some(format!("{key} --AuthoredBy--> its authors")),
            )?;
        }
    }

    let saved_extend = stage_described(
        &mut test_case,
        &fixture_context,
        &mut fixture_holons,
        SAVED_EXTEND_KEY,
        extend_properties("book", BOOK_TO_PERSON_RELATIONSHIP, "author"),
        &extend_type,
        "ExtendBindings",
    )?;
    let saved_bind = stage_described(
        &mut test_case,
        &fixture_context,
        &mut fixture_holons,
        SAVED_BIND_KEY,
        instance_properties("BindingName", "book"),
        &bind_type,
        "Bind",
    )?;
    let saved_bind = test_case.add_add_related_holons_step(
        &mut fixture_holons,
        saved_bind,
        QueryRelationshipTypeName::Next.as_relationship_name(),
        vec![saved_extend],
        None,
        Some("Relate Bind(book) --Next--> ExtendBindings(book, AuthoredBy, author)".to_string()),
    )?;
    let saved_query = stage_described(
        &mut test_case,
        &fixture_context,
        &mut fixture_holons,
        SAVED_QUERY_KEY,
        instance_properties("QueryName", "QRY-C1 saved binding chain"),
        &query_type,
        "Query",
    )?;
    test_case.add_add_related_holons_step(
        &mut fixture_holons,
        saved_query,
        QueryRelationshipTypeName::RootExpression.as_relationship_name(),
        vec![saved_bind],
        None,
        Some(format!("Relate {SAVED_QUERY_KEY} --RootExpression--> Bind")),
    )?;

    test_case.add_commit_step(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        None,
        Some("Commit the QRY-C1 data and saved binding chain".to_string()),
    )?;

    // --- Author transient definitions and execute them in a fresh transaction ---
    test_case.add_begin_transaction_step(
        None,
        Some("Begin transaction for QRY-C1 query execution".to_string()),
    )?;
    let saved = |test_case: &mut DancesTestCase, fixture_holons: &mut FixtureHolons, key: &str| {
        lookup_by_key(test_case, &fixture_context, fixture_holons, key)
    };
    let book_a = saved(&mut test_case, &mut fixture_holons, BOOK_A_KEY)?;
    let book_b = saved(&mut test_case, &mut fixture_holons, BOOK_B_KEY)?;
    let book_c = saved(&mut test_case, &mut fixture_holons, BOOK_C_KEY)?;
    let book_d = saved(&mut test_case, &mut fixture_holons, BOOK_D_KEY)?;
    let alice = saved(&mut test_case, &mut fixture_holons, PERSON_ALICE_KEY)?;
    let bob = saved(&mut test_case, &mut fixture_holons, PERSON_BOB_KEY)?;
    let paris = saved(&mut test_case, &mut fixture_holons, CITIES[0].0)?;
    let rome = saved(&mut test_case, &mut fixture_holons, CITIES[2].0)?;
    let saved_query = saved(&mut test_case, &mut fixture_holons, SAVED_QUERY_KEY)?;
    let bind_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::Bind))?;
    let extend_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::ExtendBindings))?;
    let record_type =
        saved(&mut test_case, &mut fixture_holons, &query_key(QueryHolonTypeName::BindingRecord))?;

    let types = PredicateTypes::look_up(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut authoring = query_authoring(&mut test_case, &fixture_context, &mut fixture_holons)?;
    let mut author =
        PredicateAuthoring { authoring: &mut authoring, types: &types, prefix: "QryC1" };

    // Each correlated expression is its own transient holon, keyed by `label`.
    let bind = |author: &mut PredicateAuthoring, label: &str, name: &str| {
        author.authoring.described(
            &format!("Bind.QryC1{label}"),
            instance_properties("BindingName", name),
            bind_type.clone(),
        )
    };
    let extend = |author: &mut PredicateAuthoring,
                  label: &str,
                  (source, relationship, target): (&str, &str, &str)| {
        author.authoring.described(
            &format!("ExtendBindings.QryC1{label}"),
            extend_properties(source, relationship, target),
            extend_type.clone(),
        )
    };
    let book_author = ("book", BOOK_TO_PERSON_RELATIONSHIP, "author");

    // The three-variable example.
    let populous = author.compare(
        "Populous",
        "Population",
        &types.greater_than,
        &types.map_integer,
        MapInteger(1_000_000).to_base_value(),
    )?;
    let to_city =
        extend(&mut author, "ExampleCity", ("author", PERSON_TO_CITY_RELATIONSHIP, "city"))?;
    let to_city =
        author.relate(to_city, QueryRelationshipTypeName::ExpansionPredicate, vec![populous])?;
    let to_author = extend(&mut author, "ExampleAuthor", book_author)?;
    let to_author = author.authoring.next(to_author, to_city)?;
    let example = bind(&mut author, "Example", "book")?;
    let example = author.authoring.next(example, to_author)?;
    let example_query = author.query("Example", example)?;

    // `book_author` followed by `then`.
    let author_then = |author: &mut PredicateAuthoring,
                       label: &str,
                       then: TestReference|
     -> Result<TestReference, HolonError> {
        let to_author = extend(author, label, book_author)?;
        let to_author = author.authoring.next(to_author, then)?;
        let root = bind(author, label, "book")?;
        let root = author.authoring.next(root, to_author)?;
        author.query(label, root)
    };
    let limit = author.authoring.limit("Limit.QryC1AfterAuthor", Some(1))?;
    let limit_query = author_then(&mut author, "Limit", limit)?;
    let skip = author.authoring.skip("Skip.QryC1AfterAuthor", Some(1))?;
    let skip_query = author_then(&mut author, "Skip", skip)?;
    let distinct = author.authoring.distinct("Distinct.QryC1AfterAuthor")?;
    let distinct_query = author_then(&mut author, "Distinct", distinct)?;

    let to_books = extend(&mut author, "Inverse", ("person", PERSON_TO_BOOK_REL_INVERSE, "book"))?;
    let inverse = bind(&mut author, "Inverse", "person")?;
    let inverse = author.authoring.next(inverse, to_books)?;
    let inverse_query = author.query("Inverse", inverse)?;

    let bound_holons = author.authoring.expand(
        "Expand.QryC1BoundHolon",
        &QueryRelationshipTypeName::BoundHolon.as_relationship_name().to_string(),
    )?;
    let entries = author.authoring.expand(
        "Expand.QryC1Bindings",
        &QueryRelationshipTypeName::Bindings.as_relationship_name().to_string(),
    )?;
    let entries = author.authoring.next(entries, bound_holons)?;
    let surface = bind(&mut author, "Surface", "book")?;
    let surface = author.authoring.next(surface, entries)?;
    let surface_query = author.query("Surface", surface)?;

    // Failures.
    let rebind = bind(&mut author, "RootRebind", "again")?;
    let bind_over_records_query = author.query("BindOverRecords", rebind)?;
    let root_extend = extend(&mut author, "Root", book_author)?;
    let root_extend_query = author.query("RootExtend", root_extend)?;

    let bound_then = |author: &mut PredicateAuthoring,
                      label: &str,
                      then: TestReference|
     -> Result<TestReference, HolonError> {
        let root = bind(author, label, "book")?;
        let root = author.authoring.next(root, then)?;
        author.query(label, root)
    };
    // BindingRecord's effective surface, inherited from HolonType.
    let record_key = author.contains("RecordKey", "Key", "QryC1")?;
    let record_key_filter = author.filter("RecordKey", record_key)?;
    let record_key_query = bound_then(&mut author, "RecordKey", record_key_filter)?;
    let described_by = author.authoring.expand(
        "Expand.QryC1RecordDescribedBy",
        &CoreRelationshipTypeName::DescribedBy.as_relationship_name().to_string(),
    )?;
    let described_by_query = bound_then(&mut author, "RecordDescribedBy", described_by)?;

    let mut failing = Vec::new();
    for (label, names) in [
        ("Rebind", ("book", BOOK_TO_PERSON_RELATIONSHIP, "book")),
        ("UnknownSource", ("writer", BOOK_TO_PERSON_RELATIONSHIP, "author")),
        ("InvalidName", ("book", BOOK_TO_PERSON_RELATIONSHIP, "the author")),
        ("Undeclared", ("book", PERSON_TO_CITY_RELATIONSHIP, "city")),
    ] {
        let then = extend(&mut author, label, names)?;
        failing.push(bound_then(&mut author, label, then)?);
    }
    let [rebind_query, unknown_source_query, invalid_name_query, undeclared_query] =
        <[TestReference; 4]>::try_from(failing).expect("one query per failing extension");

    let title = author.contains("RecordTitle", "Title", "x")?;
    let record_filter = author.filter("RecordTitle", title)?;
    let unqualified_query = bound_then(&mut author, "Unqualified", record_filter)?;
    let title_spec = author.authoring.spec(
        "OrderBySpec.QryC1RecordTitle",
        Some(MapString("Title".to_string()).to_base_value()),
        None,
        None,
    )?;
    let record_order = author.authoring.order_by("OrderBy.QryC1RecordTitle", vec![title_spec])?;
    let unqualified_order_query = bound_then(&mut author, "UnqualifiedOrder", record_order)?;

    // Ordering by the inherited `Key`: unqualified it is valid, and keyless records
    // all tie, so input order holds. Qualified by `book`, it must be refused, not
    // answered as the unqualified sort.
    let key_spec = author.authoring.spec(
        "OrderBySpec.QryC1RecordKey",
        Some(MapString("Key".to_string()).to_base_value()),
        None,
        None,
    )?;
    let key_order = author.authoring.order_by("OrderBy.QryC1RecordKey", vec![key_spec])?;
    let key_order_query = bound_then(&mut author, "RecordKeyOrder", key_order)?;
    let mut qualified_key = instance_properties("PropertyName", "Key");
    qualified_key.extend(instance_properties("SourceBindingName", "book"));
    let spec_type = author.authoring.spec_type.clone();
    let qualified_spec =
        author.authoring.described("OrderBySpec.QryC1QualifiedKey", qualified_key, spec_type)?;
    let qualified_order =
        author.authoring.order_by("OrderBy.QryC1QualifiedKey", vec![qualified_spec])?;
    let qualified_order_query = bound_then(&mut author, "QualifiedOrder", qualified_order)?;

    let nobody =
        extend(&mut author, "MidChainNobody", ("nobody", PERSON_TO_CITY_RELATIONSHIP, "city"))?;
    let mid_chain_query = author_then(&mut author, "MidChain", nobody)?;

    let after_expand =
        extend(&mut author, "AfterExpand", ("author", PERSON_TO_CITY_RELATIONSHIP, "city"))?;
    let expand_first =
        author.authoring.expand("Expand.QryC1AfterExpand", BOOK_TO_PERSON_RELATIONSHIP)?;
    let expand_first = author.authoring.next(expand_first, after_expand)?;
    let after_expand_query = author.query("AfterExpand", expand_first)?;

    let variables = |names: &[(&str, &str)]| -> Vec<(String, String)> {
        names.iter().map(|(name, type_name)| (name.to_string(), type_name.to_string())).collect()
    };
    let book_author_city = variables(&[("book", "Book"), ("author", "Person"), ("city", "City")]);
    let book_author_vars = variables(&[("book", "Book"), ("author", "Person")]);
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
                &example_query,
                books(&[&book_a, &book_b, &book_c, &book_d]),
                bindings(
                    &book_author_city,
                    rows(&[
                        &[&book_a, &alice, &paris],
                        &[&book_a, &bob, &rome],
                        &[&book_b, &bob, &rome],
                    ]),
                ),
                "book -> author -> city with Population > 1,000,000, dropping Lyon and D",
            ),
            (
                &example_query,
                books(&[&book_a, &book_b]),
                bindings(
                    &book_author_city,
                    rows(&[
                        &[&book_a, &alice, &paris],
                        &[&book_a, &bob, &rome],
                        &[&book_b, &bob, &rome],
                    ]),
                ),
                "the exact three-record example over [A, B]",
            ),
            (
                &example_query,
                books(&[&book_c]),
                bindings(&book_author_city, Vec::new()),
                "an all-filtered traversal is empty with a complete schema",
            ),
            (
                &skip_query,
                books(&[]),
                bindings(&book_author_vars, Vec::new()),
                "Skip over empty input keeps the binding schema",
            ),
            (
                &saved_query,
                books(&[&book_a, &book_b, &book_d]),
                bindings(
                    &book_author_vars,
                    rows(&[&[&book_a, &alice], &[&book_a, &bob], &[&book_b, &bob]]),
                ),
                "the committed Bind -> ExtendBindings chain",
            ),
            (
                &limit_query,
                books(&[&book_a, &book_b]),
                bindings(&book_author_vars, rows(&[&[&book_a, &alice]])),
                "Limit 1 after author counts records",
            ),
            (
                &skip_query,
                books(&[&book_a, &book_b]),
                bindings(&book_author_vars, rows(&[&[&book_a, &bob], &[&book_b, &bob]])),
                "Skip 1 after author counts records",
            ),
            (
                &distinct_query,
                books(&[&book_a, &book_a]),
                bindings(
                    &book_author_vars,
                    rows(&[
                        &[&book_a, &alice],
                        &[&book_a, &bob],
                        &[&book_a, &alice],
                        &[&book_a, &bob],
                    ]),
                ),
                "Distinct keeps equal-assignment records",
            ),
            (
                &inverse_query,
                QueryInputSpec::collection("Person", vec![alice.clone()]),
                bindings(
                    &variables(&[("person", "Person"), ("book", "Book")]),
                    rows(&[&[&alice, &book_a]]),
                ),
                "the inverse name AuthorOf",
            ),
            (
                &surface_query,
                books(&[&book_a, &book_b]),
                QueryExpectation::Members(vec![book_a.clone(), book_b.clone()]),
                "Expand over the fixed BindingRecord and BindingEntry surface",
            ),
            (
                &record_key_query,
                books(&[&book_a, &book_b]),
                bindings(&variables(&[("book", "Book")]), Vec::new()),
                "an inherited Key selector on keyless binding records matches nothing",
            ),
            (
                &key_order_query,
                books(&[&book_b, &book_a]),
                bindings(&variables(&[("book", "Book")]), rows(&[&[&book_b], &[&book_a]])),
                "an unqualified Key order on keyless binding records keeps input order",
            ),
            (
                &described_by_query,
                books(&[&book_a, &book_b]),
                QueryExpectation::Members(vec![record_type.clone(), record_type.clone()]),
                "Expand(DescribedBy) over binding records yields their descriptor",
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
                &bind_over_records_query,
                QueryInputSpec::collection("BindingRecord", vec![]),
                HolonErrorKind::InvalidParameter,
                "Bind over a binding collection",
            ),
            (
                &root_extend_query,
                books(&[&book_a]),
                HolonErrorKind::InvalidParameter,
                "a root ExtendBindings",
            ),
            (&rebind_query, books(&[]), HolonErrorKind::InvalidParameter, "rebinding book"),
            (
                &unknown_source_query,
                books(&[]),
                HolonErrorKind::InvalidParameter,
                "an unknown source variable",
            ),
            (
                &invalid_name_query,
                books(&[]),
                HolonErrorKind::InvalidParameter,
                "a variable name with whitespace",
            ),
            (
                &undeclared_query,
                books(&[]),
                HolonErrorKind::DescriptorDeclarationNotFound,
                "a relationship the source variable's type lacks",
            ),
            (
                &unqualified_query,
                books(&[]),
                HolonErrorKind::DescriptorDeclarationNotFound,
                "a Filter selector naming a property BindingRecord lacks",
            ),
            (
                &unqualified_order_query,
                books(&[]),
                HolonErrorKind::DescriptorDeclarationNotFound,
                "an OrderBy selector naming a property BindingRecord lacks",
            ),
            (
                &qualified_order_query,
                books(&[&book_a, &book_b]),
                HolonErrorKind::InvalidParameter,
                "a variable-qualified OrderBy spec",
            ),
            (
                &qualified_order_query,
                books(&[]),
                HolonErrorKind::InvalidParameter,
                "a variable-qualified OrderBy spec over empty input",
            ),
            (
                &mid_chain_query,
                books(&[&book_a]),
                HolonErrorKind::InvalidParameter,
                "a failing ExtendBindings after a completed one",
            ),
            (
                &after_expand_query,
                books(&[&book_a]),
                HolonErrorKind::InvalidParameter,
                "ExtendBindings after Expand, where binding scope has ended",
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
