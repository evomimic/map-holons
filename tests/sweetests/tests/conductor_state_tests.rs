//! Conductor database writes must serialize before reading a snapshot for modification.
use holochain_data::{conductor::Nonce256Bits, kind::Conductor, HolochainDataConfig};
use holochain_state::conductor::{ConductorStore, WitnessNonceResult};
use holochain_state::mutations::StateMutationResult;
use holochain_state::prelude::{AgentPubKey, InitPropertiesMap, Timestamp};

#[tokio::test(flavor = "multi_thread")]
async fn state_updates_and_nonce_writes_share_the_database_safely() {
    // File-backed WAL matches the conductor. An in-memory database cannot reproduce
    // SQLite's stale-snapshot error when a reader upgrades to a writer.
    let directory = tempfile::tempdir().unwrap();
    let database =
        holochain_data::open_db(directory.path(), Conductor, HolochainDataConfig::default())
            .await
            .unwrap();
    let mut contender = database.pool().acquire().await.unwrap();
    sqlx::query("PRAGMA busy_timeout=0").execute(&mut *contender).await.unwrap();
    let store = ConductorStore::new(database);
    let runtime = tokio::runtime::Handle::current();
    let competing_write = store
        .update_state(
            move |state| -> StateMutationResult<_> {
                // The state snapshot has now been read. Force another connection to
                // finish a nonce write before allowing the state save to proceed.
                // A reserved writer refuses this immediately; a deferred transaction
                // permits it, then fails its own save with SQLITE_BUSY_SNAPSHOT.
                let result = std::thread::spawn(move || {
                    runtime.block_on(async move {
                        sqlx::query(
                            "INSERT INTO Nonce (agent, nonce, expires) VALUES (zeroblob(36), zeroblob(32), 1)",
                        )
                            .execute(&mut *contender)
                            .await
                    })
                })
                .join()
                .unwrap();
                Ok((state.unwrap_or_default(), result))
            },
            "",
            &InitPropertiesMap::new(),
        )
        .await
        .unwrap();
    let error = competing_write.expect_err("state update must reserve the database writer");
    assert_eq!(error.as_database_error().unwrap().code().as_deref(), Some("5"));
    // Committing the state releases the writer, so the ordinary nonce path remains usable.
    let now = Timestamp::now();
    assert_eq!(
        store
            .witness_nonce(
                AgentPubKey::from_raw_36(vec![0; 36]),
                Nonce256Bits::from([1; 32]),
                now,
                (now + std::time::Duration::from_secs(60)).unwrap(),
            )
            .await
            .unwrap(),
        WitnessNonceResult::Fresh,
    );
    assert!(store.as_read().load_state().await.unwrap().is_some());
}
