use super::*;
fn diag(code: &str, node: Option<&str>) -> RetrievalDiagnostic {
    RetrievalDiagnostic {
        code: code.into(),
        node_key: node.map(str::to_owned),
    }
}
pub(super) fn reconstruct(
    reader: &HistoryReader,
    candidates: &[Candidate],
    options: ReconstructionOptions,
) -> Result<ReconstructionResult> {
    if candidates.len() > 100
        || options.ancestors > 100
        || options.descendants > 100
        || options.max_depth == 0
        || options.max_depth > 64
        || options.max_nodes == 0
        || options.max_nodes > 201
    {
        return Err(Error("invalid_evidence_bounds"));
    }
    let mut unique = BTreeMap::new();
    for c in candidates {
        if c.original_score.is_some_and(|s| !s.is_finite()) {
            return Err(Error("invalid_evidence_score"));
        }
        if c.original_rank == 0
            || c.retrieval_source.is_empty()
            || c.retrieval_source.len() > 128
            || c.strategy_version.is_empty()
            || c.strategy_version.len() > 128
        {
            return Err(Error("invalid_candidate"));
        }
        // Exact duplicate observations from one retriever retain the best original rank.
        let key = (
            c.canonical_id.clone(),
            c.batch_id.clone(),
            c.retrieval_source.clone(),
            c.strategy_version.clone(),
        );
        let old = unique.entry(key).or_insert_with(|| c.clone());
        if c.original_rank < old.original_rank {
            *old = c.clone();
        } else if c.original_rank == old.original_rank && c != old {
            return Err(Error("invalid_duplicate_candidate"));
        }
    }
    let duplicates = candidates.len() - unique.len();
    let mut groups: BTreeMap<String, EvidenceSpan> = BTreeMap::new();
    let mut expanded = BTreeMap::new();
    for c in unique.into_values() {
        let context_key = (c.canonical_id.clone(), c.batch_id.clone());
        let context = if let Some(ctx) = expanded.get(&context_key) {
            ctx
        } else {
            let ctx = reader.expand_context(
                &c.canonical_id,
                ContextOptions {
                    ancestors: options.ancestors,
                    descendants: options.descendants,
                    max_depth: options.max_depth,
                    max_nodes: options.max_nodes,
                    batch_id: c.batch_id.clone(),
                    branch: None,
                },
            )?;
            expanded.entry(context_key).or_insert(ctx)
        };
        let mut span = from_context(context, &options)?;
        // Identical observation/node sets are safe to merge, not merely similar text.
        let group = digest(&(span.archive.clone(), span.nodes.clone()))?;
        if let Some(existing) = groups.get_mut(&group) {
            existing.anchors.push(c);
        } else {
            span.anchors.push(c);
            groups.insert(group, span);
        }
    }
    let mut spans = vec![];
    for mut span in groups.into_values() {
        span.anchors.sort_by(|a, b| {
            a.canonical_id
                .cmp(&b.canonical_id)
                .then(a.retrieval_source.cmp(&b.retrieval_source))
                .then(a.original_rank.cmp(&b.original_rank))
        });
        span.span_id = digest(&span)?;
        spans.push(span);
    }
    spans.sort_by(|a, b| a.span_id.cmp(&b.span_id));
    Ok(ReconstructionResult {
        spans,
        input_candidates: candidates.len(),
        duplicate_candidates: duplicates,
    })
}
/// Pure construction permits tests on malformed graphs that the importer correctly rejects.
fn from_context(c: &ConversationContext, options: &ReconstructionOptions) -> Result<EvidenceSpan> {
    let mut remaining: BTreeMap<_, _> = c
        .nodes
        .iter()
        .map(|n| (n.node.node_key.clone(), n))
        .collect();
    if remaining.len() != c.nodes.len() {
        return Err(Error("evidence_duplicate_node"));
    }
    let keys: BTreeSet<_> = remaining.keys().cloned().collect();
    let mut nodes = vec![];
    let mut messages = vec![];
    let mut diagnostics = c.diagnostics.clone();
    let mut completeness = BTreeSet::new();
    if c.truncated {
        completeness.insert("partially_reconstructed".to_string());
        diagnostics.push(diag("expansion_truncated", None));
    }
    while !remaining.is_empty() {
        let next = remaining
            .iter()
            .find(|(_, n)| {
                n.node
                    .parent
                    .value()
                    .is_none_or(|p| !remaining.contains_key(p))
            })
            .map(|(k, _)| k.clone());
        let key = next.unwrap_or_else(|| {
            completeness.insert("unresolved".into());
            diagnostics.push(diag("cycle_detected", None));
            remaining.keys().next().unwrap().clone()
        });
        let n = remaining.remove(&key).unwrap();
        if let Some(m) = &n.message {
            if m.canonical_id != n.node.canonical_id.clone().unwrap_or_default()
                || m.conversation_id != c.conversation_id
                || m.record.mapping_key != key
                || m.record.parent != n.node.parent
                || m.sources.is_empty()
                || m.sources.iter().any(|s| {
                    s.archive.batch_id != c.archive.batch_id
                        || s.resolution != "verified_local_source"
                })
            {
                return Err(Error("evidence_source_mismatch"));
            }
            let record = m
                .record
                .message
                .value()
                .ok_or(Error("evidence_source_mismatch"))?;
            let mut flags = BTreeSet::new();
            if m.sources
                .iter()
                .any(|s| s.provenance["coverage"] == "partial")
            {
                completeness.insert("partial_source_coverage".into());
            }
            if !record.unhandled.is_empty() {
                flags.insert("uninterpreted_source_metadata_present".into());
            }
            if m.index_status == "no_text" {
                flags.insert("no_full_text".into());
            }
            for block in record.content.value().into_iter().flatten() {
                match block {
                    Block::Reference { .. } => {
                        flags.insert("external_reference_unverified".into());
                    }
                    Block::Unknown { .. } => {
                        flags.insert("unsupported_content".into());
                        completeness.insert("unsupported_content".into());
                    }
                    _ => {}
                }
            }
            if !matches!(record.content, crate::canonical::Field::Value { .. }) {
                flags.insert("content_unavailable".into());
            }
            if m.preservation_status == "partial" {
                completeness.insert("partial_content".into());
            }
            if m.preservation_status == "metadata_reference_only" {
                completeness.insert("reference_only_content".into());
            }
            let evidence_id = digest(&(&m.canonical_id, &c.archive.batch_id, &m.sources))?;
            messages.push(EvidenceMessage {
                evidence_id,
                canonical_id: m.canonical_id.clone(),
                node_key: key.clone(),
                role: record.role.clone(),
                source_kind: match record.role {
                    Role::User => "user_statement",
                    Role::Assistant => "assistant_statement",
                    Role::Tool => "tool_statement",
                    _ => "source_metadata_or_other_statement",
                }
                .into(),
                source_message_time: record.create_time.clone(),
                source_references: m.sources.clone(),
                preservation_status: m.preservation_status.clone(),
                index_status: m.index_status.clone(),
                content_flags: flags.into_iter().collect(),
                character_count: serde_json::to_string(m)
                    .map_err(|_| Error("serialization_failed"))?
                    .chars()
                    .count(),
            });
        } else if n.node.canonical_id.is_some() {
            completeness.insert("unresolved".into());
            diagnostics.push(diag("unavailable_message_target", Some(&key)));
        }
        nodes.push(n.node.clone());
    }
    let mut edges = vec![];
    let mut branches = vec![];
    for n in &nodes {
        if let Some(parent) = n.parent.value() {
            if keys.contains(parent) {
                edges.push(RelationshipEdge {
                    parent: parent.clone(),
                    child: n.node_key.clone(),
                    kind: "source_parent_child".into(),
                    path_semantics: if nodes
                        .iter()
                        .find(|n| &n.node_key == parent)
                        .is_some_and(|p| p.children.len() > 1)
                    {
                        "alternative_branch"
                    } else {
                        "linear_continuation"
                    }
                    .into(),
                });
            } else {
                completeness.insert("partially_reconstructed".into());
                diagnostics.push(diag("parent_outside_span", Some(&n.node_key)));
            }
        }
        if n.children.len() > 1 {
            branches.push(BranchBoundary {
                shared_ancestor: n.node_key.clone(),
                child_branches: n.children.clone(),
                included_children: n
                    .children
                    .iter()
                    .filter(|k| keys.contains(*k))
                    .cloned()
                    .collect(),
                exclusivity: "unknown".into(),
                regeneration_or_edit: "unknown".into(),
            });
        }
        if n.children.iter().any(|k| !keys.contains(k)) {
            completeness.insert("partially_reconstructed".into());
            diagnostics.push(diag("child_outside_span", Some(&n.node_key)));
        }
    }
    edges.sort_by(|a, b| (&a.parent, &a.child).cmp(&(&b.parent, &b.child)));
    branches.sort_by(|a, b| a.shared_ancestor.cmp(&b.shared_ancestor));
    if diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "missing_parent"
                | "orphan_node"
                | "unavailable_parent_target"
                | "unavailable_child_target"
                | "unsupported_child_relation"
                | "parent_unspecified"
                | "unsupported_relation"
        )
    }) {
        completeness.insert("missing_relationship".into());
    }
    if !branches.is_empty() {
        diagnostics.push(diag("alternative_branches_unknown_exclusivity", None));
    }
    let mut timed = messages
        .iter()
        .filter_map(|m| {
            timestamp(&m.source_message_time).map(|t| (t, m.source_message_time.clone()))
        })
        .collect::<Vec<_>>();
    timed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let missing = messages.len() - timed.len();
    if missing > 0 {
        diagnostics.push(diag("missing_timestamp", None));
    }
    for edge in &edges {
        let a = messages
            .iter()
            .find(|m| m.node_key == edge.parent)
            .and_then(|m| timestamp(&m.source_message_time));
        let b = messages
            .iter()
            .find(|m| m.node_key == edge.child)
            .and_then(|m| timestamp(&m.source_message_time));
        if matches!((a,b),(Some(a),Some(b)) if b<a) {
            diagnostics.push(diag("temporal_ambiguity", Some(&edge.child)));
        }
    }
    // Deliberately narrow, auditable speech-act grammar. It proves the quoted acceptance/
    // correction was stated, not the truth or completion of the quoted proposition.
    let mut relations = vec![];
    for edge in &edges {
        let parent = c
            .nodes
            .iter()
            .find(|n| n.node.node_key == edge.parent)
            .and_then(|n| n.message.as_ref());
        let child = c
            .nodes
            .iter()
            .find(|n| n.node.node_key == edge.child)
            .and_then(|n| n.message.as_ref());
        if let (Some(p), Some(u)) = (parent, child) {
            let pt = message_text(p);
            let ut = message_text(u);
            if u.record
                .message
                .value()
                .is_some_and(|m| m.role == Role::User)
                && !pt.is_empty()
            {
                for (prefix, kind) in [
                    ("I confirm: ", "explicit_confirmation"),
                    ("确认：", "explicit_confirmation"),
                    ("I retract: ", "explicit_correction"),
                    ("更正：", "explicit_correction"),
                ] {
                    if ut.trim() == format!("{prefix}{}", pt.trim()) {
                        relations.push(EvidenceRelation{from_evidence:messages.iter().find(|m|m.canonical_id==u.canonical_id).unwrap().evidence_id.clone(),to_evidence:messages.iter().find(|m|m.canonical_id==p.canonical_id).unwrap().evidence_id.clone(),kind:kind.into(),method:"verbatim_direct_parent_speech_act_v1".into(),scope:"acceptance_or_retraction_of_quoted_statement_only_not_external_truth".into()});
                    }
                }
            }
        }
    }
    if completeness.is_empty() {
        completeness.insert("complete_within_requested_graph_scope".into());
    }
    diagnostics.sort_by(|a, b| (&a.code, &a.node_key).cmp(&(&b.code, &b.node_key)));
    diagnostics.dedup();
    let mut archive = c.archive.clone();
    archive.node_index = None;
    let expansion_truncated = c.truncated
        || diagnostics.iter().any(|d| {
            matches!(
                d.code.as_str(),
                "parent_outside_span" | "child_outside_span"
            )
        });
    Ok(EvidenceSpan {
        projection: None,
        span_id: String::new(),
        reconstruction_version: RECONSTRUCTION.into(),
        snapshot_digest: c.snapshot_digest.clone(),
        conversation_id: c.conversation_id.clone(),
        archive,
        anchors: vec![],
        reconstruction_options: options.clone(),
        nodes,
        messages,
        relationship_edges: edges,
        branch_metadata: branches,
        derived_relations: relations,
        temporal_range: TemporalRange {
            earliest_message: timed.first().map(|x| x.1.clone()),
            latest_message: timed.last().map(|x| x.1.clone()),
            missing_message_times: missing,
            event_time: "unknown_not_inferred_from_message_time".into(),
            ordering: "graph_topological_sibling_key_order_not_chronology".into(),
        },
        completeness_status: completeness.into_iter().collect(),
        diagnostics,
        expansion_truncated,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical::{Field, Identity};
    fn context(parents: &[(&str, Option<&str>)]) -> ConversationContext {
        ConversationContext {
            schema_version: FORMAT.into(),
            canonical_id: "synthetic".into(),
            conversation_id: "synthetic".into(),
            snapshot_digest: "synthetic".into(),
            archive: ArchiveLocator {
                batch_id: "synthetic".into(),
                relative_path: "synthetic".into(),
                event_index: 0,
                node_index: None,
            },
            roots: vec![],
            nodes: parents
                .iter()
                .map(|(k, p)| ContextNode {
                    relation: "self".into(),
                    depth: 0,
                    node: GraphNode {
                        node_key: k.to_string(),
                        node_identity: Identity::Unresolved,
                        canonical_id: None,
                        parent: p.map_or(Field::Null, |p| Field::Value { value: p.into() }),
                        children: parents
                            .iter()
                            .filter(|(_, p)| *p == Some(k))
                            .map(|(k, _)| k.to_string())
                            .collect(),
                        source_children: Field::Missing,
                        structural: true,
                        on_active_path: false,
                    },
                    message: None,
                })
                .collect(),
            truncated: false,
            diagnostics: vec![],
            trust: TRUST.into(),
        }
    }
    #[test]
    fn damaged_cycles_and_missing_relationships_remain_explicit() {
        let c = context(&[("a", Some("b")), ("b", Some("a"))]);
        let s = from_context(&c, &ReconstructionOptions::default()).unwrap();
        assert_eq!(s.nodes.len(), 2);
        assert!(s.diagnostics.iter().any(|d| d.code == "cycle_detected"));
        assert!(s.completeness_status.contains(&"unresolved".into()));
        let mut c = context(&[("a", Some("missing"))]);
        c.diagnostics.push(diag("missing_parent", Some("a")));
        let s = from_context(&c, &ReconstructionOptions::default()).unwrap();
        assert!(s.relationship_edges.is_empty());
        assert!(s
            .completeness_status
            .contains(&"missing_relationship".into()));
    }
    #[test]
    fn structural_ancestors_and_shared_forks_are_not_flattened() {
        let c = context(&[
            ("root", None),
            ("empty", Some("root")),
            ("left", Some("empty")),
            ("right", Some("empty")),
        ]);
        let s = from_context(&c, &ReconstructionOptions::default()).unwrap();
        assert_eq!(s.nodes.len(), 4);
        assert!(s.messages.is_empty());
        assert_eq!(s.branch_metadata.len(), 1);
        assert_eq!(s.branch_metadata[0].shared_ancestor, "empty");
        assert!(!s
            .relationship_edges
            .iter()
            .any(|e| e.parent == "left" && e.child == "right"));
    }
}
