# Native dependency patches

Both `host/Cargo.toml` and the root Sweettest resolution select the same three
release-based patches. hApp/WASM dependencies do not use these native patches.
Source commits, registry SHA-256 checksums and changed files are recorded in
[upstream-provenance.json](upstream-provenance.json). Published manifests and
license declarations are retained; registry bookkeeping and nested lockfiles
are omitted. The two Holochain crates declare Apache-2.0; Kitsune also declares
Apache-2.0. Each copy includes `LICENSE-APACHE`.

## Holochain 0.7.2: reserve the conductor-state writer

`holochain_state` and `holochain_data` are fresh copies of their published 0.7.2
crates. Their runtime source changes are:

- [holochain_data-map.patch](holochain_data-map.patch): expose `begin_immediate`
  alongside ordinary deferred `begin`; ordinary transactions keep their behavior.
  An additional sync-query regression checks singleton/u32 endpoint arcs, empty
  ranges, half-open time bounds and fresh upstream migration selection.
- [holochain_state-map.patch](holochain_state-map.patch): reserve SQLite's writer
  before the conductor-state read/modify/write operation. Nonce writes do not
  share the state mutex, so a deferred transaction can otherwise lose its read
  snapshot and fail with `SQLITE_BUSY_SNAPSHOT`.

The new upstream closure returns `(state, output, init_properties)`. State and
init-properties still commit atomically. The state crate pins its data edge to
`=0.7.2`; both workspaces explicitly select that patched pair. The file-backed
WAL regression in `tests/sweetests/tests/conductor_state_tests.rs` exercises the
actual resolved dependencies with a second connection and `busy_timeout=0`.

Retire these patches when an upstream release reserves the writer before reading
conductor state, after the concurrency and atomicity regressions pass against it.

## Kitsune 0.5.4: explicit gateway-discovery policy

`kitsune2_transport_iroh` is rebased on published 0.5.4. The small
[kitsune2-port-mapping.patch](kitsune2-port-mapping.patch) adds
`irohTransport.enablePortMapping`, default true for upstream compatibility.
False passes `PortmapperConfig::Disabled` to the real Iroh 1.4.1 endpoint builder.
The relay configuration and transport's remaining endpoint settings stay intact.
MAP's native default and shared Sweettest setup explicitly select false. Native
configuration can explicitly opt in with true; this is not a global offline mode.

The old root-only `portmapper` default override is superseded by this common
transport policy. Both native consumers must resolve this transport patch.
Validate the actual endpoint wiring and absence of UPnP/PCP/NAT-PMP probes, local
relay use and explicit opt-in, not just the serialized JSON setting. Retire this
patch only when upstream exposes an equivalent policy and those checks pass.

## Retired fixes and fresh-environment scope

Official Holochain 0.7.2 supplies the per-cell initialization cache and source-chain
SQL prefilters (#6060), plus the gossip hot-query rewrite and upstream
`20261121120000_time_slice_arc_indexes` migration (#5726). The full local
`holochain` copy is removed. The rebased data crate carries upstream SQL and
migrations unchanged, including its deliberate omission of a warrant-location
index. Its upstream sync-query tests cover serving/privacy, arc ranges and query
plans.

The old MAP `20261116000000_gossip_location_indexes` migration and `DbKey::rewrap`
are removed. Legacy credential wrapper preparation/cutover APIs are retired.
The native lifecycle fixture creates its nonempty credential at provisioning and
verifies ordinary same-version cold reopen. Fresh protected credential creation,
retained-credential admission and installation process exclusion remain in place.

This upgrade supports fresh environments. Persistent native startup records the
supported runtime version before store creation and refuses unversioned or other
version state; it never deletes or converts an existing installation. Same-version
persistence and reopening remain supported. No cross-version DNA/Agent/Space
identity continuity or old-store migration is claimed. Holochain's upstream
0.7.1→0.7.2 compatibility does not establish compatibility with MAP's retired
custom migration and credential-transition machinery.

The old [init backport patch](holochain-init-backport.patch),
[provenance](holochain-init-backport.json) and
[performance evidence](holochain-init-evidence/README.md) remain historical
records. Their 0.7.1 timings and test passes are not candidate 0.7.2 results.
See [upgrade validation](holochain-0.7.2-validation.md) for current evidence and
remaining gates.
