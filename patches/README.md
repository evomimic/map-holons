# Root workspace dependency patches

The root/Sweettest workspace now selects the shared release-based native patches
under [host/patches](../host/patches/README.md). There is no root-only portmapper
default override. The shared conductor harness explicitly disables gateway port
mapping through the patched Kitsune transport while retaining live loopback
bootstrap/relay connectivity and existing publish/gossip tuning.

The embedded host selects the same transport setting with its deferred default
and retains explicit native opt-in. The registry portmapper implementation remains
unchanged. hApp/WASM dependencies do not use these native networking patches.
