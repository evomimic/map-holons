# Governing EHD relationship regression

Updated on December 9, 2026.

## Evidence boundary

The focused conductor test uses real Core Schema bootstrap, guest descriptor
preparation, registry transport, and host command execution. It checks the
client-visible relationship surface rather than inspecting substrate records.

The regression subjects are:

- `(RelationshipType.TypeDescriptor)-[SourceType]->(HolonType.TypeDescriptor)`
- `(ActionSalienceOverride.HolonType)-[OverrideOfUsage]->(VisualizerUsage.HolonType)`

The second subject matches the descriptor reported in Space Navigator. The
test checks SourceType and TargetType availability, typed reads, and exact
endpoint identities. It also checks reuse of the existing governing EHD and
retirement and reacquisition after Session reset. It does not merge the inspected
descriptor's own ancestry into its governing instance schema.

## Regression evidence

At baseline `7da268d6`, the production-constructor unit regression returned an
empty singular availability list instead of SourceType and TargetType. An
enumeration-only correction still failed the conductor regression: typed
SourceType navigation returned `DescriptorDeclarationNotFound`.

Enumeration and typed reads use the inspected holon's existing governing EHD.
For a descriptor T, `T.effective_descriptor()` follows DescribedBy to acquire
EHD(D(T)); acquiring EHD(T) instead describes T's instances. Construction and
Session caching remain the responsibility of the existing descriptor methods.
Instance availability filters prepared relationship metadata by source lifecycle
and cardinality while retaining explicit governing declarations outside the
endpoint-filtered type-navigation partitions. No additional instance view or
instance-view cache is constructed. Query ElementType lookup retains static
collection typing; type-level navigation remains a distinct product.

These checks follow the separate lineage responsibilities in the authoritative
[descriptor specification](https://github.com/memetic-activation-platform/map-dev-docs/blob/main/docs/core/core-runtime/descriptors/descriptors-design-spec.md),
particularly sections 5, 14.3, and the descriptor-source membership-binding
contract. This document records implementation evidence and adds no separate
inheritance rules.

## Consumer audit

The follow-up audit covered production shared-crate, host-command, guest Commit,
validation, DAHN, and navigator-adapter consumers of effective relationship
contracts and navigation. It found and corrected three additional consumers:

- Visualizer default configuration resolves its Usage relationship through the
  full governing instance contract.
- Live Usage initialization uses that same contract lookup.
- Saved-query predicate placement checks use authored declarations, including
  declarations omitted from presentation navigation.

Commit persistence and graph-only assessment use ComputedEffectiveSchema's full
InstanceRelationships lookup. Saved cloning, definitional comparison, validation
assessment, and saved content/policy enumeration already preserve that contract.
Guest membership binding also includes the descriptor source's own SourceOf
indexes along its Extends lineage. No remaining contract-to-navigation
intersection was found in these consumers.

Explicit type-navigation commands retain their narrower product semantics.
Query selectors retain the declared ElementType surface and do not acquire extra
relationships from individual member subtypes. The navigator adapter delegates
availability to Rust and performs no endpoint-specific filtering.

## Validation

- `holons_core --lib`: 870 passed. Includes governing endpoint declarations,
  exclusion of source-ancestry additions, lifecycle filtering for enumeration and
  named lookup, maximum-zero omission, name ambiguity, and mismatched EHD rejection.
- `map_commands_runtime --lib`: 106 passed.
- `npm run build:happ`: passed, including release WASM compilation and packing.
- `npm run fmt:check` and `git diff --check`: passed.
- Focused `effective_descriptor_tests`: 1 passed in 191.16 seconds, including
  real Core bootstrap, both endpoint subjects, governing EHD reuse and retirement,
  and the existing descriptor/session/Commit transport phases.

The conductor command is:

```sh
MAP_SWEET_STARTUP_TIMEOUT_SECS=60 RUST_LOG=warn cargo test \
  --manifest-path tests/sweetests/Cargo.toml \
  --test effective_descriptor_tests -- --nocapture
```

The desktop process was used to reproduce the original omission. No manual
post-fix desktop verification was performed; post-fix runtime evidence comes
from the conductor-backed command test.
