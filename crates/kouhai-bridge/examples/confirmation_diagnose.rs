//! F1-A: observe the legacy rules without changing policy or any bundle field.
use kouhai_bridge::{evidence::*, retrieval::*};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(args.len(), 3, "read-only Core and frozen labels required");
    let labels: Value = serde_json::from_slice(&std::fs::read(&args[2])?)?;
    let reader = HistoryReader::open(Path::new(&args[1])).map_err(|e| e.0)?;
    let p = EvidenceProcessor::new(&reader);
    let mut q = EvidenceQuery::new("朝倉小春为什么叫这个名字？");
    q.intent = QueryIntent::HistoricalOrigin;
    q.retrieval.text = "朝倉 小春".into();
    q.retrieval.mode = QueryMode::LiteralPhrase;
    q.retrieval.limit = 40;
    let mut runs = vec![];
    for mode in ["rust_default", "original_c2", "r1_opt_in"] {
        let o = match mode {
            "original_c2" => EvidenceOptions::original_c2(),
            "r1_opt_in" => EvidenceOptions::r1(),
            _ => EvidenceOptions::default(),
        };
        let bundle = p.build_evidence_bundle(&q, &o).map_err(|e| e.0)?;
        let (repeated, trace) = p
            .build_evidence_bundle_with_trace(&q, &o, TraceOptions::default())
            .map_err(|e| e.0)?;
        assert_eq!(bundle, repeated);
        p.validate_bundle(&bundle).map_err(|e| e.0)?;
        let mut rows = vec![];
        let mut seen = BTreeSet::new();
        for ranked in &bundle.selected_evidence {
            let s = &ranked.span;
            for response in s
                .messages
                .iter()
                .filter(|m| m.role == kouhai_bridge::canonical::Role::User)
            {
                if !seen.insert(response.evidence_id.clone()) {
                    continue;
                }
                let edge = s
                    .relationship_edges
                    .iter()
                    .find(|e| e.child == response.node_key);
                let target = edge.and_then(|e| s.messages.iter().find(|m| m.node_key == e.parent));
                let emitted: Vec<_> = s
                    .derived_relations
                    .iter()
                    .filter(|r| r.from_evidence == response.evidence_id)
                    .collect();
                rows.push(json!({
                    "response_id":response.canonical_id,"source_evidence_id":response.evidence_id,
                    "source_branch_digest":kouhai_bridge::sha256(response.node_key.as_bytes()),
                    "source_references":response.source_references,
                    "candidate_target_ids":target.map(|m|vec![&m.canonical_id]).unwrap_or_default(),
                    "target_branch_digest":target.map(|m|kouhai_bridge::sha256(m.node_key.as_bytes())),
                    "graph_relationship":edge.map(|e|&e.kind),"path_semantics":edge.map(|e|&e.path_semantics),
                    "classification":emitted.first().map(|r|r.kind.as_str()).unwrap_or("unresolved"),
                    "rule_id":"verbatim_direct_parent_speech_act_v1",
                    "classification_reason":if emitted.is_empty(){"no_matching_rule"}else{"verbatim_parent_match"},
                    "resolved_target_id":if emitted.is_empty(){None}else{target.map(|m|&m.canonical_id)},
                    "target_resolution":if emitted.is_empty(){"not_attempted_no_matching_rule"}else{"verified_direct_parent"},
                    "branch_validation":if edge.is_some(){"direct_parent_available_no_cross_branch_binding"}else{"unresolved_target"},
                    "emission":if emitted.is_empty(){"unresolved"}else{"relation_emitted"},
                    "relations":emitted,
                    "natural_response_policy":o.confirmation_policy.as_deref().unwrap_or("not_enabled")
                }));
            }
        }
        runs.push(json!({"mode":mode,"options":o,"bundle_digest":bundle.content_digest,"trace_noninvasive":trace.bundle_digest==bundle.content_digest,"required_context_retained":labels["naming"]["context_ids"].as_array().unwrap().iter().filter(|id|bundle.records.iter().any(|r|Some(r.message.canonical_id.as_str())==id.as_str())).count(),"legacy_span_responses":rows,"confirmation_trace":p.confirmation_trace(&bundle).map_err(|e|e.0)?}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"snapshot_digest":reader.snapshot_digest(),"naming_labels":labels["naming"],"runs":runs,"contains_message_text":false})
        )?
    );
    Ok(())
}
