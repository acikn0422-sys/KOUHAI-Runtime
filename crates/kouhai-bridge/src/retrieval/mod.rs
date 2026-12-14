//! C1: immutable, untrusted historical evidence. No fact promotion or context authorization.
use crate::canonical::{Block, Canonical, Event, Field, Identity, Node, Timestamp};
use crate::core_storage::CoreRoot;
use crate::{sha256, Error, Result};
use kouhai_core::retrieval::{RecordLocation, SearchSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cell::RefCell, collections::VecDeque, path::Path, rc::Rc};
mod graph;
pub use graph::{ContextNode, ContextOptions, ConversationContext, GraphNode, GraphView};
pub const FORMAT: &str = "kouhai.history.retrieval.v1";
pub const TRUST: &str = "untrusted_historical_evidence";
const CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RetrievalDiagnostic {
    pub code: String,
    pub node_key: Option<String>,
}
impl RetrievalDiagnostic {
    pub(crate) fn new(code: &str, node: Option<&str>) -> Self {
        Self {
            code: code.into(),
            node_key: node.map(str::to_owned),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveLocator {
    pub batch_id: String,
    pub relative_path: String,
    pub event_index: usize,
    pub node_index: Option<usize>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceReference {
    pub archive: ArchiveLocator,
    pub source_conversation_id: Field<String>,
    pub source_node_id: String,
    pub source_message_id: Field<String>,
    pub source_sha256: String,
    pub version_sha256: String,
    pub provenance: Value,
    pub resolution: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanonicalMessage {
    pub canonical_id: String,
    pub conversation_id: String,
    pub record: Node,
    pub sources: Vec<SourceReference>,
    pub preservation_status: String,
    pub index_status: String,
    pub trust: String,
    pub diagnostics: Vec<RetrievalDiagnostic>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationSnapshot {
    pub archive: ArchiveLocator,
    pub source_sha256: String,
    pub title: Field<String>,
    pub create_time: Timestamp,
    pub update_time: Timestamp,
    pub current_node: Field<String>,
    pub graph: GraphView,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationRecord {
    pub conversation_id: String,
    pub snapshots: Vec<ConversationSnapshot>,
    pub trust: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RetrievalFilter {
    pub conversation_id: Option<String>,
    pub role: Option<String>,
    pub author: Option<String>,
    /// UTC Unix seconds, inclusive lower bound and exclusive upper bound.
    pub from: Option<f64>,
    pub until: Option<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RetrievalQuery {
    pub text: String,
    #[serde(default)]
    pub mode: QueryMode,
    pub filter: RetrievalFilter,
    pub limit: u32,
    pub offset: u32,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    #[default]
    LiteralTerms,
    LiteralPhrase,
}
impl RetrievalQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            mode: QueryMode::LiteralTerms,
            filter: RetrievalFilter::default(),
            limit: 10,
            offset: 0,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchHit {
    pub canonical_id: String,
    pub conversation_id: String,
    pub role: crate::canonical::Role,
    pub author: Field<String>,
    pub timestamp: Timestamp,
    pub content_type: Field<String>,
    pub snippet: Option<String>,
    pub relevance_score: f64,
    pub sources: Vec<SourceReference>,
    pub preservation_status: String,
    pub trust: String,
    pub diagnostics: Vec<RetrievalDiagnostic>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pagination {
    pub limit: u32,
    pub offset: u32,
    pub next_offset: Option<u32>,
    pub has_more: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResults {
    pub schema_version: String,
    pub query_digest: String,
    pub mode: String,
    pub ordering: String,
    pub snapshot_digest: String,
    pub result_count: usize,
    pub hits: Vec<SearchHit>,
    pub pagination: Pagination,
    pub diagnostics: Vec<RetrievalDiagnostic>,
}
/// One session pins one committed snapshot and excludes writers until dropped.
/// Paginate within the session, or compare snapshot_digest across reopened sessions.
pub trait HistoryRetriever {
    fn search(&self, query: RetrievalQuery) -> Result<SearchResults>;
    fn get_message(&self, id: &str) -> Result<Option<CanonicalMessage>>;
    fn get_conversation(&self, id: &str) -> Result<Option<ConversationRecord>>;
    fn list_conversation_messages(
        &self,
        id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<CanonicalMessage>>;
    fn expand_context(&self, id: &str, options: ContextOptions) -> Result<ConversationContext>;
}
struct CachedBatch {
    id: String,
    canonical: Rc<Canonical>,
    bytes: usize,
}
pub struct HistoryReader {
    core: CoreRoot,
    cache: RefCell<VecDeque<CachedBatch>>,
    snapshot_digest: String,
}
fn core_result<T>(r: kouhai_core::Result<T>) -> Result<T> {
    r.map_err(|e| match e {
        kouhai_core::Error::UnsupportedSchema => Error("incompatible_core"),
        kouhai_core::Error::Invalid(c) => Error(c),
        _ => Error("corrupted_index"),
    })
}
fn key(i: &Identity) -> Result<&str> {
    match i {
        Identity::Resolved { key } => Ok(key),
        _ => Err(Error("unresolved_identity")),
    }
}
fn valid_id(id: &str) -> Result<()> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Err(Error("invalid_id"))
    } else {
        Ok(())
    }
}
fn text_of(node: &Node) -> Option<String> {
    let m = node.message.value()?;
    let text = m
        .content
        .value()?
        .iter()
        .filter_map(|b| match b {
            Block::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}
impl HistoryReader {
    pub fn open(target: &Path) -> Result<Self> {
        // Preserve useful body-free failures, including permission and missing target.
        std::fs::metadata(target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                Error("permission_denied")
            } else {
                Error("missing_core")
            }
        })?;
        let core = CoreRoot::open_retrieval(target).map_err(|e| match e.0 {
            "core_incompatible_schema"
            | "core_incompatible_storage"
            | "core_invalid_storage_manifest" => Error("incompatible_core"),
            "unsafe_store_permissions_or_type" | "archive_open_failed" => {
                Error("permission_denied")
            }
            _ => e,
        })?;
        let journals = core_result(core.store.evidence_batches())?;
        let binding = journals
            .iter()
            .map(|j| {
                format!(
                    "{}:{}:{}:{}",
                    j.batch.batch_id, j.plan_sha, j.state, j.finalized
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        core_result(core.store.retrieval_check_index())?;
        Ok(Self {
            core,
            cache: RefCell::new(VecDeque::new()),
            snapshot_digest: sha256(binding.as_bytes()),
        })
    }
    pub fn snapshot_digest(&self) -> &str {
        &self.snapshot_digest
    }
    fn batch(&self, id: &str) -> Result<Rc<Canonical>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(index) = cache.iter().position(|c| c.id == id) {
            let c = cache.remove(index).unwrap();
            let result = Rc::clone(&c.canonical);
            cache.push_back(c);
            return Ok(result);
        }
        let (canonical, bytes) =
            crate::core_import::retrieval_batch(&self.core, id).map_err(|e| match e.0 {
                "core_archive_file_missing" | "core_manifest_missing" => Error("missing_source"),
                _ => e,
            })?;
        let result = Rc::new(canonical);
        while !cache.is_empty()
            && cache.iter().map(|c| c.bytes).sum::<usize>() + bytes > CACHE_BYTES
        {
            cache.pop_front();
        }
        if bytes <= CACHE_BYTES {
            cache.push_back(CachedBatch {
                id: id.into(),
                canonical: Rc::clone(&result),
                bytes,
            });
        }
        Ok(result)
    }
    fn resolve(&self, location: &RecordLocation) -> Result<(Rc<Canonical>, SourceReference)> {
        let c = self.batch(&location.batch_id)?;
        let event = c
            .events
            .get(location.event_index)
            .ok_or(Error("corrupted_archive_locator"))?;
        let node = event
            .nodes
            .get(location.node_index)
            .ok_or(Error("corrupted_archive_locator"))?;
        let m = node
            .message
            .value()
            .ok_or(Error("structural_node_is_not_message"))?;
        let stored: Node = serde_json::from_str(&location.canonical_json)
            .map_err(|_| Error("corrupted_metadata"))?;
        let provenance: Value = serde_json::from_str(&location.provenance_json)
            .map_err(|_| Error("corrupted_metadata"))?;
        let range = match &m.raw {
            crate::canonical::Locator::Json { byte_range, .. }
            | crate::canonical::Locator::Bytes { byte_range } => *byte_range,
        };
        let raw = c
            .source
            .raw_utf8
            .as_bytes()
            .get(range[0]..range[1])
            .ok_or(Error("corrupted_source_locator"))?;
        if node != &stored
            || key(&m.identity)? != location.canonical_id
            || key(&event.identity)? != location.conversation_id
            || m.version_sha256 != location.version_sha
            || sha256(raw) != m.version_sha256
            || text_of(node) != location.text
            || provenance["source_sha"] != c.source.sha256
            || provenance["namespace"] != c.source.namespace
            || provenance["locator"]
                != serde_json::to_value(&m.raw).map_err(|_| Error("serialization_failed"))?
        {
            return Err(Error("canonical_projection_mismatch"));
        }
        let source = SourceReference {
            source_conversation_id: event.external_id.clone(),
            source_node_id: node.mapping_key.clone(),
            source_message_id: m.external_id.clone(),
            archive: ArchiveLocator {
                batch_id: location.batch_id.clone(),
                relative_path: format!("archive/{}.canonical.json", location.batch_id),
                event_index: location.event_index,
                node_index: Some(location.node_index),
            },
            source_sha256: c.source.sha256.clone(),
            version_sha256: m.version_sha256.clone(),
            provenance,
            resolution: "verified_local_source".into(),
        };
        Ok((c, source))
    }
    fn get_in_batch(&self, id: &str, batch: Option<&str>) -> Result<Option<CanonicalMessage>> {
        valid_id(id)?;
        let Some(loc) = core_result(self.core.store.retrieval_location(id, batch))? else {
            return Ok(None);
        };
        let (c, source) = self.resolve(&loc)?;
        let mut sources = vec![source];
        if batch.is_none() {
            for other in core_result(self.core.store.retrieval_sources(id))? {
                if other.batch_id != loc.batch_id {
                    sources.push(self.resolve(&other)?.1);
                }
            }
            sources.sort_by(|a, b| a.archive.batch_id.cmp(&b.archive.batch_id));
        }
        Ok(Some(CanonicalMessage {
            canonical_id: id.into(),
            conversation_id: loc.conversation_id,
            record: c.events[loc.event_index].nodes[loc.node_index].clone(),
            sources,
            preservation_status: loc.restoration_status,
            index_status: loc.index_status,
            trust: TRUST.into(),
            diagnostics: vec![],
        }))
    }
    /// Decode raw input without lossy UTF-8 replacement.
    pub fn search_utf8(&self, bytes: &[u8]) -> Result<SearchResults> {
        let text = std::str::from_utf8(bytes).map_err(|_| Error("invalid_utf8"))?;
        self.search(RetrievalQuery::new(text))
    }
}
impl HistoryRetriever for HistoryReader {
    fn get_message(&self, id: &str) -> Result<Option<CanonicalMessage>> {
        self.get_in_batch(id, None)
    }
    fn get_conversation(&self, id: &str) -> Result<Option<ConversationRecord>> {
        valid_id(id)?;
        let mut locations = core_result(self.core.store.retrieval_conversations(id))?;
        // Structural-only conversations have no evidence_messages row. Resolve their
        // actual archived identities without inventing a message or source-ID alias.
        if locations.is_empty() {
            for journal in core_result(self.core.store.evidence_batches())? {
                if journal.state != "committed" || !journal.finalized {
                    continue;
                }
                let batch = self.batch(&journal.batch.batch_id)?;
                for (index, event) in batch.events.iter().enumerate() {
                    if matches!(&event.identity, Identity::Resolved{key} if key==id) {
                        locations.push((journal.batch.batch_id.clone(), index));
                    }
                }
            }
        }
        if locations.is_empty() {
            return Ok(None);
        }
        let mut snapshots = vec![];
        for (batch, index) in locations {
            let c = self.batch(&batch)?;
            let e = c
                .events
                .get(index)
                .ok_or(Error("corrupted_archive_locator"))?;
            if key(&e.identity)? != id {
                return Err(Error("canonical_projection_mismatch"));
            }
            snapshots.push(ConversationSnapshot {
                archive: ArchiveLocator {
                    batch_id: batch.clone(),
                    relative_path: format!("archive/{batch}.canonical.json"),
                    event_index: index,
                    node_index: None,
                },
                source_sha256: c.source.sha256.clone(),
                title: e.title.clone(),
                create_time: e.create_time.clone(),
                update_time: e.update_time.clone(),
                current_node: e.current_node.clone(),
                graph: GraphView::from_event(e)?,
            });
        }
        Ok(Some(ConversationRecord {
            conversation_id: id.into(),
            snapshots,
            trust: TRUST.into(),
        }))
    }
    fn list_conversation_messages(
        &self,
        id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<CanonicalMessage>> {
        valid_id(id)?;
        if core_result(self.core.store.retrieval_conversations(id))?.is_empty()
            && self.get_conversation(id)?.is_none()
        {
            return Err(Error("conversation_not_found"));
        }
        core_result(self.core.store.retrieval_message_ids(id, limit, offset))?
            .iter()
            .map(|id| self.get_message(id)?.ok_or(Error("message_not_found")))
            .collect()
    }
    fn search(&self, q: RetrievalQuery) -> Result<SearchResults> {
        let (expression, diagnostics) = validate_query(&q)?;
        let spec = SearchSpec {
            expression: &expression,
            conversation: q.filter.conversation_id.as_deref(),
            role: q.filter.role.as_deref(),
            author: q.filter.author.as_deref(),
            from: q.filter.from,
            until: q.filter.until,
            limit: q.limit + 1,
            offset: q.offset,
        };
        let mut matches = core_result(self.core.store.retrieval_search(&spec))?;
        let more = matches.len() > q.limit as usize;
        matches.truncate(q.limit as usize);
        let mut hits = vec![];
        for (id, score) in matches {
            let record = self.get_message(&id)?.ok_or(Error("corrupted_index"))?;
            let m = record
                .record
                .message
                .value()
                .ok_or(Error("corrupted_index"))?;
            let snippet = text_of(&record.record).map(|t| snippet(&t, &q.text));
            hits.push(SearchHit {
                canonical_id: id,
                conversation_id: record.conversation_id,
                role: m.role.clone(),
                author: m.author_name.clone(),
                timestamp: m.create_time.clone(),
                content_type: m.content_type.clone(),
                snippet,
                relevance_score: score,
                sources: record.sources,
                preservation_status: record.preservation_status,
                trust: TRUST.into(),
                diagnostics: record.diagnostics,
            });
        }
        let digest = sha256(&serde_json::to_vec(&q).map_err(|_| Error("serialization_failed"))?);
        Ok(SearchResults {
            schema_version: FORMAT.into(),
            query_digest: digest,
            mode: match q.mode {
                QueryMode::LiteralTerms => "literal_terms_and_case_sensitive",
                QueryMode::LiteralPhrase => "literal_phrase_case_sensitive",
            }
            .into(),
            ordering: "bm25_asc_canonical_id_asc".into(),
            snapshot_digest: self.snapshot_digest.clone(),
            result_count: hits.len(),
            hits,
            pagination: Pagination {
                limit: q.limit,
                offset: q.offset,
                next_offset: more.then_some(q.offset + q.limit),
                has_more: more,
            },
            diagnostics,
        })
    }
    fn expand_context(&self, id: &str, options: ContextOptions) -> Result<ConversationContext> {
        graph::expand(self, id, options)
    }
}
fn validate_query(q: &RetrievalQuery) -> Result<(String, Vec<RetrievalDiagnostic>)> {
    if q.text.trim().is_empty() {
        return Err(Error("empty_query"));
    }
    if q.text.len() > 4096 || q.text.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return Err(Error("invalid_query"));
    }
    if q.limit == 0 || q.limit > 100 || q.offset > 1_000_000 {
        return Err(Error("invalid_pagination"));
    }
    if let Some(id) = &q.filter.conversation_id {
        valid_id(id)?;
    }
    if q.filter.role.as_ref().is_some_and(|r| {
        !matches!(
            r.as_str(),
            "system" | "developer" | "user" | "assistant" | "tool" | "unknown"
        )
    }) {
        return Err(Error("invalid_role"));
    }
    if q.filter
        .author
        .as_ref()
        .is_some_and(|a| a.is_empty() || a.len() > 256 || a.contains('\0'))
    {
        return Err(Error("invalid_author"));
    }
    if [q.filter.from, q.filter.until]
        .iter()
        .flatten()
        .any(|n| !n.is_finite() || *n < -62135596800.0 || *n >= 253402300800.0)
        || matches!((q.filter.from,q.filter.until),(Some(a),Some(b)) if a>=b)
    {
        return Err(Error("invalid_time_range"));
    }
    let terms = match q.mode {
        QueryMode::LiteralTerms => q.text.split_whitespace().collect::<Vec<_>>(),
        QueryMode::LiteralPhrase => vec![q.text.as_str()],
    };
    if terms.len() > 32 {
        return Err(Error("query_term_limit"));
    }
    let mut diagnostics = vec![];
    if terms.iter().any(|s| s.chars().count() < 3) {
        diagnostics.push(RetrievalDiagnostic::new(
            "trigram_term_shorter_than_three",
            None,
        ));
    }
    let expression = terms
        .iter()
        .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    Ok((expression, diagnostics))
}
fn snippet(text: &str, query: &str) -> String {
    let start = query
        .split_whitespace()
        .filter_map(|term| text.find(term))
        .min()
        .unwrap_or(0);
    let prefix = text[..start].chars().count().saturating_sub(48);
    text.chars().skip(prefix).take(240).collect()
}
