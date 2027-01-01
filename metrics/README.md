# MAP Holons size metrics

[dashboard.html](dashboard.html) is the at-a-glance view, [scorecard.md](scorecard.md)
is the detailed inventory, and [scorecard.json](scorecard.json) is the audit record.
All three regenerate together; `dashboard.template.html` supplies the presentation.
These are measurements of repository content, not architectural
specifications. Architectural and behavioral authority remains in `map-dev-docs`.

## Regenerate

From the repository root, using Python 3.9 or newer, `cloc` on PATH, and an existing
`map-schema` binary:

    python3 scripts/measure-map.py

To select another compiled binary:

    python3 scripts/measure-map.py --schema-tool /absolute/path/to/map-schema

Use `--cloc /absolute/path/to/cloc` to select a particular counter installation.
The dashboard reports code lines excluding comment-only and blank lines. The detailed
scorecard retains physical lines and reconciles code, comments, and blanks for each
ownership category. TDL remains separate from executable/presentation source metrics.

Export the same snapshot as Markdown for the DevDocs Roadmap portal:

    python3 scripts/measure-map.py --snapshot-date 2027-01-01 --docs-dir ../map-dev-docs/docs/roadmap/metrics

Create the matching DevDocs branch first. The export writes `index.md`, `scorecard.md`,
and `counting-rules.md`; those pages render in GitHub and MkDocs without the HTML
preview's chart runtime. Supply the intended snapshot date when refreshing. Audit links
target the measured source branch, so push the corresponding source/audit changes before
publishing the DevDocs pages. Local HTML/JSON outputs remain in `map-holons/metrics/`.

### Historical snapshots

The first baseline is **2026 year-end exit**, reporting period ending **2026-12-31**,
measured retrospectively on **2027-01-01**, including the new metrics tooling. Keep the
period boundary distinct from the actual measurement date and recorded source revision.

    python3 scripts/measure-map.py --snapshot-date 2027-01-01 --snapshot-id 2026-year-end --snapshot-label "2026 year-end exit" --period-end 2026-12-31 --docs-dir ../map-dev-docs/docs/roadmap/metrics

A named snapshot adds an immutable JSON audit under `metrics/snapshots/` and a matching
Markdown scorecard under the publication's `snapshots/` directory. Identical reruns are
allowed; different content under an existing identifier is refused. Archives are excluded
from the measured source inventory. Use new identifiers for subsequent snapshots.

Recommended cadence: month-end snapshots plus major releases or milestones, refreshed
through reviewed PRs. Record the same type-family definitions, classification policy,
counter version, source revision and measurement scope each time. Explain methodology
changes before comparing snapshots. This first baseline establishes no historical trend;
scheduled automation and trend charts remain follow-up work.

If needed, build the compiler from the current checkout with the repository's supported
Rust toolchain:

    cargo build --manifest-path tools/map-schema/Cargo.toml

The generator runs strict corpus checking, compiles each TDL file without writing imports,
and counts symbols through `editor-outline`. It fails on compiler errors, duplicate
non-schema keys, or disagreement between compiled holon keys and outline keys. No schemas,
generated imports, dependency resolutions, or application build artifacts are changed.
The compiler binary's SHA-256 is recorded; use a binary built from current source when
comparing snapshots. Source compilation checks syntax/lowering, not runtime descriptor conformance.

Validate the measurement code with:

    python3 scripts/measure-map.test.py

## Counting boundary

The inventory reads Git-tracked files plus nonignored untracked files from the working tree.
It excludes its three output reports to avoid counting itself recursively. It includes its
measurement script, tests, dashboard template, and this README. Base commit, sorted per-file content hashes,
and an aggregate inventory hash identify the inputs without embedding machine paths or a
changing wall-clock timestamp. Regeneration over identical inputs is byte-for-byte stable.
Ignored build outputs, installed dependencies, and local copied DevDocs are outside scope;
previously tracked files remain included even when an ignore rule now matches them.

The detailed inventory's physical line counts include comments and blanks. Files without
a final newline still count their final
line. UTF-8 text has line counts; binary/non-UTF-8 files have only byte/file counts. File
hashes and byte counts cover original bytes. Source extensions are explicit in the script;
TDL, JSON, lockfiles, docs, and configuration are not silently added to code totals.
Legacy `.testts`, `.responsets`, and `.cellts` files are counted as text, not executable source.

Code-line counts use `cloc` with an empty user configuration, duplicate-content suppression
disabled, and complete per-file coverage checks. The audit records its version/options and
per-file language/code/comment/blank counts. The default cloc Python docstring policy
counts docstrings as comments; lines with code and trailing comments count as code.
The counter reads isolated temporary copies: embedded Rust test items are separated into
authored/test inputs with other lines blanked, and synthetic padding is subtracted from
blank counts. Every category's code + comment-only + true blank lines must equal its
physical source total. Source files are never rewritten. No fixed count is hard-coded;
changes to the measurement tooling itself also update the inventory.

## Classification rules

Rules apply in this order, with the matching reason recorded for every file:

1. **Third-party patches:** full trees in `host/patches/` and `patches/`. Upstream tests
   and generated files remain in this ownership category. This measures the maintained
   checkout footprint, not MAP's patch diff or original authorship. Other bundled
   integrations are classified by their repository source paths; this is not a license
   or historical provenance audit.
2. **Generated:** `generated/`, synchronized schema resources under Conductora,
   autogenerated permissions/schemas, the UI validator, generated filename markers,
   explicit generation banners, and the UI's copied bootstrap JSON schema.
   Individual authored visualizers under `resources/dahn-visualizers/` stay authored;
   bundled visualizers with generation banners are generated. Four older TypeScript
   model files declare themselves autogenerated; their complete files are classified
   accordingly, including subsequent manual edits. A prose mention that another file
   is generated is not a generation banner.
3. **Tests:** test/fixture/support paths and conventional test filenames, plus the
   test-only coordinator probe, Vitest configs, `scripts/check-*`, `scripts/test-*`,
   `scripts/test_*`, and `scripts/sweet-test-*` verification runners. Harness code and
   fixture data are included. Performance measurement tools remain authored developer
   tooling. Vendored
   Unicode conformance data remains test data, not MAP-authored source.
4. **Authored:** remaining first-party executable/presentation source and TDL.
5. **Support:** remaining configuration, manifests, docs, data, lockfiles, and assets.

In authored Rust files, `#[cfg(test)]` items and directly attributed `#[test]`,
`#[tokio::test]`, other namespaced `test`, and `#[rstest]` items transfer their physical
lines to tests. A comment/string-aware scanner handles nested comments, raw strings,
character literals, and braces. Ranges include the starting attribute through the item's
closing brace/semicolon; nearby comments outside those ranges remain authored. A mixed
production/test condition such as `cfg(any(target_os = "macos", test))` remains authored.
This is a documented source allocation rule, not a full Rust configuration evaluation.
Rust doc examples remain part of source documentation rather than separate tests.

Files retain one primary ownership category, so mixed Rust files count once as authored
files while their lines split between authored and tests. The JSON records the transferred
line ranges. Every text line is allocated exactly once. Subsystems follow the repository's
execution-context boundaries, individual crates, and source packages; the test workspace
is reported as its own subsystem rather than guessed into the runtime modules it exercises.

## Types by Instance TypeKind (primary semantic metric)

The headline metric counts unique type descriptors by their graph-derived Instance TypeKind,
with separate authored/test counts. Abstract and concrete types count together. It follows the authoritative
[descriptor rules §1.3 and §1.5](https://github.com/memetic-activation-platform/map-dev-docs/blob/main/docs/core/type-system/descriptor-semantics-rules.md).
A descriptor has the canonical Core `TypeDescriptor` root in its self-first `Extends`
lineage. Its kind is the nearest ancestor, including itself, with a local explicit
`DefinesInstanceTypeKind=true`. All descriptors whose lineage includes
`HolonType.TypeDescriptor` are combined into one **Holon types** metric, including
Commands, Dances, Dance Responses, Operators, Visualizers, and meta-types. Authored
and test-only totals remain separate. Declared and inverse relationship types are
combined into **Relationship types** using the shared `RelationshipType.TypeDescriptor`
lineage, including that shared root. Other kind rows use exact anchor identities.
All descriptors whose lineage includes the canonical
`ValueType.TypeDescriptor` identity are aggregated into one **Value types** metric,
including primitive values, enums, enum variants, and value arrays. This grouping follows
lineage rather than declaration syntax or key suffixes. Anchors count in their family row.
Meta-types follow their own lineage, normally the general Holon kind. `TypeDescriptor`
itself is counted separately because it intentionally has no Instance TypeKind.

The measurement consumes freshly compiled explicit loader facts. It does not change TDL
lowering or call a source keyword/name a semantic category. A declaration authored with
`instance` syntax can count as a type if its explicit lineage establishes that role;
ordinary schema/data instances do not count. The JSON's `types` section records every
counted descriptor, full lineage, original anchor, aggregate metric family, source location,
and per-kind/per-schema totals. Abstractness is retained only as an input fact for audit
and anchor verification, not as a separate metric.
Unknown parents, cyclic lineages, non-Boolean classification values, non-abstract anchors,
and descriptors other than the root without an anchor fail the report instead of producing
an unverified classification.

This is a read-only source-graph metric, not an independent runtime validator or a claim
of loaded/validated/deployed types. Omitted Boolean values are recorded as false for
this inventory: only explicit local true marks an anchor or an abstract descriptor.
No defaults are materialized into the source or runtime graph. Runtime descriptor
conformance, defaults, role binding, and security remain owned by the existing kernel.
TDL physical line counts and syntax-form declarations remain secondary audit metrics.

## Supporting semantic declaration inventory

Only authored TDL in `schema-src/`, `house-troupe/`, and `visualizer-commons/` contributes.
`schema-src/test/` is reported as test scope. Repeated schema headers across files are
counted as headers but deduplicated by exact schema key for package totals. Non-schema
declarations are counted by compiler-reported source form (`holon`, `property`, `value`,
`enum`, `variant`, `relationship`, `inverseRelationship`, `instance`). These are syntax
categories, not graph-derived descriptor categories. The explicit compiled describing
type is recorded for every declaration so consumers can group by authored `type` without
guessing from names. Generic instances are not mislabeled as type descriptors.

Generated loader JSON and bundled copies do not add semantic declarations. Relationship
descriptors and inverse descriptors are separate declarations; relationship occurrences
inside declaration bodies are not additional declarations. These numbers measure authored
vocabulary, not live holon counts, deployed packages, test passes, coverage, or throughput.

For historical comparisons, retain snapshots with their base commit and inventory hash,
and compare using the same classification rules. A reduction from deduplication or simpler
implementation can be progress; growth alone is not a capability or quality measure.
