//! Read-only SQL projection for History Retrieval. Archive resolution lives in Bridge.
use crate::{Error, Result, Store};
use rusqlite::{params, OptionalExtension};

#[derive(Debug, Clone)]
pub struct RecordLocation {
    pub canonical_id: String,
    pub conversation_id: String,
    pub batch_id: String,
    pub event_index: usize,
    pub node_index: usize,
    pub canonical_json: String,
    pub provenance_json: String,
    pub restoration_status: String,
    pub index_status: String,
    pub text: Option<String>,
    pub version_sha: String,
}
#[derive(Debug, Default)]
pub struct SearchSpec<'a> {
    pub expression: &'a str,
    pub conversation: Option<&'a str>,
    pub role: Option<&'a str>,
    pub author: Option<&'a str>,
    pub from: Option<f64>,
    pub until: Option<f64>,
    pub limit: u32,
    pub offset: u32,
}
const LOCATION: &str = "SELECT m.canonical_id,m.conversation_id,o.batch_id,o.event_index,o.node_index,o.canonical_json,o.provenance_json,m.restoration_status,m.index_status,m.available_text,o.version_sha FROM evidence_messages m JOIN evidence_observations o ON o.canonical_id=m.canonical_id JOIN evidence_batches b ON b.batch_id=o.batch_id WHERE b.state='committed' AND b.finalized=1";
fn location(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecordLocation> {
    Ok(RecordLocation {
        canonical_id: r.get(0)?,
        conversation_id: r.get(1)?,
        batch_id: r.get(2)?,
        event_index: r.get(3)?,
        node_index: r.get(4)?,
        canonical_json: r.get(5)?,
        provenance_json: r.get(6)?,
        restoration_status: r.get(7)?,
        index_status: r.get(8)?,
        text: r.get(9)?,
        version_sha: r.get(10)?,
    })
}
impl Store {
    /// Caller must hold the filesystem publication lock for this connection's lifetime.
    pub fn begin_retrieval_snapshot(&self) -> Result<()> {
        if !self.conn.is_readonly(rusqlite::DatabaseName::Main)? {
            return Err(Error::Invalid("retrieval_read_only_required"));
        }
        self.conn
            .execute_batch("PRAGMA query_only=ON; BEGIN DEFERRED;")?;
        self.conn
            .query_row("SELECT count(*) FROM schema_migrations", [], |r| {
                r.get::<_, i64>(0)
            })?;
        Ok(())
    }
    pub fn retrieval_location(
        &self,
        id: &str,
        batch: Option<&str>,
    ) -> Result<Option<RecordLocation>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "{LOCATION} AND m.canonical_id=?1 AND o.batch_id=COALESCE(?2,m.first_batch)"
                ),
                params![id, batch],
                location,
            )
            .optional()?)
    }
    pub fn retrieval_sources(&self, id: &str) -> Result<Vec<RecordLocation>> {
        let mut stmt = self.conn.prepare(&format!(
            "{LOCATION} AND m.canonical_id=?1 ORDER BY o.batch_id"
        ))?;
        let rows = stmt.query_map([id], location)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn retrieval_conversations(&self, id: &str) -> Result<Vec<(String, usize)>> {
        let mut stmt=self.conn.prepare("SELECT DISTINCT o.batch_id,o.event_index FROM evidence_observations o JOIN evidence_messages m USING(canonical_id) JOIN evidence_batches b USING(batch_id) WHERE m.conversation_id=?1 AND b.state='committed' AND b.finalized=1 ORDER BY o.batch_id,o.event_index")?;
        let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn retrieval_message_ids(
        &self,
        conversation: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<String>> {
        if limit == 0 || limit > 100 || offset > 1_000_000 {
            return Err(Error::Invalid("invalid_pagination"));
        }
        let mut stmt=self.conn.prepare("SELECT m.canonical_id FROM evidence_messages m JOIN evidence_batches b ON b.batch_id=m.first_batch WHERE m.conversation_id=?1 AND b.state='committed' AND b.finalized=1 ORDER BY m.canonical_id LIMIT ?2 OFFSET ?3")?;
        let rows = stmt.query_map(params![conversation, limit, offset], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    /// Raw FTS5 BM25 ascending, then canonical identity ascending. No semantic weighting.
    pub fn retrieval_search(&self, q: &SearchSpec<'_>) -> Result<Vec<(String, f64)>> {
        if q.limit == 0 || q.limit > 101 || q.offset > 1_000_000 {
            return Err(Error::Invalid("invalid_pagination"));
        }
        let mut stmt=self.conn.prepare("SELECT m.canonical_id,bm25(evidence_fts) FROM evidence_fts JOIN evidence_messages m ON m.row_id=evidence_fts.rowid JOIN evidence_batches b ON b.batch_id=m.first_batch WHERE evidence_fts MATCH ?1 AND b.state='committed' AND b.finalized=1 AND (?2 IS NULL OR m.conversation_id=?2) AND (?3 IS NULL OR m.role=?3) AND (?4 IS NULL OR json_extract(m.canonical_json,'$.message.value.author_name.value')=?4) AND (?5 IS NULL OR (json_extract(m.canonical_json,'$.message.value.create_time.state')='unix_seconds' AND CAST(json_extract(m.canonical_json,'$.message.value.create_time.lexeme') AS REAL)>=?5)) AND (?6 IS NULL OR (json_extract(m.canonical_json,'$.message.value.create_time.state')='unix_seconds' AND CAST(json_extract(m.canonical_json,'$.message.value.create_time.lexeme') AS REAL)<?6)) ORDER BY bm25(evidence_fts) ASC,m.canonical_id ASC LIMIT ?7 OFFSET ?8")?;
        let rows = stmt.query_map(
            params![
                q.expression,
                q.conversation,
                q.role,
                q.author,
                q.from,
                q.until,
                q.limit,
                q.offset
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
    pub fn retrieval_check_index(&self) -> Result<()> {
        let bad_metadata: u64 = self.conn.query_row("SELECT count(*) FROM evidence_messages m LEFT JOIN evidence_observations o ON o.canonical_id=m.canonical_id AND o.batch_id=m.first_batch LEFT JOIN evidence_batches b ON b.batch_id=m.first_batch WHERE o.canonical_id IS NULL OR b.batch_id IS NULL OR b.state!='committed' OR b.finalized!=1 OR m.canonical_json!=o.canonical_json OR m.graph_json!=o.graph_json OR m.provenance_json!=o.provenance_json OR m.role!=json_extract(m.canonical_json,'$.message.value.role') OR m.canonical_id!=json_extract(m.canonical_json,'$.message.value.identity.key') OR m.source_node_id!=json_extract(m.canonical_json,'$.mapping_key') OR m.conversation_id!=json_extract(m.graph_json,'$.identity.key')", [], |r|r.get(0))?;
        if bad_metadata != 0 {
            return Err(Error::Invalid("corrupted_metadata"));
        }
        let bad:u64=self.conn.query_row("SELECT (SELECT count(*) FROM evidence_messages m LEFT JOIN evidence_fts f ON f.rowid=m.row_id WHERE m.index_status='indexed' AND (f.rowid IS NULL OR f.canonical_id!=m.canonical_id OR f.available_text!=m.available_text))+(SELECT count(*) FROM evidence_fts f LEFT JOIN evidence_messages m ON m.row_id=f.rowid WHERE m.row_id IS NULL OR m.index_status!='indexed' OR f.canonical_id!=m.canonical_id OR f.available_text!=m.available_text)",[],|r|r.get(0))?;
        if bad != 0 {
            return Err(Error::Invalid("corrupted_index"));
        }
        Ok(())
    }
}
