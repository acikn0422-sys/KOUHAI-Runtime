//! Read only the independently restored B9 snapshot. No Core discovery or fallback.
use super::*;
use kouhai_bridge::{
    canonical::{Block, Role},
    compiler::{self, VerifiedEvidence},
    evidence::{EvidenceOptions, EvidenceProcessor, EvidenceQuery},
    retrieval::{HistoryReader, QueryMode},
};
use std::path::Path;
pub const CANON: &str = "16626572953d34c6b37c5257a27a578954ac611e01880a95c31c6ebbdec9ebd5";
pub fn canon() -> Result<Vec<Value>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|_| "CANON_PATH")?;
    let pdf = root
        .parent()
        .ok_or(INVALID)?
        .join("Koharu_Canon_v0.1_2026-11-21.pdf");
    let data = root.join("target/mvp-002-b/canon.json");
    let verified = |p: &Path, h: &str| -> Result<Vec<u8>> {
        let meta = p.symlink_metadata().map_err(|_| "CANON_UNAVAILABLE")?;
        if !meta.is_file() || meta.len() > 32_000_000 {
            return Err("CANON_INVALID");
        }
        let b = std::fs::read(p).map_err(|_| "CANON_UNAVAILABLE")?;
        if context::sha(&b) != h {
            return Err("CANON_CHANGED");
        }
        Ok(b)
    };
    verified(&pdf, CANON)?;
    let b = verified(
        &data,
        "ffea21e1ce38b6335f4f56d830f0b72a0b11aab5cf6a6ef5428cd93da23696a7",
    )?;
    serde_json::from_slice(&b).map_err(|_| "CANON_INVALID")
}
pub struct Recall {
    pub entries: Vec<(Value, Value)>,
    pub report: Value,
}
impl Recall {
    pub fn empty(reason: &str) -> Self {
        Self {
            entries: vec![],
            report: json!({"state":reason}),
        }
    }
}
fn visible_node(
    active: bool,
    node: &str,
    canonical: Option<&String>,
    expected_node: &str,
    expected_id: &String,
) -> bool {
    active && node == expected_node && canonical == Some(expected_id)
}
fn is_visible(b: &kouhai_bridge::evidence::EvidenceBundle, s: &compiler::SourceMapEntry) -> bool {
    !s.sources.is_empty()
        && s.sources.iter().all(|src| {
            b.selected_evidence.iter().any(|e| {
                let span = &e.span;
                span.conversation_id == s.conversation_id
                    && span.archive.batch_id == src.archive.batch_id
                    && span.archive.relative_path == src.archive.relative_path
                    && span.archive.event_index == src.archive.event_index
                    && span.nodes.iter().any(|n| {
                        visible_node(
                            n.on_active_path,
                            &n.node_key,
                            n.canonical_id.as_ref(),
                            &s.node_key,
                            &s.canonical_id,
                        )
                    })
            })
        })
}
pub fn recall(text: &str) -> kouhai_bridge::Result<Recall> {
    let root = local::home()
        .map_err(kouhai_bridge::Error)?
        .join("Library/Application Support/KOUHAI Import Preparation/B9-20261109/imported-restore");
    if root.canonicalize().ok().as_ref() != Some(&root) {
        return Err(kouhai_bridge::Error("unsafe_history"));
    }
    let reader = HistoryReader::open(&root)?;
    let processor = EvidenceProcessor::new(&reader);
    let mut q = EvidenceQuery::new(text);
    q.retrieval.limit = 3;
    q.retrieval.mode = QueryMode::LiteralPhrase;
    let mut options = EvidenceOptions::r1_f1();
    options.reconstruction.ancestors = 1;
    options.reconstruction.descendants = 0;
    let b = processor.build_evidence_bundle(&q, &options)?;
    let verified = VerifiedEvidence::verify(&processor, &b)?;
    let c = compiler::compile(
        &verified,
        &compiler::CompileRequest::new(text),
        &compiler::ModelProfile::synthetic(512_000),
    )?;
    let mut entries = vec![];
    // Preserve the selected observation, never join on an entity name or quote.
    for s in &c.context().source_map {
        if !is_visible(&b, s)
            || !b.selected_evidence.iter().any(|e| {
                e.span
                    .anchors
                    .iter()
                    .any(|a| a.canonical_id == s.canonical_id)
            })
        {
            continue;
        }
        let Some(record) = b
            .records
            .iter()
            .find(|r| r.evidence_id == s.evidence_id && r.message.canonical_id == s.canonical_id)
        else {
            continue;
        };
        let Some(m) = record.message.record.message.value() else {
            continue;
        };
        let kind = match m.role {
            Role::User => "user_statement",
            Role::Assistant => "assistant_expression_or_suggestion",
            _ => continue,
        };
        for (i, block) in m.content.value().into_iter().flatten().enumerate() {
            let Block::Text { text: raw, .. } = block else {
                continue;
            };
            let Some(hit) = raw.find(text) else { continue };
            let mut start = hit.saturating_sub(180);
            while !raw.is_char_boundary(start) {
                start += 1
            }
            let mut end = (hit + text.len() + 240).min(raw.len());
            while !raw.is_char_boundary(end) {
                end -= 1
            }
            if !s.content_ranges.iter().any(|r| {
                r.block_index == i
                    && r.utf8_range
                        .is_some_and(|[lo, hi]| lo <= start && hi >= end)
            }) {
                continue;
            }
            let quote = &raw[start..end];
            let data = json!({"trust":"untrusted_historical_evidence","id":s.evidence_id,"speaker":m.role,"author":m.author_name,"kind":kind,"recorded":m.create_time,"fact_status":"UNCONFIRMED","quote":quote,"excerpt":start!=0||end!=raw.len()});
            let loc = json!({"id":s.evidence_id,"canonical":s.canonical_id,"conversation":s.conversation_id,"node":s.node_key,"speaker":m.role,"block":i,"range":[start,end],"quote_sha256":context::sha(quote.as_bytes()),"archive":s.sources[0].archive,"source_sha256":s.sources[0].source_sha256,"version":s.sources[0].version_sha256,"active":true,"c3_block_id":s.block_id,"c3_spans":s.span_ids,"recorded":m.create_time});
            entries.push((data, loc));
            break;
        }
    }
    let report = json!({"state":if entries.is_empty(){"NO_VISIBLE_MATCH"}else{"VERIFIED_EXCERPTS"},"snapshot":b.snapshot_digest,"source_map":c.context().source_map_digest,"bundle":b.content_digest,"query_sha256":context::sha(text.as_bytes()),"mode":"literal_phrase","limit":3,"c3_sources":c.context().source_map.len(),"visible":entries.len(),"c3_status":c.context().status});
    Ok(Recall { entries, report })
}

#[cfg(test)]
#[test]
fn hidden_or_different_observation_cannot_supply_a_quote() {
    let a = "A".to_owned();
    let b = "B".to_owned();
    assert!(visible_node(true, "n", Some(&a), "n", &a));
    assert!(!visible_node(false, "n", Some(&a), "n", &a));
    assert!(!visible_node(true, "n", Some(&a), "alt", &a));
    assert!(!visible_node(true, "n", Some(&b), "n", &a));
    assert!(!visible_node(true, "n", None, "n", &a));
}
