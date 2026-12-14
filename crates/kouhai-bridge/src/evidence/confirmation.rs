//! Versioned speech acts over C2's selected, source-verified graph. No retrieval influence.
use super::*;

pub const CONFIRMATION_POLICY_V1: &str = "kouhai.evidence.confirmation.v1";
pub const CONFIRMATION_POLICY_F1: &str = "kouhai.evidence.confirmation.v2";
pub const RESPONSE_RULES: &str = "kouhai.evidence.response_rules.v1";
pub const CONFIRMATION_TRACE: &str = "kouhai.evidence.confirmation_trace.v1";
const MAX_ANCESTORS: usize = 4;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResponseType {
    ExplicitConfirmation,
    DelegatedDecision,
    PositiveAcknowledgment,
    ExplicitRejection,
    Correction,
    PossibleConfirmation,
    Unresolved,
}
impl ResponseType {
    fn relation_kind(self) -> Option<&'static str> {
        Some(match self {
            Self::ExplicitConfirmation => "explicit_confirmation",
            Self::DelegatedDecision => "delegated_decision",
            Self::PositiveAcknowledgment => "positive_acknowledgment",
            Self::ExplicitRejection => "explicit_rejection",
            Self::Correction => "explicit_correction",
            Self::PossibleConfirmation | Self::Unresolved => return None,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResponseClassification {
    pub response_type: ResponseType,
    pub rule_id: String,
    pub reason_code: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedRelationEdge {
    pub parent_node_digest: String,
    pub child_node_digest: String,
    pub relationship: String,
    pub path_semantics: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelationBranchContext {
    pub observation_digest: String,
    pub source_node_digest: String,
    pub target_node_digest: Option<String>,
    /// Ordered from response towards target. Each edge remains parent -> child.
    pub verified_path: Vec<VerifiedRelationEdge>,
    pub cross_branch_risk: bool,
    pub diagnostic_code: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfirmationDecision {
    pub response_canonical_id: String,
    pub response_evidence_id: String,
    pub classification: ResponseClassification,
    pub candidate_target_ids: Vec<String>,
    pub resolved_target_id: Option<String>,
    pub resolution_method: String,
    pub ambiguity: bool,
    pub resolution_failure_reason: Option<String>,
    pub branch: RelationBranchContext,
    pub proposed_relation_type: Option<String>,
    pub emission_status: String,
    pub supporting_evidence_ids: Vec<String>,
    pub decision_reason: String,
    pub policy_version: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedEvidenceRelation {
    /// Reuses the original relation envelope; its v1 field meanings are unchanged.
    pub relation: EvidenceRelation,
    pub source_message_id: String,
    pub target_message_id: String,
    pub supporting_evidence_ids: Vec<String>,
    pub branch: RelationBranchContext,
    pub rule_id: String,
    pub policy_version: String,
    pub resolution_status: String,
    pub diagnostic_codes: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfirmationReport {
    pub schema_version: String,
    pub policy_version: String,
    pub rule_version: String,
    pub snapshot_digest: String,
    pub decisions: Vec<ConfirmationDecision>,
    pub relations: Vec<ResolvedEvidenceRelation>,
    pub contains_message_text: bool,
}

#[derive(Clone)]
enum Reference {
    Direct,
    NamePronoun,
    Name(String),
    Quote(String),
    OwnStatement,
    None,
}
struct Classified {
    public: ResponseClassification,
    reference: Reference,
}
fn classified(t: ResponseType, rule: &str, reason: &str, reference: Reference) -> Classified {
    Classified {
        public: ResponseClassification {
            response_type: t,
            rule_id: rule.into(),
            reason_code: reason.into(),
        },
        reference,
    }
}
/// Presentation-only folding. Original Canonical text and exact quotes are never rewritten.
fn normalize(text: &str) -> String {
    let mut folded: String = text
        .chars()
        .map(|c| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap(),
            '’' => '\'',
            '\u{3000}' => ' ',
            _ => c.to_ascii_lowercase(),
        })
        .collect();
    // Only a bounded trailing emoticon made entirely of decoration may be removed.
    if let Some(i) = folded.rfind('(') {
        let suffix = &folded[i..];
        if suffix.chars().count() <= 64 && suffix.chars().all(decoration) {
            folded.truncate(i);
        }
    }
    folded = folded
        .trim_end_matches(|c: char| emoji(c) || c.is_whitespace())
        .to_owned();
    folded
        .chars()
        .map(|c| {
            if c.is_whitespace() || matches!(c, '!' | '.' | ',' | '，' | '。' | '、' | '…' | '⋯')
            {
                ' '
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn emoji(c: char) -> bool {
    matches!(c as u32, 0x1f000..=0x1faff | 0x2600..=0x27bf | 0xfe0f | 0x200d)
}
fn decoration(c: char) -> bool {
    c.is_ascii_punctuation() || c.is_whitespace() || emoji(c) || "´｀∇ﾉノω˶ᵔ˘▿▽ﾟ｡･⁄".contains(c)
}
fn classify(text: &str) -> Classified {
    use ResponseType::*;
    // Exact quoted acts remain an independent rule, before any presentation normalization.
    for (prefix, ty) in [
        ("I confirm: ", ExplicitConfirmation),
        ("确认：", ExplicitConfirmation),
        ("I retract: ", Correction),
        ("更正：", Correction),
    ] {
        if let Some(quote) = text
            .trim()
            .strip_prefix(prefix)
            .filter(|q| !q.trim().is_empty())
        {
            return classified(
                ty,
                "quoted_statement_v1",
                "explicit_quoted_speech_act",
                Reference::Quote(quote.trim().into()),
            );
        }
    }
    if text.chars().count() > 512 {
        return classified(
            Unresolved,
            "response_bound_v1",
            "response_outside_grammar_bound",
            Reference::None,
        );
    }
    let s = normalize(text);
    if s.contains('?')
        || ["如果", "要是", "なら", "たら", "if ", "unless "]
            .iter()
            .any(|x| s.contains(x))
    {
        let tentative_acceptance = [
            "我确认",
            "就叫",
            "それで決まり",
            "i agree",
            "いいね",
            "maybe",
        ]
        .iter()
        .any(|x| s.contains(x));
        return classified(
            if tentative_acceptance {
                PossibleConfirmation
            } else {
                Unresolved
            },
            "conditional_or_question_v1",
            "conditional_or_question_not_confirmation",
            Reference::None,
        );
    }
    if [
        "不是不",
        "并非不",
        "not disagree",
        "don't disagree",
        "なくはない",
    ]
    .iter()
    .any(|x| s.contains(x))
    {
        return classified(
            Unresolved,
            "double_negation_v1",
            "double_negation_unresolved",
            Reference::None,
        );
    }
    let direct = ["我确认这个名字", "それで決まり", "i agree with that choice"];
    if direct.contains(&s.as_str()) {
        return classified(
            ExplicitConfirmation,
            "direct_choice_acceptance_v1",
            "explicit_choice_acceptance_requires_target",
            if s == "我确认这个名字" {
                Reference::NamePronoun
            } else {
                Reference::Direct
            },
        );
    }
    if let Some(name) = s
        .strip_prefix("就叫")
        .and_then(|s| s.strip_suffix('吧'))
        .filter(|n| valid_name(n))
    {
        return classified(
            ExplicitConfirmation,
            "named_choice_acceptance_v1",
            "named_choice_requires_exact_target",
            Reference::Name(name.into()),
        );
    }
    if [
        "交给你决定",
        "你来选吧",
        "任せるよ",
        "you decide",
        "交由你决定",
        "好 那 交由你决定",
    ]
    .contains(&s.as_str())
    {
        return classified(
            DelegatedDecision,
            "decision_delegation_v1",
            "delegation_not_result_acceptance",
            Reference::Direct,
        );
    }
    if [
        "不错",
        "いいね",
        "that's nice",
        "いいね 不错",
        "我很开心 你有名字了",
    ]
    .contains(&s.as_str())
    {
        return classified(
            PositiveAcknowledgment,
            "bounded_acknowledgment_v1",
            "acknowledgment_not_explicit_acceptance",
            Reference::Direct,
        );
    }
    if ["不是这个", "違う", "no i reject that choice"].contains(&s.as_str()) {
        return classified(
            ExplicitRejection,
            "direct_rejection_v1",
            "rejection_requires_single_target",
            Reference::Direct,
        );
    }
    if s == "我刚才说错了" {
        return classified(
            Correction,
            "self_correction_v1",
            "self_correction_requires_own_statement",
            Reference::OwnStatement,
        );
    }
    if ["应该是另一个名字", "i meant something else"].contains(&s.as_str()) {
        return classified(
            Correction,
            "interpretation_correction_v1",
            "correction_not_replacement_fact",
            Reference::Direct,
        );
    }
    if ["嗯", "そうかな", "maybe", "好", "yes"].contains(&s.as_str()) {
        return classified(
            PossibleConfirmation,
            "ambiguous_short_response_v1",
            "ambiguous_response",
            Reference::None,
        );
    }
    classified(
        Unresolved,
        "no_matching_rule_v1",
        if s.is_empty() || text.chars().all(decoration) {
            "emotional_only_response"
        } else {
            "no_matching_rule"
        },
        Reference::None,
    )
}
/// Classification alone never emits a relation or supplies a target.
pub fn classify_response(text: &str) -> ResponseClassification {
    classify(text).public
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.chars().count() <= 32
        && n.chars().all(|c| c.is_alphanumeric())
        && !["或", "还是", "または"].iter().any(|s| n.contains(s))
}
/// Intentionally bounded proposal grammar. Arbitrary multi-claim prose is not one decision.
fn choice(text: &str) -> Option<String> {
    let s = normalize(text);
    for prefix in [
        "我建议名字叫",
        "我提议叫",
        "proposed name: ",
        "i propose the name ",
        "i propose: ",
    ] {
        if let Some(n) = s.strip_prefix(prefix).filter(|n| valid_name(n)) {
            return Some(n.into());
        }
    }
    s.strip_prefix("名前は")
        .and_then(|s| s.strip_suffix("にしよう"))
        .filter(|n| valid_name(n))
        .map(str::to_owned)
}
fn delegation_context(text: &str) -> bool {
    let s = normalize(text);
    s.matches('?').count() == 1
        && ["决定", "你来选", "本名", "decide", "choose", "決め", "選ん"]
            .iter()
            .any(|x| s.contains(x))
}
fn full_text(m: &CanonicalMessage) -> bool {
    m.preservation_status != "partial"
        && m.preservation_status != "metadata_reference_only"
        && m.record
            .message
            .value()
            .and_then(|m| m.content.value())
            .is_some_and(|b| !b.is_empty() && b.iter().all(|b| matches!(b, Block::Text { .. })))
}

#[derive(Clone)]
struct Entry<'a> {
    group: String,
    node: &'a GraphNode,
    meta: Option<&'a EvidenceMessage>,
}
fn key(group: &str, node: &str) -> (String, String) {
    (group.into(), node.into())
}

pub(super) fn analyze(bundle: &EvidenceBundle, policy: &str) -> Result<ConfirmationReport> {
    if ![CONFIRMATION_POLICY_V1, CONFIRMATION_POLICY_F1].contains(&policy) {
        return Err(Error("invalid_confirmation_policy"));
    }
    let mut nodes = BTreeMap::new();
    let mut edges = BTreeMap::new();
    let records: BTreeMap<_, _> = bundle
        .records
        .iter()
        .map(|r| (r.evidence_id.as_str(), &r.message))
        .collect();
    let mut legacy = BTreeMap::new();
    for ranked in &bundle.selected_evidence {
        let s = &ranked.span;
        let group = digest(&(&s.archive.batch_id, &s.conversation_id))?;
        for n in &s.nodes {
            let entry = Entry {
                group: group.clone(),
                node: n,
                meta: s.messages.iter().find(|m| m.node_key == n.node_key),
            };
            if let Some(old) = nodes.insert(key(&group, &n.node_key), entry) {
                if old.node != n {
                    return Err(Error("confirmation_graph_collision"));
                }
            }
        }
        for e in &s.relationship_edges {
            edges.insert((group.clone(), e.parent.clone(), e.child.clone()), e);
        }
        for r in &s.derived_relations {
            legacy.insert(r.from_evidence.clone(), r);
        }
    }
    let mut report = ConfirmationReport {
        schema_version: CONFIRMATION_TRACE.into(),
        policy_version: policy.into(),
        rule_version: if policy == CONFIRMATION_POLICY_V1 {
            "verbatim_direct_parent_speech_act_v1"
        } else {
            RESPONSE_RULES
        }
        .into(),
        snapshot_digest: bundle.snapshot_digest.clone(),
        decisions: vec![],
        relations: vec![],
        contains_message_text: false,
    };
    for source in nodes
        .values()
        .filter(|e| e.meta.is_some_and(|m| m.role == Role::User))
    {
        let meta = source.meta.unwrap();
        let message = records
            .get(meta.evidence_id.as_str())
            .ok_or(Error("confirmation_missing_record"))?;
        let mut c = classify(&message_text(message));
        let old = legacy.get(&meta.evidence_id);
        if policy == CONFIRMATION_POLICY_V1 {
            c = if let Some(r) = old {
                classified(
                    if r.kind == "explicit_confirmation" {
                        ResponseType::ExplicitConfirmation
                    } else {
                        ResponseType::Correction
                    },
                    "verbatim_direct_parent_speech_act_v1",
                    "verbatim_parent_match",
                    Reference::Direct,
                )
            } else {
                classified(
                    ResponseType::Unresolved,
                    "verbatim_direct_parent_speech_act_v1",
                    "no_matching_rule",
                    Reference::None,
                )
            };
        }
        let mut path = vec![];
        let mut ancestors = vec![];
        let mut cursor = source;
        let mut visited = BTreeSet::from([source.node.node_key.clone()]);
        let mut graph_failure = None;
        for _ in 0..MAX_ANCESTORS {
            let Some(parent_key) = cursor.node.parent.value() else {
                break;
            };
            let Some(parent) = nodes.get(&key(&source.group, parent_key)) else {
                break;
            };
            let Some(edge) = edges.get(&(
                source.group.clone(),
                parent_key.clone(),
                cursor.node.node_key.clone(),
            )) else {
                graph_failure = Some("branch_mismatch");
                break;
            };
            if !parent.node.children.contains(&cursor.node.node_key)
                || !visited.insert(parent_key.clone())
            {
                graph_failure = Some("branch_mismatch");
                break;
            }
            path.push(VerifiedRelationEdge {
                parent_node_digest: sha256(parent_key.as_bytes()),
                child_node_digest: sha256(cursor.node.node_key.as_bytes()),
                relationship: edge.kind.clone(),
                path_semantics: edge.path_semantics.clone(),
            });
            if let Some(m) = parent.meta {
                ancestors.push((parent, m, path.clone()));
            }
            cursor = parent;
        }
        let mut candidates = vec![];
        let mut failure = None;
        if policy == CONFIRMATION_POLICY_F1 && !full_text(message) {
            failure = Some("insufficient_evidence");
        }
        match &c.reference {
            Reference::None => {
                failure = Some(if policy == CONFIRMATION_POLICY_V1 {
                    "policy_not_enabled"
                } else {
                    c.public.reason_code.as_str()
                })
            }
            Reference::Quote(q) => {
                for a in &ancestors {
                    if records
                        .get(a.1.evidence_id.as_str())
                        .is_some_and(|m| message_text(m).trim() == q)
                    {
                        candidates.push(a);
                    }
                }
            }
            Reference::Name(name) => {
                for a in &ancestors {
                    if a.1.role == Role::Assistant
                        && records
                            .get(a.1.evidence_id.as_str())
                            .and_then(|m| choice(&message_text(m)))
                            .as_ref()
                            == Some(name)
                    {
                        candidates.push(a);
                    }
                }
            }
            Reference::Direct | Reference::NamePronoun | Reference::OwnStatement => {
                if let Some(a) = ancestors.first() {
                    candidates.push(a);
                }
            }
        }
        let mut candidate_ids: Vec<_> = candidates
            .iter()
            .map(|a| a.1.canonical_id.clone())
            .collect();
        candidate_ids.sort();
        candidate_ids.dedup();
        let mut ambiguity = candidates.len() > 1;
        let mut target = if candidates.len() == 1 {
            Some(candidates[0])
        } else {
            None
        };
        if failure.is_none() {
            failure = graph_failure;
            if ambiguity {
                failure = Some("ambiguous_target");
            }
            if let Some(a) = target {
                let tm = records
                    .get(a.1.evidence_id.as_str())
                    .ok_or(Error("confirmation_missing_record"))?;
                if policy == CONFIRMATION_POLICY_F1 && !full_text(tm) {
                    failure = Some("insufficient_evidence");
                }
                if policy == CONFIRMATION_POLICY_F1 && !matches!(c.reference, Reference::Quote(_)) {
                    if matches!(c.reference, Reference::OwnStatement) {
                        if a.1.role != Role::User {
                            failure = Some("unresolved_self_reference");
                        }
                    } else if a.1.role != Role::Assistant {
                        failure = Some("target_role_mismatch");
                    } else if matches!(c.reference, Reference::NamePronoun)
                        && normalize(&message_text(tm)).starts_with("i propose:")
                    {
                        failure = Some("unresolved_name_reference");
                    } else if c.public.response_type == ResponseType::DelegatedDecision {
                        if !delegation_context(&message_text(tm)) {
                            failure = Some("unresolved_decision_scope");
                        }
                    } else if matches!(
                        c.public.response_type,
                        ResponseType::ExplicitConfirmation
                            | ResponseType::ExplicitRejection
                            | ResponseType::Correction
                    ) && choice(&message_text(tm)).is_none()
                    {
                        ambiguity = true;
                        failure = Some("ambiguous_target_content");
                    }
                }
            } else if failure.is_none() {
                failure = Some("unresolved_target");
            }
        }
        // An exact named/quoted match elsewhere is diagnostic only; never bind a sibling.
        if target.is_none()
            && c.public.response_type.relation_kind().is_some()
            && failure == Some("unresolved_target")
        {
            for e in nodes
                .values()
                .filter(|e| e.group == source.group && e.node.node_key != source.node.node_key)
            {
                let Some(m) = e.meta else {
                    continue;
                };
                let Some(raw) = records.get(m.evidence_id.as_str()) else {
                    continue;
                };
                let matches = match &c.reference {
                    Reference::Name(n) => choice(&message_text(raw)).as_ref() == Some(n),
                    Reference::Quote(q) => message_text(raw).trim() == q,
                    _ => false,
                };
                // A real ancestor beyond the binding bound is not a sibling. Walk only
                // for this diagnostic distinction; it cannot authorize a relation.
                let mut scan = source;
                let mut on_path = false;
                let mut seen = BTreeSet::new();
                for _ in 0..nodes.len() {
                    let Some(parent) = scan
                        .node
                        .parent
                        .value()
                        .and_then(|k| nodes.get(&key(&source.group, k)))
                    else {
                        break;
                    };
                    if !seen.insert(parent.node.node_key.clone()) {
                        break;
                    }
                    if parent.node.node_key == e.node.node_key {
                        on_path = true;
                        break;
                    }
                    scan = parent;
                }
                if matches && !on_path {
                    candidate_ids.push(m.canonical_id.clone());
                    failure = Some("branch_mismatch");
                }
            }
        }
        if failure.is_some() {
            target = None;
        }
        candidate_ids.sort();
        candidate_ids.dedup();
        let branch = RelationBranchContext {
            observation_digest: source.group.clone(),
            source_node_digest: sha256(source.node.node_key.as_bytes()),
            target_node_digest: target.map(|a| sha256(a.0.node.node_key.as_bytes())),
            verified_path: target.map(|a| a.2.clone()).unwrap_or_default(),
            cross_branch_risk: failure == Some("branch_mismatch"),
            diagnostic_code: if failure == Some("branch_mismatch") {
                "branch_mismatch"
            } else if target.is_some() {
                "verified_ancestor_path_siblings_not_joined"
            } else {
                "not_bound"
            }
            .into(),
        };
        let mut support = vec![meta.evidence_id.clone()];
        if let Some(a) = target {
            for (_, m, p) in &ancestors {
                if p.len() <= a.2.len() {
                    support.push(m.evidence_id.clone());
                }
            }
        }
        support.sort();
        support.dedup();
        let kind = c.public.response_type.relation_kind();
        let emitted = target.is_some() && kind.is_some();
        if let Some(a) = target.filter(|_| emitted) {
            let scope = match c.public.response_type {
                ResponseType::DelegatedDecision => "historical_decision_delegation_only_not_result_confirmation_or_runtime_consent",
                ResponseType::PositiveAcknowledgment => "acknowledgment_of_parent_utterance_only_not_acceptance_of_all_claims",
                ResponseType::ExplicitRejection => "rejection_of_resolved_choice_only_not_retraction_of_other_branches",
                ResponseType::Correction => "correction_of_resolved_statement_only_no_replacement_fact_inferred",
                _ => "acceptance_of_resolved_choice_or_quote_only_not_external_truth_or_runtime_consent",
            };
            let relation = if policy == CONFIRMATION_POLICY_V1 {
                (*old.unwrap()).clone()
            } else {
                EvidenceRelation {
                    from_evidence: meta.evidence_id.clone(),
                    to_evidence: a.1.evidence_id.clone(),
                    kind: kind.unwrap().into(),
                    method: RESPONSE_RULES.into(),
                    scope: scope.into(),
                }
            };
            report.relations.push(ResolvedEvidenceRelation {
                relation,
                source_message_id: meta.canonical_id.clone(),
                target_message_id: a.1.canonical_id.clone(),
                supporting_evidence_ids: support.clone(),
                branch: branch.clone(),
                rule_id: c.public.rule_id.clone(),
                policy_version: policy.into(),
                resolution_status: "resolved".into(),
                diagnostic_codes: vec![
                    "derived_interpretation_not_canonical_fact".into(),
                    "external_truth_unverified".into(),
                ],
            });
        }
        report.decisions.push(ConfirmationDecision {
            response_canonical_id: meta.canonical_id.clone(),
            response_evidence_id: meta.evidence_id.clone(),
            classification: c.public.clone(),
            candidate_target_ids: candidate_ids,
            resolved_target_id: target.map(|a| a.1.canonical_id.clone()),
            resolution_method: target
                .map(|a| {
                    if a.2.len() == 1 {
                        "verified_direct_parent"
                    } else {
                        "bounded_verified_ancestor"
                    }
                })
                .unwrap_or("unresolved")
                .into(),
            ambiguity,
            resolution_failure_reason: failure.map(str::to_owned),
            branch,
            proposed_relation_type: kind.map(str::to_owned),
            emission_status: if emitted { "emitted" } else { "unresolved" }.into(),
            supporting_evidence_ids: support,
            decision_reason: if emitted {
                "relation_emitted"
            } else {
                failure.unwrap_or("insufficient_evidence")
            }
            .into(),
            policy_version: policy.into(),
        });
    }
    report
        .decisions
        .sort_by(|a, b| a.response_evidence_id.cmp(&b.response_evidence_id));
    report.relations.sort_by(|a, b| {
        (
            &a.relation.from_evidence,
            &a.relation.to_evidence,
            &a.relation.kind,
        )
            .cmp(&(
                &b.relation.from_evidence,
                &b.relation.to_evidence,
                &b.relation.kind,
            ))
    });
    Ok(report)
}

impl EvidenceProcessor<'_> {
    /// Full replay first: caller-supplied graphs/roles/relations cannot become trace evidence.
    pub fn confirmation_trace(&self, bundle: &EvidenceBundle) -> Result<ConfirmationReport> {
        self.validate_bundle(bundle)?;
        analyze(
            bundle,
            bundle
                .options
                .confirmation_policy
                .as_deref()
                .unwrap_or(CONFIRMATION_POLICY_V1),
        )
    }
}
