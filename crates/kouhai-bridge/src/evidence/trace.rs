//! Bounded, body-free observations of the real pipeline. Never used in decisions.
use super::*;
use serde_json::{json, Value};
pub const TRACE_VERSION: &str = "kouhai.evidence.trace.v1";
#[derive(Debug, Clone)]
pub struct TraceOptions {
    /// Evaluator-supplied independently verified labels; never fed into selection.
    pub relevant_ids: BTreeSet<String>,
    pub critical_ids: BTreeSet<String>,
    pub max_events: usize,
    /// Compact JSON bytes for the complete trace (not the bundle).
    pub max_bytes: usize,
}
impl Default for TraceOptions {
    fn default() -> Self {
        Self {
            relevant_ids: BTreeSet::new(),
            critical_ids: BTreeSet::new(),
            max_events: 1000,
            max_bytes: 1_048_576,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RetrievalTrace {
    pub schema_version: String,
    pub snapshot_digest: String,
    pub query_digest: String,
    pub bundle_digest: String,
    pub events: Vec<TraceEvent>,
    pub omitted_events: usize,
    pub truncated: bool,
    pub contains_message_text: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceEvent {
    pub stage: String,
    pub decision: String,
    pub details: Value,
}
pub(super) struct TraceCollector {
    options: TraceOptions,
    trace: RetrievalTrace,
    bytes: usize,
}
impl TraceCollector {
    pub(super) fn new(
        query: &EvidenceQuery,
        snapshot: &str,
        options: TraceOptions,
    ) -> Result<Self> {
        if !(1..=10000).contains(&options.max_events)
            || !(512..=2_097_152).contains(&options.max_bytes)
            || options.relevant_ids.len() > 25000
            || options.critical_ids.len() > 1000
            || options
                .relevant_ids
                .iter()
                .chain(&options.critical_ids)
                .any(|id| {
                    id.len() != 64
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
        {
            return Err(Error("invalid_trace_options"));
        }
        Ok(Self {
            options,
            bytes: 0,
            trace: RetrievalTrace {
                schema_version: TRACE_VERSION.into(),
                snapshot_digest: snapshot.into(),
                query_digest: sha256(query.query.as_bytes()),
                bundle_digest: String::new(),
                events: vec![],
                omitted_events: 0,
                truncated: false,
                contains_message_text: false,
            },
        })
    }
    pub(super) fn event(&mut self, stage: &str, decision: &str, details: Value) {
        let event = TraceEvent {
            stage: stage.into(),
            decision: decision.into(),
            details,
        };
        let size = serde_json::to_vec(&event).map_or(self.options.max_bytes, |v| v.len());
        if self.trace.events.len() < self.options.max_events
            && self.bytes + size + 512 <= self.options.max_bytes
        {
            self.bytes += size;
            self.trace.events.push(event);
        } else {
            self.trace.omitted_events += 1;
        }
    }
    pub(super) fn coverage(&mut self, stage: &str, ids: BTreeSet<String>) {
        let coverage = |gold: &BTreeSet<String>| {
            json!({
                "gold_count": gold.len(), "present_count": gold.intersection(&ids).count(),
                "missing_count": gold.difference(&ids).count(),
                "missing_ids_first_100": gold.difference(&ids).take(100).collect::<Vec<_>>()
            })
        };
        self.event(stage, "coverage_summary", json!({ "available_count":ids.len(), "relevant":coverage(&self.options.relevant_ids), "critical":coverage(&self.options.critical_ids), "labels_are_evaluation_only":true }));
    }
    pub(super) fn reconstruction(&mut self, spans: &[EvidenceSpan]) {
        self.coverage("c2_reconstruction", span_ids(spans.iter()));
        for s in spans {
            self.event("c2_reconstruction", "source_graph_reconstructed", json!({
                "span_id":s.span_id,"anchor_ids":s.anchors.iter().map(|a| &a.canonical_id).collect::<Vec<_>>(),
                "message_ids":s.messages.iter().map(|m| &m.canonical_id).collect::<Vec<_>>(),
                "added_context_ids":s.messages.iter().filter(|m|!s.anchors.iter().any(|a|a.canonical_id==m.canonical_id)).map(|m|&m.canonical_id).collect::<Vec<_>>(),
                "graph_edges":s.relationship_edges.iter().map(|e|json!({"parent_key_digest":sha256(e.parent.as_bytes()),"child_key_digest":sha256(e.child.as_bytes()),"semantics":e.path_semantics})).collect::<Vec<_>>(),
                "diagnostic_codes":s.diagnostics.iter().map(|d|&d.code).collect::<Vec<_>>(),
                "completeness":s.completeness_status,"truncated":s.expansion_truncated
            }));
        }
    }
    pub(super) fn ranking(&mut self, ranked: &[RankedEvidence]) {
        self.coverage("c2_ranking", span_ids(ranked.iter().map(|r| &r.span)));
        for (i, r) in ranked.iter().enumerate() {
            self.event("c2_ranking", "ranked", json!({"span_id":r.span.span_id,"new_rank":i+1,
                "anchor_original_ranks":r.span.anchors.iter().map(|a|json!({"id":a.canonical_id,"rank":a.original_rank})).collect::<Vec<_>>(),
                "score":r.relevance_score,"components":r.signals,"reason_codes":r.reason_codes,"missing_signals_and_uncertainty":r.uncertainty,
                "relevant_ids":r.span.messages.iter().filter(|m|self.options.relevant_ids.contains(&m.canonical_id)).map(|m|&m.canonical_id).collect::<Vec<_>>() }));
        }
    }
    pub(super) fn finish(mut self, bundle: &EvidenceBundle) -> Result<RetrievalTrace> {
        self.coverage(
            "evidence_bundle",
            bundle
                .records
                .iter()
                .map(|r| r.message.canonical_id.clone())
                .collect(),
        );
        self.event("evidence_bundle","validated_local_source_materialization",json!({
            "selected_span_ids":bundle.selected_evidence.iter().map(|r|&r.span.span_id).collect::<Vec<_>>(),
            "selected_evidence_ids":bundle.records.iter().map(|r|&r.evidence_id).collect::<Vec<_>>(),
            "budget":bundle.budget,"source_records":bundle.records.len(),
            "branch_boundaries":bundle.selected_evidence.iter().map(|r|r.span.branch_metadata.len()).sum::<usize>(),
            "branch_integrity":"actual_source_relationships_retained_not_semantic_exclusivity",
            "diagnostic_codes":bundle.diagnostics.iter().map(|d|&d.code).collect::<Vec<_>>()
        }));
        self.trace.bundle_digest = bundle.content_digest.clone();
        loop {
            self.trace.truncated = self.trace.omitted_events > 0;
            if serde_json::to_vec(&self.trace)
                .map_err(|_| Error("serialization_failed"))?
                .len()
                <= self.options.max_bytes
            {
                break;
            }
            if self.trace.events.pop().is_none() {
                return Err(Error("trace_envelope_limit"));
            }
            self.trace.omitted_events += 1;
        }
        Ok(self.trace)
    }
}
pub(super) fn span_ids<'a>(spans: impl Iterator<Item = &'a EvidenceSpan>) -> BTreeSet<String> {
    spans
        .flat_map(|s| s.messages.iter().map(|m| m.canonical_id.clone()))
        .collect()
}
