//! MB-002 synthetic-only archive. A separate SQLite ledger never touches memory Core.
use crate::archive_fs::{Dir, StoreLock};
use crate::{
    encode_markdown, parse, preflight, sha256, Coverage, Error, Parsed, Report, Result, SourceKind,
    MAX_BYTES,
};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use uuid::Uuid;
const SQL: &str = include_str!("archive_schema.sql");
const MAX_SNAPSHOTS: i64 = 128;
const MAX_REFS: i64 = 16384;
const LEDGER_LIMIT: usize = 8 * 1024 * 1024;
fn sql<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|_| Error("archive_database_failed"))
}
fn json<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|_| Error("archive_serialization_failed"))
}
fn fingerprint<T: Serialize>(v: &T) -> String {
    sha256(&serde_json::to_vec(v).expect("serializable archive metadata"))
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn id(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4())
}
fn fault(point: &str) {
    #[cfg(feature = "fault-injection")]
    if std::env::var("KOUHAI_BRIDGE_FAILPOINT").ok().as_deref() == Some(point) {
        std::process::exit(86);
    }
    #[cfg(not(feature = "fault-injection"))]
    let _ = point;
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    schema: String,
    store_id: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tombstone {
    schema: String,
    store_id: String,
    datasets: BTreeSet<String>,
    raw_hashes: BTreeSet<String>,
    message_keys: BTreeSet<String>,
    content_hashes: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    candidate_ids: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    proposal_keys: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    context_grant_ids: BTreeSet<String>,
}
#[derive(Default)]
struct Deny {
    datasets: BTreeSet<String>,
    raw_hashes: BTreeSet<String>,
    message_keys: BTreeSet<String>,
    content_hashes: BTreeSet<String>,
    candidate_ids: BTreeSet<String>,
    proposal_keys: BTreeSet<String>,
    context_grant_ids: BTreeSet<String>,
}
impl Deny {
    fn direct(&self, s: &Snapshot) -> bool {
        self.datasets.contains(&s.dataset_sha) || self.raw_hashes.contains(&s.raw_sha)
    }
    fn input(&self, p: &Parsed, r: &Report) -> bool {
        if self.datasets.contains(&r.dataset_identity_sha256)
            || self.raw_hashes.contains(&p.raw_sha256)
        {
            return true;
        }
        let (keys, contents) = input_fingerprints(p, r);
        !self.message_keys.is_disjoint(&keys) || !self.content_hashes.is_disjoint(&contents)
    }
}
fn input_fingerprints(p: &Parsed, r: &Report) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut keys = BTreeSet::new();
    let mut contents = BTreeSet::new();
    let mut i = 0;
    for c in &p.envelope.conversations {
        for m in &c.messages {
            if let (Some(cid), Some(mid)) = (&c.external_id, &m.external_id) {
                keys.insert(fingerprint(&(&p.envelope.platform, cid, mid)));
            }
            if !m.content.is_empty() {
                contents.insert(r.messages[i].content_sha256.clone());
            }
            i += 1;
        }
    }
    (keys, contents)
}
fn synthetic(bytes: &[u8]) -> Result<(Parsed, Report)> {
    let p = parse(bytes)?;
    if p.envelope.source_kind != SourceKind::Synthetic
        || !p.envelope.example_only
        || p.envelope.coverage != Coverage::Synthetic
    {
        return Err(Error("archive_synthetic_only"));
    }
    let mut r = preflight(&p, None)?;
    r.issues
        .retain(|s| *s != "preview_only_no_persistent_identity_mapping");
    r.issues.push("synthetic_archive_not_production_memory");
    Ok((p, r))
}
#[derive(Clone, Serialize)]
pub struct Snapshot {
    pub raw_sha: String,
    pub normalized_sha: String,
    pub dataset_sha: String,
    pub source_id: String,
    pub batch_id: String,
    pub markdown_sha: String,
    pub state: String,
}
#[derive(Default, Clone, Serialize)]
pub struct Recovery {
    pub committed_prepared: usize,
    pub aborted_prepared: usize,
    pub purged_snapshots: usize,
    pub removed_orphans: usize,
}
#[derive(Serialize)]
pub struct Mapping {
    pub raw_sha: String,
    pub pointer: String,
    pub conversation_id: String,
    pub message_id: String,
    pub version_id: String,
    pub container: String,
    pub byte_start: i64,
    pub byte_end: i64,
}
#[derive(Serialize)]
pub struct Status {
    pub schema: &'static str,
    pub synthetic_only: bool,
    pub memory_written: bool,
    pub snapshots: Vec<Snapshot>,
    pub mappings: Vec<Mapping>,
    pub entity_count: i64,
    pub version_count: i64,
    pub tombstone_records: usize,
    pub recovery: Recovery,
    pub opening_recovery: Recovery,
}
#[derive(Debug, Serialize)]
pub struct ImportResult {
    pub raw_sha: String,
    pub source_id: String,
    pub batch_id: String,
    pub reused_snapshot: bool,
    pub new_entities: i64,
    pub new_versions: i64,
    pub issues: Vec<&'static str>,
    pub memory_written: bool,
}
#[derive(Serialize)]
pub struct ForgetResult {
    pub dataset_sha: String,
    pub tombstone_sha: String,
    pub recovery: Recovery,
    pub memory_written: bool,
}

pub struct Archive {
    root: Dir,
    objects: Dir,
    tombstones: Dir,
    conn: Connection,
    store_id: String,
    _lock: StoreLock,
    pub opening_recovery: Recovery,
}
impl Archive {
    pub fn init(path: &Path) -> Result<Self> {
        let root = Dir::root(path, true)?;
        root.sub("objects", true)?;
        root.sub("tombstones", true)?;
        root.write_new("lock", b"")?;
        root.write_new("index.sqlite", b"")?;
        let store_id = id("store");
        let conn = connection(&root)?;
        let tx = sql(conn.unchecked_transaction())?;
        sql(tx.execute_batch(SQL))?;
        sql(tx.execute(
            "INSERT INTO metadata VALUES('schema_sha',?1)",
            [sha256(SQL.as_bytes())],
        ))?;
        sql(tx.execute("INSERT INTO metadata VALUES('store_id',?1)", [&store_id]))?;
        sql(tx.execute_batch("PRAGMA user_version=1;"))?;
        sql(tx.commit())?;
        drop(conn);
        let marker = Marker {
            schema: "kouhai.bridge.store.v1".into(),
            store_id,
        };
        root.write_new("marker.tmp", &json(&marker)?)?;
        root.promote("marker.tmp", "marker.json")?;
        Self::open(path)
    }
    pub fn open(path: &Path) -> Result<Self> {
        let root = Dir::root(path, false)?;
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
        let lock = root.lock()?;
        let marker: Marker = serde_json::from_slice(&root.read("marker.json", 4096)?)
            .map_err(|_| Error("invalid_store_marker"))?;
        if marker.schema != "kouhai.bridge.store.v1"
            || !marker
                .store_id
                .strip_prefix("store_")
                .is_some_and(|s| Uuid::parse_str(s).is_ok())
        {
            return Err(Error("invalid_store_marker"));
        }
        let objects = root.sub("objects", false)?;
        let tombstones = root.sub("tombstones", false)?;
        let mut conn = connection(&root)?;
        let version: i64 = sql(conn.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
        if ![1, 2, 3, 4].contains(&version) {
            return Err(Error("unsupported_archive_schema"));
        }
        let digest: String = sql(conn.query_row(
            "SELECT value FROM metadata WHERE key='schema_sha'",
            [],
            |r| r.get(0),
        ))?;
        let stored_id: String = sql(conn.query_row(
            "SELECT value FROM metadata WHERE key='store_id'",
            [],
            |r| r.get(0),
        ))?;
        if digest != sha256(SQL.as_bytes()) || stored_id != marker.store_id {
            return Err(Error("archive_schema_or_store_mismatch"));
        }
        review::migrate(&mut conn, version)?;
        review::context::migrate(&mut conn, version)?;
        checkpoint::migrate(&mut conn, version)?;
        let quick: String = sql(conn.query_row("PRAGMA quick_check", [], |r| r.get(0)))?;
        let fk: i64 = sql(conn.query_row(
            "SELECT count(*) FROM pragma_foreign_key_check",
            [],
            |r| r.get(0),
        ))?;
        if quick != "ok" || fk != 0 {
            return Err(Error("archive_database_integrity_failed"));
        }
        let mut out = Self {
            root,
            objects,
            tombstones,
            conn,
            store_id: marker.store_id,
            _lock: lock,
            opening_recovery: Recovery::default(),
        };
        out.opening_recovery = out.recover()?;
        Ok(out)
    }
    fn snapshots(&self) -> Result<Vec<Snapshot>> {
        let mut st=sql(self.conn.prepare("SELECT raw_sha,normalized_sha,dataset_sha,source_id,batch_id,markdown_sha,state FROM snapshots ORDER BY raw_sha"))?;
        let rows = sql(st.query_map([], |r| {
            Ok(Snapshot {
                raw_sha: r.get(0)?,
                normalized_sha: r.get(1)?,
                dataset_sha: r.get(2)?,
                source_id: r.get(3)?,
                batch_id: r.get(4)?,
                markdown_sha: r.get(5)?,
                state: r.get(6)?,
            })
        }))?;
        let out: Vec<_> = sql(rows.collect())?;
        if out.len() > MAX_SNAPSHOTS as usize {
            return Err(Error("archive_capacity_exceeded"));
        }
        if out.iter().any(|s| {
            ![
                &s.raw_sha,
                &s.normalized_sha,
                &s.dataset_sha,
                &s.markdown_sha,
            ]
            .into_iter()
            .all(|v| hash(v))
        }) {
            return Err(Error("invalid_archive_metadata"));
        }
        Ok(out)
    }
    fn deny(&self) -> Result<(Deny, usize)> {
        let mut deny = Deny::default();
        let names = self.tombstones.names()?;
        if names.len() > 1024 {
            return Err(Error("tombstone_record_limit"));
        }
        let mut count = 0;
        let mut total_bytes = 0;
        for name in names {
            if let Some(h) = name.strip_suffix(".tmp") {
                if !hash(h) {
                    return Err(Error("invalid_tombstone_name"));
                }
                self.tombstones.remove(&name)?;
                continue;
            }
            let h = name
                .strip_suffix(".json")
                .filter(|s| hash(s))
                .ok_or(Error("invalid_tombstone_name"))?;
            let bytes = self.tombstones.read(&name, LEDGER_LIMIT)?;
            total_bytes += bytes.len();
            if total_bytes > 16 * 1024 * 1024 {
                return Err(Error("tombstone_capacity_exceeded"));
            }
            if sha256(&bytes) != h {
                return Err(Error("tombstone_integrity_failed"));
            }
            let t: Tombstone =
                serde_json::from_slice(&bytes).map_err(|_| Error("invalid_tombstone"))?;
            if t.schema != "kouhai.bridge.tombstone.v1"
                || t.store_id != self.store_id
                || (t.datasets.is_empty()
                    && t.candidate_ids.is_empty()
                    && t.proposal_keys.is_empty()
                    && t.context_grant_ids.is_empty())
                || t.context_grant_ids
                    .iter()
                    .any(|id| !review::context::valid_grant_id(id))
                || t.candidate_ids
                    .iter()
                    .any(|id| !review::valid_candidate_id(id))
                || t.datasets
                    .iter()
                    .chain(&t.raw_hashes)
                    .chain(&t.message_keys)
                    .chain(&t.content_hashes)
                    .chain(&t.proposal_keys)
                    .any(|s| !hash(s))
            {
                return Err(Error("invalid_tombstone"));
            }
            deny.datasets.extend(t.datasets);
            deny.raw_hashes.extend(t.raw_hashes);
            deny.message_keys.extend(t.message_keys);
            deny.content_hashes.extend(t.content_hashes);
            deny.candidate_ids.extend(t.candidate_ids);
            deny.proposal_keys.extend(t.proposal_keys);
            deny.context_grant_ids.extend(t.context_grant_ids);
            count += 1;
        }
        Ok((deny, count))
    }
    fn raw(&self, s: &Snapshot) -> Result<Option<Vec<u8>>> {
        for suffix in ["raw", "raw.tmp"] {
            let name = format!("{}.{suffix}", s.raw_sha);
            if self.objects.exists(&name)? {
                let bytes = self.objects.read(&name, MAX_BYTES)?;
                if sha256(&bytes) != s.raw_sha {
                    if suffix == "raw.tmp" && s.state == "prepared" {
                        return Ok(None);
                    }
                    return Err(Error("archive_raw_integrity_failed"));
                }
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }
    fn purge(&mut self, s: &Snapshot) -> Result<()> {
        for suffix in ["raw", "md", "raw.tmp", "md.tmp"] {
            self.objects.remove(&format!("{}.{suffix}", s.raw_sha))?;
            fault("after_first_delete");
        }
        let tx = sql(self.conn.transaction())?;
        sql(tx.execute("DELETE FROM snapshots WHERE raw_sha=?1", [&s.raw_sha]))?;
        gc(&tx)?;
        sql(tx.commit())?;
        fault("after_delete_index");
        Ok(())
    }
    fn validate_mapping(&self, s: &Snapshot, r: &Report) -> Result<()> {
        let rows: i64 = sql(self.conn.query_row(
            "SELECT count(*) FROM message_refs WHERE raw_sha=?1",
            [&s.raw_sha],
            |r| r.get(0),
        ))?;
        let cs: i64 = sql(self.conn.query_row(
            "SELECT count(*) FROM conversation_refs WHERE raw_sha=?1",
            [&s.raw_sha],
            |r| r.get(0),
        ))?;
        if rows != r.messages.len() as i64 || cs != r.conversations.len() as i64 {
            return Err(Error("archive_mapping_integrity_failed"));
        }
        for c in &r.conversations {
            let key:String=sql(self.conn.query_row("SELECT e.identity_key FROM conversation_refs c JOIN entities e ON e.id=c.conversation_id WHERE c.raw_sha=?1 AND c.pointer=?2 AND e.kind='conversation'",params![s.raw_sha,c.json_pointer],|r|r.get(0)))?;
            let expected = c
                .identity_sha256
                .clone()
                .unwrap_or_else(|| fingerprint(&("unresolved", &s.raw_sha, &c.json_pointer)));
            if key != expected {
                return Err(Error("archive_mapping_integrity_failed"));
            }
        }
        for m in &r.messages {
            let cp = m
                .locator
                .json_pointer
                .split("/messages/")
                .next()
                .ok_or(Error("invalid_mapping_pointer"))?;
            let (version,identity,container,start,end):(String,String,String,i64,i64)=sql(self.conn.query_row("SELECT v.sha,e.identity_key,m.container,m.byte_start,m.byte_end FROM message_refs m JOIN versions v ON v.id=m.version_id JOIN entities e ON e.id=m.message_id WHERE m.raw_sha=?1 AND m.pointer=?2 AND v.message_id=m.message_id AND e.kind='message' AND m.conversation_id=(SELECT conversation_id FROM conversation_refs WHERE raw_sha=m.raw_sha AND pointer=?3)",params![s.raw_sha,m.locator.json_pointer,cp],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))))?;
            let key = m.identity_sha256.clone().unwrap_or_else(|| {
                fingerprint(&("unresolved", &s.raw_sha, &m.locator.json_pointer))
            });
            if version != m.version_sha256
                || identity != key
                || container != m.locator.container
                || start != m.locator.json_byte_range[0] as i64
                || end != m.locator.json_byte_range[1] as i64
            {
                return Err(Error("archive_mapping_integrity_failed"));
            }
        }
        Ok(())
    }
    pub fn recover(&mut self) -> Result<Recovery> {
        let (deny, _) = self.deny()?;
        review::apply_denials(&self.conn, &deny)?;
        let mut out = Recovery::default();
        let refs: i64 = sql(self
            .conn
            .query_row("SELECT count(*) FROM message_refs", [], |r| r.get(0)))?;
        if refs > MAX_REFS {
            return Err(Error("archive_capacity_exceeded"));
        }
        for s in self.snapshots()? {
            if deny.direct(&s) {
                self.purge(&s)?;
                out.purged_snapshots += 1;
                continue;
            }
            let Some(bytes) = self.raw(&s)? else {
                if s.state == "committed" {
                    return Err(Error("archive_committed_source_missing"));
                }
                self.purge(&s)?;
                out.aborted_prepared += 1;
                continue;
            };
            let (p, r) = synthetic(&bytes)?;
            if deny.input(&p, &r) {
                self.purge(&s)?;
                out.purged_snapshots += 1;
                continue;
            }
            if s.normalized_sha != r.normalized_sha256 || s.dataset_sha != r.dataset_identity_sha256
            {
                return Err(Error("archive_metadata_integrity_failed"));
            }
            self.validate_mapping(&s, &r)?;
            let md = encode_markdown(&p.envelope)?;
            if sha256(md.as_bytes()) != s.markdown_sha {
                return Err(Error("archive_markdown_metadata_failed"));
            }
            let raw_name = format!("{}.raw", s.raw_sha);
            let raw_temp = format!("{}.raw.tmp", s.raw_sha);
            if !self.objects.exists(&raw_name)? {
                self.objects.promote(&raw_temp, &raw_name)?;
            }
            let md_name = format!("{}.md", s.raw_sha);
            let md_temp = format!("{}.md.tmp", s.raw_sha);
            if self.objects.exists(&md_name)? {
                if self.objects.read(&md_name, MAX_BYTES)? != md.as_bytes() {
                    return Err(Error("archive_markdown_integrity_failed"));
                }
            } else {
                if self.objects.exists(&md_temp)? {
                    self.objects.remove(&md_temp)?;
                }
                self.objects.write_new(&md_temp, md.as_bytes())?;
                self.objects.promote(&md_temp, &md_name)?;
            }
            self.objects.remove(&raw_temp)?;
            self.objects.remove(&md_temp)?;
            if s.state == "prepared" {
                sql(self.conn.execute(
                    "UPDATE snapshots SET state='committed' WHERE raw_sha=?1",
                    [&s.raw_sha],
                ))?;
                out.committed_prepared += 1;
            }
        }
        let known: BTreeSet<_> = self
            .snapshots()?
            .into_iter()
            .flat_map(|s| [format!("{}.raw", s.raw_sha), format!("{}.md", s.raw_sha)])
            .collect();
        for name in self.objects.names()? {
            let Some((h, suffix)) = name.split_once('.') else {
                return Err(Error("unexpected_archive_object"));
            };
            if !hash(h) || !["raw", "md", "raw.tmp", "md.tmp"].contains(&suffix) {
                return Err(Error("unexpected_archive_object"));
            }
            if !known.contains(&name) {
                self.objects.remove(&name)?;
                out.removed_orphans += 1;
            }
        }
        self.root.sync()?;
        Ok(out)
    }
    pub fn ingest(&mut self, bytes: &[u8]) -> Result<ImportResult> {
        // Parse and enforce synthetic gate before even creating a prepared record.
        let (p, r) = synthetic(bytes)?;
        let md = encode_markdown(&p.envelope)?;
        self.recover()?;
        if self.deny()?.0.input(&p, &r) {
            return Err(Error("archive_tombstoned"));
        }
        if let Some(s) = self
            .snapshots()?
            .into_iter()
            .find(|s| s.raw_sha == p.raw_sha256)
        {
            return Ok(ImportResult {
                raw_sha: s.raw_sha,
                source_id: s.source_id,
                batch_id: s.batch_id,
                reused_snapshot: true,
                new_entities: 0,
                new_versions: 0,
                issues: r.issues,
                memory_written: false,
            });
        }
        let snapshots: i64 = sql(self
            .conn
            .query_row("SELECT count(*) FROM snapshots", [], |r| r.get(0)))?;
        let refs: i64 = sql(self
            .conn
            .query_row("SELECT count(*) FROM message_refs", [], |r| r.get(0)))?;
        if snapshots >= MAX_SNAPSHOTS || refs + r.messages.len() as i64 > MAX_REFS {
            return Err(Error("archive_capacity_exceeded"));
        }
        let before_entities = self.count("entities")?;
        let before_versions = self.count("versions")?;
        let source_id = id("src");
        let batch_id = id("batch");
        let tx = sql(self.conn.transaction())?;
        sql(tx.execute(
            "INSERT INTO snapshots VALUES(?1,?2,?3,?4,?5,?6,'prepared')",
            params![
                p.raw_sha256,
                r.normalized_sha256,
                r.dataset_identity_sha256,
                source_id,
                batch_id,
                sha256(md.as_bytes())
            ],
        ))?;
        let mut convs = BTreeMap::new();
        for c in &r.conversations {
            let key = c
                .identity_sha256
                .clone()
                .unwrap_or_else(|| fingerprint(&("unresolved", &p.raw_sha256, &c.json_pointer)));
            let cid = entity(&tx, "conversation", &key)?;
            sql(tx.execute(
                "INSERT INTO conversation_refs VALUES(?1,?2,?3)",
                params![p.raw_sha256, c.json_pointer, cid],
            ))?;
            convs.insert(c.json_pointer.clone(), cid);
        }
        for m in &r.messages {
            let pointer = &m.locator.json_pointer;
            let cp = pointer
                .split("/messages/")
                .next()
                .ok_or(Error("invalid_mapping_pointer"))?;
            let cid = convs.get(cp).ok_or(Error("invalid_mapping_pointer"))?;
            let key = m
                .identity_sha256
                .clone()
                .unwrap_or_else(|| fingerprint(&("unresolved", &p.raw_sha256, pointer)));
            let mid = entity(&tx, "message", &key)?;
            sql(tx.execute(
                "INSERT OR IGNORE INTO versions VALUES(?1,?2,?3)",
                params![id("ver"), mid, m.version_sha256],
            ))?;
            let vid: String = sql(tx.query_row(
                "SELECT id FROM versions WHERE message_id=?1 AND sha=?2",
                params![mid, m.version_sha256],
                |r| r.get(0),
            ))?;
            sql(tx.execute(
                "INSERT INTO message_refs VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    p.raw_sha256,
                    pointer,
                    cid,
                    mid,
                    vid,
                    m.locator.container,
                    m.locator.json_byte_range[0] as i64,
                    m.locator.json_byte_range[1] as i64
                ],
            ))?;
        }
        fault("before_prepare_commit");
        sql(tx.commit())?;
        fault("after_prepare");
        let raw_temp = format!("{}.raw.tmp", p.raw_sha256);
        let raw_name = format!("{}.raw", p.raw_sha256);
        self.objects.write_new(&raw_temp, bytes)?;
        fault("after_raw_temp");
        self.objects.promote(&raw_temp, &raw_name)?;
        fault("after_raw_rename");
        let md_temp = format!("{}.md.tmp", p.raw_sha256);
        let md_name = format!("{}.md", p.raw_sha256);
        self.objects.write_new(&md_temp, md.as_bytes())?;
        fault("after_md_temp");
        self.objects.promote(&md_temp, &md_name)?;
        fault("after_md_rename");
        sql(self.conn.execute(
            "UPDATE snapshots SET state='committed' WHERE raw_sha=?1",
            [&p.raw_sha256],
        ))?;
        fault("after_commit");
        Ok(ImportResult {
            raw_sha: p.raw_sha256,
            source_id,
            batch_id,
            reused_snapshot: false,
            new_entities: self.count("entities")? - before_entities,
            new_versions: self.count("versions")? - before_versions,
            issues: r.issues,
            memory_written: false,
        })
    }
    fn count(&self, table: &str) -> Result<i64> {
        let query = match table {
            "entities" => "SELECT count(*) FROM entities",
            "versions" => "SELECT count(*) FROM versions",
            _ => return Err(Error("invalid_count_table")),
        };
        sql(self.conn.query_row(query, [], |r| r.get(0)))
    }
    pub fn status(&mut self) -> Result<Status> {
        let recovery = self.recover()?;
        let mut st=sql(self.conn.prepare("SELECT raw_sha,pointer,conversation_id,message_id,version_id,container,byte_start,byte_end FROM message_refs ORDER BY raw_sha,pointer"))?;
        let mappings = sql(sql(st.query_map([], |r| {
            Ok(Mapping {
                raw_sha: r.get(0)?,
                pointer: r.get(1)?,
                conversation_id: r.get(2)?,
                message_id: r.get(3)?,
                version_id: r.get(4)?,
                container: r.get(5)?,
                byte_start: r.get(6)?,
                byte_end: r.get(7)?,
            })
        }))?
        .collect())?;
        Ok(Status {
            schema: "kouhai.bridge.archive-status.v1",
            synthetic_only: true,
            memory_written: false,
            snapshots: self.snapshots()?,
            mappings,
            entity_count: self.count("entities")?,
            version_count: self.count("versions")?,
            tombstone_records: self.deny()?.1,
            recovery,
            opening_recovery: self.opening_recovery.clone(),
        })
    }
    pub fn forget_dataset(&mut self, dataset_sha: &str) -> Result<ForgetResult> {
        if !hash(dataset_sha) {
            return Err(Error("invalid_dataset_digest"));
        }
        self.recover()?;
        let mut t = Tombstone {
            schema: "kouhai.bridge.tombstone.v1".into(),
            store_id: self.store_id.clone(),
            ..Default::default()
        };
        t.datasets.insert(dataset_sha.to_string());
        for s in self
            .snapshots()?
            .into_iter()
            .filter(|s| s.dataset_sha == dataset_sha)
        {
            t.raw_hashes.insert(s.raw_sha.clone());
            let bytes = self
                .raw(&s)?
                .ok_or(Error("archive_committed_source_missing"))?;
            let (p, r) = synthetic(&bytes)?;
            let (keys, contents) = input_fingerprints(&p, &r);
            t.message_keys.extend(keys);
            t.content_hashes.extend(contents);
        }
        let bytes = json(&t)?;
        if bytes.len() > LEDGER_LIMIT {
            return Err(Error("tombstone_too_large"));
        }
        let h = sha256(&bytes);
        let name = format!("{h}.json");
        let temp = format!("{h}.tmp");
        if !self.tombstones.exists(&name)? {
            self.tombstones.write_new(&temp, &bytes)?;
            fault("before_tombstone_publish");
            self.tombstones.promote(&temp, &name)?;
        }
        fault("after_tombstone");
        let recovery = self.recover()?;
        Ok(ForgetResult {
            dataset_sha: dataset_sha.into(),
            tombstone_sha: h,
            recovery,
            memory_written: false,
        })
    }
}
fn gc(c: &Connection) -> Result<()> {
    sql(c.execute_batch("DELETE FROM versions WHERE id NOT IN (SELECT version_id FROM message_refs); DELETE FROM entities WHERE id NOT IN (SELECT message_id FROM message_refs) AND id NOT IN (SELECT conversation_id FROM conversation_refs);"))
}
fn entity(c: &Connection, kind: &str, key: &str) -> Result<String> {
    sql(c.execute(
        "INSERT OR IGNORE INTO entities VALUES(?1,?2,?3)",
        params![
            id(if kind == "message" { "msg" } else { "conv" }),
            kind,
            key
        ],
    ))?;
    sql(c.query_row(
        "SELECT id FROM entities WHERE kind=?1 AND identity_key=?2",
        params![kind, key],
        |r| r.get(0),
    ))
}
fn connection(root: &Dir) -> Result<Connection> {
    connection_with_limit(root, 64 * 1024 * 1024)
}
fn connection_with_limit(root: &Dir, max_bytes: u64) -> Result<Connection> {
    let f = root.open("index.sqlite", false)?;
    if f.metadata().map_err(|_| Error("archive_io_failed"))?.len() > max_bytes {
        return Err(Error("archive_database_too_large"));
    }
    if root.exists("index.sqlite-journal")? {
        drop(root.open("index.sqlite-journal", false)?);
    }
    // SQLite uses a private, prevalidated physical path. Same-UID hostile replacement is out of scope.
    let conn = sql(Connection::open_with_flags(
        root.path.join("index.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ))?;
    sql(conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;"))?;
    Ok(conn)
}

#[path = "review.rs"]
mod review;
pub use review::{
    BaseEvidence, CandidateProposal, CandidateSummary, Confirmation, ContextApproval,
    ContextBudget, ContextCheck, ContextConfirmation, ContextGrantSummary, ContextRequest,
    ContextTicket, Domain, RecallRequest, RecallResult, ReviewTicket, SelectedCandidate,
    Sensitivity, SourceSelection,
};

#[path = "checkpoint.rs"]
pub mod checkpoint;

#[path = "canonical_import.rs"]
pub mod canonical_import;
