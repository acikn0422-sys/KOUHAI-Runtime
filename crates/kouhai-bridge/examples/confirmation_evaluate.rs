//! Source-bound, body-free evaluation. Labels never enter the runtime resolver.
use kouhai_bridge::{evidence::*, retrieval::*, sha256};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        4,
        "read-only Core, frozen retrieval labels, adjudicated semantics required"
    );
    let labels: Value = serde_json::from_slice(&std::fs::read(&args[2])?)?;
    let semantic_bytes = std::fs::read(&args[3])?;
    let semantics: Value = serde_json::from_slice(&semantic_bytes)?;
    let reader = HistoryReader::open(Path::new(&args[1])).map_err(|e| e.0)?;
    let p = EvidenceProcessor::new(&reader);
    let mut q = EvidenceQuery::new("朝倉小春为什么叫这个名字？");
    q.retrieval.text = "朝倉 小春".into();
    q.retrieval.mode = QueryMode::LiteralPhrase;
    q.retrieval.limit = 40;
    q.intent = QueryIntent::HistoricalOrigin;
    let source: BTreeMap<_, _> = labels["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_str().unwrap(), r))
        .collect();
    // Source roles/parents, not an assumed alternating conversation, identify
    // the question. The frozen source labels include intermediate assistant nodes.
    let origin = source[labels["naming"]["origin_id"].as_str().unwrap()];
    let by_node: BTreeMap<_, _> = source
        .values()
        .filter(|r| r["conversation_id"] == origin["conversation_id"])
        .map(|r| (r["node_key"].as_str().unwrap(), *r))
        .collect();
    let delegation = by_node[origin["parent"].as_str().unwrap()];
    if delegation["role"] != "user" {
        return Err("delegation_source_role_mismatch".into());
    }
    let mut question = by_node[delegation["parent"].as_str().unwrap()];
    let mut intermediate = vec![];
    for _ in 0..6 {
        if question["role"] == "user" {
            break;
        }
        intermediate.push(question["id"].clone());
        question = by_node
            .get(
                question["parent"]
                    .as_str()
                    .ok_or("question_parent_unavailable")?,
            )
            .copied()
            .ok_or("question_parent_unavailable")?;
    }
    if question["role"] != "user" {
        return Err("question_source_role_mismatch".into());
    }
    let mut runs = vec![];
    let mut r1 = None;
    for (mode, o) in [
        ("c2", EvidenceOptions::original_c2()),
        ("r1", EvidenceOptions::r1()),
        ("r1-f1", EvidenceOptions::r1_f1()),
        ("default", EvidenceOptions::default()),
    ] {
        let (b, retrieval_trace) = p
            .build_evidence_bundle_with_trace(&q, &o, TraceOptions::default())
            .map_err(|e| e.0)?;
        if b != p.build_evidence_bundle(&q, &o).map_err(|e| e.0)? {
            return Err("nondeterministic_bundle".into());
        }
        let report = p.confirmation_trace(&b).map_err(|e| e.0)?;
        assert_eq!(report, p.confirmation_trace(&b).map_err(|e| e.0)?);
        assert_eq!(retrieval_trace.bundle_digest, b.content_digest);
        if mode == "r1" {
            r1 = Some(b.clone());
        }
        if mode == "r1-f1" {
            let baseline = r1.as_ref().unwrap();
            if baseline.selected_evidence != b.selected_evidence || baseline.records != b.records {
                return Err("confirmation_changed_retrieval".into());
            }
            assert_eq!(baseline.budget, b.budget);
            assert_eq!(baseline.selection_report, b.selection_report);
            assert_eq!(b.confirmation.as_ref(), Some(&report));
        }
        let mut provenance = vec![];
        for id in labels["naming"]["context_ids"].as_array().unwrap() {
            let id = id.as_str().unwrap();
            let record = b
                .records
                .iter()
                .find(|r| r.message.canonical_id == id)
                .ok_or("missing_required_context")?;
            let gold = source[id];
            let m = &record.message;
            assert_eq!(
                Some(m.record.mapping_key.as_str()),
                gold["node_key"].as_str()
            );
            assert_eq!(
                m.record.parent.value().map(String::as_str),
                gold["parent"].as_str()
            );
            assert_eq!(
                serde_json::to_value(&m.record.message.value().unwrap().role)?,
                gold["role"]
            );
            assert!(m
                .sources
                .iter()
                .all(|s| s.resolution == "verified_local_source"
                    && s.source_sha256 == gold["source_sha256"].as_str().unwrap()
                    && s.version_sha256 == gold["version_sha256"].as_str().unwrap()));
            provenance.push(json!({"canonical_id":id,"evidence_id":record.evidence_id,"source_sha256":gold["source_sha256"],"version_sha256":gold["version_sha256"],"text_sha256":sha256(message_text(m).as_bytes()),"source_time":m.record.message.value().unwrap().create_time}));
        }
        let mut evaluated = vec![];
        let mut annotation_errors = vec![];
        for gold in semantics["rows"].as_array().unwrap() {
            let source_row = source[gold["id"].as_str().unwrap()];
            if source_row["role"] != "user" {
                // Preserve the erroneous event-role annotation as evidence, not
                // a graded user response. Its no-relation expectation still holds.
                if gold["expected_type"] != "unresolved"
                    || !gold["expected_target"].is_null()
                    || report
                        .decisions
                        .iter()
                        .any(|d| Some(d.response_canonical_id.as_str()) == gold["id"].as_str())
                    || report
                        .relations
                        .iter()
                        .any(|r| Some(r.source_message_id.as_str()) == gold["id"].as_str())
                {
                    return Err("non_user_response_promoted".into());
                }
                annotation_errors.push(json!({"initial_annotation":gold,"source_role":source_row["role"],"diagnostic":"initial_event_role_annotation_is_not_a_user_question","graded_as_user_response":false,"no_relation_verified":true}));
                continue;
            }
            let d = report
                .decisions
                .iter()
                .find(|d| Some(d.response_canonical_id.as_str()) == gold["id"].as_str())
                .ok_or("missing_response_trace")?;
            let rel = report
                .relations
                .iter()
                .find(|r| r.source_message_id == d.response_canonical_id);
            let passes = serde_json::to_value(d.classification.response_type)?
                == gold["expected_type"]
                && d.resolved_target_id.as_deref() == gold["expected_target"].as_str();
            if mode == "r1-f1" {
                assert!(passes, "naming_source_label_mismatch");
            }
            evaluated.push(json!({"event_role":gold["event_role"],"source_id":gold["id"],"expected_type":gold["expected_type"],"expected_target":gold["expected_target"],"decision":d,"relation":rel,"matches_adjudication":passes}));
        }
        let actual_question = report
            .decisions
            .iter()
            .find(|d| Some(d.response_canonical_id.as_str()) == question["id"].as_str())
            .ok_or("verified_source_question_missing")?;
        if actual_question.classification.response_type != ResponseType::Unresolved
            || actual_question.resolved_target_id.is_some()
        {
            return Err("question_wrongly_promoted_to_acceptance".into());
        }
        // Two source children remain distinct; no relationship between them is invented.
        let children = labels["naming"]["direct_children"].as_array().unwrap();
        let replies: Vec<_> = report
            .decisions
            .iter()
            .filter(|d| {
                children
                    .iter()
                    .any(|id| id.as_str() == Some(d.response_canonical_id.as_str()))
            })
            .collect();
        assert_eq!(replies.len(), children.len());
        for d in &replies {
            if d.emission_status == "emitted" {
                assert_eq!(
                    d.resolved_target_id.as_deref(),
                    labels["naming"]["origin_id"].as_str()
                );
                assert_eq!(d.branch.verified_path.len(), 1);
                assert_eq!(
                    d.branch.verified_path[0].path_semantics,
                    "alternative_branch"
                );
            }
        }
        runs.push(json!({"mode":mode,"options":o,"bundle_digest":b.content_digest,"required_context_retained":provenance.len(),"source_question":{"id":question["id"],"role":question["role"],"intermediate_assistant_ids":intermediate,"decision":actual_question},"initial_annotation_errors":annotation_errors,"labeled_responses":evaluated,"all_decisions":report.decisions,"all_relations":report.relations,"provenance":provenance,"instruction_authority":b.security.instruction_authority,"model_context_authorization":b.security.model_context_authorization,"deterministic_repeat":true,"trace_noninvasive":true}));
    }
    Ok(
        json!({"status":"PASS","snapshot_digest":reader.snapshot_digest(),"semantic_labels_sha256":sha256(&semantic_bytes),"contains_message_text":false,"runs":runs}),
    )
}
fn main() {
    match run() {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(error) => {
            eprintln!("{}", json!({"error":error.to_string()}));
            std::process::exit(1);
        }
    }
}
