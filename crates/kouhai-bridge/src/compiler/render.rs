use super::*;
use crate::canonical::{Attachment, Block, Field, Locator, ReferenceKind, Role, Timestamp, Trust};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RenderedBlock {
    Text {
        text: String,
    },
    Reference {
        reference_kind: ReferenceKind,
        reference: Field<String>,
        availability: Trust,
    },
    Unknown {
        raw: Locator,
    },
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenderedMessage {
    pub role: Role,
    pub original_role: Field<String>,
    pub author_name: Field<String>,
    pub recipient: Field<String>,
    pub create_time: Timestamp,
    pub update_time: Timestamp,
    pub content_type: Field<String>,
    pub content: Field<Vec<RenderedBlock>>,
    pub attachments: Field<Vec<Attachment>>,
}
fn map_field<T, U>(field: &Field<T>, f: impl FnOnce(&T) -> U) -> Field<U> {
    match field {
        Field::Missing => Field::Missing,
        Field::Null => Field::Null,
        Field::Unknown { raw } => Field::Unknown { raw: raw.clone() },
        Field::Value { value } => Field::Value { value: f(value) },
    }
}
fn project_message(field: &Field<crate::canonical::Message>) -> Field<RenderedMessage> {
    map_field(field, |m| RenderedMessage {
        role: m.role.clone(),
        original_role: m.original_role.clone(),
        author_name: m.author_name.clone(),
        recipient: m.recipient.clone(),
        create_time: m.create_time.clone(),
        update_time: m.update_time.clone(),
        content_type: m.content_type.clone(),
        attachments: m.attachments.clone(),
        content: map_field(&m.content, |blocks| {
            blocks
                .iter()
                .map(|b| match b {
                    Block::Text { text, .. } => RenderedBlock::Text { text: text.clone() },
                    Block::Reference {
                        reference_kind,
                        reference,
                        availability,
                        ..
                    } => RenderedBlock::Reference {
                        reference_kind: reference_kind.clone(),
                        reference: reference.clone(),
                        availability: availability.clone(),
                    },
                    Block::Unknown { raw } => RenderedBlock::Unknown { raw: raw.clone() },
                })
                .collect()
        }),
    })
}

/// A sealed, source-replayed input. Neither deserialization nor a caller-supplied
/// hash can construct this proof. Replay stays in C2; C3 never classifies again.
pub struct VerifiedEvidence<'a> {
    pub(super) bundle: &'a EvidenceBundle,
}
impl<'a> VerifiedEvidence<'a> {
    pub fn verify(processor: &EvidenceProcessor<'_>, bundle: &'a EvidenceBundle) -> Result<Self> {
        if bundle.schema_version != crate::evidence::SCHEMA
            || bundle.options.selection.version != SELECTION_POLICY_R1
            || bundle.options.ranking.version != RANKING_POLICY
            || bundle.options.confirmation_policy.as_deref() != Some(CONFIRMATION_POLICY_F1)
        {
            return Err(Error("context_incompatible_evidence_policy"));
        }
        let report = bundle
            .confirmation
            .as_ref()
            .ok_or(Error("context_missing_f1_semantics"))?;
        if report.schema_version != CONFIRMATION_TRACE
            || report.policy_version != CONFIRMATION_POLICY_F1
            || report.rule_version != RESPONSE_RULES
            || report.snapshot_digest != bundle.snapshot_digest
        {
            return Err(Error("context_incompatible_confirmation_schema"));
        }
        processor.validate_bundle(bundle)?;
        Ok(Self { bundle })
    }
    pub fn bundle(&self) -> &EvidenceBundle {
        self.bundle
    }
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ContentRange {
    pub block_index: usize,
    /// Half-open UTF-8 offsets into the original text block, never source-file offsets.
    pub utf8_range: Option<[usize; 2]>,
    pub state: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceMapEntry {
    pub block_id: String,
    pub evidence_id: String,
    pub canonical_id: String,
    pub conversation_id: String,
    pub span_ids: Vec<String>,
    pub sources: Vec<SourceReference>,
    pub content_ranges: Vec<ContentRange>,
    pub preservation_status: String,
    pub content_state: String,
    pub node_key: String,
    pub branches: Vec<SpanBranches>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SpanBranches {
    pub span_id: String,
    pub boundaries: Vec<BranchBoundary>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoricalRecord {
    pub block_id: String,
    pub evidence_id: String,
    pub canonical_id: String,
    pub conversation_id: String,
    pub historical_message: Field<RenderedMessage>,
    pub metadata_projection: String,
    pub preservation_status: String,
    pub index_status: String,
    pub source_references: Vec<SourceReference>,
    pub trust: TrustLevel,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SpanView {
    pub span_id: String,
    pub conversation_id: String,
    pub archive: ArchiveLocator,
    pub nodes: Vec<GraphNode>,
    pub evidence_ids: Vec<String>,
    pub omitted_record_ids: Vec<String>,
    pub content_complete: bool,
    pub relationship_edges: Vec<RelationshipEdge>,
    pub branch_metadata: Vec<BranchBoundary>,
    pub temporal_range: TemporalRange,
    pub completeness_status: Vec<String>,
    pub projection: Option<SpanProjection>,
    pub ordering: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RenderedDecision {
    pub decision: ConfirmationDecision,
    pub supporting_context_present: bool,
    pub missing_evidence_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Omission {
    pub span_id: String,
    pub canonical_ids: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EvidencePayload {
    pub schema_version: String,
    pub historical_trust: TrustLevel,
    pub metadata_trust: TrustLevel,
    pub snapshot_digest: String,
    pub bundle_digest: String,
    pub records: Vec<HistoricalRecord>,
    pub spans: Vec<SpanView>,
    pub confirmation_policy: String,
    pub response_rules: String,
    pub relations: Vec<ResolvedEvidenceRelation>,
    pub decisions: Vec<RenderedDecision>,
    pub omitted_relation_count: usize,
    pub omitted_decision_count: usize,
    pub omitted_span_count: usize,
    pub source_selection: BudgetUsage,
    pub sufficiency: MemorySufficiency,
}
pub(super) fn relation_ids(r: &ResolvedEvidenceRelation) -> BTreeSet<&str> {
    r.supporting_evidence_ids
        .iter()
        .map(String::as_str)
        .chain([
            r.relation.from_evidence.as_str(),
            r.relation.to_evidence.as_str(),
        ])
        .collect()
}
pub(super) fn selected_ids(b: &EvidenceBundle, spans: &BTreeSet<usize>) -> BTreeSet<String> {
    spans
        .iter()
        .flat_map(|i| {
            b.selected_evidence[*i]
                .span
                .messages
                .iter()
                .map(|m| m.evidence_id.clone())
        })
        .collect()
}
pub(super) fn render(
    b: &EvidenceBundle,
    spans: &BTreeSet<usize>,
    excluded_records: &BTreeSet<String>,
    sufficiency: MemorySufficiency,
) -> Result<(EvidencePayload, Vec<SourceMapEntry>, Vec<Omission>)> {
    let ids: BTreeSet<_> = selected_ids(b, spans)
        .difference(excluded_records)
        .cloned()
        .collect();
    let report = b
        .confirmation
        .as_ref()
        .ok_or(Error("context_missing_f1_semantics"))?;
    let mut map = vec![];
    let mut records = vec![];
    for r in b.records.iter().filter(|r| ids.contains(&r.evidence_id)) {
        let m = &r.message;
        let block_id = digest(&("historical-record-v1", &r.evidence_id))?;
        let owners: Vec<_> = spans
            .iter()
            .map(|i| &b.selected_evidence[*i].span)
            .filter(|s| s.messages.iter().any(|x| x.evidence_id == r.evidence_id))
            .collect();
        let blocks = m.record.message.value().and_then(|x| x.content.value());
        let ranges: Vec<_> = blocks
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, block)| ContentRange {
                block_index: i,
                utf8_range: if let Block::Text { text, .. } = block {
                    Some([0, text.len()])
                } else {
                    None
                },
                state: if matches!(block, Block::Text { .. }) {
                    "full_text"
                } else {
                    "reference_or_unknown_not_fetched"
                }
                .into(),
            })
            .collect();
        let partial = blocks.is_none() || ranges.iter().any(|r| r.utf8_range.is_none());
        map.push(SourceMapEntry {
            block_id: block_id.clone(),
            evidence_id: r.evidence_id.clone(),
            canonical_id: m.canonical_id.clone(),
            conversation_id: m.conversation_id.clone(),
            span_ids: owners.iter().map(|s| s.span_id.clone()).collect(),
            sources: m.sources.clone(),
            content_ranges: ranges,
            preservation_status: m.preservation_status.clone(),
            content_state: if partial {
                "partial_or_nontext"
            } else {
                "full_available_canonical_text"
            }
            .into(),
            node_key: m.record.mapping_key.clone(),
            branches: owners
                .iter()
                .map(|s| SpanBranches {
                    span_id: s.span_id.clone(),
                    boundaries: s.branch_metadata.clone(),
                })
                .collect(),
        });
        records.push(HistoricalRecord {
            block_id,
            evidence_id: r.evidence_id.clone(),
            canonical_id: m.canonical_id.clone(),
            conversation_id: m.conversation_id.clone(),
            historical_message: project_message(&m.record.message),
            metadata_projection: "role_times_content_attachments_verbatim; other_canonical_metadata_resolvable_via_source_map".into(),
            preservation_status: m.preservation_status.clone(),
            index_status: m.index_status.clone(),
            source_references: m.sources.clone(),
            trust: TrustLevel::RetrievedHistoricalEvidence,
        });
    }
    let views = spans
        .iter()
        .map(|i| {
            let s = &b.selected_evidence[*i].span;
            SpanView {
                span_id: s.span_id.clone(),
                conversation_id: s.conversation_id.clone(),
                archive: s.archive.clone(),
                nodes: s.nodes.clone(),
                evidence_ids: s.messages.iter().map(|m| m.evidence_id.clone()).collect(),
                omitted_record_ids: s
                    .messages
                    .iter()
                    .filter(|m| !ids.contains(&m.evidence_id))
                    .map(|m| m.evidence_id.clone())
                    .collect(),
                content_complete: s.messages.iter().all(|m| ids.contains(&m.evidence_id)),
                relationship_edges: s.relationship_edges.clone(),
                branch_metadata: s.branch_metadata.clone(),
                temporal_range: s.temporal_range.clone(),
                completeness_status: s.completeness_status.clone(),
                projection: s.projection.clone(),
                ordering: "source_graph_topology_not_linear_transcript".into(),
            }
        })
        .collect();
    let relations: Vec<_> = report
        .relations
        .iter()
        .filter(|r| relation_ids(r).iter().all(|id| ids.contains(*id)))
        .cloned()
        .collect();
    let decisions: Vec<_> = report
        .decisions
        .iter()
        .filter(|d| ids.contains(&d.response_evidence_id))
        .map(|d| {
            let missing: Vec<_> = d
                .supporting_evidence_ids
                .iter()
                .filter(|id| !ids.contains(*id))
                .cloned()
                .collect();
            RenderedDecision {
                decision: d.clone(),
                supporting_context_present: missing.is_empty(),
                missing_evidence_ids: missing,
            }
        })
        .collect();
    let mut omissions: Vec<_> = b
        .selected_evidence
        .iter()
        .enumerate()
        .filter(|(i, _)| !spans.contains(i))
        .map(|(_, r)| Omission {
            span_id: r.span.span_id.clone(),
            canonical_ids: r
                .span
                .messages
                .iter()
                .map(|m| m.canonical_id.clone())
                .collect(),
            evidence_ids: r
                .span
                .messages
                .iter()
                .map(|m| m.evidence_id.clone())
                .collect(),
            reason: "whole_span_omitted_for_budget".into(),
        })
        .collect();
    for i in spans {
        let span = &b.selected_evidence[*i].span;
        let omitted: Vec<_> = span
            .messages
            .iter()
            .filter(|m| excluded_records.contains(&m.evidence_id))
            .collect();
        if !omitted.is_empty() {
            omissions.push(Omission {
                span_id: span.span_id.clone(),
                canonical_ids: omitted.iter().map(|m| m.canonical_id.clone()).collect(),
                evidence_ids: omitted.iter().map(|m| m.evidence_id.clone()).collect(),
                reason: "record_body_omitted_graph_retained".into(),
            });
        }
    }
    Ok((
        EvidencePayload {
            schema_version: "kouhai.historical-evidence-data.v1".into(),
            historical_trust: TrustLevel::RetrievedHistoricalEvidence,
            metadata_trust: TrustLevel::DerivedMetadata,
            snapshot_digest: b.snapshot_digest.clone(),
            bundle_digest: b.content_digest.clone(),
            records,
            spans: views,
            confirmation_policy: report.policy_version.clone(),
            response_rules: report.rule_version.clone(),
            omitted_relation_count: report.relations.len() - relations.len(),
            omitted_decision_count: report.decisions.len() - decisions.len(),
            relations,
            decisions,
            omitted_span_count: b.selected_evidence.len() - spans.len(),
            source_selection: b.budget.clone(),
            sufficiency,
        },
        map,
        omissions,
    ))
}
