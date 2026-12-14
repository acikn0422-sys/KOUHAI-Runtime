//! C2 derived evidence. C1 remains the only storage and historical graph authority.
use crate::canonical::{Block, Role, Timestamp};
use crate::retrieval::*;
use crate::{sha256, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod reconstruct;
pub const SCHEMA: &str = "kouhai.evidence.bundle.v1";
pub const RECONSTRUCTION: &str = "kouhai.evidence.reconstruction.v1";

pub(crate) fn digest(v: &impl Serialize) -> Result<String> {
    Ok(sha256(
        &serde_json::to_vec(v).map_err(|_| Error("serialization_failed"))?,
    ))
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub canonical_id: String,
    /// None selects C1's first committed observation, never the current-node path.
    pub batch_id: Option<String>,
    pub retrieval_source: String,
    pub strategy_version: String,
    pub original_rank: usize,
    pub original_score: Option<f64>,
    pub score_semantics: ScoreSemantics,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScoreSemantics {
    Bm25LowerIsBetter,
    Uncalibrated,
    ExactIdentity,
}
impl Candidate {
    pub fn from_hit(hit: &SearchHit, rank: usize) -> Self {
        Self {
            canonical_id: hit.canonical_id.clone(),
            batch_id: None,
            retrieval_source: "c1_fts5".into(),
            strategy_version: FORMAT.into(),
            original_rank: rank,
            original_score: Some(hit.relevance_score),
            score_semantics: ScoreSemantics::Bm25LowerIsBetter,
        }
    }
    pub fn exact(id: impl Into<String>) -> Self {
        Self {
            canonical_id: id.into(),
            batch_id: None,
            retrieval_source: "c1_exact".into(),
            strategy_version: FORMAT.into(),
            original_rank: 1,
            original_score: None,
            score_semantics: ScoreSemantics::ExactIdentity,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReconstructionOptions {
    pub ancestors: usize,
    pub descendants: usize,
    pub max_depth: usize,
    pub max_nodes: usize,
}
impl Default for ReconstructionOptions {
    fn default() -> Self {
        Self {
            ancestors: 6,
            descendants: 12,
            max_depth: 16,
            max_nodes: 32,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceMessage {
    /// Observation-scoped identity; canonical ID alone cannot identify a source version.
    pub evidence_id: String,
    pub canonical_id: String,
    pub node_key: String,
    pub role: Role,
    pub source_kind: String,
    pub source_message_time: Timestamp,
    pub source_references: Vec<SourceReference>,
    pub preservation_status: String,
    pub index_status: String,
    pub content_flags: Vec<String>,
    pub character_count: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelationshipEdge {
    pub parent: String,
    pub child: String,
    pub kind: String,
    pub path_semantics: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BranchBoundary {
    pub shared_ancestor: String,
    pub child_branches: Vec<String>,
    pub included_children: Vec<String>,
    pub exclusivity: String,
    pub regeneration_or_edit: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TemporalRange {
    pub earliest_message: Option<Timestamp>,
    pub latest_message: Option<Timestamp>,
    pub missing_message_times: usize,
    pub event_time: String,
    pub ordering: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceRelation {
    pub from_evidence: String,
    pub to_evidence: String,
    pub kind: String,
    pub method: String,
    pub scope: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvidenceSpan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<SpanProjection>,
    pub span_id: String,
    pub reconstruction_version: String,
    pub snapshot_digest: String,
    pub conversation_id: String,
    pub archive: ArchiveLocator,
    pub anchors: Vec<Candidate>,
    pub reconstruction_options: ReconstructionOptions,
    /// Deterministic topological order; NOT a flattened chronological dialogue.
    pub nodes: Vec<GraphNode>,
    pub messages: Vec<EvidenceMessage>,
    pub relationship_edges: Vec<RelationshipEdge>,
    pub branch_metadata: Vec<BranchBoundary>,
    pub derived_relations: Vec<EvidenceRelation>,
    pub temporal_range: TemporalRange,
    pub completeness_status: Vec<String>,
    pub diagnostics: Vec<RetrievalDiagnostic>,
    pub expansion_truncated: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReconstructionResult {
    pub spans: Vec<EvidenceSpan>,
    pub input_candidates: usize,
    pub duplicate_candidates: usize,
}
/// All operations are tied to C1's pinned read-only reader. No SQL access in C2.
pub struct EvidenceProcessor<'a> {
    pub(crate) reader: &'a HistoryReader,
}
impl<'a> EvidenceProcessor<'a> {
    pub fn new(reader: &'a HistoryReader) -> Self {
        Self { reader }
    }
    pub fn reconstruct(
        &self,
        candidates: &[Candidate],
        options: ReconstructionOptions,
    ) -> Result<ReconstructionResult> {
        reconstruct::reconstruct(self.reader, candidates, options)
    }
    pub(crate) fn validate_span(&self, span: &EvidenceSpan) -> Result<()> {
        let replay = self.reconstruct(&span.anchors, span.reconstruction_options.clone())?;
        let expected = if let Some(projection) = &span.projection {
            let original = replay
                .spans
                .iter()
                .find(|s| s.span_id == projection.original_span_id)
                .ok_or(Error("evidence_projection_origin_mismatch"))?;
            projection::minimal_support(original)?
        } else {
            if replay.spans.len() != 1 {
                return Err(Error("evidence_reconstruction_mismatch"));
            }
            replay.spans[0].clone()
        };
        if expected != *span {
            return Err(Error("evidence_reconstruction_mismatch"));
        }
        Ok(())
    }
}
pub fn message_text(m: &CanonicalMessage) -> String {
    m.record
        .message
        .value()
        .and_then(|m| m.content.value())
        .into_iter()
        .flatten()
        .filter_map(|b| {
            if let Block::Text { text, .. } = b {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub(crate) fn timestamp(t: &Timestamp) -> Option<f64> {
    if let Timestamp::UnixSeconds { lexeme } = t {
        lexeme.parse::<f64>().ok().filter(|n| n.is_finite())
    } else {
        None
    }
}
mod rank;
pub use rank::{
    ContextOverlap, EvidenceQuery, QueryIntent, RankedEvidence, RankingPolicy, RankingSignals,
    RANKING_POLICY,
};
mod bundle;
pub use bundle::{
    AnchorRetention, BudgetUsage, EvidenceBundle, EvidenceOptions, EvidenceRecord,
    EvidenceSecurity, EvidenceSelection, Exclusion, MarginalGain, SelectionOptions,
    SelectionReport, SELECTION_POLICY, SELECTION_POLICY_R1, SELECTION_POLICY_V1,
};

mod trace;
pub use trace::{RetrievalTrace, TraceEvent, TraceOptions, TRACE_VERSION};

mod projection;
pub use projection::{SpanProjection, PROJECTION_POLICY};

mod confirmation;
pub use confirmation::{
    classify_response, ConfirmationDecision, ConfirmationReport, RelationBranchContext,
    ResolvedEvidenceRelation, ResponseClassification, ResponseType, VerifiedRelationEdge,
    CONFIRMATION_POLICY_F1, CONFIRMATION_POLICY_V1, CONFIRMATION_TRACE, RESPONSE_RULES,
};
