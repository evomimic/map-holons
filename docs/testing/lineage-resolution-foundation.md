# Lineage resolution foundation — implementation evidence

This records Issue #896 implementation and verification, not a replacement design specification.
Authority is the [Holon Evolution specification](https://github.com/memetic-activation-platform/map-dev-docs/blob/12214ea0c67770532791f3c2e6ea9677beaddf94/docs/core/architecture/holon-evolution-design-spec.md)
and its [implementation plan](https://github.com/memetic-activation-platform/map-dev-docs/blob/12214ea0c67770532791f3c2e6ea9677beaddf94/docs/core/architecture/holon-evolution-impl-plan.md),
both pinned at `12214ea`. Repository base: `44d980f7413004357aeae5345b338dd20382a554`.
Measurements below were made on 2026-12-08 with Rust 1.95.0.

## Delivered surfaces and integration boundary

- `HolonReference::lineage_reference()` and `SmartReference::lineage_reference()` derive a standalone bound capability. No reference variant or holon read/write implementation is added.
- `LineageReference::affiliation()` and `resolve(adopted_configuration, freshness)` separate authoritative eligibility, independent settlement, and adopted exact EU selection. Returned saved references remain exact.
- `lineage_resolution::calculate_latest_settled` consumes exact native `LineageEvidence`. Its shared `select_settled_version` kernel accepts caller-owned saved/proposed identities (including `TemporaryId`), allowing prospective validation without fabricated physical IDs or committed-registry population.
- `validate_affiliation_publication` distinguishes first root publication, published-root retry/mutation, and successor authoring. Guest Commit uses the current explicitly unaffiliated-only scope; no hypothetical association names are queried or copied. The generic boundary tests immutable presence and absence, transfer/removal rejection, exact EU-root targets and root-only authoring.
- The runtime retains the registry participant and its separate restricted owner transaction. Bound read handles retain its context; the Space association is weak to avoid an owner/Space cycle. Descriptor Session reset and domain transaction disposal preserve selections.
- Explicit `resolve_lineage` / `refresh_lineage` service Dances carry the registry. Ordinary exact, stored, key and relationship requests retain their existing navigation behavior and do not acquire this carrier. #897/#898 own consumer activation and its additional operation coverage.
- Guest Commit, LoadHolons and Delete return targeted lineage invalidations separately from selection state. The Trust Channel hydrates domain results, reconciles persisted effects, then considers optional selections. Missing effects after uncertain mutating dispatch fence all prior selections, including previously absent roots, without replaying the operation.

EU affiliation/configuration schema authoring and materialization remain outside this implementation. The native/client providers explicitly support the current unaffiliated-only schema. The adopted-configuration argument is an operational projection supplied by a future authoritative utilization adapter, not a new persisted EU representation. External Space routing fails explicitly when unsupported.

## Verification

The focused matrix is in `shared_crates/holons_core/src/lineage_resolution/`:

- Linear, branched, reconvergent and recursively merged ancestry; equivalent traversal orders; retracted-head availability gate and no predecessor promotion; unknown roots, cycles, malformed ancestry and failed reads.
- Some/None reuse, failed refresh, monotonic age at the expiration boundary, configurable maximum age, immediate invalidation, RequireFresh and independent Fresh membership policy.
- Warm Some/None and forced refresh without repeated eligibility reads; unknown eligibility and operational errors cannot admit entries; exact EU configuration selection/exclusion and access-context isolation.
- Per-entry fencing for absent entries, in-flight invalidation, competing refreshes/returns, unchanged-entry refresh, conditional failed-refresh invalidation, echoes and omission. Long requests discard optional expired returns while preserving exact results.
- Separate owner identity/pools, descriptor Session independence, domain disposal and Space teardown.

`holons_boundary` tests the actual MessagePack carrier round trip, owner/pool rejection, malformed optional registry tolerance and isolated return binding. The live test `latest_settled_uses_native_topology_and_delete_evidence` in `holon_storage_tests.rs` authors native root/Update records and topology links, then uses the real client/Trust Channel path for settlement and retraction. It independently checks native Delete actions and historical exact reads.

Reproduction entrypoints (select the repository's supported Rust/hc toolchain first):

```sh
cargo test --manifest-path shared_crates/holons_core/Cargo.toml --lib
cargo test --manifest-path shared_crates/holons_boundary/Cargo.toml -- --nocapture
cargo test --manifest-path host/Cargo.toml -p holons_client -p map_commands_runtime --lib
npm run check -w map-happ
npm run build:happ
MAP_SWEET_STARTUP_TIMEOUT_SECS=60 cargo test --manifest-path tests/sweetests/Cargo.toml --test holon_storage_tests latest_settled_uses_native_topology_and_delete_evidence -- --nocapture
npm run fmt:check
```

## Observed check results

- Core unit suite: 867 passed.
- Boundary suite: 31 passed, including actual MessagePack carrier measurement and owner isolation.
- Host client unit suite: 23 passed; command runtime unit suite: 106 passed.
- Focused live native matrix: passed on the final rebuilt hApp, with transport selectivity and zero-call warm Some/None assertions.
- hApp workspace WASM check, production hApp build, focused host compile check, formatting, `git diff --check`, and production/probe artifact audit: passed.

## Carrier cost baseline

The boundary test `lineage_carrier_roundtrip_cost_and_owner_isolation` measures the full private owner carrier, encoded with `holochain_serialized_bytes` MessagePack. Entries alternate successful Some/None. Echo mode returns the input; refresh mode returns grouped determinations for every entry. Population zero plus refresh represents a cold determination discovered during the request. The domain pool remains unchanged throughout.

These are single local samples under a concurrent build, not latency guarantees. The local round trip includes encoding/decoding, both restoration/binding directions, return construction and adoption; it excludes conductor/DHT execution. Refresh test construction is included in that total. Times are microseconds.

| Population | Return | Out bytes | In bytes | Capture | Guest bind | Merge | Local round trip |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | echo | 407 | 407 | 11 | 14 | 5 | 270 |
| 0 | cold None | 407 | 577 | 5 | 8 | 7 | 148 |
| 1 | echo | 633 | 633 | 7 | 14 | 6 | 58 |
| 1 | refresh | 633 | 613 | 7 | 10 | 6 | 73 |
| 32 | echo | 6472 | 6472 | 61 | 95 | 54 | 362 |
| 32 | grouped refresh | 6472 | 5864 | 57 | 83 | 61 | 589 |
| 256 | echo | 49266 | 49266 | 426 | 574 | 393 | 2364 |
| 256 | grouped refresh | 49266 | 44402 | 405 | 556 | 482 | 3923 |
| 1024 | echo | 195845 | 195845 | 1677 | 2400 | 1555 | 9771 |
| 1024 | grouped refresh | 195845 | 176389 | 1661 | 2250 | 1830 | 15734 |

Whole-carrier capture and serialization grow with retained population. This baseline does not implement eviction or a transport delta protocol. Host-only warm selection performs no carrier capture or guest request. Runtime logs expose capture/population, return binding/merge and resolution duration; `MAP_PROFILE` additionally records actual production envelope bytes and transport timings.

## Live conductor measurements

A passing instrumented native matrix sample took 122.15 seconds including Core Schema bootstrap. Native roots and versions were persisted through storage APIs; normal descriptor-controlled DeleteHolon execution used the real bootstrapped HolonCollection type. Besides retraction and historical reads, the same isolated conductor covered root-only, linear, branched, reconvergent and recursively merged ancestry.

Cold Some resolution took 7613 microseconds through the host API (after deriving the exact record's lineage). Warm Some took 1 microsecond and warm None took less than 1 microsecond (the timer output truncates to whole microseconds); both produced **zero guest requests**, asserted through the measured transport. These are individual measurements, not distributions or propagation bounds.

| Operation | Request bytes | Response bytes | Backend round trip (microseconds) |
| --- | ---: | ---: | ---: |
| Cold Some selection | 930 | 1315 | 7479 |
| Cold None after local retractions | 930 | 1052 | 5334 |
| RequireFresh None | 1146 | 1052 | 4308 |
| Further fresh selections as population grows | 1148–2529 | 1530–2902 | 3458–8895 |

These byte counts measure complete MessagePack envelopes. Every observed request additionally asserted that only `resolve_lineage` and `refresh_lineage` carried the lineage participant; exact reads, descriptor construction, relationship reads and deletion did not carry it. Other existing owner/domain transport remains independent.

The managed sandbox could not bind Sweettest's loopback rendezvous server. The unrestricted local run also needed the repository's supported 60-second startup allowance rather than Sweettest's fixed ten-second default. No conductor, transport or production policy was weakened to accommodate the test.
