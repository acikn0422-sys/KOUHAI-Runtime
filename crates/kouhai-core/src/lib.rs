//! Local-first memory foundation. No model, network, or Canon writer.
pub mod evidence;
pub mod retrieval;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{error::Error as StdError, fmt, path::Path};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Invalid(&'static str),
    Conflict,
    UnsupportedSchema,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql(e) => write!(f, "database error: {e}"),
            Self::Invalid(s) => write!(f, "invalid: {s}"),
            Self::Conflict => write!(f, "revision or state conflict"),
            Self::UnsupportedSchema => write!(f, "unsupported or modified schema"),
        }
    }
}
impl StdError for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}

macro_rules! id_type {
    ($name:ident,$prefix:literal) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name(String);
        impl $name {
            pub fn new() -> Self {
                Self(format!("{}{}", $prefix, Uuid::new_v4()))
            }
            pub fn parse(value: &str) -> Result<Self> {
                let raw = value
                    .strip_prefix($prefix)
                    .ok_or(Error::Invalid("ID prefix"))?;
                let uuid = Uuid::parse_str(raw).map_err(|_| Error::Invalid("UUID"))?;
                if uuid.to_string() != raw || uuid.get_version_num() != 4 {
                    return Err(Error::Invalid("canonical UUID v4"));
                }
                Ok(Self(value.into()))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}
id_type!(MemoryId, "mem_");
id_type!(SourceId, "src_");

#[derive(Clone, Copy, Debug)]
pub enum Sensitivity {
    Public,
    Personal,
    Private,
}
impl Sensitivity {
    fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Personal => "personal",
            Self::Private => "private",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Evidence {
    Observed,
    Inferred,
}
impl Evidence {
    fn as_str(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Inferred => "inferred",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Coverage {
    Complete,
    Partial,
    Synthetic,
}
impl Coverage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Synthetic => "synthetic",
        }
    }
}
#[derive(Debug)]
pub struct SourceRef {
    pub id: SourceId,
    pub locator: String,
}
pub struct Candidate<'a> {
    pub claim: &'a str,
    pub source: &'a SourceRef,
    pub evidence: Evidence,
    pub sensitivity: Sensitivity,
    pub valid_until: Option<i64>,
}
/// Explicit IDs must come from a trusted caller's per-request user authorization.
/// This enum is a policy boundary, not authentication or proof of consent.
pub enum SearchScope<'a> {
    Default,
    Explicit(&'a [MemoryId]),
}
#[derive(Debug)]
pub struct Hit {
    pub id: MemoryId,
    pub claim: String,
    pub source: SourceRef,
    pub revision: i64,
}

pub struct Store {
    conn: Connection,
}
const MIGRATION: &str = include_str!("../../../migrations/001_initial.sql");
const EVIDENCE_MIGRATION: &str = include_str!("../../../migrations/002_evidence.sql");
pub const SCHEMA_VERSION: i64 = 2;
pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn event(tx: &Connection, id: &MemoryId, kind: &str, revision: i64) -> Result<()> {
    tx.execute(
        "INSERT INTO events(id,memory_id,kind,revision) VALUES(?1,?2,?3,?4)",
        params![
            format!("evt_{}", Uuid::new_v4()),
            id.as_str(),
            kind,
            revision
        ],
    )?;
    Ok(())
}
impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_connection(Connection::open(path)?)
    }
    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }
    fn from_connection(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            // Refuse to overlay an unrelated, unversioned database.
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            if count != 0 {
                return Err(Error::UnsupportedSchema);
            }
            tx.execute_batch(MIGRATION)?;
            tx.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,sha256 TEXT NOT NULL) STRICT;")?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES(1,?1)",
                [sha256(MIGRATION.as_bytes())],
            )?;
            tx.execute_batch("PRAGMA user_version=1;")?;
        } else if version != 1 && version != SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema);
        }
        let checksum: String = tx.query_row(
            "SELECT sha256 FROM schema_migrations WHERE version=1",
            [],
            |r| r.get(0),
        )?;
        if checksum != sha256(MIGRATION.as_bytes()) {
            return Err(Error::UnsupportedSchema);
        }
        if version < SCHEMA_VERSION {
            tx.execute_batch(EVIDENCE_MIGRATION)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES(2,?1)",
                [sha256(EVIDENCE_MIGRATION.as_bytes())],
            )?;
            tx.execute_batch("PRAGMA user_version=2;")?;
        }
        evidence::check_schema(&tx)?;
        tx.commit()?;
        Ok(Self { conn })
    }
    /// Caller supplies bytes already acquired with permission. This stores no raw bytes.
    pub fn register_source(&self, uri: &str, bytes: &[u8], coverage: Coverage) -> Result<SourceId> {
        if uri.trim().is_empty() {
            return Err(Error::Invalid("empty URI"));
        }
        let hash = sha256(bytes);
        let id = SourceId::new();
        self.conn.execute("INSERT INTO sources(id,uri,sha256,coverage) VALUES(?1,?2,?3,?4) ON CONFLICT(uri,sha256) DO NOTHING",params![id.as_str(),uri,hash,coverage.as_str()])?;
        let (stored, stored_coverage): (String, String) = self.conn.query_row(
            "SELECT id,coverage FROM sources WHERE uri=?1 AND sha256=?2",
            params![uri, hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if stored_coverage != coverage.as_str() {
            return Err(Error::Conflict);
        }
        SourceId::parse(&stored)
    }
    pub fn propose(&mut self, c: Candidate<'_>) -> Result<MemoryId> {
        if c.claim.trim().is_empty() || c.source.locator.trim().is_empty() {
            return Err(Error::Invalid("empty claim or locator"));
        }
        let id = MemoryId::new();
        let tx = self.conn.transaction()?;
        tx.execute("INSERT INTO memories(id,claim,source_id,locator,evidence,sensitivity,valid_until) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![id.as_str(),c.claim,c.source.id.as_str(),c.source.locator,c.evidence.as_str(),c.sensitivity.as_str(),c.valid_until])?;
        event(&tx, &id, "proposed", 1)?;
        tx.commit()?;
        Ok(id)
    }
    /// Exact claim confirmation AND persistent-memory consent must be established by caller.
    /// Confirmation source points to the user's specific approval, never a model inference.
    pub fn approve(
        &mut self,
        id: &MemoryId,
        revision: i64,
        exact_claim: &str,
        confirmation: &SourceRef,
        default_context: bool,
    ) -> Result<()> {
        if confirmation.locator.trim().is_empty() {
            return Err(Error::Invalid("empty confirmation locator"));
        }
        let tx = self.conn.transaction()?;
        let changed=tx.execute("UPDATE memories SET state='active',evidence='confirmed',consent='granted',context_mode=?1,confirmation_source=?2,confirmation_locator=?3,revision=revision+1 WHERE id=?4 AND revision=?5 AND claim=?6 AND state='candidate' AND (NOT ?7 OR sensitivity='public')",params![if default_context {"default"} else {"explicit"},confirmation.id.as_str(),confirmation.locator,id.as_str(),revision,exact_claim,default_context])?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        event(&tx, id, "approved", revision + 1)?;
        tx.commit()?;
        Ok(())
    }
    pub fn revoke(&mut self, id: &MemoryId, revision: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let changed=tx.execute("UPDATE memories SET state='revoked',consent='withdrawn',context_mode='never',revision=revision+1 WHERE id=?1 AND revision=?2 AND state IN ('candidate','active')",params![id.as_str(),revision])?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        event(&tx, id, "revoked", revision + 1)?;
        tx.commit()?;
        Ok(())
    }
    /// Replacement is separately confirmed first; both records change atomically here.
    pub fn supersede(&mut self, old: &MemoryId, revision: i64, new: &MemoryId) -> Result<()> {
        if old == new {
            return Err(Error::Invalid("self replacement"));
        }
        let tx = self.conn.transaction()?;
        let changed=tx.execute("UPDATE memories SET supersedes=?1,revision=revision+1 WHERE id=?2 AND state='active' AND supersedes IS NULL",params![old.as_str(),new.as_str()])?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        let changed=tx.execute("UPDATE memories SET state='superseded',context_mode='never',revision=revision+1 WHERE id=?1 AND revision=?2 AND state='active'",params![old.as_str(),revision])?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        event(&tx, old, "superseded", revision + 1)?;
        let next: i64 = tx.query_row(
            "SELECT revision FROM memories WHERE id=?1",
            [new.as_str()],
            |r| r.get(0),
        )?;
        event(&tx, new, "superseded", next)?;
        tx.commit()?;
        Ok(())
    }
    /// Logical claim purge only. Raw archives, source metadata and backups are separate.
    pub fn purge_claim(&mut self, id: &MemoryId, revision: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        // Remove inbound links before deletion; the audit retains IDs, not full lineage.
        tx.execute(
            "UPDATE memories SET supersedes=NULL WHERE supersedes=?1",
            [id.as_str()],
        )?;
        let n=tx.execute("DELETE FROM memories WHERE id=?1 AND revision=?2 AND state IN ('revoked','superseded')",params![id.as_str(),revision])?;
        if n != 1 {
            return Err(Error::Conflict);
        }
        event(&tx, id, "purged", revision + 1)?;
        tx.commit()?;
        Ok(())
    }
    pub fn search(
        &self,
        query: &str,
        scope: SearchScope<'_>,
        now: i64,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        if query.trim().is_empty()
            || query.contains('\0')
            || query.chars().count() > 256
            || limit == 0
            || limit > 100
        {
            return Err(Error::Invalid("query or limit"));
        }
        let sql = if query.chars().count() >= 3 {
            "SELECT m.id,m.claim,m.source_id,m.locator,m.revision,m.sensitivity,m.context_mode FROM memory_fts f JOIN memories m ON m.row_id=f.rowid WHERE memory_fts MATCH ?1 AND m.state='active' AND m.consent='granted' AND (m.valid_until IS NULL OR m.valid_until>?2) ORDER BY m.id"
        } else {
            "SELECT id,claim,source_id,locator,revision,sensitivity,context_mode FROM memories WHERE instr(claim,?1)>0 AND state='active' AND consent='granted' AND (valid_until IS NULL OR valid_until>?2) ORDER BY id"
        };
        let literal = if query.chars().count() >= 3 {
            format!("\"{}\"", query.replace('"', "\"\""))
        } else {
            query.to_string()
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![literal, now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (id, claim, source, locator, revision, sensitivity, mode) = row?;
            let id = MemoryId::parse(&id)?;
            let allowed = match &scope {
                SearchScope::Default => sensitivity == "public" && mode == "default",
                SearchScope::Explicit(ids) => mode != "never" && ids.contains(&id),
            };
            if allowed {
                result.push(Hit {
                    id,
                    claim,
                    source: SourceRef {
                        id: SourceId::parse(&source)?,
                        locator,
                    },
                    revision,
                });
            }
            if result.len() == limit {
                break;
            }
        }
        Ok(result)
    }
    pub fn rebuild_index(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch("DELETE FROM memory_fts; INSERT INTO memory_fts(rowid,memory_id,claim) SELECT row_id,id,claim FROM memories WHERE state='active' AND consent='granted'; INSERT INTO memory_fts(memory_fts) VALUES('integrity-check');")?;
        tx.commit()?;
        Ok(())
    }
    pub fn revision(&self, id: &MemoryId) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT revision FROM memories WHERE id=?1",
                [id.as_str()],
                |r| r.get(0),
            )
            .optional()?)
    }
}

/// Reserved API only: no vectors are produced or stored by M-001.
/// Backend must return IDs/revisions; the core re-authorizes and loads current records.
pub mod vector {
    use super::MemoryId;
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Space {
        pub model: String,
        pub revision: String,
        pub dimensions: usize,
        pub normalization: String,
    }
    pub struct Document {
        pub id: MemoryId,
        pub memory_revision: i64,
        pub content_sha256: String,
        pub values: Vec<f32>,
    }
    pub struct Candidate {
        pub id: MemoryId,
        pub memory_revision: i64,
        pub score: f32,
    }
    pub trait VectorBackend {
        type Error;
        fn space(&self) -> &Space;
        fn upsert(&mut self, document: Document) -> std::result::Result<(), Self::Error>;
        fn query(
            &self,
            vector: &[f32],
            limit: usize,
        ) -> std::result::Result<Vec<Candidate>, Self::Error>;
        fn delete(&mut self, id: &MemoryId) -> std::result::Result<(), Self::Error>;
    }
}

/// Read-only Markdown contracts for future adapters. No parser/importer in M-001.
pub mod markdown {
    use super::{Coverage, SourceRef};
    pub struct Snapshot {
        /// Exact UTF-8 Markdown bytes including front matter; do not normalize before hashing.
        pub utf8: Vec<u8>,
        pub sha256: String,
        pub source: SourceRef,
        pub coverage: Coverage,
    }
    pub struct CanonVersion {
        pub version: String,
        pub snapshot: Snapshot,
        /// Explicit provenance for adopting this specific Canon version.
        pub approval: SourceRef,
    }
    pub trait CanonReader {
        type Error;
        fn load_version(&self, version: &str) -> std::result::Result<CanonVersion, Self::Error>;
    }
    pub trait ArchiveReader {
        type Error;
        fn load_snapshot(&self, source: &SourceRef) -> std::result::Result<Snapshot, Self::Error>;
    }
}
