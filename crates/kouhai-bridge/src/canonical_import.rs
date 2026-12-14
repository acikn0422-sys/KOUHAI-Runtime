//! Optional canonical evidence extension of MB-002 Archive, never Memory Core.
//! All readers use committed journal state. No grants, facts, FTS or legacy maps are created.
use super::{connection_with_limit, fingerprint, hash, json, sql, Archive, Marker, SQL};
use crate::archive_fs::{Dir, StoreLock};
use crate::canonical::{Block, Canonical, Field, Identity, Locator, Provenance};
use crate::importer::{
    self,
    report::{now, ImportReport, IMPORTER_VERSION},
    validation::{self, Diagnostic, Severity},
    AdapterOptions, ImportLimits, Normalized, TimestampUnit,
};
use crate::{read_input_with_limit, sha256, Error, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
const EXT_SQL: &str = include_str!("canonical_import_schema.sql");
const EXT_VERSION: &str = "kouhai.bridge.canonical-store.v2";
const PLAN_VERSION: &str = "kouhai.bridge.import-plan.v2";
const LIMIT: usize = 256 * 1024 * 1024;
const MAX_DATABASE_BYTES: u64 = 1024 * 1024 * 1024;
/// Explicit per-attempt policy, bound into the durable plan and batch identity.
/// Defaults remain strict and do not enable real-source writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportConfig {
    pub limits: ImportLimits,
    pub quarantine_empty_entries: bool,
    pub isolated_real: bool,
}

const MAX_BATCHES: i64 = 128;
const MAX_ATTEMPTS: i64 = 1024;
fn fault(point: &str) {
    #[cfg(feature = "fault-injection")]
    if std::env::var("KOUHAI_CANONICAL_FAILPOINT").ok().as_deref() == Some(point) {
        std::process::exit(86);
    }
    #[cfg(not(feature = "fault-injection"))]
    let _ = point;
}
fn key(id: &Identity) -> Result<String> {
    match id {
        Identity::Resolved { key } if hash(key) => Ok(key.clone()),
        _ => Err(Error("invalid_canonical_identity")),
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlannedRecord {
    canonical_id: String,
    content_sha: String,
    version_sha: String,
    conversation_id: String,
    event_index: usize,
    node_index: usize,
    byte_range: [usize; 2],
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema_version: String,
    importer_version: String,
    batch_id: String,
    source_sha: String,
    canonical_schema_version: String,
    time_unit: String,
    target_sha: String,
    config: ImportConfig,
    entry_quarantine: Vec<validation::QuarantinedEntry>,
    files: BTreeMap<String, String>,
    records: Vec<PlannedRecord>,
    validation: validation::Validation,
}
struct Session {
    root: Dir,
    files: Dir,
    conn: Connection,
    _lock: StoreLock,
    isolated_real: bool,
}
fn validate_root(root: &Dir) -> Result<()> {
    for name in root.names()? {
        if ![
            "marker.json",
            "lock",
            "index.sqlite",
            "index.sqlite-journal",
            "objects",
            "tombstones",
            "canonical-import",
        ]
        .contains(&name.as_str())
        {
            return Err(Error("unexpected_store_entry"));
        }
    }
    Ok(())
}
impl Session {
    fn open(path: &Path, write: bool) -> Result<Self> {
        let root = Dir::root(path, false)?;
        validate_root(&root)?;
        let lock = root.lock()?;
        let marker: Marker = serde_json::from_slice(&root.read("marker.json", 4096)?)
            .map_err(|_| Error("invalid_store_marker"))?;
        if marker.schema != "kouhai.bridge.store.v1" {
            return Err(Error("unsupported_archive_schema"));
        }
        if root
            .open("index.sqlite", false)?
            .metadata()
            .map_err(|_| Error("archive_io_failed"))?
            .len()
            > MAX_DATABASE_BYTES
        {
            return Err(Error("archive_database_too_large"));
        }
        if root.exists("index.sqlite-journal")? {
            let f = root.open("index.sqlite-journal", false)?;
            if !write && f.metadata().map_err(|_| Error("archive_io_failed"))?.len() > 0 {
                return Err(Error("recovery_required"));
            }
        }
        let conn = if write {
            connection_with_limit(&root, MAX_DATABASE_BYTES)?
        } else {
            sql(Connection::open_with_flags(
                root.path.join("index.sqlite"),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ))?
        };
        let version: i64 = sql(conn.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
        let meta = |name: &str| -> Result<String> {
            sql(
                conn.query_row("SELECT value FROM metadata WHERE key=?1", [name], |r| {
                    r.get(0)
                }),
            )
        };
        if version != 4
            || meta("schema_sha")? != sha256(SQL.as_bytes())
            || meta("store_id")? != marker.store_id
            || meta("canonical_schema_sha")? != sha256(EXT_SQL.as_bytes())
            || meta("canonical_store_version")? != EXT_VERSION
        {
            return Err(Error("unsupported_canonical_store"));
        }
        let isolated_real = match meta("canonical_execution_scope")?.as_str() {
            "synthetic" => false,
            "isolated_real" => true,
            _ => return Err(Error("unsupported_canonical_scope")),
        };
        if write {
            let page_size: u64 = sql(conn.query_row("PRAGMA page_size", [], |r| r.get(0)))?;
            sql(conn.pragma_update(None, "max_page_count", MAX_DATABASE_BYTES / page_size))?;
        }
        let check: String = sql(conn.query_row("PRAGMA quick_check", [], |r| r.get(0)))?;
        let fk: i64 = sql(conn.query_row(
            "SELECT count(*) FROM pragma_foreign_key_check",
            [],
            |r| r.get(0),
        ))?;
        if check != "ok" || fk != 0 {
            return Err(Error("archive_database_integrity_failed"));
        }
        let files = root.sub("canonical-import", false)?;
        let out = Self {
            root,
            files,
            conn,
            _lock: lock,
            isolated_real,
        };
        out.check_capacity()?;
        Ok(out)
    }
    fn check_capacity(&self) -> Result<()> {
        let n: i64 = sql(self
            .conn
            .query_row("SELECT count(*) FROM ci_batches", [], |r| r.get(0)))?;
        let a: i64 = sql(self
            .conn
            .query_row("SELECT count(*) FROM ci_attempts", [], |r| r.get(0)))?;
        if n > MAX_BATCHES || a > MAX_ATTEMPTS {
            return Err(Error("import_capacity_exceeded"));
        }
        Ok(())
    }
    fn target_sha(&self) -> Result<String> {
        let mut st = sql(self.conn.prepare(
            "SELECT canonical_id,content_sha,first_batch FROM ci_records ORDER BY canonical_id",
        ))?;
        let rows = sql(st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }))?;
        let records = sql(rows.collect::<rusqlite::Result<Vec<_>>>())?;
        let mut st=sql(self.conn.prepare("SELECT batch_id,manifest_sha FROM ci_batches WHERE state='committed' ORDER BY batch_id"))?;
        let rows = sql(st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))))?;
        let batches = sql(rows.collect::<rusqlite::Result<Vec<_>>>())?;
        Ok(fingerprint(&(records, batches)))
    }
    fn pending(&self) -> Result<bool> {
        Ok(sql(self.conn.query_row("SELECT count(*) FROM ci_batches WHERE state IN ('staging','prepared','committing') OR (state='committed' AND finalized=0)",[],|r|r.get::<_,i64>(0)))?>0)
    }
    fn history(&self, report: &ImportReport) -> Result<()> {
        sql(self.conn.execute("INSERT INTO ci_attempts VALUES(?1,?2,?3,?4) ON CONFLICT(attempt_id) DO UPDATE SET status=excluded.status,report=excluded.report",params![report.attempt_id,report.batch_id,report.final_status,String::from_utf8(json(report)?).map_err(|_|Error("serialization_failed"))?]))?;
        Ok(())
    }
    fn reconcile(&self, n: &Normalized, r: &mut ImportReport) -> Result<()> {
        r.counts.new_records = Some(0);
        r.counts.unchanged_records = Some(0);
        r.counts.conflicts = Some(0);
        for (i, m) in n.records().iter().enumerate() {
            let Identity::Resolved { key } = &m.canonical_id else {
                continue;
            };
            let old: Option<String> = sql(self
                .conn
                .query_row(
                    "SELECT content_sha FROM ci_records WHERE canonical_id=?1",
                    [key],
                    |r| r.get(0),
                )
                .optional())?;
            match old {
                None => *r.counts.new_records.as_mut().unwrap() += 1,
                Some(old) if old == m.content_sha256 => {
                    *r.counts.unchanged_records.as_mut().unwrap() += 1
                }
                Some(_) => {
                    *r.counts.conflicts.as_mut().unwrap() += 1;
                    let msg = n.canonical().events[m.event_index].nodes[m.node_index]
                        .message
                        .value()
                        .ok_or(Error("invalid_record_mapping"))?;
                    let mut d = Diagnostic::new(
                        "persisted_identity_conflict",
                        Severity::Error,
                        &n.canonical().source.sha256,
                    )
                    .at(&msg.raw, Some(m.event_index), Some(m.node_index));
                    d.canonical_identity = Some(key.clone());
                    d.conversation_identity =
                        Some(self::key(&n.canonical().events[m.event_index].identity)?);
                    d.context.insert("record_index".into(), i);
                    r.validation.push(d);
                }
            }
        }
        let previous: Option<String> = sql(self
            .conn
            .query_row(
                "SELECT state FROM ci_batches WHERE batch_id=?1",
                [r.batch_id.as_ref().unwrap()],
                |r| r.get(0),
            )
            .optional())?;
        r.previously_committed_batch = previous.as_deref() == Some("committed");
        Ok(())
    }
    fn verify_all(&self) -> Result<()> {
        let mut st = sql(self.conn.prepare(
            "SELECT batch_id,plan,state,manifest_sha,source_sha FROM ci_batches ORDER BY batch_id",
        ))?;
        let rows = sql(st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }))?;
        let mut allowed = BTreeSet::new();
        let mut observations = 0;
        let mut quarantined_entries = 0;
        for row in rows {
            let (batch, p, state, digest, source_sha) = sql(row)?;
            let plan = parse_plan(&p, &batch, &digest)?;
            if plan.source_sha != source_sha {
                return Err(Error("import_source_metadata_mismatch"));
            }
            if state == "committed" {
                self.verify_files(&plan, false)?;
                self.verify_db(&plan)?;
                observations += plan.records.len();
                quarantined_entries += plan.entry_quarantine.len();
            }
            if state != "aborted" {
                for ext in plan
                    .files
                    .keys()
                    .map(String::as_str)
                    .chain(std::iter::once("manifest.json"))
                {
                    allowed.insert(format!("{batch}.{ext}"));
                    if state != "committed" {
                        allowed.insert(format!("{batch}.{ext}.tmp"));
                    }
                }
            }
        }
        for name in self.files.names()? {
            if !allowed.contains(&name) {
                return Err(Error("unowned_import_file"));
            }
            drop(self.files.open(&name, false)?);
        }
        let count: i64 =
            sql(self
                .conn
                .query_row("SELECT count(*) FROM ci_observations", [], |r| r.get(0)))?;
        let dangling:i64=sql(self.conn.query_row("SELECT count(*) FROM ci_records r WHERE NOT EXISTS(SELECT 1 FROM ci_observations o WHERE o.canonical_id=r.canonical_id AND o.batch_id=r.first_batch)",[],|r|r.get(0)))?;
        let qcount: i64 =
            sql(self
                .conn
                .query_row("SELECT count(*) FROM ci_entry_quarantine", [], |r| r.get(0)))?;
        if count != observations as i64 || dangling != 0 || qcount != quarantined_entries as i64 {
            return Err(Error("import_index_integrity_failed"));
        }
        Ok(())
    }
    fn verify_db(&self, p: &Plan) -> Result<()> {
        let count: i64 = sql(self.conn.query_row(
            "SELECT count(*) FROM ci_observations WHERE batch_id=?1",
            [&p.batch_id],
            |r| r.get(0),
        ))?;
        if count != p.records.len() as i64 {
            return Err(Error("import_index_integrity_failed"));
        }
        for (i, m) in p.records.iter().enumerate() {
            let found:i64=sql(self.conn.query_row("SELECT count(*) FROM ci_observations o JOIN ci_records r ON r.canonical_id=o.canonical_id WHERE o.batch_id=?1 AND o.record_index=?2 AND o.canonical_id=?3 AND r.content_sha=?4 AND o.version_sha=?5 AND o.conversation_id=?6 AND o.event_index=?7 AND o.node_index=?8 AND o.source_start=?9 AND o.source_end=?10",params![p.batch_id,i as i64,m.canonical_id,m.content_sha,m.version_sha,m.conversation_id,m.event_index as i64,m.node_index as i64,m.byte_range[0] as i64,m.byte_range[1] as i64],|r|r.get(0)))?;
            if found != 1 {
                return Err(Error("import_index_integrity_failed"));
            }
        }
        let qcount: i64 = sql(self.conn.query_row(
            "SELECT count(*) FROM ci_entry_quarantine WHERE batch_id=?1",
            [&p.batch_id],
            |r| r.get(0),
        ))?;
        if qcount != p.entry_quarantine.len() as i64 {
            return Err(Error("entry_quarantine_integrity_failed"));
        }
        let raw = if p.entry_quarantine.is_empty() {
            vec![]
        } else {
            self.artifact(p, "raw", false)?
        };
        for q in &p.entry_quarantine {
            let Locator::Json {
                byte_range: [a, b], ..
            } = &q.raw
            else {
                return Err(Error("invalid_quarantine_locator"));
            };
            let slice = raw.get(*a..*b).ok_or(Error("invalid_quarantine_locator"))?;
            let found: i64 = sql(self.conn.query_row("SELECT count(*) FROM ci_entry_quarantine WHERE batch_id=?1 AND event_index=?2 AND source_sha=?3 AND source_start=?4 AND source_end=?5 AND entry_sha=?6 AND reason=?7 AND raw=?8",
                params![p.batch_id, q.event_index as i64, q.source_sha256, *a as i64, *b as i64, q.entry_sha256, q.reason, slice], |r| r.get(0)))?;
            if found != 1 {
                return Err(Error("entry_quarantine_integrity_failed"));
            }
        }
        Ok(())
    }
    fn artifact(&self, p: &Plan, ext: &str, staged: bool) -> Result<Vec<u8>> {
        let final_name = format!("{}.{}", p.batch_id, ext);
        let tmp = format!("{final_name}.tmp");
        let name = if self.files.exists(&final_name)? {
            final_name
        } else if staged {
            tmp
        } else {
            return Err(Error("committed_import_file_missing"));
        };
        self.files.read(&name, LIMIT)
    }
    fn verify_files(&self, p: &Plan, staged: bool) -> Result<Normalized> {
        for (ext, digest) in &p.files {
            if sha256(&self.artifact(p, ext, staged)?) != *digest {
                return Err(Error("staging_digest_mismatch"));
            }
        }
        if self.artifact(p, "manifest.json", staged)? != json(p)? {
            return Err(Error("manifest_integrity_failed"));
        }
        let c: Canonical = serde_json::from_slice(&self.artifact(p, "canonical.json", staged)?)
            .map_err(|_| Error("invalid_canonical_snapshot"))?;
        let raw = self.artifact(p, "raw", staged)?;
        let unit = match p.time_unit.as_str() {
            "seconds" => TimestampUnit::Seconds,
            "milliseconds" => TimestampUnit::Milliseconds,
            _ => return Err(Error("unsupported_timestamp_unit")),
        };
        let opts = AdapterOptions {
            namespace: c.source.namespace.clone(),
            batch_label: c.source.batch_label.clone(),
            input_path_hint: c.source.input_path_hint.clone(),
            provenance: c.source.provenance.clone(),
            fidelity: c.source.fidelity.clone(),
            time_unit: unit,
        };
        let n = importer::normalize_with_limits(&raw, &opts, p.config.limits)
            .map_err(|_| Error("staged_source_invalid"))?;
        if p.config.isolated_real && !self.isolated_real {
            return Err(Error("isolated_real_target_required"));
        }
        if c.source.provenance != Provenance::Synthetic
            && (!p.config.isolated_real || c.source.provenance != Provenance::ClaimedOriginalExport)
        {
            return Err(Error("unsupported_commit_provenance"));
        }
        if n.canonical() != &c
            || p.canonical_schema_version != c.schema_version.as_str()
            || !validation::validate_with_policy(&n, p.config.quarantine_empty_entries).passed()
            || batch_id(&n, &p.config) != p.batch_id
            || (if p.config.quarantine_empty_entries {
                validation::empty_entries(&n)
            } else {
                vec![]
            }) != p.entry_quarantine
            || records(&n)? != p.records
            || sha256(&raw) != p.source_sha
            || markdown(&n).as_bytes() != self.artifact(p, "md", staged)?
        {
            return Err(Error("staged_validation_failed"));
        }
        Ok(n)
    }
    fn finish_commit(&mut self, p: &Plan, r: &mut ImportReport, recovering: bool) -> Result<()> {
        let state: String = sql(self.conn.query_row(
            "SELECT state FROM ci_batches WHERE batch_id=?1",
            [&p.batch_id],
            |r| r.get(0),
        ))?;
        if state == "committed" {
            self.verify_files(p, false)?;
            self.verify_db(p)?;
        } else {
            self.verify_files(p, true)?;
            if p.target_sha != self.target_sha()? {
                return Err(Error("target_state_changed"));
            }
            sql(self.conn.execute(
                "UPDATE ci_batches SET state='committing',recovered=?2 WHERE batch_id=?1",
                params![p.batch_id, recovering],
            ))?;
            fault("committing");
            for (i, ext) in p
                .files
                .keys()
                .map(String::as_str)
                .chain(std::iter::once("manifest.json"))
                .enumerate()
            {
                let name = format!("{}.{}", p.batch_id, ext);
                if !self.files.exists(&name)? {
                    self.files.promote(&format!("{name}.tmp"), &name)?;
                }
                if i == 0 {
                    fault("after_first_publish");
                }
            }
            self.verify_files(p, false)?;
            let raw = if p.entry_quarantine.is_empty() {
                vec![]
            } else {
                self.artifact(p, "raw", false)?
            };
            let tx = sql(self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
            for q in &p.entry_quarantine {
                let Locator::Json {
                    byte_range: [a, b], ..
                } = &q.raw
                else {
                    return Err(Error("invalid_quarantine_locator"));
                };
                let slice = raw.get(*a..*b).ok_or(Error("invalid_quarantine_locator"))?;
                sql(tx.execute(
                    "INSERT INTO ci_entry_quarantine VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![
                        p.batch_id,
                        q.event_index as i64,
                        q.source_sha256,
                        *a as i64,
                        *b as i64,
                        q.entry_sha256,
                        q.reason,
                        slice
                    ],
                ))?;
            }
            for (i, m) in p.records.iter().enumerate() {
                sql(tx.execute(
                    "INSERT INTO ci_records VALUES(?1,?2,?3) ON CONFLICT(canonical_id) DO NOTHING",
                    params![m.canonical_id, m.content_sha, p.batch_id],
                ))?;
                let content: String = sql(tx.query_row(
                    "SELECT content_sha FROM ci_records WHERE canonical_id=?1",
                    [&m.canonical_id],
                    |r| r.get(0),
                ))?;
                if content != m.content_sha {
                    return Err(Error("persisted_identity_conflict"));
                }
                sql(tx.execute(
                    "INSERT INTO ci_observations VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![
                        p.batch_id,
                        i as i64,
                        m.canonical_id,
                        m.conversation_id,
                        m.event_index as i64,
                        m.node_index as i64,
                        m.version_sha,
                        m.byte_range[0] as i64,
                        m.byte_range[1] as i64
                    ],
                ))?;
            }
            let mut completed = r.clone();
            completed.counts.committed_records = completed.counts.new_records.unwrap_or(0);
            completed.transaction.files_published = p.files.len() + 1;
            completed.transaction.staging_status = "complete".into();
            completed.transaction.commit_status = "committed".into();
            completed.transaction.database_transaction_result = "committed".into();
            completed.transaction.recovery_status = if recovering {
                "recovered"
            } else {
                "not_required"
            }
            .into();
            completed.transaction.persistent_changes = true;
            completed.finish("committed");
            sql(tx.execute(
                "UPDATE ci_batches SET state='committed' WHERE batch_id=?1",
                [&p.batch_id],
            ))?;
            sql(tx.execute(
                "UPDATE ci_attempts SET status='committed',report=?2 WHERE attempt_id=?1",
                params![
                    completed.attempt_id,
                    String::from_utf8(json(&completed)?)
                        .map_err(|_| Error("serialization_failed"))?
                ],
            ))?;
            fault("before_sqlite_commit");
            sql(tx.commit())?;
            *r = completed;
            fault("after_sqlite_commit");
        }
        fault("finalization");
        if recovering {
            fault("recovery");
        }
        let tx = sql(self.conn.unchecked_transaction())?;
        sql(tx.execute("UPDATE ci_batches SET finalized=1,recovered=MAX(recovered,?2) WHERE batch_id=?1 AND finalized=0",params![p.batch_id,recovering]))?;
        if recovering {
            r.transaction.recovery_status = "recovered".into();
            r.ended_at_unix_ms = now();
            sql(tx.execute(
                "UPDATE ci_attempts SET report=?2 WHERE attempt_id=?1",
                params![
                    r.attempt_id,
                    String::from_utf8(json(r)?).map_err(|_| Error("serialization_failed"))?
                ],
            ))?;
        }
        sql(tx.commit())?;
        self.root.sync()?;
        Ok(())
    }
}
fn parse_plan(s: &str, batch: &str, digest: &str) -> Result<Plan> {
    if !hash(batch) || sha256(s.as_bytes()) != digest {
        return Err(Error("invalid_import_journal"));
    }
    let p: Plan = serde_json::from_str(s).map_err(|_| Error("invalid_import_journal"))?;
    if p.schema_version != PLAN_VERSION
        || p.importer_version != IMPORTER_VERSION
        || !matches!(
            p.canonical_schema_version.as_str(),
            "kouhai.canonical.v1" | "kouhai.canonical.v2"
        )
        || p.batch_id != batch
        || !hash(&p.source_sha)
        || !hash(&p.target_sha)
        || p.config.limits.validate().is_err()
        || p.records.len() > p.config.limits.max_nodes
        || p.entry_quarantine.len() > p.config.limits.max_conversations
        || (!p.config.quarantine_empty_entries && !p.entry_quarantine.is_empty())
        || p.files.keys().map(String::as_str).collect::<Vec<_>>() != ["canonical.json", "md", "raw"]
        || p.files.values().any(|v| !hash(v))
        || !p.validation.passed()
    {
        return Err(Error("unsupported_import_journal"));
    }
    Ok(p)
}
fn batch_id(n: &Normalized, config: &ImportConfig) -> String {
    let s = &n.canonical().source;
    fingerprint(&(
        "kouhai.bridge.batch.v2",
        &s.namespace,
        &s.sha256,
        &s.provenance,
        &s.fidelity,
        unit(n),
        IMPORTER_VERSION,
        config.quarantine_empty_entries,
    ))
}
fn unit(n: &Normalized) -> &str {
    match n.timestamp_unit() {
        TimestampUnit::Seconds => "seconds",
        TimestampUnit::Milliseconds => "milliseconds",
    }
}
fn records(n: &Normalized) -> Result<Vec<PlannedRecord>> {
    n.records()
        .iter()
        .map(|r| {
            let e = &n.canonical().events[r.event_index];
            let m = e.nodes[r.node_index]
                .message
                .value()
                .ok_or(Error("invalid_record_mapping"))?;
            Ok(PlannedRecord {
                canonical_id: key(&r.canonical_id)?,
                content_sha: r.content_sha256.clone(),
                version_sha: r.version_sha256.clone(),
                conversation_id: key(&e.identity)?,
                event_index: r.event_index,
                node_index: r.node_index,
                byte_range: match m.raw {
                    Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => byte_range,
                },
            })
        })
        .collect()
}
fn markdown(n: &Normalized) -> String {
    let mut s=format!("---\nschema_version: kouhai.bridge.canonical-archive.v1\nsource_sha256: {}\nstatus: unreviewed_evidence\n---\n\n# Imported conversation evidence\n",n.canonical().source.sha256);
    for e in &n.canonical().events {
        for node in &e.nodes {
            if let Some(m) = node.message.value() {
                s.push_str(&format!(
                    "\n## Message {}\n\n",
                    key(&m.identity).unwrap_or_default()
                ));
                if let Field::Value { value: blocks } = &m.content {
                    for b in blocks {
                        match b {
                            Block::Text { text, .. } => {
                                for line in text.lines() {
                                    s.push_str("> ");
                                    s.push_str(line);
                                    s.push('\n');
                                }
                            }
                            _ => s.push_str("[Non-text evidence retained in canonical snapshot]\n"),
                        }
                    }
                } else {
                    s.push_str(
                        "[Opaque content retained with source locator in canonical snapshot]\n",
                    );
                }
            }
        }
    }
    s
}
/// Only a new explicitly named archive can enable this extension. Existing archives are untouched.
pub fn init(path: &Path) -> Result<()> {
    init_with_scope(path, false)
}
/// Explicitly enables real provenance only for a newly created isolated evidence Archive.
/// This creates no Memory Core, facts, retrieval grants or FTS projection.
pub fn init_isolated(path: &Path) -> Result<()> {
    init_with_scope(path, true)
}
fn init_with_scope(path: &Path, isolated_real: bool) -> Result<()> {
    let a = Archive::init(path)?;
    a.root.sub("canonical-import", true)?;
    let tx = sql(a.conn.unchecked_transaction())?;
    sql(tx.execute_batch(EXT_SQL))?;
    sql(tx.execute(
        "INSERT INTO metadata VALUES('canonical_schema_sha',?1)",
        [sha256(EXT_SQL.as_bytes())],
    ))?;
    sql(tx.execute(
        "INSERT INTO metadata VALUES('canonical_store_version',?1)",
        [EXT_VERSION],
    ))?;
    sql(tx.execute(
        "INSERT INTO metadata VALUES('canonical_execution_scope',?1)",
        [if isolated_real {
            "isolated_real"
        } else {
            "synthetic"
        }],
    ))?;
    sql(tx.commit())?;
    a.root.sync()
}
/// No automatic initialization, migration or recovery. Source paths are never retained in reports.
pub fn import(
    source: &Path,
    opts: &AdapterOptions,
    target: Option<&Path>,
    commit: bool,
) -> ImportReport {
    import_with_config(source, opts, target, commit, ImportConfig::default())
}
pub fn import_with_config(
    source: &Path,
    opts: &AdapterOptions,
    target: Option<&Path>,
    commit: bool,
    config: ImportConfig,
) -> ImportReport {
    let mut r = ImportReport::new(if commit { "commit" } else { "dry_run" });
    if let Err(f) = config.limits.validate() {
        // No input/target has been opened. Keep the no-execution report schema valid
        // while recording the rejected request as diagnostic context.
        let mut d = Diagnostic::new(f.code, Severity::Fatal, "");
        d.context
            .insert("requested_max_bytes".into(), config.limits.max_bytes);
        d.context.insert(
            "requested_max_conversations".into(),
            config.limits.max_conversations,
        );
        d.context
            .insert("requested_max_nodes".into(), config.limits.max_nodes);
        r.validation.push(d);
        r.finish("runtime_failed");
        return r;
    }
    r.import_config = config;
    r.source_provenance = Some(opts.provenance.clone());
    r.execution_scope = if !commit {
        "read_only"
    } else if config.isolated_real {
        "isolated_real"
    } else {
        "synthetic"
    }
    .into();
    if let Err(e) = execute(source, opts, target, commit, config, &mut r) {
        r.validation.push(Diagnostic::new(
            e.0,
            Severity::Fatal,
            r.integrity.source_sha256.as_deref().unwrap_or(""),
        ));
        let recovery = r.transaction.persistent_changes || e.0 == "recovery_required";
        r.transaction.recovery_status = if recovery { "required" } else { "not_started" }.into();
        r.finish(if recovery {
            "recovery_required"
        } else {
            "runtime_failed"
        });
    }
    r.ended_at_unix_ms = now();
    r
}
fn execute(
    source: &Path,
    opts: &AdapterOptions,
    target: Option<&Path>,
    commit: bool,
    config: ImportConfig,
    r: &mut ImportReport,
) -> Result<()> {
    if commit && target.is_none() {
        return Err(Error("commit_requires_explicit_target"));
    }
    config.limits.validate().map_err(|f| Error(f.code))?;
    let bytes = read_input_with_limit(source, config.limits.max_bytes)?;
    let sha = sha256(&bytes);
    r.integrity.source_sha256 = Some(sha.clone());
    // Parse before opening any writer. A rejected explicit attempt may preserve source in quarantine.
    let normalized = match importer::normalize_with_limits(&bytes, opts, config.limits) {
        Ok(n) => Some(n),
        Err(f) => {
            r.validation
                .push(Diagnostic::new(f.code, Severity::Fatal, &sha));
            None
        }
    };
    r.batch_id = Some(fingerprint(&(
        "kouhai.bridge.rejected-batch.v1",
        &opts.namespace,
        &sha,
    )));
    if let Some(n) = &normalized {
        r.canonical_schema_version = n.canonical().schema_version.as_str().into();
        r.batch_id = Some(batch_id(n, &config));
        r.validation = validation::validate_with_policy(n, config.quarantine_empty_entries);
        r.entry_quarantine = if config.quarantine_empty_entries {
            validation::empty_entries(n)
        } else {
            vec![]
        };
        r.counts.top_level_entries_seen = Some(n.canonical().events.len());
        r.counts.quarantined_entries = Some(r.entry_quarantine.len());
        let s = n.summary();
        r.counts.conversations_seen = Some(s.conversations);
        r.counts.nodes_seen = Some(s.nodes);
        r.counts.messages_seen = Some(s.messages);
        r.counts.canonical_records_produced = Some(s.messages);
        r.counts.invalid_records = Some(
            n.records()
                .iter()
                .filter(|record| {
                    let m =
                        &n.canonical().events[record.event_index].nodes[record.node_index].message;
                    let Some(m) = m.value() else {
                        return true;
                    };
                    let range = match m.raw {
                        Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => {
                            byte_range
                        }
                    };
                    r.validation.diagnostics.iter().any(|d| {
                        matches!(d.severity, Severity::Fatal | Severity::Error)
                            && d.source_reference
                                .byte_range
                                .is_none_or(|a| a[0] < range[1] && range[0] < a[1])
                    })
                })
                .count(),
        );
    }
    if commit
        && opts.provenance != Provenance::Synthetic
        && !(config.isolated_real && opts.provenance == Provenance::ClaimedOriginalExport)
    {
        r.validation.push(Diagnostic::new(
            "commit_synthetic_only",
            Severity::Error,
            &sha,
        ));
        // Authorization failure is not permission to retain the real source in
        // a synthetic quarantine. Reject before any target writer is opened.
        r.counts.quarantined_records = r.counts.canonical_records_produced;
        r.transaction.commit_status = "rejected".into();
        r.integrity.identity_schema_compatible = Some(false);
        r.finish("rejected");
        return Ok(());
    }
    // Require explicit target scope before opening a writer for real source evidence.
    if commit && config.isolated_real {
        let preflight = Session::open(
            target.ok_or(Error("commit_requires_explicit_target"))?,
            false,
        )?;
        if !preflight.isolated_real {
            return Err(Error("isolated_real_target_required"));
        }
    }
    let mut session = target.map(|p| Session::open(p, commit)).transpose()?;
    if commit {
        if let Some(s) = &session {
            let count: i64 = sql(s
                .conn
                .query_row("SELECT count(*) FROM ci_attempts", [], |r| r.get(0)))?;
            let page_size: i64 = sql(s.conn.query_row("PRAGMA page_size", [], |r| r.get(0)))?;
            let pages: i64 = sql(s.conn.query_row("PRAGMA page_count", [], |r| r.get(0)))?;
            if pages * page_size + (bytes.len() as i64) * 4 + 8 * 1024 * 1024
                > MAX_DATABASE_BYTES as i64
            {
                return Err(Error("import_database_capacity_exceeded"));
            }
            if count >= MAX_ATTEMPTS {
                return Err(Error("import_capacity_exceeded"));
            }
        }
    }
    if let Some(s) = &session {
        if s.pending()? {
            return Err(Error("recovery_required"));
        }
        s.verify_all()?;
        if let Some(n) = &normalized {
            s.reconcile(n, r)?;
        }
    } else if let Some(n) = &normalized {
        r.counts.new_records = Some(n.records().len() - n.summary().unresolved_identities);
        r.counts.unchanged_records = Some(0);
        r.counts.conflicts = Some(0);
    }
    r.integrity.identity_schema_compatible = Some(r.validation.passed());
    if !r.validation.passed() {
        r.counts.quarantined_records = r.counts.canonical_records_produced;
        r.transaction.commit_status = "rejected".into();
        r.finish("rejected");
        if let Some(s) = session.as_mut().filter(|_| commit) {
            r.transaction.persistent_changes = true;
            r.transaction.database_transaction_result = "quarantine_committed".into();
            let tx = sql(s.conn.transaction())?;
            sql(tx.execute(
                "INSERT INTO ci_attempts VALUES(?1,?2,'rejected',?3)",
                params![
                    r.attempt_id,
                    r.batch_id,
                    String::from_utf8(json(r)?).map_err(|_| Error("serialization_failed"))?
                ],
            ))?;
            let details = serde_json::json!({"schema_version":"kouhai.bridge.quarantine.v1","batch_id":r.batch_id,"source_sha256":sha,"raw_reference":{"table":"ci_quarantine","attempt_id":r.attempt_id},"original_identity_reference":"retained_source_at_diagnostic_byte_range","diagnostics":r.validation.diagnostics,
            "records":normalized.as_ref().map(|n| n.records().iter().map(|record| serde_json::json!({"canonical_identity":record.canonical_id,"content_sha256":record.content_sha256,"version_sha256":record.version_sha256,"event_index":record.event_index,"node_index":record.node_index,"original_identity_reference":"raw_at_event_and_node"})).collect::<Vec<_>>())});
            sql(tx.execute(
                "INSERT INTO ci_quarantine VALUES(?1,?2,?3,?4)",
                params![r.attempt_id, sha, bytes, details.to_string()],
            ))?;
            sql(tx.commit())?;
        }
        return Ok(());
    }
    let n = normalized.ok_or(Error("missing_normalized_batch"))?;
    r.counts.quarantined_records = Some(0);
    if r.previously_committed_batch {
        if let Some(s) = &session {
            let (p, d): (String, String) = sql(s.conn.query_row(
                "SELECT plan,manifest_sha FROM ci_batches WHERE batch_id=?1",
                [r.batch_id.as_ref().unwrap()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ))?;
            let p = parse_plan(&p, r.batch_id.as_ref().unwrap(), &d)?;
            r.integrity.manifest_sha256 = Some(d);
            r.integrity.output_digests = p.files;
            r.transaction.files_planned = Some(0);
        }
        r.transaction.commit_status = if commit { "no_op" } else { "not_requested" }.into();
        r.finish(if commit { "no_op" } else { "dry_run" });
        if let Some(s) = session.as_ref().filter(|_| commit) {
            r.transaction.persistent_changes = true;
            r.transaction.database_transaction_result = "audit_committed".into();
            s.history(r)?;
        }
        return Ok(());
    }
    let artifacts = BTreeMap::from([
        ("raw".to_owned(), bytes.clone()),
        ("canonical.json".to_owned(), json(n.canonical())?),
        ("md".to_owned(), markdown(&n).into_bytes()),
    ]);
    let plan = Plan {
        schema_version: PLAN_VERSION.into(),
        importer_version: IMPORTER_VERSION.into(),
        canonical_schema_version: n.canonical().schema_version.as_str().into(),
        batch_id: r.batch_id.clone().unwrap(),
        source_sha: sha.clone(),
        time_unit: unit(&n).into(),
        config,
        entry_quarantine: r.entry_quarantine.clone(),
        target_sha: session
            .as_ref()
            .map(|s| s.target_sha())
            .transpose()?
            .unwrap_or_else(|| {
                fingerprint(&(
                    Vec::<(String, String, String)>::new(),
                    Vec::<(String, String)>::new(),
                ))
            }),
        files: artifacts
            .iter()
            .map(|(k, v)| (k.clone(), sha256(v)))
            .collect(),
        records: records(&n)?,
        validation: r.validation.clone(),
    };
    let manifest = json(&plan)?;
    if manifest.len() > LIMIT || artifacts.values().any(|v| v.len() > LIMIT) {
        return Err(Error("staging_capacity_exceeded"));
    }
    r.integrity.manifest_sha256 = Some(sha256(&manifest));
    r.integrity.output_digests = plan.files.clone();
    r.transaction.files_planned = Some(4);
    if !commit {
        r.finish("dry_run");
        return Ok(());
    }
    let s = session
        .as_mut()
        .ok_or(Error("commit_requires_explicit_target"))?;
    let count: i64 = sql(s
        .conn
        .query_row("SELECT count(*) FROM ci_batches", [], |r| r.get(0)))?;
    let attempts: i64 = sql(s
        .conn
        .query_row("SELECT count(*) FROM ci_attempts", [], |r| r.get(0)))?;
    if count >= MAX_BATCHES || attempts >= MAX_ATTEMPTS {
        return Err(Error("import_capacity_exceeded"));
    }
    let page_size: u64 = sql(s.conn.query_row("PRAGMA page_size", [], |r| r.get(0)))?;
    let pages: u64 = sql(s.conn.query_row("PRAGMA page_count", [], |r| r.get(0)))?;
    let estimate = (manifest.len() as u64) * 2
        + (json(r)?.len() as u64) * 3
        + (plan.records.len() as u64) * 2048
        + 8 * 1024 * 1024;
    if pages * page_size + estimate > MAX_DATABASE_BYTES {
        return Err(Error("import_database_capacity_exceeded"));
    }
    r.transaction.persistent_changes = true;
    r.transaction.staging_status = "staging".into();
    r.finish("staging");
    let tx = sql(s.conn.transaction())?;
    sql(tx.execute(
        "INSERT INTO ci_attempts VALUES(?1,?2,'staging',?3)",
        params![
            r.attempt_id,
            r.batch_id,
            String::from_utf8(json(r)?).map_err(|_| Error("serialization_failed"))?
        ],
    ))?;
    sql(tx.execute("INSERT INTO ci_batches(batch_id,source_sha,manifest_sha,plan,state,attempt_id) VALUES(?1,?2,?3,?4,'staging',?5) ON CONFLICT(batch_id) DO UPDATE SET plan=excluded.plan,state='staging',attempt_id=excluded.attempt_id,manifest_sha=excluded.manifest_sha,finalized=0 WHERE ci_batches.state='aborted'",params![plan.batch_id,sha,sha256(&manifest),String::from_utf8(manifest.clone()).map_err(|_|Error("serialization_failed"))?,r.attempt_id]))?;
    sql(tx.commit())?;
    fault("staging_start");
    for (i, (ext, data)) in artifacts
        .iter()
        .chain(std::iter::once((&"manifest.json".to_owned(), &manifest)))
        .enumerate()
    {
        s.files
            .write_new(&format!("{}.{}.tmp", plan.batch_id, ext), data)?;
        if i == 0 {
            fault("staging");
        }
    }
    if sha256(&read_input_with_limit(source, config.limits.max_bytes)?) != sha {
        return Err(Error("source_changed"));
    }
    s.verify_files(&plan, true)?;
    sql(s.conn.execute(
        "UPDATE ci_batches SET state='prepared' WHERE batch_id=?1",
        [&plan.batch_id],
    ))?;
    r.transaction.staging_status = "prepared".into();
    fault("before_commit");
    s.finish_commit(&plan, r, false)?;
    s.verify_all()?;
    Ok(())
}
/// Explicit repeatable recovery. Never discovers/deletes files outside journal-owned names.
pub fn recover(target: &Path) -> ImportReport {
    let mut report = ImportReport::new("recovery");
    let result = (|| -> Result<()> {
        let mut s = Session::open(target, true)?;
        report.execution_scope = if s.isolated_real {
            "isolated_real"
        } else {
            "synthetic"
        }
        .into();
        report.import_config.isolated_real = s.isolated_real;
        s.verify_all()?;
        let rows = {
            let mut st=sql(s.conn.prepare("SELECT batch_id,plan,manifest_sha,state,attempt_id FROM ci_batches WHERE state IN ('staging','prepared','committing') OR (state='committed' AND finalized=0) ORDER BY batch_id"))?;
            let rows = sql(st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            }))?;
            sql(rows.collect::<rusqlite::Result<Vec<_>>>())?
        };
        for (batch, raw, digest, state, attempt) in rows {
            let p = parse_plan(&raw, &batch, &digest)?;
            report.transaction.persistent_changes = true;
            report.recovery_batches.push(batch.clone());
            *report.transaction.files_planned.get_or_insert(0) += p.files.len() + 1;
            if state == "staging" {
                for ext in p
                    .files
                    .keys()
                    .map(String::as_str)
                    .chain(std::iter::once("manifest.json"))
                {
                    let name = format!("{batch}.{ext}");
                    if s.files.exists(&name)? {
                        return Err(Error("unexpected_published_staging_file"));
                    }
                    s.files.remove(&format!("{name}.tmp"))?;
                }
                fault("recovery");
                let tx = sql(s.conn.transaction())?;
                sql(tx.execute("UPDATE ci_batches SET state='aborted',recovered=1,finalized=1 WHERE batch_id=?1",[&batch]))?;
                let stored: String = sql(tx.query_row(
                    "SELECT report FROM ci_attempts WHERE attempt_id=?1",
                    [&attempt],
                    |r| r.get(0),
                ))?;
                let mut r: ImportReport =
                    serde_json::from_str(&stored).map_err(|_| Error("invalid_attempt_report"))?;
                r.transaction.staging_status = "aborted".into();
                r.transaction.commit_status = "not_committed".into();
                r.transaction.recovery_status = "recovered".into();
                r.finish("aborted");
                sql(tx.execute(
                    "UPDATE ci_attempts SET status='aborted',report=?2 WHERE attempt_id=?1",
                    params![
                        attempt,
                        String::from_utf8(json(&r)?).map_err(|_| Error("serialization_failed"))?
                    ],
                ))?;
                sql(tx.commit())?;
            } else {
                let stored: String = sql(s.conn.query_row(
                    "SELECT report FROM ci_attempts WHERE attempt_id=?1",
                    [&attempt],
                    |r| r.get(0),
                ))?;
                let mut r: ImportReport =
                    serde_json::from_str(&stored).map_err(|_| Error("invalid_attempt_report"))?;
                s.finish_commit(&p, &mut r, true)?;
                report.transaction.files_published += p.files.len() + 1;
                if state != "committed" {
                    report.counts.committed_records += r.counts.committed_records;
                }
            }
        }
        s.verify_all()?;
        report.transaction.recovery_status = "recovered".into();
        report.transaction.commit_status = "verified".into();
        report.transaction.database_transaction_result = "consistent".into();
        report.finish("recovered");
        if report.transaction.persistent_changes {
            s.history(&report)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        report
            .validation
            .push(Diagnostic::new(e.0, Severity::Fatal, ""));
        report.transaction.recovery_status = "required".into();
        report.finish("recovery_required");
    }
    report
}
/// Integrity verification is read-only and uses actual file digests plus SQLite mappings.
pub fn verify(target: &Path) -> Result<()> {
    let s = Session::open(target, false)?;
    if s.pending()? {
        return Err(Error("recovery_required"));
    }
    s.verify_all()
}
/// Report files are explicit output, never overwritten. Parent must already be a private directory.
pub fn write_report(path: &Path, r: &ImportReport) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = Dir::root(parent, false)?;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or(Error("unsafe_report_path"))?;
    dir.write_new(name, &json(r)?)
}

/// Body-free attempt summaries. Pending attempts receive their final recovery outcome;
/// rejected and aborted attempts are never converted into successful imports.
pub fn history(target: &Path) -> Result<Vec<ImportReport>> {
    let s = Session::open(target, false)?;
    let mut st = sql(s
        .conn
        .prepare("SELECT report FROM ci_attempts ORDER BY rowid"))?;
    let rows = sql(st.query_map([], |r| r.get::<_, String>(0)))?;
    rows.map(|row| serde_json::from_str(&sql(row)?).map_err(|_| Error("invalid_attempt_report")))
        .collect()
}

/// A verified source remains read-locked for both Core preflight and commit passes.
/// No raw path hints or asset references are ever dereferenced.
pub(crate) struct VerifiedArchive {
    session: Session,
    plans: Vec<Plan>,
}
pub(crate) struct VerifiedBatch {
    pub batch_id: String,
    pub normalized: Normalized,
    pub artifacts: BTreeMap<String, Vec<u8>>,
    pub validation: validation::Validation,
    pub quarantined_entries: usize,
}
impl VerifiedArchive {
    pub fn open(path: &Path) -> Result<Self> {
        let session = Session::open(path, false)?;
        if session.pending()? {
            return Err(Error("recovery_required"));
        }
        session.verify_all()?;
        let plans = {
            let mut st = sql(session.conn.prepare("SELECT batch_id,plan,manifest_sha FROM ci_batches WHERE state='committed' ORDER BY batch_id"))?;
            let rows = sql(st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }))?;
            rows.map(|row| {
                let (id, plan, sha) = sql(row)?;
                parse_plan(&plan, &id, &sha)
            })
            .collect::<Result<Vec<_>>>()?
        };
        Ok(Self { session, plans })
    }
    pub fn visit(&self, mut visitor: impl FnMut(VerifiedBatch) -> Result<()>) -> Result<()> {
        for plan in &self.plans {
            let mut artifacts = BTreeMap::new();
            for ext in ["raw", "canonical.json", "md", "manifest.json"] {
                artifacts.insert(ext.into(), self.session.artifact(plan, ext, false)?);
            }
            visitor(verify_copied_batch(&plan.batch_id, artifacts)?)?;
        }
        Ok(())
    }
}

/// Verify retained Archive bytes without the original Archive or source pathname.
/// This is the same B7 source/identity/validation contract, including exact-empty policy.
pub(crate) fn verify_copied_batch(
    batch_id: &str,
    artifacts: BTreeMap<String, Vec<u8>>,
) -> Result<VerifiedBatch> {
    if artifacts.keys().map(String::as_str).collect::<Vec<_>>()
        != ["canonical.json", "manifest.json", "md", "raw"]
    {
        return Err(Error("core_invalid_archive_artifacts"));
    }
    let manifest = std::str::from_utf8(&artifacts["manifest.json"])
        .map_err(|_| Error("invalid_import_journal"))?;
    let plan = parse_plan(manifest, batch_id, &sha256(manifest.as_bytes()))?;
    if artifacts["manifest.json"] != json(&plan)? {
        return Err(Error("manifest_integrity_failed"));
    }
    for (ext, digest) in &plan.files {
        if artifacts[ext].len() > LIMIT || sha256(&artifacts[ext]) != *digest {
            return Err(Error("staging_digest_mismatch"));
        }
    }
    let canonical: Canonical = serde_json::from_slice(&artifacts["canonical.json"])
        .map_err(|_| Error("invalid_canonical_snapshot"))?;
    let time_unit = match plan.time_unit.as_str() {
        "seconds" => TimestampUnit::Seconds,
        "milliseconds" => TimestampUnit::Milliseconds,
        _ => return Err(Error("unsupported_timestamp_unit")),
    };
    let options = AdapterOptions {
        namespace: canonical.source.namespace.clone(),
        batch_label: canonical.source.batch_label.clone(),
        input_path_hint: canonical.source.input_path_hint.clone(),
        provenance: canonical.source.provenance.clone(),
        fidelity: canonical.source.fidelity.clone(),
        time_unit,
    };
    let normalized =
        importer::normalize_with_limits(&artifacts["raw"], &options, plan.config.limits)
            .map_err(|_| Error("staged_source_invalid"))?;
    if canonical.source.provenance != Provenance::Synthetic
        && (!plan.config.isolated_real
            || canonical.source.provenance != Provenance::ClaimedOriginalExport)
    {
        return Err(Error("unsupported_commit_provenance"));
    }
    let validation =
        validation::validate_with_policy(&normalized, plan.config.quarantine_empty_entries);
    if normalized.canonical() != &canonical
        || plan.canonical_schema_version != canonical.schema_version.as_str()
        || !validation.passed()
        || batch_id != self::batch_id(&normalized, &plan.config)
        || (if plan.config.quarantine_empty_entries {
            validation::empty_entries(&normalized)
        } else {
            vec![]
        }) != plan.entry_quarantine
        || records(&normalized)? != plan.records
        || sha256(&artifacts["raw"]) != plan.source_sha
        || markdown(&normalized).as_bytes() != artifacts["md"]
        || serde_json::to_value(&validation).map_err(|_| Error("serialization_failed"))?
            != serde_json::to_value(&plan.validation).map_err(|_| Error("serialization_failed"))?
    {
        return Err(Error("staged_validation_failed"));
    }
    Ok(VerifiedBatch {
        batch_id: batch_id.into(),
        normalized,
        artifacts,
        validation,
        quarantined_entries: plan.entry_quarantine.len(),
    })
}
