use kouhai_core::{sha256, Store, SCHEMA_VERSION};
use rusqlite::Connection;
use std::path::PathBuf;

struct Database(PathBuf);
impl Database {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("kouhai-bootstrap-{}.sqlite", uuid::Uuid::new_v4())))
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
#[test]
fn bootstrap_verifies_both_fts_indexes_without_semantic_records() {
    let db = Database::new();
    let store = Store::open(&db.0).unwrap();
    let result = store.verify().unwrap();
    assert_eq!(result.schema_version, SCHEMA_VERSION);
    assert_eq!(result.evidence_records, 0);
    assert_eq!(result.memories, 0);
    drop(store);
    assert_eq!(Store::open(&db.0).unwrap().verify().unwrap(), result);
}
#[test]
fn readonly_verification_preserves_database_bytes_and_mtime() {
    let db = Database::new();
    drop(Store::open(&db.0).unwrap());
    let bytes = std::fs::read(&db.0).unwrap();
    let modified = std::fs::metadata(&db.0).unwrap().modified().unwrap();
    let store = Store::open_read_only(&db.0).unwrap();
    store.verify().unwrap();
    drop(store);
    assert_eq!(std::fs::read(&db.0).unwrap(), bytes);
    assert_eq!(
        std::fs::metadata(&db.0).unwrap().modified().unwrap(),
        modified
    );
}
#[test]
fn version_one_migration_is_atomic_and_preserves_original_semantic_rows() {
    let db = Database::new();
    let conn = Connection::open(&db.0).unwrap();
    let migration = include_str!("../../../migrations/001_initial.sql");
    conn.execute_batch(migration).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schema_migrations VALUES(1,?1)",
        [sha256(migration.as_bytes())],
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version=1; INSERT INTO sources VALUES('src_fixture','fixture://one','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','synthetic');").unwrap();
    drop(conn);
    assert!(Store::open_read_only(&db.0).is_err());
    Store::open(&db.0).unwrap().verify().unwrap();
    let conn = Connection::open(&db.0).unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sources WHERE id='src_fixture'",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn schema_object_tamper_is_rejected_even_when_migration_checksum_is_intact() {
    let db = Database::new();
    drop(Store::open(&db.0).unwrap());
    Connection::open(&db.0)
        .unwrap()
        .execute_batch("DROP TRIGGER evidence_message_insert;")
        .unwrap();
    assert!(Store::open_read_only(&db.0).is_err());
    assert!(Store::open(&db.0).is_err());
}
#[test]
fn failed_schema_migration_does_not_commit_partial_tables() {
    let db = Database::new();
    let conn = Connection::open(&db.0).unwrap();
    conn.execute_batch(include_str!("../../../migrations/001_initial.sql"))
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schema_migrations VALUES(1,?1)",
        [sha256(include_bytes!(
            "../../../migrations/001_initial.sql"
        ))],
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version=1; CREATE TABLE evidence_messages(unrelated TEXT)")
        .unwrap();
    drop(conn);
    assert!(Store::open(&db.0).is_err());
    let conn = Connection::open(&db.0).unwrap();
    assert_eq!(
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='evidence_batches'",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn readonly_snapshot_restores_and_never_overwrites_existing_target() {
    let db = Database::new();
    let backup = Database::new();
    drop(Store::open(&db.0).unwrap());
    let readonly = Store::open_read_only(&db.0).unwrap();
    readonly.snapshot_to(&backup.0).unwrap();
    let bytes = std::fs::read(&backup.0).unwrap();
    assert!(readonly.snapshot_to(&backup.0).is_err());
    assert_eq!(std::fs::read(&backup.0).unwrap(), bytes);
    assert_eq!(
        Store::open_read_only(&backup.0).unwrap().verify().unwrap(),
        readonly.verify().unwrap()
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&backup.0).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
#[test]
fn wal_snapshot_includes_committed_state_but_excludes_uncommitted_writer() {
    let db = Database::new();
    let backup = Database::new();
    drop(Store::open(&db.0).unwrap());
    let writer = Connection::open(&db.0).unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; INSERT INTO sources VALUES('committed','fixture://committed','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','synthetic'); BEGIN IMMEDIATE; INSERT INTO sources VALUES('pending','fixture://pending','bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb','synthetic');").unwrap();
    let readonly = Store::open_read_only(&db.0).unwrap();
    readonly.snapshot_to(&backup.0).unwrap();
    let snapshot = Connection::open(&backup.0).unwrap();
    assert_eq!(
        snapshot
            .query_row("SELECT count(*) FROM sources", [], |r| r.get::<_, u64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        snapshot
            .query_row("SELECT id FROM sources", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "committed"
    );
    writer.execute_batch("ROLLBACK").unwrap();
    Store::open_read_only(&backup.0).unwrap().verify().unwrap();
}
#[test]
fn foreign_key_and_fts_row_corruption_are_detected() {
    let db = Database::new();
    drop(Store::open(&db.0).unwrap());
    let conn = Connection::open(&db.0).unwrap();
    conn.execute_batch(
        "INSERT INTO memory_fts(memory_id,claim) VALUES('missing','synthetic orphan');",
    )
    .unwrap();
    assert!(Store::open_read_only(&db.0).unwrap().verify().is_err());
}

#[test]
fn strict_writer_never_creates_or_migrates_an_existing_target() {
    let db = Database::new();
    assert!(Store::open_existing(&db.0).is_err());
    assert!(!db.0.exists());
    let conn = Connection::open(&db.0).unwrap();
    conn.execute_batch(include_str!("../../../migrations/001_initial.sql"))
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO schema_migrations VALUES(1,?1)",
        [sha256(include_bytes!(
            "../../../migrations/001_initial.sql"
        ))],
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version=1").unwrap();
    drop(conn);
    let bytes = std::fs::read(&db.0).unwrap();
    assert!(Store::open_existing(&db.0).is_err());
    assert_eq!(std::fs::read(&db.0).unwrap(), bytes);
    drop(Store::open(&db.0).unwrap());
    Store::open_existing(&db.0).unwrap().verify().unwrap();
}
#[test]
fn database_growth_capacity_rejects_oversize_transaction_without_partial_memory() {
    use kouhai_core::{Candidate, Coverage, Evidence, Sensitivity, SourceRef};
    let mut store = Store::in_memory().unwrap();
    assert!(store.set_storage_capacity(1).is_err());
    store.set_storage_capacity(512 * 1024).unwrap();
    let source = SourceRef {
        id: store
            .register_source("fixture://capacity", b"synthetic", Coverage::Synthetic)
            .unwrap(),
        locator: "synthetic".into(),
    };
    assert!(store
        .propose(Candidate {
            claim: &"a".repeat(2 * 1024 * 1024),
            source: &source,
            evidence: Evidence::Observed,
            sensitivity: Sensitivity::Private,
            valid_until: None
        })
        .is_err());
    assert_eq!(store.verify().unwrap().memories, 0);
}
