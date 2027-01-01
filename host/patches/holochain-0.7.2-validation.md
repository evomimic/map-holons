# Holochain 0.7.2 upgrade validation

Work on [#930](https://github.com/evomimic/map-holons/issues/930), based on
`dc444645119cb8c22110e20d3ba13d72d5150894`. Results below refer to the working
tree on `930-upgrade-to-holochain-072-and-retire-superseded-dependency-patches`.

## Scope and reproducibility

Use fresh disposable environments for candidate tests and for an independent
patched-0.7.1 comparison. Never point these commands at a user's old installation.
Old-store migration, credential conversion and cross-version DNA identity are
unsupported. Fresh 0.7.2 environments must persist and reopen normally.

The Holonix input is pinned to `52717b953d9df5e79fc44bfee8ba46c33b77d5bd`,
which selects the official `holochain-0.7.2`, Kitsune `v0.5.4` and Lair `v0.9.0`
sources. The shell explicitly selects Rust 1.96.1 and the WASM target, matching
Holochain's release toolchain; Holonix's own default Rust 1.95 remains a tool
input, not the selected application compiler. Keep all committed lockfiles when
reproducing the checks; broad upstream semver ranges otherwise permit later releases.

The three retained patch source deltas and registry provenance are linked from
[README.md](README.md). Generated schema imports have not been hand edited.
The benchmark's historical 0.7.1 numbers are not candidate results.

## Completed checks

- Rust 1.96.1 installed with `wasm32-unknown-unknown`, rustfmt and clippy.
- Revised `nix develop` starts with official checksum-pinned release tools and
  passes `bash scripts/check-holochain-tools.sh` on aarch64 macOS: Holochain, hc
  and hcterm 0.7.2; Lair 0.9.0; Kitsune 0.5.4; scaffold 0.700.1; Rust 1.96.1.
  Native and x86_64 Linux dry-run plans contain download/install derivations,
  with no Holochain/Cargo compilation. Linux asset hashes and ELF dependencies
  were inspected; Linux execution
  is checked by the added CI smoke step.
- `npm run check -w map-happ`: passed for the whole WASM workspace, including probes.
- `npm run fmt:check`: passed across host, hApp and Sweettest.
- `npm run web:typecheck`: passed.
- Native runtime library: 20 tests passed, including custody creation/reuse/denial,
  unsupported-version preservation, installation exclusion, native coordinator
  upgrade/restart and denial of saved external interfaces.
- Conductor-state suite: nine tests passed, including concurrent updates, atomic
  init-properties/state writes and rollback after closure/init-properties errors.
  The disposable published-source harness restores the path-only `fixt` and
  `holochain_wasm_test_utils` test dependencies omitted from the crate archive.
- Data sync-query suite: 16 tests passed, including serving/privacy, warrants,
  wrapping/singleton/u32 endpoint arcs, empty/time bounds, index query plans and
  fresh upstream migration selection. Ran an exact-source disposable copy because
  Cargo does not enable dependency-package test features from the MAP workspace.
- Both native locked dependency trees select state/data 0.7.2 and transport 0.5.4
  from the retained paths, official conductor 0.7.2 and registry portmapper 0.19.3;
  see [resolution evidence](holochain-0.7.2-resolutions.txt).
- File-backed WAL state/nonce concurrency regression: passed on the rebased 0.7.2 pair
  (one test; competing writer refused, state committed, later nonce write succeeded).
- `npm run web:test`: 74 files / 569 tests passed; one file / one test skipped.
- DevDocs Core MkDocs build: passed, with existing cross-portal links/anchors reported.
- Published patch comparison: only data `src/handles.rs`, state `src/conductor.rs`
  and transport `src/lib.rs` differ in runtime source from the downloaded release crates.
  A sync-query unit regression additionally exercises endpoint/migration cases.
  State's data manifest edge is additionally pinned to `=0.7.2`.

## Welcome reset follow-up — 2027-01-01

The maintainer's packaged startup correctly refused an older environment, but
Welcome hid reset because the native backend was fenced before the read-only
version check returned. Version preflight now runs before that fence; launch still
rechecks under the installation lease. Errors or cancellation after launch starts
remain fenced.

The approved reset policy moves the current environment to system Trash after
confirmed conductor shutdown, holds installation exclusion through disposal, and
initializes a fresh Space in the same native window. The saved-environment picker,
reactivation/individual cleanup commands and permissions are removed. Trash is
never emptied by MAP; older inactive folders are not bulk-removed. Ordinary reopen
of the current compatible environment preserves its identities. Failed Trash
restores the prior selection when its directory is known to remain; an uncertain
outcome stops reset without pointing back to a missing store.

Targeted follow-up validation passed:

- 41 packaged Welcome browser tests, including explicit reset disclosure, no
  picker, duplicate requests, stale observations and withheld reset capability.
- 18 Welcome Rust tests, including Trash failure/uncertainty, selection validation
  and symlink refusal.
- Five native backend tests, including incompatibility before launch, uncertain
  launch/shutdown fencing and refusal to dispose of an installation held by
  another owner.
- Three runtime version tests, including non-mutating preflight and preservation
  of unsupported or same-version content; the Welcome capability test also passes.
- A real disposable-conductor reset cycle: previous store moved to system Trash,
  fresh Space/PersonAgent/author identities differ, and ordinary reopen retains
  the new identities without import replay. The shell reuse regression also passes.
- Repository formatting and Core DevDocs build (existing link/anchor warnings).

The maintainer reported successful npm installation/tests and passing upgrade CI
before this follow-up. The maintainer subsequently confirmed that Reset and restart succeeds and opens
Space Navigator. No user environment was reset by the automated checks.
Performance captures were then completed as recorded below.

## Performance capture — 2027-01-01

The maintainer confirmed packaged reset and Space Navigator entry before authorizing
benchmark capture. Candidate source is `67264ac41f2994f25a92672b0c4e8c4f126285b1`;
the fresh same-Mac control is pre-upgrade `dc444645119cb8c22110e20d3ba13d72d5150894`.
Both use identical generated inputs and workload source: five processes × six
Commits per workload and three profiled bootstrap processes. All 120 timed Commits
and six bootstrap runs pass their assertions. No timed sample was discarded.

| Median | Patched 0.7.1 | 0.7.2 | Change |
| --- | ---: | ---: | ---: |
| Ordinary repeated host Commit | 398.378 ms | 420.168 ms | +5.5% |
| Registry-restored repeated host Commit | 483.372 ms | 505.943 ms | +4.7% |
| Profiled Sweettest bootstrap | 99.490 s | 75.528 s | −24.1% |

First host-command medians increase 11.1% and 8.9%, respectively. Selected
package-discovery work counts, one candidate and eight SmartLink writes per Commit
match. Paired outside-adapter residual medians are 24.254 → 26.103 ms (ordinary)
and 83.675 → 87.721 ms (registry-restored); these are per-call differences, not
subtractions of separately calculated component medians or CPU attribution.

This is the complete upgrade configuration comparison, including Rust 1.95 →
1.96.1 and the test harness's explicit port-mapping opt-out. Runs are sequential,
not interleaved; thermal/background activity was not experimentally controlled.
The bootstrap driver's legacy metadata label is preserved, with actual 822-v3
probes separately recorded. No production/UI latency claim follows from these
profiled harness measurements. The maintainer subsequently accepted the approximately
5% repeated-Commit difference as within tolerance for this upgrade.

Full measurements, artifact/source/input hashes, first/repeated ranges, per-run
medians, correctness counters, reproduction commands and the historical December
comparison are in the [DevDocs evidence](https://github.com/memetic-activation-platform/map-dev-docs/tree/2cf185577ce2ffd0e143eae3ecdadfb015be8396/docs/core/performance/evidence/2027-01-01-holochain-072).
Ordinary non-profiling hApp artifacts were restored after capture.

## Performance acceptance and compiler follow-up — 2027-01-01

The maintainer accepted the approximately 5% repeated-Commit difference as within
tolerance for this upgrade and will rerun `npm test` and `npm start`. Those new
manual results are pending. This decision does not establish a general performance
threshold or statistical equivalence.

Six fresh-conductor processes in the original checkout held the native 0.7.2
executable and transport policy fixed, changing only the 0.7.2 guest's compiler.
All 36 timed Commits passed. Within-block repeated host changes for Rust 1.96.1
versus 1.95.0 were +5.0%, −4.9% and +2.5%; the median guest-adapter change was
+0.8%. Direction reversed, so these small paired samples do not establish a
consistent compiler regression. They do not independently isolate native compiler,
Holochain-stack or transport effects. Native preparation stalled before those
comparisons could run; further isolation stopped after performance acceptance.
The Sweettest call is direct `SweetConductor.call_fallible`; Iroh port mapping is
not the request transport, although background effects are not excluded.

Temporary harness overrides were removed and ordinary hApp bundles restored
byte-for-byte. No production code, compiler selection, lockfile or transport policy
changed. The [follow-up evidence](https://github.com/memetic-activation-platform/map-dev-docs/tree/17e3a6e0678d2b7feb71e3714cf3be12299a5ebb/docs/core/performance/evidence/2027-01-01-holochain-072/compiler-follow-up)
contains all samples, paired contrasts, artifact hashes and reproduction details.

## Remaining validation before merge

- Packaged Commit/read/association persistence and full cold-process restart smoke.
- Real transport startup, no gateway-discovery probes under default/explicit
  Sweettest opt-out, loopback relay connectivity and native opt-in wiring.
- Production/probe packaging and `npm run check:happ-artifacts`.
- Complete `npm run check`, `npm run build`, applicable feature builds, light suite,
  all required heavy shards and packaged Welcome/Space Navigator smoke on fresh state.
- Record the maintainer’s new `npm test` and `npm start` results when reported;
  the observed repeated-Commit performance difference is accepted.

Native validation uses an isolated artifact directory when another build owns
Cargo's ordinary target lock. No benchmark timing should be taken while builds
or unrelated workloads compete for the host.


## Local environment limits

The initial `npm run deps:check` reported an npm installation fingerprint mismatch.
The maintainer subsequently reported successful `npm ci`, nominal `npm test` and
passing upgrade CI before the Welcome reset follow-up. The packaged startup
check then exposed the reset availability bug. This upgrade changes no npm
manifests or npm lockfile.
Focused web typechecking/tests ran with the installed matching arm64 runtime;
that does not substitute for the full clean-install light/heavy CI pipelines.
The shell now installs checksum-pinned official release executables; its original
Holonix source-built tool outputs are absent from the public binary cache. Nix
cache access itself succeeds through Nix's client. Raw HTTP probes returning 403
were not evidence of a broken local cache configuration. See the README tool check.
Signed-package Keychain assurance remains a separate security obligation; the
unsigned engineering tests do not establish positive app-private Keychain access.

The legacy `tests/tryorama` scaffold is not a root npm workspace or part of the
current Sweettest validation pipeline; its pre-0.7 dependency pins are not a
supported candidate test result. The active Rust client is pinned to 0.9.2.
