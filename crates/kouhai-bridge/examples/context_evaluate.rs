//! Real, read-only C1/C2 -> C3 evaluator. Stdout contains IDs/hashes/counts only.
//! Labels are external ground truth, never retrieval keys or compiler facts.
use kouhai_bridge::{compiler::*, evidence::*, retrieval::*, sha256};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path, time::Instant};
#[path = "support/context_integrity.rs"]
mod integrity;

fn inspect(b: &EvidenceBundle, c: &CompiledContext) -> Result<(), Box<dyn std::error::Error>> {
    if !c.token_budget.safe {
        assert!(c.messages.is_empty());
        return Ok(());
    }
    let payload: Value = serde_json::from_str(
        &c.messages
            .iter()
            .find(|m| m.trust == TrustLevel::RetrievedHistoricalEvidence)
            .unwrap()
            .content,
    )?;
    let records = payload["records"].as_array().unwrap();
    assert_eq!(records.len(), c.source_map.len());
    for map in &c.source_map {
        let original = b
            .records
            .iter()
            .find(|r| r.evidence_id == map.evidence_id)
            .unwrap();
        assert_eq!(original.message.canonical_id, map.canonical_id);
        assert_eq!(original.message.sources, map.sources);
        let record = records
            .iter()
            .find(|r| r["evidence_id"] == map.evidence_id)
            .unwrap();
        assert_eq!(
            record["historical_message"],
            integrity::projected_message(serde_json::to_value(&original.message.record.message)?)
        );
        assert_eq!(
            record["source_references"],
            serde_json::to_value(&map.sources)?
        );
    }
    for span in payload["spans"].as_array().unwrap() {
        let original = &b
            .selected_evidence
            .iter()
            .find(|r| r.span.span_id == span["span_id"].as_str().unwrap())
            .unwrap()
            .span;
        assert_eq!(span["nodes"], serde_json::to_value(&original.nodes)?);
        assert_eq!(
            span["relationship_edges"],
            serde_json::to_value(&original.relationship_edges)?
        );
        assert_eq!(
            span["branch_metadata"],
            serde_json::to_value(&original.branch_metadata)?
        );
    }
    for rel in payload["relations"].as_array().unwrap() {
        assert!(b
            .confirmation
            .as_ref()
            .unwrap()
            .relations
            .iter()
            .any(|r| serde_json::to_value(r).unwrap() == *rel));
        for id in [
            rel["relation"]["from_evidence"].as_str().unwrap(),
            rel["relation"]["to_evidence"].as_str().unwrap(),
        ] {
            assert!(c.source_map.iter().any(|s| s.evidence_id == id));
        }
    }
    assert!(c.token_budget.total_reserved <= c.model_profile.max_context_tokens);
    Ok(())
}
fn timing(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    json!({"sample_count":v.len(),"p50_ms":v[(v.len()-1)/2],"p95_ms":v[((v.len()-1) as f64*0.95).ceil() as usize],"conditions":"warm sealed-bundle compilation; excludes C1/C2 source replay; single process"})
}
fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        4,
        "read-only Core, frozen retrieval labels, evolution labels required"
    );
    let raw = std::fs::read(&args[2])?;
    let labels: Value = serde_json::from_slice(&raw)?;
    let evolution_raw = std::fs::read(&args[3])?;
    let evolution: Value = serde_json::from_slice(&evolution_raw)?;
    let reader = HistoryReader::open(Path::new(&args[1]))?;
    let p = EvidenceProcessor::new(&reader);
    let mut q = EvidenceQuery::new("小春，你还记得为什么自己叫小春吗？");
    q.retrieval.text = "朝倉 小春".into();
    q.retrieval.mode = QueryMode::LiteralPhrase;
    q.retrieval.limit = 40;
    q.intent = QueryIntent::HistoricalOrigin;
    let b = p.build_evidence_bundle(&q, &EvidenceOptions::default())?;
    let start = Instant::now();
    let verified = VerifiedEvidence::verify(&p, &b)?;
    let verification_ms = start.elapsed().as_secs_f64() * 1000.;
    let required: Vec<String> = labels["naming"]["context_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().into())
        .collect();
    assert_eq!(required.len(), 18);
    let mut request = CompileRequest::new(&q.query);
    request.required_canonical_ids = required.clone();
    request.bounded_evidence_question = true;
    request.required_relation_kinds = vec![
        "delegated_decision".into(),
        "positive_acknowledgment".into(),
    ];
    let compiled = compile(&verified, &request, &ModelProfile::synthetic(131072))?;
    let c = compiled.context();
    inspect(&b, c)?;
    // Whole optional expansions may be omitted. The frozen acceptance target
    // is all 18 required sources and their relation/branch chain, below.
    assert!(
        matches!(c.status, CompileStatus::Complete | CompileStatus::Partial),
        "naming_dispatchable_required"
    );
    assert_eq!(
        c.coverage.critical_spans_retained,
        c.coverage.critical_span_ids.len()
    );
    let ids: BTreeSet<_> = c
        .source_map
        .iter()
        .map(|s| s.canonical_id.as_str())
        .collect();
    assert!(required.iter().all(|id| ids.contains(id.as_str())));
    for source in &c.source_map {
        let gold = labels["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == source.canonical_id)
            .unwrap();
        assert!(source.sources.iter().all(|s| s.source_sha256
            == gold["source_sha256"].as_str().unwrap()
            && s.version_sha256 == gold["version_sha256"].as_str().unwrap()));
    }
    let relations = &b.confirmation.as_ref().unwrap().relations;
    let count = |kind| relations.iter().filter(|r| r.relation.kind == kind).count();
    assert_eq!(
        (
            count("delegated_decision"),
            count("positive_acknowledgment"),
            count("explicit_confirmation")
        ),
        (1, 2, 0)
    );
    let children = labels["naming"]["direct_children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    for child in children {
        let rel = relations
            .iter()
            .find(|r| r.source_message_id == child.as_str().unwrap())
            .unwrap();
        assert_eq!(
            rel.target_message_id,
            labels["naming"]["origin_id"].as_str().unwrap()
        );
        assert_eq!(rel.branch.verified_path.len(), 1);
        assert_eq!(
            rel.branch.verified_path[0].path_semantics,
            "alternative_branch"
        );
    }
    let mut latency = vec![];
    let mut budget_rows = vec![];
    for window in [8192, 32768, 131072] {
        let profile = ModelProfile::synthetic(window);
        let first = compile(&verified, &request, &profile)?;
        for _ in 0..7 {
            let t = Instant::now();
            let repeat = compile(&verified, &request, &profile)?;
            latency.push(t.elapsed().as_secs_f64() * 1000.);
            assert_eq!(first.context(), repeat.context());
        }
        inspect(&b, first.context())?;
        budget_rows.push(first.sanitized_preview(false));
    }
    let prepared = DryRunAdapter.prepare(&compiled)?;
    assert_eq!(
        prepared.wire_input.len() as u64,
        c.token_budget.input_tokens
    );
    assert!(!MockAdapter.respond(&compiled)?.model_called);
    // Real historical evolution labels bind exact source ranges and attribution.
    // Missing state transitions remain missing, rather than synthesized from prose.
    let mut eq = EvidenceQuery::new(evolution["query"].as_str().unwrap());
    eq.retrieval.mode = QueryMode::LiteralPhrase;
    eq.retrieval.limit = 40;
    eq.intent = QueryIntent::CurrentState;
    let eb = p.build_evidence_bundle(&eq, &EvidenceOptions::default())?;
    let ev = VerifiedEvidence::verify(&p, &eb)?;
    let mut er = CompileRequest::new(&eq.query);
    er.required_canonical_ids = evolution["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["canonical_id"].as_str().unwrap().into())
        .collect();
    er.bounded_evidence_question = true;
    let ec = compile(&ev, &er, &ModelProfile::synthetic(131072))?;
    inspect(&eb, ec.context())?;
    let mut stages = vec![];
    for row in evolution["rows"].as_array().unwrap() {
        let record = eb
            .records
            .iter()
            .find(|r| r.message.canonical_id == row["canonical_id"].as_str().unwrap())
            .ok_or("missing_evolution_source")?;
        let text = message_text(&record.message);
        let start = row["utf8_range"][0].as_u64().unwrap() as usize;
        let end = row["utf8_range"][1].as_u64().unwrap() as usize;
        assert_eq!(
            sha256(
                text.get(start..end)
                    .ok_or("evolution_range_invalid")?
                    .as_bytes()
            ),
            row["quote_sha256"].as_str().unwrap()
        );
        assert_eq!(
            serde_json::to_value(&record.message.record.message.value().unwrap().role)?,
            row["historical_role"]
        );
        let retained = ec
            .context()
            .source_map
            .iter()
            .any(|s| s.canonical_id == record.message.canonical_id);
        stages.push(json!({"label":row["label"],"canonical_id":record.message.canonical_id,"historical_role":row["historical_role"],"quote_sha256":row["quote_sha256"],"retained":retained}));
    }
    let evolution_retained = stages.iter().all(|row| row["retained"] == true);
    assert!(
        evolution_retained && ec.context().token_budget.safe,
        "required_evolution_sources_must_fit"
    );
    Ok(
        json!({"schema_version":"kouhai.c3-evaluation.v1","snapshot_digest":reader.snapshot_digest(),"retrieval_ground_truth_sha256":sha256(&raw),"evolution_ground_truth_sha256":sha256(&evolution_raw),
        "naming":{"status":"PASS","required_sources":18,"retained_required_sources":18,"branches":2,"delegated_decision":1,"positive_acknowledgment":2,"explicit_confirmation":0,"preview":compiled.sanitized_preview(true)},
        "evolution":{"status":if evolution["unestablished_states"].as_array().is_some_and(|s|s.is_empty()) {"PASS"}else{"PARTIAL"},"supported_stage_retention":"PASS","source_bound_labels":stages,"unestablished_states":evolution["unestablished_states"],"preview":ec.sanitized_preview(true)},
        "budget_profiles":budget_rows,"deterministic_repeats":21,"source_replay_ms":verification_ms,"compiler_latency":timing(latency),
        "trust_boundary_violations":0,"source_map_integrity":"PASS","branch_integrity":"PASS","confirmation_preservation":"PASS","external_model_called":false,"answer_accuracy":"NOT_EVALUATED_NO_LLM"}),
    )
}
fn main() {
    std::panic::set_hook(Box::new(|info| {
        if let Some(location) = info.location() {
            eprintln!(
                "context_evaluation_assertion_failed_at_line_{}",
                location.line()
            );
        }
    }));
    match run() {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(_) => {
            eprintln!("context_evaluation_failed_no_private_error_echo");
            std::process::exit(1)
        }
    }
}
