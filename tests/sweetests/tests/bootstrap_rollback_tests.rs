//! Audit-only failure at the actual outer boundary after LocalHolonSpace publication.
use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    build_core_schema_bootstrap_content_set, setup_probe_enabled_conductor, SmartLinkTestControl,
};
use holons_trust_channel::TrustChannel;
use std::sync::Arc;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the holons/commit-audit coordinator"]
async fn bootstrap_abort_preserves_designation_and_replays_the_same_load() {
    let backend = setup_probe_enabled_conductor().await;
    let control = SmartLinkTestControl::new(backend.clone());
    let initiator = Arc::new(TrustChannel::new(backend.clone()));
    let fresh = || {
        let manager = holons_client::init_client_runtime(Some(initiator.clone()));
        manager.get_transaction_manager().open_public_transaction(manager.clone()).unwrap()
    };
    let context = fresh();
    context.enable_bootstrap_provisioning();
    let space = context.stage_bootstrap_space().unwrap();
    let mut files = build_core_schema_bootstrap_content_set().unwrap();
    files.files_to_load.push(core_types::FileData {
        filename: "space-navigator/schema.json".into(),
        raw_contents: include_str!(
            "../../../generated/house-troupe/space-navigator/imports/schema.json"
        )
        .into(),
    });
    let request = holons_loader_client::prepare_holons_from_files(context.clone(), files).unwrap();
    let mut fault = context.mutation().new_holon(Some("BootstrapRollbackProbe".into())).unwrap();
    fault.with_property_value("Armed", true).unwrap();
    let before = control.action_counts().await;
    let aborted = context.load_holons_and_commit(request.clone()).unwrap_err();
    assert!(
        matches!(aborted, HolonError::CommitAborted { ref error, .. }
        if matches!(error.as_ref(), HolonError::CommitFailure(reason) if reason == "Injected failure after Space anchor")),
        "{aborted:?}"
    );
    assert_eq!(control.action_counts().await, before);
    assert!(fresh().discover_local_holon_space().unwrap().is_none());
    assert!(context.is_open());
    assert_eq!(context.staged_references().unwrap(), [space.clone()]);
    assert_eq!(context.get_space_holon().unwrap(), Some(space.clone().into()));
    assert!(!space.is_committed().unwrap());

    fault.with_property_value("Armed", false).unwrap();
    let response = context.load_holons_and_commit(request).unwrap();
    assert_eq!(
        response.property_value("LoadCommitStatus").unwrap(),
        Some("Complete".to_base_value())
    );
    let id = context.get_space_holon().unwrap().unwrap().holon_id().unwrap();
    let reopened = fresh();
    let anchor = reopened.discover_local_holon_space().unwrap().unwrap();
    assert_eq!(anchor.holon_id().unwrap(), id);
    reopened.set_space_holon_id(id.clone()).unwrap();
    let saved = |key: &str| -> HolonReference {
        reopened.lookup().get_saved_holon_by_key(&key.into()).unwrap().into()
    };
    for (subject, edge) in [
        (anchor, "OwnedBy"),
        (saved("HolonSpace.HolonType"), "Instances"),
        (saved("Demo1.DeepOceanTheme"), "OfferedByHolonSpace"),
        (saved("Demo1.ForestSanctuaryTheme"), "OfferedByHolonSpace"),
        (saved("Demo1.WarmParchmentTheme"), "OfferedByHolonSpace"),
        (saved("SpaceNavigator.Dancer"), "AffordedByHolonSpace"),
    ] {
        let links = subject.related_holons(edge).unwrap();
        let ids: Vec<_> =
            links.read().unwrap().get_members().iter().map(|h| h.holon_id().unwrap()).collect();
        assert_eq!(ids, [id.clone()], "{edge}");
    }
    backend.shutdown().await;
}
