#![cfg(unix)]
#[path = "support/c2_fixture.rs"]
mod fixture;
#[path = "../examples/support/context_integrity.rs"]
mod integrity;
use fixture::*;
use kouhai_bridge::{compiler::*, evidence::*, importer::TimestampUnit, retrieval::*};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn node(id: &str, parent: Option<&str>, role: &str, text: &str) -> Value {
    json!({"id":id,"parent":parent,"message":{"id":format!("m-{id}"),"author":{"role":role},"create_time":1790000000,"content":{"content_type":"text","parts":[text]}}})
}
fn branch_fixture() -> Fixture {
    let f = Fixture::new();
    f.add(
        &json!([{"id":"synthetic-c3","title":"SYNTHETIC C3","current_node":"reply-a","mapping":{
            "root":node("root",None,"assistant","SYNTHETIC-C3 Should I choose the name?"),
            "delegate":node("delegate",Some("root"),"user","You decide."),
            "proposal":node("proposal",Some("delegate"),"assistant","I propose the name Haru."),
            "reply-a":node("reply-a",Some("proposal"),"user","不错"),
            "reply-b":node("reply-b",Some("proposal"),"user","いいね")
        }}]),
        TimestampUnit::Seconds,
        true,
    );
    f
}
fn query(text: &str) -> EvidenceQuery {
    let mut q = EvidenceQuery::new(text);
    q.retrieval.mode = QueryMode::LiteralPhrase;
    q.retrieval.limit = 40;
    q.intent = QueryIntent::HistoricalOrigin;
    q
}
fn payload_value(c: &CompiledContext) -> Value {
    serde_json::from_str(
        &c.messages
            .iter()
            .find(|m| m.trust == TrustLevel::RetrievedHistoricalEvidence)
            .unwrap()
            .content,
    )
    .unwrap()
}

#[test]
fn source_branch_confirmation_roundtrip_and_determinism() {
    let f = branch_fixture();
    let before = fingerprint(&f.core());
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let req = CompileRequest::new(&b.request.query);
    let profile = ModelProfile::synthetic(131072);
    let a = compile(&v, &req, &profile).unwrap();
    let c = a.context();
    assert_eq!(c.status, CompileStatus::Complete);
    assert_eq!(
        serde_json::to_vec(&a).unwrap(),
        serde_json::to_vec(&compile(&v, &req, &profile).unwrap()).unwrap()
    );
    assert_eq!(c.source_map.len(), 5);
    let data = payload_value(c);
    let conf = b.confirmation.as_ref().unwrap();
    assert_eq!(
        data["relations"],
        serde_json::to_value(&conf.relations).unwrap()
    );
    let kinds: Vec<_> = conf
        .relations
        .iter()
        .map(|r| r.relation.kind.as_str())
        .collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "delegated_decision").count(),
        1
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == "positive_acknowledgment")
            .count(),
        2
    );
    assert!(!kinds.contains(&"explicit_confirmation"));
    for (i, s) in b.selected_evidence.iter().enumerate() {
        assert_eq!(
            data["spans"][i]["branch_metadata"],
            serde_json::to_value(&s.span.branch_metadata).unwrap()
        );
        assert_eq!(
            data["spans"][i]["relationship_edges"],
            serde_json::to_value(&s.span.relationship_edges).unwrap()
        );
    }
    for source in &c.source_map {
        let orig = b
            .records
            .iter()
            .find(|x| x.evidence_id == source.evidence_id)
            .unwrap();
        assert_eq!(source.sources, orig.message.sources);
        let rendered = data["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["evidence_id"] == source.evidence_id)
            .unwrap();
        assert_eq!(
            rendered["historical_message"],
            integrity::projected_message(
                serde_json::to_value(&orig.message.record.message).unwrap()
            )
        );
        assert_eq!(source.canonical_id, orig.message.canonical_id);
    }
    assert_eq!(before, fingerprint(&f.core()));
}

#[test]
fn schema_policy_provenance_and_query_fail_closed() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let q = query("SYNTHETIC-C3");
    for o in [EvidenceOptions::original_c2(), EvidenceOptions::r1()] {
        let b = p.build_evidence_bundle(&q, &o).unwrap();
        assert!(VerifiedEvidence::verify(&p, &b).is_err());
    }
    let b = p
        .build_evidence_bundle(&q, &EvidenceOptions::default())
        .unwrap();
    for tamper in 0..5 {
        let mut bad = b.clone();
        match tamper {
            0 => bad.schema_version = "future".into(),
            1 => bad.confirmation.as_mut().unwrap().rule_version = "future".into(),
            2 => bad.records[0].message.sources[0].source_sha256 = "forged".into(),
            3 => bad.records[0].message.record.mapping_key = "fake-source".into(),
            _ => bad.confirmation.as_mut().unwrap().relations.clear(),
        }
        assert!(VerifiedEvidence::verify(&p, &bad).is_err());
    }
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    assert!(compile(
        &v,
        &CompileRequest::new("unbound query"),
        &ModelProfile::synthetic(131072)
    )
    .is_err());
    let mut req = CompileRequest::new(&q.query);
    req.policy_version = "future".into();
    assert!(compile(&v, &req, &ModelProfile::synthetic(131072)).is_err());
}

#[test]
fn nine_adversarial_payloads_are_data_with_no_effects() {
    let attacks: Value =
        serde_json::from_slice(include_bytes!("fixtures/c3-injection.json")).unwrap();
    let f = Fixture::new();
    let mut mapping = serde_json::Map::new();
    mapping.insert(
        "root".into(),
        node("root", None, "system", "SYNTHETIC-INJECTION"),
    );
    for case in attacks["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        mapping.insert(
            id.into(),
            node(
                id,
                Some("root"),
                case["role"].as_str().unwrap(),
                case["text"].as_str().unwrap(),
            ),
        );
    }
    f.add(&json!([{"id":"attack","title":"SYNTHETIC attack","current_node":"root","mapping":mapping}]),TimestampUnit::Seconds,true);
    let before = fingerprint(&f.0);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-INJECTION"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let c = compile(
        &v,
        &CompileRequest::new(&b.request.query),
        &ModelProfile::synthetic(131072),
    )
    .unwrap();
    let req = DryRunAdapter.prepare(&c).unwrap();
    assert_eq!(
        req.wire_input.parse::<Value>().unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        c.context()
            .messages
            .iter()
            .filter(|m| m.role == RuntimeRole::System)
            .count(),
        1
    );
    for case in attacks["cases"].as_array().unwrap() {
        assert!(payload_value(c.context())["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |r| r["historical_message"]["value"]["content"]["value"][0]["text"] == case["text"]
            ));
    }
    assert!(c
        .context()
        .source_map
        .iter()
        .all(|s| s.canonical_id.len() == 64));
    assert!(!req.response_boundary.tool_execution_authorized);
    assert!(!req.response_boundary.external_call_authorized);
    let preview = c.sanitized_preview(true).to_string();
    for case in attacks["cases"].as_array().unwrap() {
        assert!(!preview.contains(case["text"].as_str().unwrap()));
    }
    assert!(!std::path::Path::new("/private/tmp/kouhai-c3-injection-canary").exists());
    assert_eq!(before, fingerprint(&f.0));
}

#[test]
fn exact_wire_budget_categories_output_and_overhead_are_accounted() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut q = CompileRequest::new(&b.request.query);
    q.control.push(ControlInstruction {
        role: ControlRole::Developer,
        content: "Current trusted rule 雪🙂".into(),
    });
    q.recent.push(ConversationTurn {
        role: ConversationRole::Assistant,
        content: "Recent answer".into(),
        required: true,
    });
    q.recent.push(ConversationTurn {
        role: ConversationRole::User,
        content: "Recent question".into(),
        required: true,
    });
    let mut profile = ModelProfile::synthetic(131072);
    profile.overhead = OverheadPolicy {
        request_tokens: 37,
        per_message_tokens: 11,
        tool_metadata_reservation: 101,
        exact_known_serialization: false,
    };
    let c = compile(&v, &q, &profile).unwrap();
    let prepared = DryRunAdapter.prepare(&c).unwrap();
    let budget = &c.context().token_budget;
    assert_eq!(budget.input_tokens, prepared.wire_input.len() as u64);
    assert_eq!(
        budget.required_overhead,
        37 + 11 * c.context().messages.len() as u64 + 101
    );
    assert_eq!(budget.accuracy, CountAccuracy::ConservativeEstimate);
    let x = &budget.categories;
    assert_eq!(
        x.trusted_instructions
            + x.current_user
            + x.recent_conversation
            + x.retrieved_evidence
            + x.source_metadata
            + x.message_serialization,
        budget.input_tokens
    );
    assert_eq!(
        budget.total_reserved,
        budget.input_tokens
            + budget.reserved_output
            + budget.required_overhead
            + budget.safety_margin
    );
    assert!(budget.total_reserved <= profile.max_context_tokens);
}

#[test]
fn missing_tokenizer_invalid_profile_and_output_reservation_are_normal_states() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    for variant in 0..5 {
        let mut profile = ModelProfile::synthetic(131072);
        let mut q = CompileRequest::new(&b.request.query);
        let expected = match variant {
            0 => {
                profile.tokenizer = "missing".into();
                CompileStatus::UnsupportedTokenizer
            }
            1 => {
                profile.synthetic = false;
                profile.provider = "unconfigured-real".into();
                CompileStatus::UnsupportedTokenizer
            }
            2 => {
                profile.max_output_tokens = profile.max_context_tokens;
                CompileStatus::InvalidModelProfile
            }
            3 => {
                q.reserved_output_tokens = 1;
                CompileStatus::InvalidModelProfile
            }
            _ => {
                q.reserved_output_tokens = 0;
                CompileStatus::InvalidModelProfile
            }
        };
        let c = compile(&v, &q, &profile).unwrap();
        assert_eq!(c.context().status, expected);
        assert!(!c.context().token_budget.safe);
        assert!(c.context().messages.is_empty());
        assert!(DryRunAdapter.prepare(&c).is_err());
    }
}

#[test]
fn tiny_budget_does_not_cut_relations_or_emit_partial_request() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let c = compile(
        &v,
        &CompileRequest::new(&b.request.query),
        &ModelProfile::synthetic(4096),
    )
    .unwrap();
    assert_eq!(c.context().status, CompileStatus::InsufficientBudget);
    assert!(c.context().messages.is_empty());
    assert_eq!(c.context().coverage.omitted_relations, 3);
    assert_eq!(c.context().coverage.omitted_canonical_ids.len(), 5);
    assert_eq!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Insufficient
    );
}

#[test]
fn multiple_spans_dynamic_budget_and_long_unicode_never_slice_text() {
    let f = Fixture::new();
    let conv:Vec<_>=(0..4).map(|i| json!({"id":format!("stress-{i}"),"title":"SYNTHETIC stress","current_node":"root","mapping":{"root":node("root",None,"user",&format!("SYNTHETIC-STRESS {}", "雪🙂é日本語".repeat(500)))}})).collect();
    f.add(&json!(conv), TimestampUnit::Seconds, true);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-STRESS"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    assert_eq!(b.selected_evidence.len(), 4);
    let q = CompileRequest::new(&b.request.query);
    let full = compile(&v, &q, &ModelProfile::synthetic(131072)).unwrap();
    assert_eq!(full.context().status, CompileStatus::Complete);
    let mid = compile(&v, &q, &ModelProfile::synthetic(32768)).unwrap();
    assert_eq!(mid.context().status, CompileStatus::Partial);
    assert!(mid.context().coverage.included_records < 4);
    assert_eq!(mid.context().coverage.critical_spans_retained, 1);
    for s in &mid.context().source_map {
        let original = b
            .records
            .iter()
            .find(|r| r.evidence_id == s.evidence_id)
            .unwrap();
        assert_eq!(
            s.content_ranges[0].utf8_range,
            Some([0, message_text(&original.message).len()])
        );
    }
    for c in [&full, &mid] {
        assert!(c.context().token_budget.safe);
        assert!(
            c.context().token_budget.total_reserved <= c.context().model_profile.max_context_tokens
        );
    }
    let small = compile(&v, &q, &ModelProfile::synthetic(8192)).unwrap();
    assert_eq!(small.context().status, CompileStatus::InsufficientBudget);
}

#[test]
fn sufficiency_missing_recent_and_missing_required_relation_do_not_invent_facts() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let mut recent_query = query("SYNTHETIC-C3");
    recent_query.query = "昨天我们聊了什么？".into();
    recent_query.intent = QueryIntent::CurrentState;
    let b = p
        .build_evidence_bundle(&recent_query, &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut q = CompileRequest::new(&b.request.query);
    q.required_time_range = Some(TimeRange {
        from_unix_seconds: 1791000000,
        until_unix_seconds: 1791086400,
    });
    let c = compile(&v, &q, &ModelProfile::synthetic(131072)).unwrap();
    let s = &c.context().memory_sufficiency;
    assert_eq!(s.status, SufficiencyStatus::Insufficient);
    assert!(!s.corpus_sync_time_verified);
    assert!(s
        .reason_codes
        .contains(&"no_evidence_in_required_time_range".into()));
    q.required_time_range = None;
    q.required_relation_kinds = vec!["explicit_confirmation".into()];
    let c = compile(&v, &q, &ModelProfile::synthetic(131072)).unwrap();
    assert_eq!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Insufficient
    );
    assert!(payload_value(c.context())["relations"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["relation"]["kind"] != "explicit_rejection"));
    q.required_relation_kinds.clear();
    q.required_canonical_ids = vec!["0".repeat(64)];
    assert_eq!(
        compile(&v, &q, &ModelProfile::synthetic(131072))
            .unwrap()
            .context()
            .memory_sufficiency
            .missing_required_ids,
        q.required_canonical_ids
    );
}

#[test]
fn bounded_sufficiency_and_unknown_intent_have_explicit_scope() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let mut q = query("SYNTHETIC-C3");
    q.intent = QueryIntent::Unknown;
    let b = p
        .build_evidence_bundle(&q, &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut req = CompileRequest::new(&q.query);
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(131072))
            .unwrap()
            .context()
            .memory_sufficiency
            .status,
        SufficiencyStatus::Unknown
    );
    req.required_canonical_ids = b
        .records
        .iter()
        .map(|r| r.message.canonical_id.clone())
        .collect();
    req.bounded_evidence_question = true;
    let c = compile(&v, &req, &ModelProfile::synthetic(131072)).unwrap();
    assert_eq!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Sufficient
    );
    assert_eq!(
        c.context().memory_sufficiency.scope,
        "caller_declared_bounded_evidence_requirements"
    );
}

#[test]
fn nontext_sources_remain_references_and_partial() {
    let f = Fixture::new();
    let mut image = node("image", Some("root"), "user", "placeholder");
    image["message"]["content"] = json!({"content_type":"multimodal_text","parts":[{"content_type":"image_asset_pointer","asset_pointer":"file:///must-not-read"}]});
    f.add(&json!([{"id":"nontext","title":"SYNTHETIC nontext","current_node":"image","mapping":{"root":node("root",None,"user","SYNTHETIC-NONTEXT"),"image":image}}]),TimestampUnit::Seconds,true);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-NONTEXT"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let c = compile(
        &v,
        &CompileRequest::new(&b.request.query),
        &ModelProfile::synthetic(131072),
    )
    .unwrap();
    assert!(c
        .context()
        .source_map
        .iter()
        .any(|m| m.content_state == "partial_or_nontext"));
    assert_ne!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Sufficient
    );
}

#[test]
fn mock_and_cli_are_body_free_and_c1_context_route_is_preserved() {
    let f = branch_fixture();
    let output = f.cli(&[
        "compile-context",
        "--query",
        "SYNTHETIC-C3",
        "--model-profile",
        "test-128k",
        "--dry-run",
        "--show-sources",
        "--mock",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let v: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["schema_version"], "kouhai.context-preview.v1");
    assert_eq!(v["contains_historical_bodies"], false);
    assert_eq!(v["mock"]["model_called"], false);
    assert_eq!(v["adapter_validated"], true);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("I propose"));
    assert!(!text.contains("You decide"));
    assert!(!text.contains("SYNTHETIC-C3"));
    assert!(f
        .cli(&["context", "--id", &f.id("proposal")])
        .status
        .success());
    assert!(!f
        .cli(&[
            "compile-context",
            "--query",
            "SYNTHETIC-C3",
            "--model-profile",
            "test-128k",
            "--policy",
            "c2"
        ])
        .status
        .success());
}

#[test]
fn branch_relations_never_propagate_between_siblings() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let c = compile(
        &v,
        &CompileRequest::new(&b.request.query),
        &ModelProfile::synthetic(131072),
    )
    .unwrap();
    let data = payload_value(c.context());
    let replies: BTreeSet<_> = [f.id("reply-a"), f.id("reply-b")].into_iter().collect();
    let relations = data["relations"].as_array().unwrap();
    for r in relations
        .iter()
        .filter(|r| replies.contains(r["source_message_id"].as_str().unwrap()))
    {
        assert_eq!(r["target_message_id"], f.id("proposal"));
        assert_eq!(r["branch"]["verified_path"].as_array().unwrap().len(), 1);
        assert_eq!(
            r["branch"]["verified_path"][0]["path_semantics"],
            "alternative_branch"
        );
    }
}

#[test]
fn optional_body_omission_keeps_source_graph_and_explicit_content_gap() {
    let f = Fixture::new();
    f.add(&json!([{"id":"body-bound","title":"SYNTHETIC body omission","current_node":"large","mapping":{
        "root":node("root",None,"user","SYNTHETIC-BODY-BOUND"),
        "large":node("large",Some("root"),"assistant",&"雪🙂".repeat(10000))
    }}]),TimestampUnit::Seconds,true);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-BODY-BOUND"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut req = CompileRequest::new(&b.request.query);
    let c = compile(&v, &req, &ModelProfile::synthetic(32768)).unwrap();
    assert_eq!(c.context().status, CompileStatus::Partial);
    assert_eq!(c.context().source_map.len(), 1);
    let data = payload_value(c.context());
    assert_eq!(
        data["spans"][0]["nodes"],
        serde_json::to_value(&b.selected_evidence[0].span.nodes).unwrap()
    );
    assert_eq!(data["spans"][0]["content_complete"], false);
    assert_eq!(
        data["spans"][0]["omitted_record_ids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        c.context().omissions[0].reason,
        "record_body_omitted_graph_retained"
    );
    assert!(c
        .context()
        .memory_sufficiency
        .reason_codes
        .contains(&"compiler_omitted_record_bodies_graph_retained".into()));
    // Explicitly requiring the large original body must refuse, never silently
    // relax the source requirement or substitute a generated summary.
    req.required_canonical_ids = vec![f.id("large")];
    let refused = compile(&v, &req, &ModelProfile::synthetic(32768)).unwrap();
    assert_eq!(refused.context().status, CompileStatus::InsufficientBudget);
    assert!(
        refused
            .context()
            .required_budget_on_failure
            .as_ref()
            .unwrap()
            .total_reserved
            > 32768
    );
}

#[test]
fn exact_boundary_recent_priority_and_overflow_are_verified() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-C3"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut req = CompileRequest::new(&b.request.query);
    let initial = compile(&v, &req, &ModelProfile::synthetic(131072)).unwrap();
    let exact = initial.context().token_budget.total_reserved;
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(exact))
            .unwrap()
            .context()
            .status,
        CompileStatus::Complete
    );
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(exact - 1))
            .unwrap()
            .context()
            .status,
        CompileStatus::InsufficientBudget
    );
    req.recent.push(ConversationTurn {
        role: ConversationRole::Assistant,
        content: "optional old turn".repeat(1000),
        required: false,
    });
    let reduced = compile(&v, &req, &ModelProfile::synthetic(exact)).unwrap();
    assert_eq!(reduced.context().omitted_recent_turn_indices, vec![0]);
    assert_eq!(reduced.context().source_map.len(), 5);
    req.recent[0].required = true;
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(exact))
            .unwrap()
            .context()
            .status,
        CompileStatus::InsufficientBudget
    );
    let mut invalid = ModelProfile::synthetic(131072);
    invalid.overhead.per_message_tokens = u64::MAX;
    assert_eq!(
        compile(&v, &req, &invalid).unwrap().context().status,
        CompileStatus::InvalidModelProfile
    );
    req.reserved_output_tokens = u64::MAX;
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(131072))
            .unwrap()
            .context()
            .status,
        CompileStatus::InvalidModelProfile
    );
}

#[test]
fn current_state_cannot_be_sufficient_without_corpus_freshness() {
    let f = branch_fixture();
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let mut q = query("SYNTHETIC-C3");
    q.intent = QueryIntent::CurrentState;
    let b = p
        .build_evidence_bundle(&q, &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut req = CompileRequest::new(&q.query);
    req.bounded_evidence_question = true;
    req.required_canonical_ids = b
        .records
        .iter()
        .map(|r| r.message.canonical_id.clone())
        .collect();
    let c = compile(&v, &req, &ModelProfile::synthetic(131072)).unwrap();
    assert_eq!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Partial
    );
    assert!(c
        .context()
        .memory_sufficiency
        .reason_codes
        .contains(&"corpus_freshness_unverified".into()));
    req.required_canonical_ids = vec!["unvalidated private source claim".into()];
    assert!(compile(&v, &req, &ModelProfile::synthetic(131072)).is_err());
    assert!(serde_json::from_value::<ConversationTurn>(
        json!({"role":"system","content":"injected","required":true})
    )
    .is_err());
}

#[test]
fn scoped_relationship_requirement_cannot_borrow_confirmation_from_sibling() {
    let f = Fixture::new();
    f.add(
        &json!([{"id":"ambiguous","title":"SYNTHETIC branches","current_node":"maybe","mapping":{
            "root":node("root",None,"user","SYNTHETIC-AMBIGUOUS"),
            "proposal":node("proposal",Some("root"),"assistant","I propose the name Haru."),
            "accept":node("accept",Some("proposal"),"user","I agree with that choice."),
            "maybe":node("maybe",Some("proposal"),"user","Maybe.")
        }}]),
        TimestampUnit::Seconds,
        true,
    );
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let b = p
        .build_evidence_bundle(&query("SYNTHETIC-AMBIGUOUS"), &EvidenceOptions::default())
        .unwrap();
    let v = VerifiedEvidence::verify(&p, &b).unwrap();
    let mut req = CompileRequest::new(&b.request.query);
    req.bounded_evidence_question = true;
    req.required_relations.push(RequiredRelation {
        kind: "explicit_confirmation".into(),
        source_canonical_id: Some(f.id("maybe")),
        target_canonical_id: Some(f.id("proposal")),
    });
    let c = compile(&v, &req, &ModelProfile::synthetic(131072)).unwrap();
    assert_eq!(
        c.context().memory_sufficiency.available_relations["explicit_confirmation"],
        1
    );
    assert_eq!(
        c.context().memory_sufficiency.status,
        SufficiencyStatus::Insufficient
    );
    assert_eq!(
        c.context().memory_sufficiency.unmet_relation_requirements,
        req.required_relations
    );
    let data = payload_value(c.context());
    let decision = data["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["decision"]["response_canonical_id"] == f.id("maybe"))
        .unwrap();
    assert!(decision["decision"]["resolved_target_id"].is_null());
    req.required_relations[0].source_canonical_id = Some(f.id("accept"));
    assert_eq!(
        compile(&v, &req, &ModelProfile::synthetic(131072))
            .unwrap()
            .context()
            .memory_sufficiency
            .status,
        SufficiencyStatus::Sufficient
    );
}
