//! Evidence is an immutable historical projection, separate from authorized semantic memory.
use crate::{sha256, Error, Result, Store, EVIDENCE_MIGRATION, MIGRATION, SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags};
use std::{fs, os::unix::fs::OpenOptionsExt, path::Path};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreIntegrity {
    pub sqlite_version: String,
    pub schema_version: i64,
    pub memories: u64,
    pub memory_indexed: u64,
    pub evidence_records: u64,
    pub evidence_indexed: u64,
    pub evidence_non_indexable: u64,
    pub evidence_observations: u64,
    pub evidence_batches: u64,
    pub evidence_attempts: u64,
    pub pending_batches: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceBatch {
    pub batch_id: String,
    pub source_sha: String,
    pub manifest_sha: String,
    pub archive_relpath: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceJournal {
    pub batch: EvidenceBatch,
    pub plan_json: String,
    pub plan_sha: String,
    pub state: String,
    pub finalized: bool,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRecord {
    pub canonical_id: String,
    pub content_sha: String,
    pub version_sha: String,
    pub conversation_id: String,
    pub source_conversation_id: String,
    pub source_node_id: String,
    pub source_message_id: Option<String>,
    pub event_index: u64,
    pub node_index: u64,
    pub source_start: u64,
    pub source_end: u64,
    pub role: String,
    pub content_type: String,
    pub text: Option<String>,
    pub canonical_json: String,
    pub provenance_json: String,
    pub graph_json: String,
    pub restoration_status: String,
    pub index_status: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvidenceImportResult {
    pub new_records: u64,
    pub unchanged_records: u64,
    pub conflicts: u64,
}

type SchemaShape = Vec<(String, String, String, String)>;
fn schema_shape(conn: &Connection) -> Result<SchemaShape> {
    let mut stmt = conn.prepare("SELECT name,type,tbl_name,sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}
pub(crate) fn check_schema(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        return Err(Error::UnsupportedSchema);
    }
    let count: i64 = conn.query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))?;
    if count != 2 {
        return Err(Error::UnsupportedSchema);
    }
    for (version, sql) in [(1, MIGRATION), (2, EVIDENCE_MIGRATION)] {
        let checksum: String = conn.query_row(
            "SELECT sha256 FROM schema_migrations WHERE version=?1",
            [version],
            |r| r.get(0),
        )?;
        if checksum != sha256(sql.as_bytes()) {
            return Err(Error::UnsupportedSchema);
        }
    }
    // Verify actual tables, indexes and triggers as well as the recorded migration hashes.
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(MIGRATION)?;
    expected.execute_batch(
        "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;",
    )?;
    expected.execute_batch(EVIDENCE_MIGRATION)?;
    if schema_shape(conn)? != schema_shape(&expected)? {
        return Err(Error::UnsupportedSchema);
    }
    Ok(())
}
fn count(conn: &Connection, sql: &str) -> Result<u64> {
    Ok(conn.query_row(sql, [], |r| r.get(0))?)
}
fn invariant(conn: &Connection, sql: &str) -> Result<()> {
    if count(conn, sql)? != 0 {
        return Err(Error::Invalid("core_integrity_mismatch"));
    }
    Ok(())
}
struct TemporarySnapshot(std::path::PathBuf);
impl Drop for TemporarySnapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        for suffix in ["-journal", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{suffix}", self.0.display()));
        }
    }
}
impl Store {
    /// This opener cannot initialize, migrate, recover, or write the target database.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        check_schema(&conn)?;
        Ok(Self { conn })
    }
    /// Opens an existing current-version Core for explicit recovery or writes.
    /// Unlike `open`, this never creates a file or performs a schema migration.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
        check_schema(&conn)?;
        Ok(Self { conn })
    }
    /// Explicit recovery maintenance asks SQLite to complete its own rollback/WAL
    /// cleanup, including a cold journal left before a crashed transaction spilled.
    /// Never unlink a journal manually: SQLite owns transaction-state recovery.
    pub fn recover_transaction_state(&mut self) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        check_schema(&tx)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(())
    }
    /// Bounds database growth on this connection. Existing oversize data is rejected.
    pub fn set_storage_capacity(&self, max_bytes: u64) -> Result<()> {
        let page_size: u64 = self.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let limit = max_bytes / page_size;
        if limit == 0 || limit > i64::MAX as u64 {
            return Err(Error::Invalid("invalid_storage_capacity"));
        }
        self.conn.pragma_update(None, "max_page_count", limit)?;
        let actual: u64 = self
            .conn
            .query_row("PRAGMA max_page_count", [], |r| r.get(0))?;
        if actual > limit {
            return Err(Error::Invalid("core_database_too_large"));
        }
        Ok(())
    }
    /// Consistent SQLite snapshot, including committed WAL pages. Caller coordinates
    /// archive files with its store lock. Never copies a running database file.
    pub fn snapshot_to(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let path_text = path.to_str().ok_or(Error::Invalid("snapshot_path"))?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| Error::Invalid("snapshot_target_exists_or_inaccessible"))?;
        drop(file);
        if let Err(error) = self.conn.execute("VACUUM INTO ?1", [path_text]) {
            let _ = fs::remove_file(path);
            return Err(Error::Sql(error));
        }
        fs::OpenOptions::new()
            .read(true)
            .open(path)
            .and_then(|f| f.sync_all())
            .map_err(|_| Error::Invalid("snapshot_sync_failed"))?;
        Ok(())
    }
    /// Full read-only target verification. FTS5's write-shaped integrity command
    /// executes only against a private disposable consistent snapshot.
    pub fn verify(&self) -> Result<CoreIntegrity> {
        check_schema(&self.conn)?;
        let results: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if results != "ok" {
            return Err(Error::Invalid("sqlite_integrity_failed"));
        }
        let mut fk = self.conn.prepare("PRAGMA foreign_key_check")?;
        if fk.query([])?.next()?.is_some() {
            return Err(Error::Invalid("foreign_key_integrity_failed"));
        }
        invariant(&self.conn, "SELECT count(*) FROM memories m LEFT JOIN memory_fts f ON f.rowid=m.row_id WHERE m.state='active' AND m.consent='granted' AND (f.rowid IS NULL OR f.memory_id!=m.id OR f.claim!=m.claim)")?;
        invariant(&self.conn, "SELECT count(*) FROM memory_fts f LEFT JOIN memories m ON m.row_id=f.rowid WHERE m.row_id IS NULL OR m.state!='active' OR m.consent!='granted' OR f.memory_id!=m.id OR f.claim!=m.claim")?;
        invariant(&self.conn, "SELECT count(*) FROM evidence_messages m LEFT JOIN evidence_fts f ON f.rowid=m.row_id WHERE m.index_status='indexed' AND (f.rowid IS NULL OR f.canonical_id!=m.canonical_id OR f.available_text!=m.available_text)")?;
        invariant(&self.conn, "SELECT count(*) FROM evidence_fts f LEFT JOIN evidence_messages m ON m.row_id=f.rowid WHERE m.row_id IS NULL OR m.index_status!='indexed' OR f.canonical_id!=m.canonical_id OR f.available_text!=m.available_text")?;
        invariant(&self.conn, "SELECT count(*) FROM evidence_messages m JOIN evidence_batches b ON b.batch_id=m.first_batch WHERE b.state!='committed'")?;
        invariant(&self.conn, "SELECT count(*) FROM evidence_observations o JOIN evidence_batches b ON b.batch_id=o.batch_id WHERE b.state!='committed'")?;
        let temporary = TemporarySnapshot(
            std::env::temp_dir().join(format!("kouhai-core-verify-{}.sqlite", Uuid::new_v4())),
        );
        self.snapshot_to(&temporary.0)?;
        let snapshot = Connection::open(&temporary.0)?;
        snapshot.execute(
            "INSERT INTO memory_fts(memory_fts) VALUES('integrity-check')",
            [],
        )?;
        snapshot.execute(
            "INSERT INTO evidence_fts(evidence_fts) VALUES('integrity-check')",
            [],
        )?;
        drop(snapshot);
        Ok(CoreIntegrity {
            sqlite_version: self
                .conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))?,
            schema_version: SCHEMA_VERSION,
            memories: count(&self.conn, "SELECT count(*) FROM memories")?,
            memory_indexed: count(&self.conn, "SELECT count(*) FROM memory_fts")?,
            evidence_records: count(&self.conn, "SELECT count(*) FROM evidence_messages")?,
            evidence_indexed: count(&self.conn, "SELECT count(*) FROM evidence_fts")?,
            evidence_non_indexable: count(
                &self.conn,
                "SELECT count(*) FROM evidence_messages WHERE index_status='no_text'",
            )?,
            evidence_observations: count(&self.conn, "SELECT count(*) FROM evidence_observations")?,
            evidence_batches: count(
                &self.conn,
                "SELECT count(*) FROM evidence_batches WHERE state='committed'",
            )?,
            evidence_attempts: count(&self.conn, "SELECT count(*) FROM evidence_attempts")?,
            pending_batches: count(
                &self.conn,
                "SELECT count(*) FROM evidence_batches WHERE finalized=0",
            )?,
        })
    }
}

fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn validate_record(record: &EvidenceRecord) -> Result<()> {
    if !is_digest(&record.canonical_id)
        || !is_digest(&record.content_sha)
        || !is_digest(&record.version_sha)
        || !is_digest(&record.conversation_id)
        || record.source_node_id.is_empty()
        || record.source_conversation_id.is_empty()
        || record.source_end < record.source_start
        || [
            record.event_index,
            record.node_index,
            record.source_start,
            record.source_end,
        ]
        .iter()
        .any(|n| *n > i64::MAX as u64)
        || !matches!(
            record.restoration_status.as_str(),
            "fully_preserved"
                | "text_preserved"
                | "metadata_reference_only"
                | "partial"
                | "unsupported"
                | "unrecoverable"
        )
        || match (record.index_status.as_str(), record.text.as_deref()) {
            ("indexed", Some(text)) => text.trim().is_empty(),
            ("no_text", None) => false,
            _ => true,
        }
    {
        return Err(Error::Invalid("invalid_evidence_record"));
    }
    Ok(())
}
fn evidence_fault(point: &str) {
    #[cfg(feature = "fault-injection")]
    if std::env::var("KOUHAI_CORE_FAILPOINT").ok().as_deref() == Some(point) {
        std::process::exit(86);
    }
    #[cfg(not(feature = "fault-injection"))]
    let _ = point;
}
fn read_journal(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvidenceJournal> {
    Ok(EvidenceJournal {
        batch: EvidenceBatch {
            batch_id: row.get(0)?,
            source_sha: row.get(1)?,
            manifest_sha: row.get(2)?,
            archive_relpath: row.get(3)?,
        },
        plan_json: row.get(4)?,
        plan_sha: row.get(5)?,
        state: row.get(6)?,
        finalized: row.get(7)?,
    })
}
fn journal(conn: &Connection, batch_id: &str) -> Result<Option<EvidenceJournal>> {
    use rusqlite::OptionalExtension;
    Ok(conn.query_row("SELECT batch_id,source_sha,manifest_sha,archive_relpath,plan_json,plan_sha,state,finalized FROM evidence_batches WHERE batch_id=?1", [batch_id], read_journal).optional()?)
}
fn attempt(conn: &Connection, batch_id: &str, outcome: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO evidence_attempts(attempt_id,batch_id,outcome) VALUES(?1,?2,?3)",
        rusqlite::params![Uuid::new_v4().to_string(), batch_id, outcome],
    )?;
    Ok(())
}
fn verify_projection(conn: &Connection, batch_id: &str, records: &[EvidenceRecord]) -> Result<()> {
    use rusqlite::params;
    let batch = journal(conn, batch_id)?.ok_or(Error::Invalid("evidence_batch_missing"))?;
    if batch.state != "committed" {
        return Err(Error::Invalid("evidence_batch_uncommitted"));
    }
    let observed: u64 = conn.query_row(
        "SELECT count(*) FROM evidence_observations WHERE batch_id=?1",
        [batch_id],
        |r| r.get(0),
    )?;
    if observed != records.len() as u64 {
        return Err(Error::Invalid("evidence_projection_count_mismatch"));
    }
    for (index, record) in records.iter().enumerate() {
        validate_record(record)?;
        let matches: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM evidence_observations o JOIN evidence_messages m ON m.canonical_id=o.canonical_id WHERE o.batch_id=?1 AND o.record_index=?2 AND o.canonical_id=?3 AND o.version_sha=?4 AND o.event_index=?5 AND o.node_index=?6 AND o.source_start=?7 AND o.source_end=?8 AND o.canonical_json=?9 AND o.provenance_json=?10 AND o.graph_json=?11 AND m.content_sha=?12 AND m.available_text IS ?13 AND m.index_status=?14)",
            params![batch_id,index as i64,record.canonical_id,record.version_sha,record.event_index,record.node_index,record.source_start,record.source_end,record.canonical_json,record.provenance_json,record.graph_json,record.content_sha,record.text,record.index_status], |r| r.get(0))?;
        if !matches {
            return Err(Error::Invalid("evidence_observation_mismatch"));
        }
        let first_matches: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM evidence_messages WHERE canonical_id=?1 AND (first_batch!=?2 OR (conversation_id=?3 AND source_conversation_id=?4 AND source_node_id=?5 AND source_message_id IS ?6 AND role=?7 AND content_type=?8 AND canonical_json=?9 AND provenance_json=?10 AND graph_json=?11 AND restoration_status=?12)))",
            params![record.canonical_id,batch_id,record.conversation_id,record.source_conversation_id,record.source_node_id,record.source_message_id,record.role,record.content_type,record.canonical_json,record.provenance_json,record.graph_json,record.restoration_status], |r| r.get(0))?;
        if !first_matches {
            return Err(Error::Invalid("evidence_record_mapping_mismatch"));
        }
    }
    Ok(())
}
impl Store {
    pub fn evidence_batch(&self, batch_id: &str) -> Result<Option<EvidenceJournal>> {
        journal(&self.conn, batch_id)
    }
    pub fn evidence_batches(&self) -> Result<Vec<EvidenceJournal>> {
        let mut query = self.conn.prepare("SELECT batch_id,source_sha,manifest_sha,archive_relpath,plan_json,plan_sha,state,finalized FROM evidence_batches ORDER BY batch_id")?;
        let rows = query.query_map([], read_journal)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn pending_evidence(&self) -> Result<Vec<EvidenceJournal>> {
        Ok(self
            .evidence_batches()?
            .into_iter()
            .filter(|batch| !batch.finalized)
            .collect())
    }
    pub fn evidence_record_digest(&self, canonical_id: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row(
                "SELECT content_sha FROM evidence_messages WHERE canonical_id=?1",
                [canonical_id],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// Records a validated immutable plan. Reopening an identical aborted plan is
    /// allowed; a different descriptor or plan can never overwrite its identity.
    pub fn stage_evidence(
        &mut self,
        batch: &EvidenceBatch,
        plan_json: &str,
        plan_sha: &str,
    ) -> Result<()> {
        use rusqlite::params;
        if !is_digest(&batch.batch_id)
            || !is_digest(&batch.source_sha)
            || !is_digest(&batch.manifest_sha)
            || sha256(plan_json.as_bytes()) != plan_sha
            || batch.archive_relpath.is_empty()
            || Path::new(&batch.archive_relpath).is_absolute()
            || Path::new(&batch.archive_relpath)
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_)))
        {
            return Err(Error::Invalid("invalid_evidence_plan"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(previous) = journal(&tx, &batch.batch_id)? {
            if previous.batch != *batch
                || previous.plan_json != plan_json
                || previous.plan_sha != plan_sha
            {
                return Err(Error::Conflict);
            }
            if previous.state == "aborted" {
                tx.execute(
                    "UPDATE evidence_batches SET state='staging',finalized=0 WHERE batch_id=?1",
                    [&batch.batch_id],
                )?;
            }
        } else {
            tx.execute("INSERT INTO evidence_batches(batch_id,source_sha,manifest_sha,archive_relpath,plan_json,plan_sha,state) VALUES(?1,?2,?3,?4,?5,?6,'staging')", params![batch.batch_id,batch.source_sha,batch.manifest_sha,batch.archive_relpath,plan_json,plan_sha])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn prepare_evidence(&mut self, batch_id: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let batch = journal(&tx, batch_id)?.ok_or(Error::Invalid("evidence_batch_missing"))?;
        match batch.state.as_str() {
            "staging" => {
                tx.execute(
                    "UPDATE evidence_batches SET state='prepared' WHERE batch_id=?1",
                    [batch_id],
                )?;
            }
            "prepared" | "committed" => {}
            _ => return Err(Error::Invalid("evidence_batch_not_preparable")),
        }
        tx.commit()?;
        Ok(())
    }
    /// Immutable metadata, observations, FTS and committed visibility move in one
    /// SQLite transaction, after the caller has durably published validated files.
    pub fn commit_evidence(
        &mut self,
        batch_id: &str,
        records: &[EvidenceRecord],
    ) -> Result<EvidenceImportResult> {
        use rusqlite::{params, OptionalExtension};
        let mut unique = std::collections::BTreeSet::new();
        for record in records {
            validate_record(record)?;
            if !unique.insert(&record.canonical_id) {
                return Err(Error::Invalid("duplicate_evidence_identity"));
            }
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let batch = journal(&tx, batch_id)?.ok_or(Error::Invalid("evidence_batch_missing"))?;
        if batch.state == "committed" {
            verify_projection(&tx, batch_id, records)?;
            attempt(&tx, batch_id, "no_op")?;
            tx.commit()?;
            return Ok(EvidenceImportResult {
                unchanged_records: records.len() as u64,
                ..Default::default()
            });
        }
        if batch.state != "prepared" {
            return Err(Error::Invalid("evidence_batch_not_prepared"));
        }
        let mut outcome = EvidenceImportResult::default();
        for (index, record) in records.iter().enumerate() {
            let previous: Option<(String, Option<String>, String)> = tx.query_row("SELECT content_sha,available_text,index_status FROM evidence_messages WHERE canonical_id=?1", [&record.canonical_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            if let Some((sha, text, index_status)) = previous {
                if sha != record.content_sha
                    || text != record.text
                    || index_status != record.index_status
                {
                    return Err(Error::Conflict);
                }
                outcome.unchanged_records += 1;
            } else {
                tx.execute("INSERT INTO evidence_messages(canonical_id,content_sha,first_batch,conversation_id,source_conversation_id,source_node_id,source_message_id,role,content_type,available_text,canonical_json,provenance_json,graph_json,restoration_status,index_status) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)", params![record.canonical_id,record.content_sha,batch_id,record.conversation_id,record.source_conversation_id,record.source_node_id,record.source_message_id,record.role,record.content_type,record.text,record.canonical_json,record.provenance_json,record.graph_json,record.restoration_status,record.index_status])?;
                outcome.new_records += 1;
            }
            tx.execute("INSERT INTO evidence_observations(batch_id,record_index,canonical_id,version_sha,event_index,node_index,source_start,source_end,canonical_json,provenance_json,graph_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)", params![batch_id,index as i64,record.canonical_id,record.version_sha,record.event_index,record.node_index,record.source_start,record.source_end,record.canonical_json,record.provenance_json,record.graph_json])?;
        }
        tx.execute(
            "UPDATE evidence_batches SET state='committed' WHERE batch_id=?1",
            [batch_id],
        )?;
        attempt(&tx, batch_id, "committed")?;
        evidence_fault("before_sqlite_commit");
        tx.commit()?;
        Ok(outcome)
    }
    pub fn finalize_evidence(&mut self, batch_id: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE evidence_batches SET finalized=1 WHERE batch_id=?1 AND state='committed'",
            [batch_id],
        )?;
        if changed != 1 {
            return Err(Error::Invalid("evidence_batch_not_committed"));
        }
        Ok(())
    }
    pub fn abort_evidence(&mut self, batch_id: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let batch = journal(&tx, batch_id)?.ok_or(Error::Invalid("evidence_batch_missing"))?;
        if batch.state == "aborted" {
            return Ok(());
        }
        if batch.state != "staging" {
            return Err(Error::Invalid("prepared_evidence_requires_recovery"));
        }
        tx.execute(
            "UPDATE evidence_batches SET state='aborted',finalized=1 WHERE batch_id=?1",
            [batch_id],
        )?;
        attempt(&tx, batch_id, "aborted")?;
        tx.commit()?;
        Ok(())
    }
    pub fn record_evidence_attempt(&self, batch_id: &str, outcome: &str) -> Result<()> {
        if !is_digest(batch_id)
            || !matches!(outcome, "no_op" | "recovered" | "conflict")
            || (outcome != "conflict" && journal(&self.conn, batch_id)?.is_none())
        {
            return Err(Error::Invalid("invalid_evidence_attempt"));
        }
        attempt(&self.conn, batch_id, outcome)
    }
    pub fn verify_evidence_projection(
        &self,
        batch_id: &str,
        records: &[EvidenceRecord],
    ) -> Result<()> {
        verify_projection(&self.conn, batch_id, records)
    }
    /// Rebuild only the evidence-derived index. Semantic authorization is unchanged.
    pub fn rebuild_evidence_index(&mut self) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM evidence_fts", [])?;
        evidence_fault("index_rebuild");
        tx.execute("INSERT INTO evidence_fts(rowid,canonical_id,available_text) SELECT m.row_id,m.canonical_id,m.available_text FROM evidence_messages m JOIN evidence_batches b ON b.batch_id=m.first_batch WHERE b.state='committed' AND m.index_status='indexed'", [])?;
        tx.execute(
            "INSERT INTO evidence_fts(evidence_fts) VALUES('integrity-check')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }
}
