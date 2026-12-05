//! Exercise policy binding against committed Core schema, including meta-types.

use holons_core::{HolonReference, ReadableHolon, RelationshipReadHint};
use holons_prelude::prelude::MapString;
use map_commands_runtime::Runtime;
use std::time::Instant;

fn same_collection(
    left: &holons_core::HolonCollectionHandle,
    right: &holons_core::HolonCollectionHandle,
) -> bool {
    let left = left.read().unwrap();
    let right = right.read().unwrap();
    std::ptr::eq(left.get_members(), right.get_members())
}

pub async fn configured_inverse_policies_retain_committed_membership(runtime: &Runtime) {
    let transaction_id = runtime.session().begin_transaction().await.unwrap();
    let context = runtime.session().get_transaction(&transaction_id).unwrap();

    for (key, name) in [
        ("HolonType.TypeDescriptor", "AffordsDance"),
        ("TypeName.PropertyType", "HasApplicableVisualizer"),
        ("MaterializeVisualizer.DanceType", "HasImplementation"),
    ] {
        let started = Instant::now();
        let source = HolonReference::Smart(
            context.lookup().get_saved_holon_by_key(&MapString::from(key)).unwrap(),
        );
        let relationship =
            source.effective_descriptor().unwrap().get_relationship_by_name(name).unwrap();
        assert_eq!(
            relationship.membership_cache_max_age_millis().unwrap(),
            30_000,
            "{key}.{name} must bind its own configured policy"
        );
        let first = source.related_holons(name).unwrap();
        assert!(
            same_collection(&first, &source.related_holons(name).unwrap()),
            "{key}.{name} must reuse membership within its TTL"
        );
        let fresh =
            source.related_holons_with_hint(name, RelationshipReadHint::RequireFresh).unwrap();
        assert!(!same_collection(&first, &fresh), "explicit fresh must fetch again");
        assert!(same_collection(&fresh, &source.related_holons(name).unwrap()));
        eprintln!("verified {key}.{name} in {:?}", started.elapsed());
    }
    runtime.session().archive_transaction(&transaction_id).unwrap();
}
