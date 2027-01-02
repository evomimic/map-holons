# MAP Holons size metrics

The primary dashboard is the [DevDocs Markdown overview](https://github.com/memetic-activation-platform/map-dev-docs/blob/b37965d791d2c08b032e92d9c4c5690278c3bf2e/docs/roadmap/metrics/index.md).
After the companion publication PR merges, use **Roadmap → MAP Metrics → At a glance**
on the [published documentation site](https://memetic-activation-platform.github.io/map-dev-docs/roadmap/metrics/).
The Markdown overview, detailed scorecard and counting rules render in GitHub and
MkDocs with static SVG pies and visible data tables, without a chart runtime.

[dashboard.html](dashboard.html) is an optional, self-contained local preview.
Open the generated file in a modern browser or serve the repository with
`python3 -m http.server 8765` and visit `http://127.0.0.1:8765/metrics/dashboard.html`.
It defines its own responsive styles and bar chart, includes a visible data table,
and offers a keyboard-operable light/dark theme button. It needs no network resources.
`dashboard.template.html` is authoring input, not the generated dashboard.
[scorecard.md](scorecard.md) and [scorecard.json](scorecard.json) are local generated views.
MAP architectural and behavioral authority remains in `map-dev-docs`.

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

### Publish committed measurements

Measure first, review and commit the source plus audit, then export Markdown from
that retained audit. Publication verifies **every measured file hash** against a
resolved source commit and verifies that the committed audit exactly matches the
supplied report. Links contain full commit IDs, never branch names or `main`.
An uncommitted or mismatched source/audit is refused rather than published.

For a newly committed current audit:

    python3 scripts/measure-map.py --from-audit metrics/scorecard.json --source-revision HEAD --audit-revision HEAD --docs-dir ../map-dev-docs/docs/roadmap/metrics

Create the matching DevDocs branch first. The export writes `index.md`,
`scorecard.md` and `counting-rules.md`, plus named Markdown scorecard and dashboard snapshots when present.
Two SVG pies under `charts/` use the same audit-derived rows as the overview tables.
Named snapshots use their identifier in chart filenames, so older pies remain
available after the current dashboard advances. Snapshot history lists every
committed named audit. Later captures include a code-volume comparison with the
year-end baseline; those changes include both the upgrade and subsequent reporting work. Areas use exact counts;
legends and tables show counts and percentages rounded to two decimal places
(which may not sum to exactly 100%). Tiny slices are never enlarged. The SVGs
include accessible titles/descriptions and their source inventory hash, with a
fixed light canvas for legibility in both page themes. They work in GitHub and
MkDocs without JavaScript, network chart dependencies, or a Mermaid extension.
It reads the saved JSON without running cloc or the schema compiler and never
rewrites local HTML, scorecards, audit JSON, or snapshot metadata. The current
renderer/counting documentation can improve independently of the saved measurement.

### Historical snapshots

The first baseline is **2026 year-end exit**, reporting period ending **2026-12-31**,
measured retrospectively on **2027-01-01**, including the new metrics tooling. Keep the
period boundary distinct from the actual measurement date and recorded source revision.

The retained year-end audit's measured source matches all 2,032 inventory files
at commit `5c454debe1cecca263b150a7b73b1b07c5112554`, which also contains the audit.
Republish its presentation and repair links without recounting or changing the
baseline:

    python3 scripts/measure-map.py --from-audit metrics/snapshots/2026-year-end.json --source-revision 5c454debe1cecca263b150a7b73b1b07c5112554 --audit-revision 5c454debe1cecca263b150a7b73b1b07c5112554 --docs-dir ../map-dev-docs/docs/roadmap/metrics

The **Post Holochain 0.7.2 upgrade** snapshot was measured on **2027-01-02**,
with period end on the same date. It captures the merged upgrade plus Welcome
cleanup and reporting tooling. Its exact measured source is
`0d471d701890822ca2f9ca724cce82e075ab4eb2`, with retained audit committed at
`17302566681f7344ea233ea89b542ba1a1f4c6e8`. The current saved scorecard advances
to this snapshot; the named year-end audit, scorecard and pie assets stay intact.
Republish the new snapshot without recounting:

    python3 scripts/measure-map.py --from-audit metrics/snapshots/2027-01-02-holochain-072.json --source-revision 0d471d701890822ca2f9ca724cce82e075ab4eb2 --audit-revision 17302566681f7344ea233ea89b542ba1a1f4c6e8 --docs-dir ../map-dev-docs/docs/roadmap/metrics

For a future measurement, use a **new** identifier and the actual measurement date:

    python3 scripts/measure-map.py --snapshot-date YYYY-MM-DD --snapshot-id next-snapshot --snapshot-label "Next snapshot" --period-end YYYY-MM-DD

A named measurement adds an immutable JSON audit under `metrics/snapshots/`.
Identical writes are allowed; different bytes under an existing identifier are
refused. Its generated Markdown presentation may be regenerated after link or
rendering fixes, always from the verified retained audit. JSON archives are excluded
from the measured inventory. Do not recount the current checkout under the
`2026-year-end` identifier: later changes, including Holochain 0.7.2 and reporting
fixes, belong in a subsequent snapshot. The baseline describes the explicitly
retrospective January 1 capture; it is not an exact December 31 Git tree.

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

## Rendering validation

Build the DevDocs Roadmap portal, serve the built site over loopback HTTP, and put
the optional preview under `preview/dashboard.html` (with `scorecard.md` beside it).
With an existing Playwright/Chromium installation available to Node:

    node scripts/check-map-metrics-render.cjs --site-url http://127.0.0.1:8776/ --audit metrics/snapshots/2026-year-end.json --output /tmp/map-metrics-render-check

Use `NODE_PATH` to select an external Playwright installation if needed;
`MAP_METRICS_BROWSER_EXECUTABLE` can select an already installed Chrome executable.
The check captures both surfaces at 320, 736 and 1440 pixels in light/dark themes,
compares headline/family/ownership values with the audit, checks the SVG pies’
loaded dimensions, slice counts/proportions and legend/table values, checks table/page bounds,
operates theme controls by keyboard, and verifies rendered CSS bar proportions.
Screenshots and JSON results supplement visual inspection of labels and contrast.
The HTML preview blocks external requests during this check; Markdown uses the
normal built MkDocs assets. No application/conductor regression run is required
for these reporting-only changes.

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
