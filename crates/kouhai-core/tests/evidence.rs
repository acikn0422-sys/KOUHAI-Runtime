use kouhai_core::{evidence::*, sha256, Store};
use std::path::PathBuf;

struct Database(PathBuf);
impl Database {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("kouhai-evidence-{}.sqlite", uuid::Uuid::new_v4())))
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        for suffix in ["-journal", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}
fn batch(label: &str) -> EvidenceBatch {
    EvidenceBatch {
        batch_id: sha256(label.as_bytes()),
        source_sha: sha256(b"synthetic source"),
        manifest_sha: sha256(b"synthetic manifest"),
        archive_relpath: format!("archive/{}", sha256(label.as_bytes())),
    }
}
fn record(label: &str, text: Option<&str>) -> EvidenceRecord {
    EvidenceRecord {
        canonical_id: sha256(label.as_bytes()),
        content_sha: sha256(text.unwrap_or("synthetic absent text").as_bytes()),
        version_sha: sha256(b"synthetic version"),
        conversation_id: sha256(b"synthetic conversation"),
        source_conversation_id: "synthetic-conversation".into(),
        source_node_id: label.into(),
        source_message_id: Some(label.into()),
        event_index: 0,
        node_index: 0,
        source_start: 0,
        source_end: 10,
        role: "user".into(),
        content_type: "text".into(),
        text: text.map(Into::into),
        canonical_json: r#"{"message":"synthetic","parent":"root","children":[]}"#.into(),
        provenance_json: r#"{"coverage":"synthetic","authenticity":"unverified"}"#.into(),
        graph_json: r#"{"root":"root","branch":"alternate"}"#.into(),
        restoration_status: if text.is_some() {
            "fully_preserved"
        } else {
            "metadata_reference_only"
        }
        .into(),
        index_status: if text.is_some() { "indexed" } else { "no_text" }.into(),
    }
}
fn stage(store: &mut Store, batch: &EvidenceBatch) {
    store.stage_evidence(batch, "{}", &sha256(b"{}")).unwrap();
    store.prepare_evidence(&batch.batch_id).unwrap();
}
fn commit(store: &mut Store, batch: &EvidenceBatch, records: &[EvidenceRecord]) {
    stage(store, batch);
    store.commit_evidence(&batch.batch_id, records).unwrap();
    store.finalize_evidence(&batch.batch_id).unwrap();
}
#[test]
fn historical_evidence_does_not_create_semantic_memory_or_authorization() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("batch");
    let record = record("one", Some("合成历史文本"));
    commit(&mut store, &batch, std::slice::from_ref(&record));
    let result = store.verify().unwrap();
    assert_eq!(
        (
            result.evidence_records,
            result.evidence_indexed,
            result.memories,
            result.memory_indexed
        ),
        (1, 1, 0, 0)
    );
    store
        .verify_evidence_projection(&batch.batch_id, &[record])
        .unwrap();
    assert!(store
        .search("历史文本", kouhai_core::SearchScope::Default, 0, 10)
        .unwrap()
        .is_empty());
}
#[test]
fn staging_and_prepared_batches_have_no_visible_messages() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("pending");
    store.stage_evidence(&batch, "{}", &sha256(b"{}")).unwrap();
    assert_eq!(store.verify().unwrap().evidence_records, 0);
    assert_eq!(store.pending_evidence().unwrap().len(), 1);
    store.prepare_evidence(&batch.batch_id).unwrap();
    assert_eq!(store.verify().unwrap().evidence_records, 0);
    assert!(store.abort_evidence(&batch.batch_id).is_err());
}
#[test]
fn reimport_is_noop_and_audited_without_duplicate_fts() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("batch");
    let record = record("one", Some("synthetic identical"));
    commit(&mut store, &batch, std::slice::from_ref(&record));
    let result = store.commit_evidence(&batch.batch_id, &[record]).unwrap();
    assert_eq!((result.new_records, result.unchanged_records), (0, 1));
    let verified = store.verify().unwrap();
    assert_eq!(
        (
            verified.evidence_records,
            verified.evidence_indexed,
            verified.evidence_observations,
            verified.evidence_attempts
        ),
        (1, 1, 1, 2)
    );
}
#[test]
fn overlapping_snapshots_preserve_each_source_observation() {
    let mut store = Store::in_memory().unwrap();
    let a = batch("a");
    let b = batch("b");
    let first = record("one", Some("synthetic same content"));
    commit(&mut store, &a, std::slice::from_ref(&first));
    let mut second = first.clone();
    second.canonical_json =
        r#"{"message":"synthetic","parent":"new-root","children":["new-child"]}"#.into();
    second.version_sha = sha256(b"second-version");
    second.provenance_json = r#"{"coverage":"synthetic","snapshot":"two"}"#.into();
    stage(&mut store, &b);
    let result = store
        .commit_evidence(&b.batch_id, &[second.clone()])
        .unwrap();
    store.finalize_evidence(&b.batch_id).unwrap();
    assert_eq!((result.new_records, result.unchanged_records), (0, 1));
    store
        .verify_evidence_projection(&a.batch_id, &[first])
        .unwrap();
    store
        .verify_evidence_projection(&b.batch_id, &[second])
        .unwrap();
    assert_eq!(store.verify().unwrap().evidence_observations, 2);
}
#[test]
fn conflict_rolls_back_every_new_record_and_fts_entry_in_batch() {
    let mut store = Store::in_memory().unwrap();
    let a = batch("a");
    let b = batch("b");
    let old = record("one", Some("synthetic original"));
    commit(&mut store, &a, &[old]);
    stage(&mut store, &b);
    let new = record("two", Some("new preceding conflict"));
    let conflict = record("one", Some("synthetic changed"));
    assert!(matches!(
        store.commit_evidence(&b.batch_id, &[new, conflict]),
        Err(kouhai_core::Error::Conflict)
    ));
    let result = store.verify().unwrap();
    assert_eq!(
        (
            result.evidence_records,
            result.evidence_indexed,
            result.evidence_observations
        ),
        (1, 1, 1)
    );
    assert_eq!(
        store.evidence_batch(&b.batch_id).unwrap().unwrap().state,
        "prepared"
    );
}
#[test]
fn same_text_different_identity_remains_two_records_and_nontext_has_no_fabrication() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("a");
    let records = [
        record("one", Some("same synthetic text")),
        record("two", Some("same synthetic text")),
        record("asset", None),
    ];
    commit(&mut store, &batch, &records);
    let result = store.verify().unwrap();
    assert_eq!(
        (
            result.evidence_records,
            result.evidence_indexed,
            result.evidence_non_indexable
        ),
        (3, 2, 1)
    );
    store
        .verify_evidence_projection(&batch.batch_id, &records)
        .unwrap();
}
#[test]
fn aborted_staging_is_retryable_but_plan_identity_is_immutable() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("a");
    store.stage_evidence(&batch, "{}", &sha256(b"{}")).unwrap();
    store.abort_evidence(&batch.batch_id).unwrap();
    store.abort_evidence(&batch.batch_id).unwrap();
    assert_eq!(store.pending_evidence().unwrap().len(), 0);
    assert!(store
        .stage_evidence(&batch, "{\"changed\":true}", &sha256(b"{\"changed\":true}"))
        .is_err());
    commit(&mut store, &batch, &[record("one", Some("retry"))]);
    assert_eq!(store.verify().unwrap().evidence_records, 1);
}
#[test]
fn record_or_observation_tamper_and_duplicate_identity_are_rejected() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("a");
    let original = record("one", Some("synthetic text"));
    stage(&mut store, &batch);
    assert!(store
        .commit_evidence(&batch.batch_id, &[original.clone(), original.clone()])
        .is_err());
    store
        .commit_evidence(&batch.batch_id, std::slice::from_ref(&original))
        .unwrap();
    let mut tampered = original;
    tampered.source_start = 1;
    assert!(store
        .verify_evidence_projection(&batch.batch_id, &[tampered])
        .is_err());
}
#[test]
fn index_rebuild_is_repeatable_and_preserves_nontext_and_semantic_state() {
    let mut store = Store::in_memory().unwrap();
    let batch = batch("a");
    commit(
        &mut store,
        &batch,
        &[
            record("one", Some("synthetic indexed")),
            record("asset", None),
        ],
    );
    let before = store.verify().unwrap();
    store.rebuild_evidence_index().unwrap();
    store.rebuild_evidence_index().unwrap();
    assert_eq!(store.verify().unwrap(), before);
}
#[test]
fn independent_writers_reconcile_against_committed_database_state() {
    let db = Database::new();
    let mut a = Store::open(&db.0).unwrap();
    let mut b = Store::open(&db.0).unwrap();
    let batch = batch("concurrent");
    let record = record("one", Some("synthetic concurrent"));
    stage(&mut a, &batch);
    stage(&mut b, &batch);
    a.commit_evidence(&batch.batch_id, std::slice::from_ref(&record))
        .unwrap();
    assert_eq!(
        b.commit_evidence(&batch.batch_id, &[record])
            .unwrap()
            .new_records,
        0
    );
    b.finalize_evidence(&batch.batch_id).unwrap();
    assert_eq!(a.verify().unwrap().evidence_records, 1);
}
#[cfg(feature = "fault-injection")]
#[test]
fn evidence_fault_child() {
    let Ok(path) = std::env::var("KOUHAI_CORE_TEST_DB") else {
        return;
    };
    let mut store = Store::open(path).unwrap();
    if std::env::var("KOUHAI_CORE_FAILPOINT").unwrap() == "index_rebuild" {
        store.rebuild_evidence_index().unwrap();
    } else {
        store
            .commit_evidence(
                &batch("fault").batch_id,
                &[record("one", Some("synthetic fault"))],
            )
            .unwrap();
    }
    panic!("injected process should exit");
}
#[cfg(feature = "fault-injection")]
#[test]
fn terminated_transaction_and_index_rebuild_recover_without_partial_visibility() {
    let db = Database::new();
    let mut store = Store::open(&db.0).unwrap();
    let batch = batch("fault");
    stage(&mut store, &batch);
    drop(store);
    let invoke = |point: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "evidence_fault_child"])
            .env("KOUHAI_CORE_TEST_DB", &db.0)
            .env("KOUHAI_CORE_FAILPOINT", point)
            .output()
            .unwrap()
    };
    assert_eq!(invoke("before_sqlite_commit").status.code(), Some(86));
    let mut store = Store::open(&db.0).unwrap();
    assert_eq!(store.verify().unwrap().evidence_records, 0);
    store
        .commit_evidence(&batch.batch_id, &[record("one", Some("synthetic fault"))])
        .unwrap();
    store.finalize_evidence(&batch.batch_id).unwrap();
    drop(store);
    for _ in 0..2 {
        assert_eq!(invoke("index_rebuild").status.code(), Some(86));
        let mut store = Store::open_existing(&db.0).unwrap();
        store.recover_transaction_state().unwrap();
        assert_eq!(store.verify().unwrap().evidence_indexed, 1);
        let journal = PathBuf::from(format!("{}-journal", db.0.display()));
        assert!(!journal.exists() || std::fs::metadata(journal).unwrap().len() == 0);
    }
    let mut store = Store::open(&db.0).unwrap();
    store.rebuild_evidence_index().unwrap();
    assert_eq!(store.verify().unwrap().evidence_records, 1);
}

#[test]
fn corrupted_fts_postings_are_detected_without_modifying_source_database() {
    let db = Database::new();
    let mut store = Store::open(&db.0).unwrap();
    let batch = batch("fts-corruption");
    commit(
        &mut store,
        &batch,
        &[record("one", Some("synthetic searchable phrase"))],
    );
    drop(store);
    let conn = rusqlite::Connection::open(&db.0).unwrap();
    conn.execute_batch("DELETE FROM evidence_fts_data WHERE id>10")
        .unwrap();
    drop(conn);
    let before = std::fs::read(&db.0).unwrap();
    assert!(Store::open_read_only(&db.0).unwrap().verify().is_err());
    assert_eq!(std::fs::read(&db.0).unwrap(), before);
}
