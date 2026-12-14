use super::trace::TraceCollector;
use super::*;
use serde_json::json;
pub const SELECTION_POLICY_V1: &str = "kouhai.evidence.selection.v1";
pub const SELECTION_POLICY_R1: &str = "kouhai.evidence.selection.v2";
// Activated only after F1 retrieval/confirmation/compatibility/safety gates.
// The v1/v2 algorithms themselves are unchanged; explicit legacy profiles remain available.
pub const SELECTION_POLICY: &str = SELECTION_POLICY_R1;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SelectionOptions {
    pub version: String,
    pub max_spans: usize,
    pub max_messages: usize,
    pub max_characters: usize,
    pub max_expansion_depth: usize,
    pub max_per_conversation: usize,
    pub max_total_candidates: usize,
}
impl Default for SelectionOptions {
    fn default() -> Self {
        Self {
            version: SELECTION_POLICY.into(),
            max_spans: 6,
            max_messages: 64,
            max_characters: 120_000,
            max_expansion_depth: 16,
            max_per_conversation: 3,
            max_total_candidates: 40,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceOptions {
    pub reconstruction: ReconstructionOptions,
    pub ranking: RankingPolicy,
    pub selection: SelectionOptions,
    /// Absent in legacy wire input: preserve original confirmation behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation_policy: Option<String>,
}
impl Default for EvidenceOptions {
    fn default() -> Self {
        Self::r1_f1()
    }
}
impl EvidenceOptions {
    pub fn original_c2() -> Self {
        Self {
            reconstruction: ReconstructionOptions::default(),
            ranking: RankingPolicy::default(),
            selection: SelectionOptions {
                version: SELECTION_POLICY_V1.into(),
                ..Default::default()
            },
            confirmation_policy: None,
        }
    }
    pub fn r1() -> Self {
        Self {
            selection: SelectionOptions {
                version: SELECTION_POLICY_R1.into(),
                ..Default::default()
            },
            ..Self::original_c2()
        }
    }
    pub fn r1_f1() -> Self {
        Self {
            confirmation_policy: Some(CONFIRMATION_POLICY_F1.into()),
            ..Self::r1()
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Exclusion {
    pub span_id: String,
    pub anchor_ids: Vec<String>,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BudgetUsage {
    pub candidate_count: usize,
    pub reconstructed_span_count: usize,
    pub selected_span_count: usize,
    pub selected_message_count: usize,
    pub excluded_span_count: usize,
    pub duplicate_candidate_count: usize,
    pub character_count: usize,
    pub character_measure: String,
    pub truncated: bool,
    pub more_retrieval_candidates: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvidenceSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<SelectionReport>,
    pub selected: Vec<RankedEvidence>,
    pub exclusions: Vec<Exclusion>,
    pub message_count: usize,
    pub character_count: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceRecord {
    pub evidence_id: String,
    pub message: CanonicalMessage,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvidenceSecurity {
    pub historical_content_trust: String,
    pub source_data_classification: String,
    pub instruction_authority: bool,
    pub provenance_validation: String,
    pub model_context_authorization: String,
    pub derived_metadata_trust: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvidenceBundle {
    /// Optional post-selection interpretation; legacy spans and scores remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<ConfirmationReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_report: Option<SelectionReport>,
    pub schema_version: String,
    pub request_id: String,
    pub content_digest: String,
    pub snapshot_digest: String,
    pub request: EvidenceQuery,
    pub options: EvidenceOptions,
    pub effective_retrieval: RetrievalQuery,
    pub selected_evidence: Vec<RankedEvidence>,
    pub records: Vec<EvidenceRecord>,
    pub budget: BudgetUsage,
    pub exclusions: Vec<Exclusion>,
    pub diagnostics: Vec<RetrievalDiagnostic>,
    pub security: EvidenceSecurity,
}
fn validate_options(o: &EvidenceOptions) -> Result<()> {
    if o.confirmation_policy
        .as_deref()
        .is_some_and(|p| p != CONFIRMATION_POLICY_F1)
    {
        return Err(Error("invalid_confirmation_policy"));
    }
    let s = &o.selection;
    if ![SELECTION_POLICY_V1, SELECTION_POLICY_R1].contains(&s.version.as_str())
        || s.max_spans == 0
        || s.max_spans > 100
        || s.max_messages == 0
        || s.max_messages > 1000
        || s.max_characters == 0
        || s.max_characters > 2_000_000
        || s.max_expansion_depth == 0
        || s.max_expansion_depth > 64
        || s.max_per_conversation == 0
        || s.max_per_conversation > 100
        || s.max_total_candidates == 0
        || s.max_total_candidates > 100
        || o.reconstruction.max_depth > s.max_expansion_depth
    {
        return Err(Error("invalid_selection_budget"));
    }
    Ok(())
}
impl EvidenceProcessor<'_> {
    pub fn select(
        &self,
        query: &EvidenceQuery,
        ranked: Vec<RankedEvidence>,
        options: &EvidenceOptions,
    ) -> Result<EvidenceSelection> {
        self.select_observed(query, ranked, options, &mut None)
    }
    fn select_observed(
        &self,
        query: &EvidenceQuery,
        ranked: Vec<RankedEvidence>,
        options: &EvidenceOptions,
        trace: &mut Option<TraceCollector>,
    ) -> Result<EvidenceSelection> {
        validate_options(options)?;
        if ranked.iter().map(|r| r.span.anchors.len()).sum::<usize>()
            > options.selection.max_total_candidates
        {
            return Err(Error("invalid_candidate_budget"));
        }
        if ranked
            .iter()
            .any(|r| r.span.reconstruction_options != options.reconstruction)
        {
            return Err(Error("evidence_options_mismatch"));
        }
        let reranked = self.rank(
            query,
            ranked.iter().map(|r| r.span.clone()).collect(),
            &options.ranking,
        )?;
        if reranked != ranked {
            return Err(Error("evidence_ranking_mismatch"));
        }
        if options.selection.version == SELECTION_POLICY_V1 {
            return select(
                query,
                ranked,
                &options.selection,
                SelectionOrder::Ranked,
                trace,
            );
        }
        self.select_hardened(query, ranked, options, trace)
    }
    pub fn resolve_span_messages(&self, span: &EvidenceSpan) -> Result<Vec<EvidenceRecord>> {
        self.validate_span(span)?;
        let mut records = BTreeMap::new();
        // Reuse each actual C1 expansion, avoiding one graph traversal per contextual message.
        for a in &span.anchors {
            let ctx = self.reader.expand_context(
                &a.canonical_id,
                ContextOptions {
                    ancestors: span.reconstruction_options.ancestors,
                    descendants: span.reconstruction_options.descendants,
                    max_depth: span.reconstruction_options.max_depth,
                    max_nodes: span.reconstruction_options.max_nodes,
                    batch_id: Some(span.archive.batch_id.clone()),
                    branch: None,
                },
            )?;
            for m in ctx.nodes.into_iter().filter_map(|n| n.message) {
                if let Some(meta) = span
                    .messages
                    .iter()
                    .find(|x| x.canonical_id == m.canonical_id)
                {
                    if meta.source_references != m.sources {
                        return Err(Error("evidence_source_mismatch"));
                    }
                    records.insert(
                        meta.evidence_id.clone(),
                        EvidenceRecord {
                            evidence_id: meta.evidence_id.clone(),
                            message: m,
                        },
                    );
                }
            }
        }
        if records.len() != span.messages.len() {
            return Err(Error("evidence_missing_record"));
        }
        Ok(records.into_values().collect())
    }
    pub fn build_evidence_bundle(
        &self,
        query: &EvidenceQuery,
        options: &EvidenceOptions,
    ) -> Result<EvidenceBundle> {
        self.build_observed(query, options, &mut None)
    }
    pub fn build_evidence_bundle_with_trace(
        &self,
        query: &EvidenceQuery,
        options: &EvidenceOptions,
        trace_options: TraceOptions,
    ) -> Result<(EvidenceBundle, RetrievalTrace)> {
        let mut trace = Some(TraceCollector::new(
            query,
            self.reader.snapshot_digest(),
            trace_options,
        )?);
        let bundle = self.build_observed(query, options, &mut trace)?;
        let trace = trace
            .take()
            .ok_or(Error("trace_missing"))?
            .finish(&bundle)?;
        Ok((bundle, trace))
    }
    fn build_observed(
        &self,
        query: &EvidenceQuery,
        options: &EvidenceOptions,
        trace: &mut Option<TraceCollector>,
    ) -> Result<EvidenceBundle> {
        validate_options(options)?;
        if query.query.trim().is_empty()
            || query.query.len() > 4096
            || query
                .query
                .chars()
                .any(|c| c.is_control() && !c.is_whitespace())
        {
            return Err(Error("invalid_evidence_query"));
        }
        if query.retrieval.limit == 0 || query.retrieval.limit > 100 {
            return Err(Error("invalid_pagination"));
        }
        let mut effective = query.retrieval.clone();
        effective.limit = effective
            .limit
            .min(options.selection.max_total_candidates as u32);
        let results = self.reader.search(effective.clone())?;
        let candidates = results
            .hits
            .iter()
            .enumerate()
            .map(|(i, h)| Candidate::from_hit(h, query.retrieval.offset as usize + i + 1))
            .collect::<Vec<_>>();
        if let Some(t) = trace {
            t.coverage(
                "c1_retrieval",
                candidates.iter().map(|c| c.canonical_id.clone()).collect(),
            );
            for c in &candidates {
                t.event("c1_retrieval", "candidate_recalled", json!({"candidate_id":c.canonical_id,"original_rank":c.original_rank,"original_score":c.original_score,"retrieval_method":c.retrieval_source,"score_semantics":c.score_semantics}));
            }
        }
        let reconstructed = self.reconstruct(&candidates, options.reconstruction.clone())?;
        if let Some(t) = trace {
            t.reconstruction(&reconstructed.spans);
        }
        let count = reconstructed.spans.len();
        let ranked = self.rank(query, reconstructed.spans, &options.ranking)?;
        if let Some(t) = trace {
            t.ranking(&ranked);
        }
        let selected = self.select_observed(query, ranked, options, trace)?;
        if let Some(t) = trace {
            t.coverage(
                "c2_selection",
                trace::span_ids(selected.selected.iter().map(|r| &r.span)),
            );
        }
        let mut records = BTreeMap::new();
        for r in &selected.selected {
            for record in self.resolve_span_messages(&r.span)? {
                if let Some(old) = records.insert(record.evidence_id.clone(), record.clone()) {
                    if old != record {
                        return Err(Error("evidence_record_collision"));
                    }
                }
            }
        }
        if records.len() != selected.message_count
            || records
                .values()
                .map(|r| {
                    serde_json::to_string(&r.message)
                        .map(|s| s.chars().count())
                        .map_err(|_| Error("serialization_failed"))
                })
                .collect::<Result<Vec<_>>>()?
                .iter()
                .sum::<usize>()
                != selected.character_count
        {
            return Err(Error("evidence_budget_mismatch"));
        }
        let mut diagnostics = results.diagnostics;
        if results.pagination.has_more {
            diagnostics.push(RetrievalDiagnostic {
                code: "retrieval_candidate_limit_more_available_count_unknown".into(),
                node_key: None,
            });
        }
        let mut bundle = EvidenceBundle {
            confirmation: None,
            selection_report: selected.report,
            schema_version: SCHEMA.into(),
            request_id: digest(&(SCHEMA, &results.snapshot_digest, query, options))?,
            content_digest: String::new(),
            snapshot_digest: results.snapshot_digest,
            request: query.clone(),
            options: options.clone(),
            effective_retrieval: effective,
            budget: BudgetUsage {
                candidate_count: candidates.len(),
                reconstructed_span_count: count,
                selected_span_count: selected.selected.len(),
                selected_message_count: selected.message_count,
                excluded_span_count: selected.exclusions.len(),
                duplicate_candidate_count: reconstructed.duplicate_candidates,
                character_count: selected.character_count,
                character_measure:
                    "unique_observation_canonical_message_json_unicode_scalars_not_model_tokens"
                        .into(),
                truncated: results.pagination.has_more
                    || !selected.exclusions.is_empty()
                    || selected.selected.iter().any(|r| r.span.expansion_truncated),
                more_retrieval_candidates: results.pagination.has_more,
            },
            selected_evidence: selected.selected,
            exclusions: selected.exclusions,
            records: records.into_values().collect(),
            diagnostics,
            security: EvidenceSecurity {
                historical_content_trust: TRUST.into(),
                source_data_classification: "private_historical_data".into(),
                instruction_authority: false,
                provenance_validation: "verified_local_source_only".into(),
                model_context_authorization: "not_granted_by_evidence_bundle".into(),
                derived_metadata_trust: "rebuildable_policy_output_not_historical_fact".into(),
            },
        };
        if let Some(policy) = &options.confirmation_policy {
            bundle.confirmation = Some(confirmation::analyze(&bundle, policy)?);
        }
        if let Some(t) = trace {
            let report = confirmation::analyze(
                &bundle,
                options
                    .confirmation_policy
                    .as_deref()
                    .unwrap_or(CONFIRMATION_POLICY_V1),
            )?;
            for decision in report.decisions {
                t.event(
                    "confirmation",
                    &decision.decision_reason,
                    serde_json::to_value(&decision).map_err(|_| Error("serialization_failed"))?,
                );
            }
        }
        bundle.content_digest = digest(&bundle)?;
        Ok(bundle)
    }
    /// Full replay validation, including source, ranking, exclusions, budget and stable digest.
    /// Fails closed on a changed snapshot or edited bundle; no partial success marker.
    pub fn validate_bundle(&self, bundle: &EvidenceBundle) -> Result<()> {
        if bundle.schema_version != SCHEMA
            || bundle.snapshot_digest != self.reader.snapshot_digest()
        {
            return Err(Error("evidence_snapshot_mismatch"));
        }
        if *bundle != self.build_evidence_bundle(&bundle.request, &bundle.options)? {
            return Err(Error("evidence_bundle_validation_failed"));
        }
        Ok(())
    }
}
fn select(
    query: &EvidenceQuery,
    mut remaining: Vec<RankedEvidence>,
    o: &SelectionOptions,
    order: SelectionOrder,
    trace: &mut Option<TraceCollector>,
) -> Result<EvidenceSelection> {
    let mut selected: Vec<RankedEvidence> = vec![];
    let mut exclusions = vec![];
    let mut ids = BTreeSet::new();
    let mut nodes = BTreeSet::new();
    let mut characters = 0;
    let mut conversations = BTreeMap::<String, usize>::new();
    while !remaining.is_empty() {
        // Diversity only within the leading 0.1 relevance band, never across origin-time tiers.
        let score_band = remaining[0].relevance_score / 100;
        let time = remaining[0].signals.temporal_applicability;
        let pos = if order == SelectionOrder::C1Fallback {
            0
        } else if order == SelectionOrder::LexicalWithinBand {
            // Lexical order precedes conversation novelty within the SAME relevance/time tier.
            remaining
                .iter()
                .take_while(|r| {
                    r.relevance_score / 100 == score_band
                        && (query.intent != QueryIntent::HistoricalOrigin
                            || r.signals.temporal_applicability == time)
                })
                .enumerate()
                .min_by_key(|(i, r)| {
                    (
                        r.span
                            .anchors
                            .iter()
                            .map(|a| a.original_rank)
                            .min()
                            .unwrap_or(usize::MAX),
                        *i,
                    )
                })
                .map(|(i, _)| i)
                .unwrap_or(0)
        } else {
            remaining
                .iter()
                .take_while(|r| {
                    r.relevance_score / 100 == score_band
                        && (query.intent != QueryIntent::HistoricalOrigin
                            || r.signals.temporal_applicability == time)
                })
                .enumerate()
                .max_by_key(|(i, r)| {
                    let novelty = r
                        .span
                        .messages
                        .iter()
                        .filter(|m| !ids.contains(&m.evidence_id))
                        .count();
                    (
                        novelty > 0,
                        !conversations.contains_key(&r.span.conversation_id),
                        std::cmp::Reverse(*i),
                    )
                })
                .map(|(i, _)| i)
                .unwrap_or(0)
        };
        let r = remaining.remove(pos);
        let new = r
            .span
            .messages
            .iter()
            .filter(|m| !ids.contains(&m.evidence_id))
            .collect::<Vec<_>>();
        let chars = new.iter().map(|m| m.character_count).sum::<usize>();
        let covered = new.is_empty()
            && r.span.nodes.iter().all(|n| {
                nodes.contains(&(
                    r.span.archive.batch_id.clone(),
                    r.span.conversation_id.clone(),
                    n.node_key.clone(),
                ))
            });
        let reason = if covered {
            Some("context_already_covered")
        } else if selected.len() >= o.max_spans {
            Some("max_spans")
        } else if conversations
            .get(&r.span.conversation_id)
            .copied()
            .unwrap_or(0)
            >= o.max_per_conversation
        {
            Some("max_per_conversation")
        } else if ids.len() + new.len() > o.max_messages {
            Some("max_messages")
        } else if characters + chars > o.max_characters {
            Some("max_characters")
        } else {
            None
        };
        if let Some(t) = trace {
            t.event("c2_selection", if reason.is_some() { "excluded" } else { "selected" }, json!({
                "policy_attempt":match order {
                    SelectionOrder::Ranked => "configured_selection",
                    SelectionOrder::LexicalWithinBand => "lexical_order_within_relevance_band",
                    SelectionOrder::C1Fallback => "c1_bounded_fallback",
                },
                "span_id":r.span.span_id,"anchor_ids":r.span.anchors.iter().map(|a|&a.canonical_id).collect::<Vec<_>>(),
                "reason_code":reason.unwrap_or("ranked_diversity_band_whole_span"),
                "new_message_ids":new.iter().map(|m|&m.canonical_id).collect::<Vec<_>>(),
                "marginal_messages":new.len(),"marginal_characters":chars,
                "budget_before":{"messages":ids.len(),"characters":characters,"spans":selected.len()},"limits":o
            }));
        }
        if let Some(reason) = reason {
            exclusions.push(Exclusion {
                span_id: r.span.span_id.clone(),
                anchor_ids: r
                    .span
                    .anchors
                    .iter()
                    .map(|a| a.canonical_id.clone())
                    .collect(),
                reason: reason.into(),
            });
            continue;
        }
        characters += chars;
        for m in &r.span.messages {
            ids.insert(m.evidence_id.clone());
        }
        for n in &r.span.nodes {
            nodes.insert((
                r.span.archive.batch_id.clone(),
                r.span.conversation_id.clone(),
                n.node_key.clone(),
            ));
        }
        *conversations
            .entry(r.span.conversation_id.clone())
            .or_default() += 1;
        selected.push(r);
    }
    Ok(EvidenceSelection {
        report: None,
        selected,
        exclusions,
        message_count: ids.len(),
        character_count: characters,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionOrder {
    Ranked,
    LexicalWithinBand,
    C1Fallback,
}
pub const FALLBACK_POLICY: &str = "kouhai.evidence.c1_bounded_fallback.v1";
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnchorRetention {
    pub canonical_id: String,
    pub original_rank: usize,
    pub retained: bool,
    pub reason_code: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MarginalGain {
    pub span_id: String,
    pub new_anchor_ids: Vec<String>,
    pub new_supporting_relationships: usize,
    pub new_confirmation_relations: usize,
    pub new_temporal_observations: usize,
    pub new_branch_boundaries: usize,
    pub new_messages: usize,
    pub new_characters: usize,
    pub overlapping_messages: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectionReport {
    pub status: String,
    pub critical_anchors: Vec<AnchorRetention>,
    pub marginal_gains: Vec<MarginalGain>,
    pub fallback_used: bool,
    pub fallback_reason: Option<String>,
    pub fallback_policy_version: String,
    pub original_failure_diagnostics: Vec<String>,
    pub original_exclusions: Vec<Exclusion>,
    pub density_semantics: String,
}
fn observed_ids(s: &EvidenceSelection) -> BTreeSet<String> {
    s.selected
        .iter()
        .flat_map(|r| r.span.messages.iter().map(|m| m.canonical_id.clone()))
        .collect()
}
fn critical_candidate(query: &EvidenceQuery, ranked: &[RankedEvidence]) -> Option<Candidate> {
    let eligible = |a: &&Candidate| {
        a.retrieval_source == "c1_fts5"
            && a.strategy_version == FORMAT
            && a.score_semantics == ScoreSemantics::Bm25LowerIsBetter
            && a.original_score.is_some_and(f64::is_finite)
    };
    if query.intent == QueryIntent::HistoricalOrigin {
        ranked
            .first()?
            .span
            .anchors
            .iter()
            .filter(eligible)
            .min_by_key(|a| a.original_rank)
            .cloned()
    } else {
        ranked
            .iter()
            .flat_map(|r| &r.span.anchors)
            .filter(eligible)
            .min_by_key(|a| (a.original_rank, &a.canonical_id))
            .cloned()
    }
}
fn selection_integrity(s: &EvidenceSelection, o: &SelectionOptions) -> Result<()> {
    let mut messages = BTreeMap::new();
    let mut conversations = BTreeMap::<&str, usize>::new();
    for r in &s.selected {
        if r.span.reconstruction_options.max_depth > o.max_expansion_depth {
            return Err(Error("selection_depth_violation"));
        }
        *conversations.entry(&r.span.conversation_id).or_default() += 1;
        for m in &r.span.messages {
            if m.source_references.is_empty()
                || m.source_references.iter().any(|x| {
                    x.resolution != "verified_local_source"
                        || x.archive.batch_id != r.span.archive.batch_id
                })
            {
                return Err(Error("selection_source_violation"));
            }
            if let Some(old) = messages.insert(&m.evidence_id, m) {
                if old != m {
                    return Err(Error("selection_observation_collision"));
                }
            }
        }
        for e in &r.span.relationship_edges {
            if !r
                .span
                .nodes
                .iter()
                .any(|n| n.node_key == e.child && n.parent.value() == Some(&e.parent))
                || !r.span.nodes.iter().any(|n| n.node_key == e.parent)
            {
                return Err(Error("selection_branch_violation"));
            }
        }
        for b in &r.span.branch_metadata {
            let Some(parent) = r
                .span
                .nodes
                .iter()
                .find(|n| n.node_key == b.shared_ancestor)
            else {
                return Err(Error("selection_branch_violation"));
            };
            let included: Vec<_> = parent
                .children
                .iter()
                .filter(|k| r.span.nodes.iter().any(|n| &n.node_key == *k))
                .cloned()
                .collect();
            if b.child_branches != parent.children
                || b.included_children != included
                || b.exclusivity != "unknown"
                || b.regeneration_or_edit != "unknown"
            {
                return Err(Error("selection_branch_violation"));
            }
        }
    }
    let chars: usize = messages.values().map(|m| m.character_count).sum();
    if messages.len() != s.message_count
        || chars != s.character_count
        || chars > o.max_characters
        || messages.len() > o.max_messages
        || s.selected.len() > o.max_spans
        || conversations.values().any(|c| *c > o.max_per_conversation)
    {
        return Err(Error("selection_budget_violation"));
    }
    Ok(())
}
fn marginal_gains(selected: &[RankedEvidence], all: &[RankedEvidence]) -> Vec<MarginalGain> {
    let anchors: BTreeSet<_> = all
        .iter()
        .flat_map(|r| r.span.anchors.iter().map(|a| a.canonical_id.clone()))
        .collect();
    let mut seen = BTreeSet::new();
    let mut anchor_seen = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut relations = BTreeSet::new();
    let mut branches = BTreeSet::new();
    selected
        .iter()
        .map(|r| {
            let s = &r.span;
            let mut new_messages = 0;
            let mut new_characters = 0;
            let mut temporal = 0;
            let mut new_anchor_ids = vec![];
            for m in &s.messages {
                if anchors.contains(&m.canonical_id) && anchor_seen.insert(m.canonical_id.clone()) {
                    new_anchor_ids.push(m.canonical_id.clone());
                }
                if seen.insert(m.evidence_id.clone()) {
                    new_messages += 1;
                    new_characters += m.character_count;
                    if timestamp(&m.source_message_time).is_some() {
                        temporal += 1;
                    }
                }
            }
            MarginalGain {
                span_id: s.span_id.clone(),
                new_anchor_ids,
                new_supporting_relationships: s
                    .relationship_edges
                    .iter()
                    .filter(|e| {
                        edges.insert((
                            s.archive.batch_id.clone(),
                            s.conversation_id.clone(),
                            e.parent.clone(),
                            e.child.clone(),
                        ))
                    })
                    .count(),
                new_confirmation_relations: s
                    .derived_relations
                    .iter()
                    .filter(|r| {
                        relations.insert((
                            r.from_evidence.clone(),
                            r.to_evidence.clone(),
                            r.kind.clone(),
                        ))
                    })
                    .count(),
                new_temporal_observations: temporal,
                new_branch_boundaries: s
                    .branch_metadata
                    .iter()
                    .filter(|b| {
                        branches.insert((
                            s.archive.batch_id.clone(),
                            s.conversation_id.clone(),
                            b.shared_ancestor.clone(),
                        ))
                    })
                    .count(),
                new_messages,
                new_characters,
                overlapping_messages: s.messages.len() - new_messages,
            }
        })
        .collect()
}
impl EvidenceProcessor<'_> {
    fn select_hardened(
        &self,
        query: &EvidenceQuery,
        ranked: Vec<RankedEvidence>,
        options: &EvidenceOptions,
        trace: &mut Option<TraceCollector>,
    ) -> Result<EvidenceSelection> {
        let o = &options.selection;
        let critical = critical_candidate(query, &ranked);
        let mut selection = select(query, ranked.clone(), o, SelectionOrder::Ranked, trace)?;
        let mut failures = vec![];
        if let Err(e) = selection_integrity(&selection, o) {
            failures.push(e.0.to_string());
        }
        if critical
            .as_ref()
            .is_some_and(|a| !observed_ids(&selection).contains(&a.canonical_id))
        {
            failures.push("critical_anchor_excluded_by_selection".into());
        }
        let original_exclusions = if failures.is_empty() {
            vec![]
        } else {
            selection.exclusions.clone()
        };
        if !failures.is_empty() {
            let mut fallback = ranked.clone();
            fallback.sort_by_key(|r| {
                (
                    // Origin keeps its verified earliest-retrieved tier's critical span first.
                    query.intent == QueryIntent::HistoricalOrigin
                        && !critical
                            .as_ref()
                            .is_some_and(|a| r.span.anchors.contains(a)),
                    r.span
                        .anchors
                        .iter()
                        .map(|a| a.original_rank)
                        .min()
                        .unwrap_or(usize::MAX),
                    r.span.span_id.clone(),
                )
            });
            selection = select(
                query,
                fallback.clone(),
                o,
                SelectionOrder::C1Fallback,
                trace,
            )?;
            if let Some(anchor) = critical
                .as_ref()
                .filter(|a| !observed_ids(&selection).contains(&a.canonical_id))
            {
                if let Some(index) = fallback
                    .iter()
                    .position(|r| r.span.anchors.contains(anchor))
                {
                    let original = fallback[index].clone();
                    let projection = projection::minimal_support(&original.span)?;
                    if projection.messages.len() < original.span.messages.len() {
                        self.validate_span(&projection)?;
                        let mut projected = original;
                        projected.span = projection;
                        projected
                            .reason_codes
                            .push("critical_projection_score_describes_original_span".into());
                        projected
                            .uncertainty
                            .push("selection_omitted_context_partial_evidence".into());
                        fallback.remove(index);
                        fallback.insert(0, projected);
                        selection = select(query, fallback, o, SelectionOrder::C1Fallback, trace)?;
                        failures.push(
                            "full_critical_span_unaffordable_bounded_projection_attempted".into(),
                        );
                    }
                }
            }
            selection_integrity(&selection, o).map_err(|_| Error("evidence_fallback_failed"))?;
        }
        // Compare the same whole spans under the same budget. Accept lexical order
        // only when it adds observations and preserves the leading observed C1 hits.
        if failures.is_empty() && query.intent != QueryIntent::HistoricalOrigin {
            let lexical = select(
                query,
                ranked.clone(),
                o,
                SelectionOrder::LexicalWithinBand,
                trace,
            )?;
            if lexical.message_count > selection.message_count
                && selection_integrity(&lexical, o).is_ok()
            {
                let current_ids = observed_ids(&selection);
                let lexical_ids = observed_ids(&lexical);
                let preserves_leading_hits = ranked
                    .iter()
                    .flat_map(|r| &r.span.anchors)
                    .filter(|a| a.original_rank <= 5 && current_ids.contains(&a.canonical_id))
                    .all(|a| lexical_ids.contains(&a.canonical_id));
                if preserves_leading_hits
                    && critical
                        .as_ref()
                        .is_none_or(|a| lexical_ids.contains(&a.canonical_id))
                {
                    selection = lexical;
                    if let Some(t) = trace {
                        t.event(
                            "c2_selection",
                            "lexical_order_selected",
                            json!({
                                "reason_code": "more_observations_with_leading_hits_retained"
                            }),
                        );
                    }
                }
            }
        }
        let ids = observed_ids(&selection);
        let retention: Vec<_> = critical
            .iter()
            .map(|a| AnchorRetention {
                canonical_id: a.canonical_id.clone(),
                original_rank: a.original_rank,
                retained: ids.contains(&a.canonical_id),
                reason_code: if ids.contains(&a.canonical_id) {
                    if query.intent == QueryIntent::HistoricalOrigin {
                        "earliest_retrieved_origin_anchor_retained"
                    } else {
                        "best_c1_lexical_anchor_retained"
                    }
                } else {
                    "critical_anchor_and_support_exceed_available_budget"
                }
                .into(),
            })
            .collect();
        let partial = retention.iter().any(|a| !a.retained)
            || !selection.exclusions.is_empty()
            || selection.selected.iter().any(|r| {
                r.span.expansion_truncated
                    || r.span
                        .completeness_status
                        .iter()
                        .any(|x| x != "complete_within_requested_graph_scope")
            });
        selection.report = Some(SelectionReport {
            status: if ranked.is_empty() {
                "empty_retrieval"
            } else if partial {
                "partial"
            } else {
                "complete_within_requested_graph_scope"
            }
            .into(),
            critical_anchors: retention,
            marginal_gains: marginal_gains(&selection.selected, &ranked),
            fallback_used: !failures.is_empty(),
            fallback_reason: failures.first().cloned(),
            fallback_policy_version: FALLBACK_POLICY.into(),
            original_failure_diagnostics: failures,
            original_exclusions,
            density_semantics:
                "new_source_graph_support_per_cost_is_diagnostic_not_truth_not_default_weight"
                    .into(),
        });
        Ok(selection)
    }
}
