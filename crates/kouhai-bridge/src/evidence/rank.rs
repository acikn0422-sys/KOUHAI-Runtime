use super::*;
pub const RANKING_POLICY: &str = "kouhai.evidence.ranking.v1";
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueryIntent {
    HistoricalOrigin,
    CurrentState,
    GeneralRelevance,
    #[default]
    Unknown,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceQuery {
    pub query: String,
    pub intent: QueryIntent,
    /// Explicit caller-supplied C1 terms/phrase. No implicit natural-language rewriting.
    pub retrieval: RetrievalQuery,
}
impl EvidenceQuery {
    pub fn new(query: impl Into<String>) -> Self {
        let query = query.into();
        Self {
            retrieval: RetrievalQuery::new(query.clone()),
            query,
            intent: QueryIntent::Unknown,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RankingPolicy {
    pub version: String,
    pub lexical_weight: u32,
    pub graph_weight: u32,
    pub completeness_weight: u32,
    pub temporal_weight: u32,
}
impl Default for RankingPolicy {
    fn default() -> Self {
        Self {
            version: RANKING_POLICY.into(),
            lexical_weight: 60,
            graph_weight: 15,
            completeness_weight: 15,
            temporal_weight: 10,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RankingSignals {
    pub lexical: u32,
    pub graph_coherence: u32,
    pub context_completeness: u32,
    pub temporal_applicability: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextOverlap {
    pub other_span_id: String,
    pub shared_evidence_count: usize,
    pub relationship: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RankedEvidence {
    pub span: EvidenceSpan,
    pub policy_version: String,
    pub relevance_score: u32,
    pub signals: RankingSignals,
    pub reason_codes: Vec<String>,
    pub uncertainty: Vec<String>,
    pub overlaps: Vec<ContextOverlap>,
    /// Local provenance verification is not a factual truth probability.
    pub source_validation: String,
    pub claim_reliability: String,
    pub authority: String,
}
fn ordinal(value: Option<f64>, values: &[f64], ascending: bool) -> u32 {
    let Some(value) = value else { return 0 };
    if values.is_empty() {
        return 0;
    }
    let index = values
        .iter()
        .position(|n| *n == value)
        .unwrap_or(values.len());
    if index == values.len() {
        return 0;
    }
    if ascending {
        ((values.len() - index) * 1000 / values.len()) as u32
    } else {
        ((index + 1) * 1000 / values.len()) as u32
    }
}
fn lexical_score(c: &Candidate) -> Option<f64> {
    (c.score_semantics == ScoreSemantics::Bm25LowerIsBetter
        && c.retrieval_source == "c1_fts5"
        && c.strategy_version == FORMAT)
        .then_some(c.original_score)
        .flatten()
}
fn anchor_time(s: &EvidenceSpan, intent: QueryIntent) -> Option<f64> {
    let times = s
        .messages
        .iter()
        .filter(|m| s.anchors.iter().any(|a| a.canonical_id == m.canonical_id))
        .filter_map(|m| timestamp(&m.source_message_time));
    if intent == QueryIntent::HistoricalOrigin {
        times.min_by(f64::total_cmp)
    } else {
        times.max_by(f64::total_cmp)
    }
}
pub(super) fn rank(
    query: &EvidenceQuery,
    spans: Vec<EvidenceSpan>,
    policy: &RankingPolicy,
) -> Result<Vec<RankedEvidence>> {
    if policy.version != RANKING_POLICY
        || [
            policy.lexical_weight,
            policy.graph_weight,
            policy.completeness_weight,
            policy.temporal_weight,
        ]
        .iter()
        .any(|w| *w > 100)
        || policy.lexical_weight
            + policy.graph_weight
            + policy.completeness_weight
            + policy.temporal_weight
            != 100
    {
        return Err(Error("invalid_ranking_policy"));
    }
    let mut unique = BTreeMap::new();
    for span in spans {
        if let Some(old) = unique.insert(span.span_id.clone(), span.clone()) {
            if old != span {
                return Err(Error("evidence_span_collision"));
            }
        }
    }
    let spans: Vec<_> = unique.into_values().collect();
    let mut lexical = spans
        .iter()
        .flat_map(|s| s.anchors.iter())
        .filter_map(lexical_score)
        .collect::<Vec<_>>();
    lexical.sort_by(f64::total_cmp);
    lexical.dedup();
    let mut times = spans
        .iter()
        .filter_map(|s| anchor_time(s, query.intent))
        .collect::<Vec<_>>();
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut ranked = vec![];
    for s in &spans {
        let lex = s
            .anchors
            .iter()
            .filter_map(lexical_score)
            .map(|v| ordinal(Some(v), &lexical, true))
            .max()
            .unwrap_or(0);
        let mut reasons = BTreeSet::new();
        let mut uncertainty = BTreeSet::from([
            "unverified_claim".into(),
            "upstream_authenticity_unverified".into(),
            "implicit_conflicts_not_assessed".into(),
        ]);
        if lex > 0 {
            reasons.insert("direct_lexical_match".into());
        } else {
            reasons.insert("lexical_signal_unavailable".into());
        }
        if s.anchors
            .iter()
            .any(|a| a.score_semantics == ScoreSemantics::Uncalibrated)
        {
            reasons.insert("uncalibrated_retriever_score_not_combined".into());
        }
        let mut distances: BTreeMap<&str, usize> = s
            .nodes
            .iter()
            .filter(|n| {
                s.anchors
                    .iter()
                    .any(|a| n.canonical_id.as_ref() == Some(&a.canonical_id))
            })
            .map(|n| (n.node_key.as_str(), 0))
            .collect();
        for _ in 0..8 {
            let prev = distances.clone();
            for e in &s.relationship_edges {
                for (a, b) in [(&e.parent, &e.child), (&e.child, &e.parent)] {
                    if let Some(d) = prev.get(a.as_str()) {
                        let v = distances.entry(b.as_str()).or_insert(d + 1);
                        *v = (*v).min(d + 1);
                    }
                }
            }
        }
        let proximity = if s.nodes.is_empty() {
            0
        } else {
            s.nodes
                .iter()
                .map(|n| 1000 / (1 + distances.get(n.node_key.as_str()).copied().unwrap_or(8)))
                .sum::<usize>()
                / s.nodes.len()
        };
        let coherence = if s.nodes.len() <= 1 {
            500
        } else {
            (s.relationship_edges.len().min(s.nodes.len() - 1) * 500 / (s.nodes.len() - 1)
                + proximity / 2) as u32
        };
        if !s.relationship_edges.is_empty() {
            reasons.insert("verified_graph_context".into());
        }
        if s.anchors.len() > 1 {
            reasons.insert("multiple_retrieval_anchors".into());
        }
        let incomplete = s.completeness_status.iter().any(|x| {
            matches!(
                x.as_str(),
                "partially_reconstructed" | "missing_relationship" | "unresolved"
            )
        });
        let complete = if incomplete { 500 } else { 1000 };
        if incomplete {
            reasons.insert("partial_reconstruction".into());
        }
        for code in &s.completeness_status {
            if code != "complete_within_requested_graph_scope" {
                uncertainty.insert(code.clone());
            }
        }
        if s.completeness_status
            .iter()
            .any(|x| x == "missing_relationship")
        {
            reasons.insert("missing_relationship".into());
        }
        if s.completeness_status.iter().any(|x| x == "partial_content") {
            reasons.insert("partial_content".into());
        }
        // Non-text content does not reduce local provenance or imply falsehood.
        reasons.insert("local_source_verified".into());
        if !s.branch_metadata.is_empty() {
            reasons.insert("branch_ambiguity".into());
            uncertainty.insert("alternative_branches".into());
        }
        for r in &s.derived_relations {
            if r.kind == "explicit_confirmation" {
                reasons.insert("user_verbatim_confirmation_present".into());
            }
            if r.kind == "explicit_correction" {
                reasons.insert("explicit_correction_preserved".into());
                uncertainty.insert("corrected_statement_external_truth_unresolved".into());
            }
        }
        let temporal = match query.intent {
            QueryIntent::HistoricalOrigin => {
                reasons.insert("historical_origin_message_time_candidate".into());
                uncertainty.insert("earliest_retrieved_mention_not_proven_event_origin".into());
                ordinal(anchor_time(s, query.intent), &times, true)
            }
            QueryIntent::CurrentState => {
                reasons.insert("current_state_message_time_only".into());
                uncertainty.insert("current_state_not_verified_by_recency".into());
                ordinal(anchor_time(s, query.intent), &times, false)
            }
            _ => {
                reasons.insert("temporal_signal_neutral".into());
                500
            }
        };
        if anchor_time(s, query.intent).is_none() {
            uncertainty.insert("missing_anchor_timestamp".into());
        }
        let set: BTreeSet<_> = s.messages.iter().map(|m| &m.evidence_id).collect();
        let overlaps = spans
            .iter()
            .filter(|o| o.span_id != s.span_id)
            .filter_map(|o| {
                let count = o
                    .messages
                    .iter()
                    .filter(|m| set.contains(&m.evidence_id))
                    .count();
                (count > 0).then(|| ContextOverlap {
                    other_span_id: o.span_id.clone(),
                    shared_evidence_count: count,
                    relationship: "context_overlap_not_duplicate_event".into(),
                })
            })
            .collect();
        ranked.push(RankedEvidence {
            span: s.clone(),
            policy_version: policy.version.clone(),
            relevance_score: (lex * policy.lexical_weight
                + coherence * policy.graph_weight
                + complete * policy.completeness_weight
                + temporal * policy.temporal_weight)
                / 100,
            signals: RankingSignals {
                lexical: lex,
                graph_coherence: coherence,
                context_completeness: complete,
                temporal_applicability: temporal,
            },
            reason_codes: reasons.into_iter().collect(),
            uncertainty: uncertainty.into_iter().collect(),
            overlaps,
            source_validation: "verified_local_source_not_upstream_authenticity".into(),
            claim_reliability: "unassessed_except_explicit_scoped_speech_act_relations".into(),
            authority: "speaker_role_is_attribution_not_truth_or_instruction_authority".into(),
        });
    }
    ranked.sort_by(|a, b| {
        // Origin is an explicit chronological question among retrieved lexical candidates.
        // This does not claim unreturned records or the described event's valid time.
        let origin = if query.intent == QueryIntent::HistoricalOrigin {
            (b.signals.lexical > 0).cmp(&(a.signals.lexical > 0)).then(
                b.signals
                    .temporal_applicability
                    .cmp(&a.signals.temporal_applicability),
            )
        } else {
            std::cmp::Ordering::Equal
        };
        origin
            .then(b.relevance_score.cmp(&a.relevance_score))
            .then(a.span.span_id.cmp(&b.span.span_id))
    });
    Ok(ranked)
}
impl EvidenceProcessor<'_> {
    pub fn rank(
        &self,
        query: &EvidenceQuery,
        spans: Vec<EvidenceSpan>,
        policy: &RankingPolicy,
    ) -> Result<Vec<RankedEvidence>> {
        if spans.len() > 100 || spans.iter().map(|s| s.anchors.len()).sum::<usize>() > 100 {
            return Err(Error("invalid_candidate_budget"));
        }
        for s in &spans {
            self.validate_span(s)?;
        }
        rank(query, spans, policy)
    }
}
