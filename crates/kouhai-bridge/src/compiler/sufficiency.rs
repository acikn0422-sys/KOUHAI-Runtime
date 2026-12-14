use super::*;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SufficiencyStatus {
    Sufficient,
    Partial,
    Insufficient,
    Unknown,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MemorySufficiency {
    pub status: SufficiencyStatus,
    pub reason_codes: Vec<String>,
    pub missing_evidence_types: Vec<String>,
    pub available_records: usize,
    pub available_relations: BTreeMap<String, usize>,
    pub missing_required_ids: Vec<String>,
    pub unmet_relation_requirements: Vec<RequiredRelation>,
    pub corpus_snapshot: String,
    pub corpus_sync_time_verified: bool,
    pub corpus_limitation: String,
    pub scope: String,
}
pub(super) fn assess(
    b: &EvidenceBundle,
    request: &CompileRequest,
    spans: &BTreeSet<usize>,
    excluded_records: &BTreeSet<String>,
) -> MemorySufficiency {
    let ids: BTreeSet<_> = render::selected_ids(b, spans)
        .difference(excluded_records)
        .cloned()
        .collect();
    let records: Vec<_> = b
        .records
        .iter()
        .filter(|r| ids.contains(&r.evidence_id))
        .collect();
    let canonical: BTreeSet<_> = records
        .iter()
        .map(|r| r.message.canonical_id.as_str())
        .collect();
    let required_ids = required_source_ids(request);
    let missing: Vec<_> = required_ids
        .iter()
        .filter(|id| !canonical.contains(*id))
        .map(|id| (*id).to_owned())
        .collect();
    let mut kinds = BTreeMap::new();
    for r in &b.confirmation.as_ref().expect("verified F1").relations {
        if render::relation_ids(r).iter().all(|id| ids.contains(*id)) {
            *kinds.entry(r.relation.kind.clone()).or_insert(0) += 1;
        }
    }
    let mut reasons = BTreeSet::new();
    let mut types = BTreeSet::new();
    if !excluded_records.is_empty() {
        reasons.insert("compiler_omitted_record_bodies_graph_retained");
        types.insert("supporting_context_bodies");
    }
    let mut insufficient = records.is_empty() || !missing.is_empty();
    if records.is_empty() {
        reasons.insert("no_retrieved_evidence");
        types.insert("historical_context");
    }
    if !missing.is_empty() {
        reasons.insert("missing_required_evidence");
        types.insert("required_sources");
    }
    let unmet: Vec<_> = request
        .required_relations
        .iter()
        .cloned()
        .chain(
            request
                .required_relation_kinds
                .iter()
                .map(|kind| RequiredRelation {
                    kind: kind.clone(),
                    source_canonical_id: None,
                    target_canonical_id: None,
                }),
        )
        .filter(|need| {
            !b.confirmation
                .as_ref()
                .expect("verified F1")
                .relations
                .iter()
                .any(|r| {
                    r.relation.kind == need.kind
                        && need
                            .source_canonical_id
                            .as_ref()
                            .is_none_or(|id| *id == r.source_message_id)
                        && need
                            .target_canonical_id
                            .as_ref()
                            .is_none_or(|id| *id == r.target_message_id)
                        && render::relation_ids(r).iter().all(|id| ids.contains(*id))
                })
        })
        .collect();
    if !unmet.is_empty() {
        insufficient = true;
        reasons.insert("missing_required_relation");
        types.insert("required_relationship");
    }
    if spans.len() < b.selected_evidence.len() {
        reasons.insert("compiler_omitted_spans");
    }
    if b.budget.truncated || b.budget.more_retrieval_candidates {
        reasons.insert("retrieval_or_selection_limited");
    }
    if spans.iter().any(|i| {
        b.selected_evidence[*i]
            .span
            .completeness_status
            .iter()
            .any(|s| s != "complete_within_requested_graph_scope")
    }) {
        reasons.insert("source_or_graph_scope_partial");
    }
    if spans.iter().any(|i| {
        b.selected_evidence[*i]
            .span
            .branch_metadata
            .iter()
            .any(|v| v.child_branches.len() != v.included_children.len())
    }) {
        reasons.insert("branch_coverage_incomplete");
        types.insert("alternative_branch");
    }
    if let Some(range) = &request.required_time_range {
        let has_time = records.iter().any(|r| {
            r.message.record.message.value().is_some_and(|m| {
                if let crate::canonical::Timestamp::UnixSeconds { lexeme } = &m.create_time {
                    lexeme.parse::<f64>().ok().is_some_and(|t| {
                        t >= range.from_unix_seconds as f64 && t < range.until_unix_seconds as f64
                    })
                } else {
                    false
                }
            })
        });
        reasons.insert("corpus_freshness_unverified");
        types.insert("verified_corpus_time_coverage");
        if !has_time {
            insufficient = true;
            reasons.insert("no_evidence_in_required_time_range");
            types.insert("required_period");
        }
    }
    // A positive bounded answer only asserts coverage of the caller's explicit
    // required sources, never complete retrieval or factual correctness.
    let bounded = request.bounded_evidence_question && !required_ids.is_empty();
    if !bounded {
        reasons.insert("query_coverage_not_proven");
    }
    if b.request.intent == QueryIntent::CurrentState {
        reasons.insert("corpus_freshness_unverified");
        types.insert("verified_corpus_time_coverage");
    }
    let status = if insufficient {
        SufficiencyStatus::Insufficient
    } else if reasons.is_empty() {
        SufficiencyStatus::Sufficient
    } else if required_ids.is_empty()
        && b.request.intent == QueryIntent::Unknown
        && request.required_time_range.is_none()
    {
        SufficiencyStatus::Unknown
    } else {
        SufficiencyStatus::Partial
    };
    MemorySufficiency { status, reason_codes: reasons.into_iter().map(str::to_owned).collect(),
        missing_evidence_types: types.into_iter().map(str::to_owned).collect(), available_records: records.len(),
        available_relations: kinds, missing_required_ids: missing, unmet_relation_requirements:unmet, corpus_snapshot: b.snapshot_digest.clone(),
        corpus_sync_time_verified: false,
        corpus_limitation: "Pinned imported snapshot; latest synchronization and upstream completeness unknown; message times do not prove event time or current state".into(),
        scope: if bounded { "caller_declared_bounded_evidence_requirements" } else { "query_coverage_unknown" }.into() }
}
