//! Narrow, source-replayed projection for the first delegated-choice experiment.
//! Fail closed on a different graph shape. No text matching or F1 reclassification.
use super::*;
use crate::canonical::{Field, Role, Timestamp};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    #[default]
    Full,
    Compact,
    Minimal,
}

pub(super) const POLICY: &str = "kouhai.s1.delegated-choice.v1";
const MISSING: Error = Error("PROJECTION_EVIDENCE_INCOMPLETE");

pub(super) struct Projected {
    pub content: String,
    pub included: BTreeSet<String>,
}

pub(super) fn project(compiled: &Compilation, mode: Projection) -> Result<Projected> {
    let h = compiled.rendered_evidence();
    let [span] = h.spans.as_slice() else {
        return Err(MISSING);
    };
    if !span.content_complete || h.omitted_relation_count != 0 || h.relations.len() != 3 {
        return Err(MISSING);
    }
    let records: BTreeMap<_, _> = h
        .records
        .iter()
        .map(|r| (r.evidence_id.as_str(), r))
        .collect();
    let sources: BTreeMap<_, _> = compiled
        .context()
        .source_map
        .iter()
        .map(|s| (s.evidence_id.as_str(), s))
        .collect();
    let by_node: BTreeMap<_, _> = sources
        .values()
        .map(|s| (s.node_key.as_str(), *s))
        .collect();
    let nodes: BTreeMap<_, _> = span
        .nodes
        .iter()
        .map(|n| (n.node_key.as_str(), n))
        .collect();
    // Numeric references are local to this historical block. Keep the full C3
    // citation identity once on each record, not on every graph edge.
    let indices: BTreeMap<_, _> = h
        .records
        .iter()
        .enumerate()
        .map(|(i, r)| (r.evidence_id.as_str(), i))
        .collect();
    let index = |s: &SourceMapEntry| indices[s.evidence_id.as_str()];
    let source = |id: &str| sources.get(id).copied().ok_or(MISSING);
    let role = |id: &str| {
        records
            .get(id)
            .and_then(|r| r.historical_message.value())
            .map(|m| &m.role)
            .ok_or(MISSING)
    };
    let parent = |s: &SourceMapEntry| {
        nodes
            .get(s.node_key.as_str())
            .and_then(|n| n.parent.value())
            .and_then(|k| by_node.get(k.as_str()))
            .copied()
            .ok_or(MISSING)
    };
    let mut included = BTreeSet::new();
    let mut relations = vec![];
    let mut delegation = None;
    let mut reactions = vec![];
    for r in &h.relations {
        let from = source(&r.relation.from_evidence)?;
        let to = source(&r.relation.to_evidence)?;
        let [edge] = r.branch.verified_path.as_slice() else {
            return Err(MISSING);
        };
        if r.branch.cross_branch_risk
            || r.resolution_status != "resolved"
            || from.canonical_id != r.source_message_id
            || to.canonical_id != r.target_message_id
            || parent(from)? != to
            || role(&from.evidence_id)? != &Role::User
            || role(&to.evidence_id)? != &Role::Assistant
        {
            return Err(MISSING);
        }
        match r.relation.kind.as_str() {
            "delegated_decision" if delegation.is_none() => delegation = Some((from, to)),
            "positive_acknowledgment" if edge.path_semantics == "alternative_branch" => {
                reactions.push((from, to))
            }
            _ => return Err(MISSING),
        }
        let mut support = vec![];
        for id in &r.supporting_evidence_ids {
            support.push(index(source(id)?));
            included.insert(id.clone());
        }
        included.extend([from.evidence_id.clone(), to.evidence_id.clone()]);
        relations.push(
            json!({"kind":r.relation.kind,"from":index(from),"to":index(to),
            "scope":r.relation.scope,"support":support,"path_semantics":edge.path_semantics}),
        );
    }
    let (delegate, invitation) = delegation.ok_or(MISSING)?;
    let [(a, choice), (b, same_choice)] = reactions.as_slice() else {
        return Err(MISSING);
    };
    if choice != same_choice || a == b || parent(choice)? != delegate {
        return Err(MISSING);
    }
    let fork = span
        .branch_metadata
        .iter()
        .find(|f| f.shared_ancestor == choice.node_key)
        .ok_or(MISSING)?;
    let children: BTreeSet<_> = [a.node_key.as_str(), b.node_key.as_str()].into();
    if fork
        .child_branches
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != children
        || fork
            .included_children
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
            != children
    {
        return Err(MISSING);
    }
    // Follow the verified parent chain. Intermediate assistant records may include
    // internal/non-text material. Expose a measured ancestry gap, never their bodies.
    let mut prior = parent(invitation)?;
    let mut gaps = 0;
    while role(&prior.evidence_id)? == &Role::Assistant && gaps < 6 {
        prior = parent(prior)?;
        gaps += 1;
    }
    if role(&prior.evidence_id)? != &Role::User {
        return Err(MISSING);
    }
    let preceding = if mode == Projection::Compact {
        included.insert(prior.evidence_id.clone());
        Some(
            json!({"ancestor":index(prior),"descendant":index(invitation),"intermediate_nodes_withheld":gaps}),
        )
    } else {
        None
    };
    let mut blocks = vec![];
    for r in &h.records {
        if !included.contains(&r.evidence_id) {
            continue;
        }
        let m = r.historical_message.value().ok_or(MISSING)?;
        if m.content_type.value().map(String::as_str) != Some("text")
            || !matches!(m.role, Role::User | Role::Assistant)
            || matches!(m.attachments, Field::Unknown { .. })
            || m.attachments.value().is_some_and(|v| !v.is_empty())
        {
            return Err(MISSING);
        }
        let parts = m
            .content
            .value()
            .ok_or(MISSING)?
            .iter()
            .map(|b| match b {
                RenderedBlock::Text { text } => Ok(text),
                _ => Err(MISSING),
            })
            .collect::<Result<Vec<_>>>()?;
        if !parts.iter().any(|p| !p.is_empty()) {
            return Err(MISSING);
        }
        let mut block = json!({"ref":indices[r.evidence_id.as_str()],"block_id":r.block_id,"historical_role":m.role,"text_blocks":parts});
        if r.evidence_id == choice.evidence_id {
            if !matches!(m.create_time, Timestamp::UnixSeconds { .. }) {
                return Err(MISSING);
            }
            block["source_time"] = json!(m.create_time);
        }
        blocks.push(block);
    }
    let content = serde_json::to_string(&json!({"schema":POLICY,"historical_trust":h.historical_trust,
        "metadata_trust":h.metadata_trust,"ordering":span.ordering,"records":blocks,
        "preceding_context":preceding,"choice_parent":index(delegate),"choice":index(choice),
        "fork":{"shared_ancestor":index(choice),"children":[index(a),index(b)],
        "exclusivity":fork.exclusivity,"regeneration_or_edit":fork.regeneration_or_edit},
        "relations":relations,"omitted_f1_relations":h.omitted_relation_count,"confirmation_policy":h.confirmation_policy,"response_rules":h.response_rules,
        "omitted_bodies":compiled.context().coverage.selected_records - included.len(),
        "upstream_truncated":h.source_selection.truncated,"memory_scope":"partial_bounded_historical_evidence",
        "corpus_limitation":h.sufficiency.corpus_limitation})).map_err(|_| Error("INVALID_SCHEMA"))?;
    Ok(Projected { content, included })
}
