//! A source-node subset, never string truncation or an invented transcript.
use super::*;
pub const PROJECTION_POLICY: &str = "kouhai.evidence.critical_support_projection.v1";
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpanProjection {
    pub policy_version: String,
    pub original_span_id: String,
    pub included_message_ids: Vec<String>,
    pub omitted_evidence_ids: Vec<String>,
    pub omitted_node_key_digests: Vec<String>,
    pub omitted_relationships: Vec<RelationshipEdge>,
    pub reason_code: String,
}
pub(super) fn minimal_support(original: &EvidenceSpan) -> Result<EvidenceSpan> {
    if original.projection.is_some() {
        return Err(Error("nested_evidence_projection"));
    }
    let by: BTreeMap<_, _> = original
        .nodes
        .iter()
        .map(|n| (n.node_key.as_str(), n))
        .collect();
    let mut keep = BTreeSet::new();
    for anchor in &original.anchors {
        let node = original
            .nodes
            .iter()
            .find(|n| n.canonical_id.as_ref() == Some(&anchor.canonical_id))
            .ok_or(Error("evidence_missing_anchor"))?;
        keep.insert(node.node_key.clone());
        let mut current = node;
        // Up to three actual ancestors preserve a short question/delegation/proposal spine.
        // Includes intervening structural nodes; no inferred speech-act edges.
        for _ in 0..3 {
            let Some(parent) = current.parent.value().and_then(|p| by.get(p.as_str())) else {
                break;
            };
            keep.insert(parent.node_key.clone());
            current = parent;
        }
        // All included direct child alternatives travel together. Never choose one sibling.
        for child in &node.children {
            if by.contains_key(child.as_str()) {
                keep.insert(child.clone());
            }
        }
    }
    let mut span = original.clone();
    span.span_id.clear();
    span.nodes.retain(|n| keep.contains(&n.node_key));
    span.messages.retain(|m| keep.contains(&m.node_key));
    let evidence: BTreeSet<_> = span
        .messages
        .iter()
        .map(|m| m.evidence_id.clone())
        .collect();
    span.relationship_edges
        .retain(|e| keep.contains(&e.parent) && keep.contains(&e.child));
    span.branch_metadata
        .retain(|b| keep.contains(&b.shared_ancestor));
    for b in &mut span.branch_metadata {
        b.included_children.retain(|c| keep.contains(c));
    }
    span.derived_relations
        .retain(|r| evidence.contains(&r.from_evidence) && evidence.contains(&r.to_evidence));
    let mut times: Vec<_> = span
        .messages
        .iter()
        .filter_map(|m| {
            timestamp(&m.source_message_time).map(|t| (t, m.source_message_time.clone()))
        })
        .collect();
    times.sort_by(|a, b| a.0.total_cmp(&b.0));
    span.temporal_range.earliest_message = times.first().map(|t| t.1.clone());
    span.temporal_range.latest_message = times.last().map(|t| t.1.clone());
    span.temporal_range.missing_message_times = span.messages.len() - times.len();
    span.completeness_status
        .retain(|c| c != "complete_within_requested_graph_scope");
    span.completeness_status
        .push("partially_reconstructed".into());
    span.completeness_status.sort();
    span.completeness_status.dedup();
    span.expansion_truncated = true;
    // Original reconstruction diagnostics remain visible, with selection loss separately typed.
    span.diagnostics.push(RetrievalDiagnostic {
        code: "critical_support_projection_omits_context".into(),
        node_key: None,
    });
    for n in &span.nodes {
        if n.parent.value().is_some_and(|p| !keep.contains(p)) {
            span.diagnostics.push(RetrievalDiagnostic {
                code: "parent_outside_selected_projection".into(),
                node_key: Some(n.node_key.clone()),
            });
        }
        if n.children.iter().any(|c| !keep.contains(c)) {
            span.diagnostics.push(RetrievalDiagnostic {
                code: "child_outside_selected_projection".into(),
                node_key: Some(n.node_key.clone()),
            });
        }
    }
    span.diagnostics
        .sort_by(|a, b| (&a.code, &a.node_key).cmp(&(&b.code, &b.node_key)));
    span.diagnostics.dedup();
    span.projection = Some(SpanProjection {
        policy_version: PROJECTION_POLICY.into(),
        original_span_id: original.span_id.clone(),
        included_message_ids: span
            .messages
            .iter()
            .map(|m| m.canonical_id.clone())
            .collect(),
        omitted_evidence_ids: original
            .messages
            .iter()
            .filter(|m| !evidence.contains(&m.evidence_id))
            .map(|m| m.evidence_id.clone())
            .collect(),
        omitted_node_key_digests: original
            .nodes
            .iter()
            .filter(|n| !keep.contains(&n.node_key))
            .map(|n| sha256(n.node_key.as_bytes()))
            .collect(),
        omitted_relationships: original
            .relationship_edges
            .iter()
            .filter(|e| !keep.contains(&e.parent) || !keep.contains(&e.child))
            .cloned()
            .collect(),
        reason_code: "critical_anchor_full_span_exceeds_budget".into(),
    });
    span.span_id = digest(&span)?;
    Ok(span)
}
