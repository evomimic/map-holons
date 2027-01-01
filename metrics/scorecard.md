# MAP Holons size scorecard

Measured against base commit `abf4abfe7a65116e9c4dd08228d9b39e61649d10`; working-tree content is included.
Inventory SHA-256: `0e2f4967e3daceda03a9a633bbbd48d6f9b68314ea677ced6646986219b2f758`.

## Types by Instance TypeKind

**956 authored type descriptors across 15 schema packages**, plus 69 test-only type descriptors. Counts use unique descriptor identities, including anchors and meta-types. The TypeDescriptor root is included separately because it intentionally has no kind.

| TypeKind / family | Authored types | Test types |
| --- | --- | --- |
| (no Instance TypeKind: root) | 1 | 0 |
| Holon types | 260 | 13 |
| PropertyType.TypeDescriptor | 160 | 37 |
| Relationship types | 405 | 6 |
| Value types | 130 | 13 |

This is a read-only projection of the strictly compiled source graph: a type descriptor has TypeDescriptor in its Extends lineage, and its kind is the nearest self-first ancestor with an explicit local DefinesInstanceTypeKind=true. All descriptors whose lineage includes HolonType.TypeDescriptor are combined into Holon types, including Commands, Dances, Dance Responses, Operators, Visualizers, and meta-types. Declared and inverse relationship types, including their shared RelationshipType root, are combined into Relationship types. All descriptors whose lineage includes ValueType.TypeDescriptor are combined into the single Value types metric, including enums, variants, and arrays. Meta-types follow their own Extends lineage. Ordinary instances, repeated schema headers, and generated imports do not add types. No runtime defaults, validation, or inferred semantic relationships are materialized by this report.

## Types by schema package

| Scope | Schema package | Types |
| --- | --- | --- |
| authored | MAP Agent Spaces Schema-v0.1.4 | 8 |
| authored | MAP Commands Schema-v0.1.4 | 42 |
| authored | MAP Core Schema-v0.0.14 | 261 |
| authored | MAP DAHN Schema-v0.1.5 | 230 |
| authored | MAP Dance Schema-v0.1.4 | 148 |
| authored | MAP Dancer Schema-v0.1.4 | 13 |
| authored | MAP Default Presentation Commons-v0.1.4 | 0 |
| authored | MAP Descriptor Runtime Schema-v0.1.4 | 60 |
| authored | MAP Design Tokens Schema-v0.1.4 | 12 |
| authored | MAP Meta Design System Schema-v0.1.4 | 5 |
| authored | MAP Query Dance Adapter Schema-v0.1.4 | 9 |
| authored | MAP Query Schema-v0.0.6 | 131 |
| authored | MAP Space Navigator Schema-v0.1.4 | 5 |
| authored | MAP Theme Schema-v0.1.4 | 23 |
| authored | MAP Validation Schema-v0.1.4 | 9 |
| tests | BookAuthorInverseSchema | 30 |
| tests | QueryUnimplementedExpressionTestSchema | 1 |
| tests | ValueArrayTestSchema | 11 |
| tests | VisualizerPreferenceTestSchema | 27 |

## Repository inventory

All counts are physical lines, including comments and blank lines. Source includes Rust, TypeScript, JavaScript, HTML/CSS, shell, Python, Kotlin, and Nix. TDL is separate. Text totals also include source, TDL, JSON, documentation, configuration, lockfiles, and data. Binary assets contribute files and bytes, but no lines.

| Category | Files¹ | Source lines | TDL lines | All text lines |
| --- | --- | --- | --- | --- |
| authored | 796 | 116,494 | 19,908 | 136,402 |
| tests | 450 | 130,460 | 1,131 | 139,257 |
| generated | 133 | 8,638 | 0 | 196,416 |
| third_party_patches | 493 | 130,328 | 0 | 142,746 |
| support | 160 | 0 | 0 | 44,861 |

¹ Files use their primary category. Embedded Rust test lines are transferred to tests; 195 mixed files retain their authored file ownership. Third-party patches show the full checked-in trees, including upstream tests and generated material; these totals do not measure the size of MAP’s changes to those trees.

## Source code excluding comments and blanks

Measured with cloc 2.06. Physical lines remain above; the dashboard uses code lines below. Mixed code/comment lines count as code, and Python docstrings follow cloc’s default comment policy. Temporary padding used to separate embedded tests is excluded from blank counts.

| Category | Code lines | Comment-only lines | Blank lines | Physical source lines |
| --- | --- | --- | --- | --- |
| authored | 93,942 | 13,256 | 9,296 | 116,494 |
| tests | 117,435 | 4,814 | 8,211 | 130,460 |
| generated | 8,082 | 275 | 281 | 8,638 |
| third_party_patches | 103,660 | 13,178 | 13,490 | 130,328 |

## Source lines by subsystem

| Subsystem | Authored | Tests | Generated | Third-party patches |
| --- | --- | --- | --- | --- |
| (root) | 176 | 0 | 0 | 0 |
| happ/crates/holons_guest | 5,887 | 1,340 | 0 | 0 |
| happ/crates/holons_guest_integrity | 620 | 1,429 | 0 | 0 |
| happ/crates/holons_loader | 2,311 | 1,274 | 0 | 0 |
| happ/zomes/coordinator/holons | 134 | 0 | 0 | 0 |
| happ/zomes/coordinator/holons_test_probes | 0 | 460 | 0 | 0 |
| happ/zomes/integrity/holons_integrity | 210 | 739 | 0 | 0 |
| host/conductora | 12,129 | 2,869 | 4,088 | 0 |
| host/crates/dahn_selection | 310 | 1,288 | 0 | 0 |
| host/crates/holochain_receptor | 1,486 | 372 | 0 | 0 |
| host/crates/holons_client | 2,218 | 997 | 0 | 0 |
| host/crates/holons_loader_client | 1,412 | 656 | 0 | 0 |
| host/crates/local_receptors | 139 | 0 | 0 | 0 |
| host/crates/map_commands_contract | 890 | 75 | 0 | 0 |
| host/crates/map_commands_runtime | 3,843 | 4,869 | 0 | 0 |
| host/crates/map_commands_wire | 1,258 | 1,042 | 0 | 0 |
| host/crates/session_receptor | 1,159 | 0 | 0 | 0 |
| host/crates/shared_types | 431 | 0 | 0 | 0 |
| host/crates/welcome | 1,351 | 349 | 0 | 0 |
| host/map-sdk | 6,403 | 4,839 | 0 | 0 |
| host/patches/holochain | 0 | 0 | 0 | 79,573 |
| host/patches/holochain_data | 0 | 0 | 0 | 19,452 |
| host/patches/holochain_state | 0 | 0 | 0 | 18,832 |
| host/patches/kitsune2_transport_iroh | 0 | 0 | 0 | 9,417 |
| host/scripts | 29 | 0 | 0 | 0 |
| host/ui | 11,848 | 10,150 | 2,949 | 0 |
| metrics | 96 | 0 | 0 | 0 |
| patches/portmapper | 0 | 0 | 0 | 3,054 |
| scripts | 1,879 | 1,672 | 0 | 0 |
| shared_crates/holon_dance_builders | 168 | 0 | 0 | 0 |
| shared_crates/holons_boundary | 2,038 | 1,549 | 0 | 0 |
| shared_crates/holons_core | 36,482 | 33,137 | 1,601 | 0 |
| shared_crates/holons_prelude | 96 | 0 | 0 | 0 |
| shared_crates/holons_trust_channel | 705 | 349 | 0 | 0 |
| shared_crates/holons_validation | 6,995 | 13,121 | 0 | 0 |
| shared_crates/json_schema_validate_cli | 36 | 0 | 0 | 0 |
| shared_crates/json_schema_validation | 62 | 96 | 0 | 0 |
| shared_crates/map_schema_semantic | 1,155 | 374 | 0 | 0 |
| shared_crates/pvl_validation | 762 | 911 | 0 | 0 |
| shared_crates/type_system | 5,370 | 2,750 | 0 | 0 |
| tests/sweetests | 0 | 39,059 | 0 | 0 |
| tests/tryorama | 0 | 695 | 0 | 0 |
| tools/happ-artifact-audit | 472 | 51 | 0 | 0 |
| tools/map-schema | 5,340 | 3,948 | 0 | 0 |
| tools/tdl-rustrover-plugin | 594 | 0 | 0 | 0 |

## Supporting TDL declaration inventory

Counts come from strict compilation plus the compiler’s declaration outline. Columns are authored syntax forms, not inferred semantic descriptor classes or runtime Instance TypeKinds. Generic `instance` declarations remain instances even when their explicit type describes a command, dance, constraint, visualizer, or another platform concept. Declared and inverse relationship declarations are counted separately.

| Declaration form | Authored | Tests | Total |
| --- | --- | --- | --- |
| enum | 25 | 1 | 26 |
| holon | 265 | 13 | 278 |
| instance | 507 | 20 | 527 |
| inverseRelationship | 201 | 3 | 204 |
| property | 159 | 37 | 196 |
| relationship | 201 | 3 | 204 |
| value | 22 | 10 | 32 |
| variant | 83 | 2 | 85 |

| Scope | Schema package | Files | enum | holon | instance | inverseRelationship | property | relationship | value | variant | Non-schema total |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| authored | MAP Agent Spaces Schema-v0.1.4 | 1 | 0 | 3 | 1 | 1 | 3 | 1 | 0 | 0 | 9 |
| authored | MAP Commands Schema-v0.1.4 | 1 | 0 | 38 | 0 | 2 | 0 | 2 | 0 | 0 | 42 |
| authored | MAP Core Schema-v0.0.14 | 11 | 12 | 77 | 69 | 35 | 56 | 35 | 15 | 31 | 330 |
| authored | MAP DAHN Schema-v0.1.5 | 1 | 4 | 60 | 84 | 60 | 27 | 60 | 0 | 19 | 314 |
| authored | MAP Dance Schema-v0.1.4 | 1 | 6 | 20 | 2 | 28 | 41 | 28 | 0 | 25 | 150 |
| authored | MAP Dancer Schema-v0.1.4 | 1 | 0 | 4 | 2 | 4 | 1 | 4 | 0 | 0 | 15 |
| authored | MAP Default Presentation Commons-v0.1.4 | 1 | 0 | 0 | 66 | 0 | 0 | 0 | 0 | 0 | 66 |
| authored | MAP Descriptor Runtime Schema-v0.1.4 | 1 | 0 | 10 | 2 | 22 | 6 | 22 | 0 | 0 | 62 |
| authored | MAP Design Tokens Schema-v0.1.4 | 1 | 0 | 1 | 64 | 1 | 2 | 1 | 7 | 0 | 76 |
| authored | MAP Meta Design System Schema-v0.1.4 | 1 | 0 | 1 | 1 | 1 | 2 | 1 | 0 | 0 | 6 |
| authored | MAP Query Dance Adapter Schema-v0.1.4 | 1 | 0 | 3 | 0 | 3 | 0 | 3 | 0 | 0 | 9 |
| authored | MAP Query Schema-v0.0.6 | 1 | 3 | 31 | 1 | 36 | 17 | 36 | 0 | 8 | 132 |
| authored | MAP Space Navigator Schema-v0.1.4 | 1 | 0 | 5 | 15 | 0 | 0 | 0 | 0 | 0 | 20 |
| authored | MAP Theme Schema-v0.1.4 | 4 | 0 | 5 | 200 | 7 | 4 | 7 | 0 | 0 | 223 |
| authored | MAP Validation Schema-v0.1.4 | 1 | 0 | 7 | 0 | 1 | 0 | 1 | 0 | 0 | 9 |
| tests | BookAuthorInverseSchema | 1 | 1 | 4 | 3 | 3 | 12 | 3 | 5 | 2 | 33 |
| tests | QueryUnimplementedExpressionTestSchema | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| tests | ValueArrayTestSchema | 1 | 0 | 1 | 1 | 0 | 6 | 0 | 4 | 0 | 12 |
| tests | VisualizerPreferenceTestSchema | 1 | 0 | 7 | 16 | 0 | 19 | 0 | 1 | 0 | 43 |

| Scope | Unique schema packages | Schema headers | Non-schema declarations |
| --- | --- | --- | --- |
| authored | 15 | 28 | 1,463 |
| tests | 4 | 4 | 89 |

A repeated schema header is a contribution to the same package, not another package. Test-only schemas are reported separately. Generated JSON imports and bundled copies do not add declarations.

## Generic instances by explicit describing type

This table groups only `instance` declarations by their authored `type`. It does not follow inheritance or infer roles from key names.

| Explicit type | Authored instances | Test instances |
| --- | --- | --- |
| ActionBarVisualizer.HolonType | 1 | 0 |
| ActionVisualizer.HolonType | 5 | 0 |
| ArrayRecord.HolonType | 0 | 1 |
| BooleanValidationRule.HolonType | 1 | 0 |
| BytesLengthConstraint.ConstraintType | 0 | 1 |
| BytesValidationRule.HolonType | 1 | 0 |
| Canvas.HolonType | 1 | 0 |
| CanvasVisualizer.HolonType | 2 | 0 |
| CardinalityConstraint.ConstraintType | 5 | 0 |
| ConstraintInstanceRule.KeyRuleType | 1 | 0 |
| DanceImplementation.HolonType | 8 | 0 |
| Dancer.HolonType | 1 | 0 |
| DefaultPropertyMapVisualizer.PropertyMapVisualizerType | 1 | 0 |
| DescribedTypeRule.KeyRuleType | 1 | 0 |
| DesignToken.HolonType | 64 | 0 |
| DiscoveryExplorerVisualizer.HolonType | 2 | 0 |
| EnumValueValidationRule.HolonType | 3 | 0 |
| EnumVariantRule.KeyRuleType | 1 | 0 |
| ExtendedTypeRule.KeyRuleType | 1 | 0 |
| FormatRule.KeyRuleType | 2 | 0 |
| GenericProperty.PropertyVisualizerType | 1 | 0 |
| HolonInspector.NodeVisualizerType | 1 | 0 |
| HolonValidationRule.HolonType | 33 | 0 |
| IntegerValidationRule.HolonType | 1 | 0 |
| LoadHolons.ActionVisualizerType | 1 | 0 |
| LoadHolons.NodeVisualizerType | 1 | 0 |
| MetaDesignSystem.HolonType | 2 | 0 |
| NodeActionsContract.HolonType | 1 | 0 |
| NodePresentationRequest.HolonType | 4 | 0 |
| NoneRule.KeyRuleType | 1 | 0 |
| NumericRangeConstraint.ConstraintType | 0 | 1 |
| OperandSpecification.HolonType | 8 | 0 |
| PathInspector.RootedNavigationVisualizerType | 1 | 0 |
| PositionalStringTemplateSyntaxConstraint.ConstraintType | 1 | 0 |
| PreferenceTestA.PropertyMapVisualizerType | 0 | 1 |
| PreferenceTestB.PropertyMapVisualizerType | 0 | 1 |
| PreferenceTestInitialInspector.NodeVisualizerType | 0 | 1 |
| PreferenceTestRange.PropertyMapVisualizerType | 0 | 1 |
| PreferenceTestRangeVisualizer.HolonType | 0 | 1 |
| PropertyValidationRule.HolonType | 2 | 0 |
| RelationshipPairRule.KeyRuleType | 1 | 0 |
| RelationshipRule.KeyRuleType | 1 | 0 |
| RelationshipValidationRule.HolonType | 8 | 0 |
| SchemaNameRule.KeyRuleType | 1 | 0 |
| SpaceNavigator.HolonType | 1 | 0 |
| StringLengthConstraint.ConstraintType | 1 | 1 |
| StringValidationRule.HolonType | 1 | 0 |
| TableCollectionVisualizer.CollectionVisualizerType | 1 | 0 |
| Theme.HolonType | 4 | 0 |
| ThemeTokenAssignment.HolonType | 256 | 0 |
| TitleBarVisualizer.HolonType | 2 | 0 |
| TypeNameRule.KeyRuleType | 1 | 0 |
| ValueVisualizer.HolonType | 5 | 2 |
| VisualizerImplementation.HolonType | 21 | 0 |
| VisualizerInspector.VisualizerType | 1 | 0 |
| VisualizerOperator.HolonType | 9 | 0 |
| VisualizerSlot.HolonType | 22 | 4 |
| VisualizerSlotDefault.HolonType | 12 | 5 |

## Method and audit

See [README.md](README.md) for counting rules, regeneration, and limitations. [scorecard.json](scorecard.json) contains per-file hashes, classification reasons, embedded-test line ranges, and every TDL declaration with source line and explicit type. This inventory does not establish test pass counts, coverage, feature completion, runtime capacity, or performance.
