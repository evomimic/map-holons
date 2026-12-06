pub const TEST_CLIENT_PREFIX: &str = "TEST CLIENT: ";

/// Marker property stamped on the key-only stub snapshot minted by the
/// saved-holon lookup step. Stubs stand in for holons saved outside the
/// fixture's ledger (e.g. by a schema load), so saved-content comparison
/// matches them by key only and never recurses into their graph.
pub const SAVED_LOOKUP_STUB_MARKER: &str = "__saved_lookup_stub__";

// These constants allow consistency between the helper function and its callers
pub const BOOK_KEY: &str =
    "Emerging World: The Evolution of Consciousness and the Future of Humanity";
pub const PERSON_1_KEY: &str = "Roger Briggs";
pub const PERSON_2_KEY: &str = "George Smith";
pub const PUBLISHER_KEY: &str = "Publishing Company";
/// Instance keys reserved for the inverse-schema loader scenario. They must not
/// collide with legacy fixtures that intentionally use the generic Book/Person keys.
pub const BOOK_PERSON_INVERSE_INSTANCE_BOOK_KEY: &str = "Book.InverseSchema.Instance";
pub const BOOK_PERSON_INVERSE_INSTANCE_PERSON_KEY: &str = "Person.InverseSchema.Instance";
pub const STAGE_NEW_VERSION_BOOK_KEY: &str = "Book.StageNewVersion";
pub const STAGE_NEW_VERSION_PERSON_1_KEY: &str = "Person.StageNewVersion.1";
pub const BOOK_TO_PERSON_RELATIONSHIP: &str = "AuthoredBy";
pub const PUBLISHED_BY: &str = "PublishedBy";
pub const EDITOR_FOR: &str = "EditorFor";
pub const ENSURE_DB_EMPTY: &str = "Ensuring DB contains only the CoreSchemaSpace bootstrap graph.";
pub const BOOK_DESCRIPTOR_KEY: &str = "Book.HolonType";
pub const PERSON_DESCRIPTOR_KEY: &str = "Person.HolonType";
pub const CITY_DESCRIPTOR_KEY: &str = "City.HolonType";
pub const PUBLICATION_STATUS_VALUE_TYPE_KEY: &str = "PublicationStatus.MapEnumValueType";
pub const CONTENT_DIGEST_VALUE_TYPE_KEY: &str = "ContentDigestValueType.MapBytesValueType";
pub const SCHEMA_TYPE_KEY: &str = "Schema.HolonType";
pub const HOLON_SPACE_TYPE_KEY: &str = "HolonSpace.HolonType";
pub const TRANSACTION_TYPE_KEY: &str = "Transaction.HolonType";
pub const HOLON_TYPE_KEY: &str = "HolonType.TypeDescriptor";
pub const DELETION_SEMANTIC_KEY: &str = "DeletionSemantic.MapEnumValueType";
pub const DELETION_SEMANTIC_ALLOW_KEY: &str = "DeletionSemantic.MapEnumValueType.Allow";
pub const DELETION_SEMANTIC_BLOCK_KEY: &str = "DeletionSemantic.MapEnumValueType.Block";
pub const DELETION_SEMANTIC_CASCADE_KEY: &str = "DeletionSemantic.MapEnumValueType.Cascade";
pub const OPERATOR_CATEGORY_KEY: &str = "OperatorCategory.MapEnumValueType";
pub const OPERATOR_CATEGORY_EQUALITY_KEY: &str = "OperatorCategory.MapEnumValueType.Equality";
pub const OPERATOR_CATEGORY_ORDERING_KEY: &str = "OperatorCategory.MapEnumValueType.Ordering";
pub const VARIANTS_RELATIONSHIP: &str = "Variants";
pub const CORE_INSTANCE_PROPERTIES_RELATIONSHIP_KEY: &str =
    "(HolonType.TypeDescriptor)-[InstanceProperties]->(PropertyType.TypeDescriptor)";
pub const CORE_INSTANCE_PROPERTY_FOR_RELATIONSHIP_KEY: &str =
    "(PropertyType.TypeDescriptor)-[InstancePropertyFor]->(HolonType.TypeDescriptor)";
pub const CORE_PREDECESSOR_RELATIONSHIP_KEY: &str =
    "(HolonType.TypeDescriptor)-[Predecessor]->(HolonType.TypeDescriptor)";
pub const CORE_HAS_INVERSE_RELATIONSHIP_KEY: &str =
    "(DeclaredRelationshipType.RelationshipType)-[HasInverse]->(InverseRelationshipType.RelationshipType)";
pub const CORE_INVERSE_OF_RELATIONSHIP_KEY: &str =
    "(InverseRelationshipType.RelationshipType)-[InverseOf]->(DeclaredRelationshipType.RelationshipType)";
pub const BOOK_TO_PERSON_RELATIONSHIP_KEY: &str =
    "(Book.HolonType)-[AuthoredBy]->(Person.HolonType)";
pub const PERSON_TO_BOOK_REL_INVERSE: &str = "AuthorOf";
pub const PERSON_TO_BOOK_RELATIONSHIP_INVERSE_KEY: &str =
    "(Person.HolonType)-[AuthorOf]->(Book.HolonType)";
pub const PERSON_TO_CITY_RELATIONSHIP: &str = "LivesIn";
pub const PERSON_TO_CITY_RELATIONSHIP_KEY: &str = "(Person.HolonType)-[LivesIn]->(City.HolonType)";
pub const CITY_TO_PERSON_REL_INVERSE: &str = "HomeOf";
pub const CITY_TO_PERSON_RELATIONSHIP_INVERSE_KEY: &str =
    "(City.HolonType)-[HomeOf]->(Person.HolonType)";
