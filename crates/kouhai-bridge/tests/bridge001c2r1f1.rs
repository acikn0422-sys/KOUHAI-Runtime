#![cfg(unix)]
#[path = "support/c2_fixture.rs"]
mod fixture;
use fixture::*;
use kouhai_bridge::{evidence::*, importer::TimestampUnit, retrieval::*, sha256};
use serde_json::{json, Value};

fn node(id: &str, parent: Option<&str>, role: &str, text: &str) -> Value {
    json!({"id":id,"parent":parent,"message":{"id":format!("message-{id}"),"author":{"role":role},"create_time":1790000000,"content":{"content_type":"text","parts":[text]}}})
}
fn conversation(case: &Value) -> Value {
    let id = case["id"].as_str().unwrap();
    let root = format!("{id}-root");
    let p = format!("{id}-p");
    let u = format!("{id}-u");
    let mut mapping = serde_json::Map::new();
    mapping.insert(
        root.clone(),
        node(&root, None, "system", "SYNTHETIC F1 ROOT"),
    );
    mapping.insert(
        p.clone(),
        node(
            &p,
            Some(&root),
            case["parent_role"].as_str().unwrap_or("assistant"),
            case["parent"].as_str().unwrap(),
        ),
    );
    let mut parent = p.clone();
    match case["shape"].as_str().unwrap_or("direct") {
        "structural" => {
            parent = format!("{id}-structural");
            mapping.insert(
                parent.clone(),
                json!({"id":parent,"parent":p,"message":null}),
            );
        }
        "ancestor" | "multiple" => {
            parent = format!("{id}-next");
            let text = if case["shape"] == "multiple" {
                case["parent"].as_str().unwrap()
            } else {
                "Which name?"
            };
            mapping.insert(parent.clone(), node(&parent, Some(&p), "assistant", text));
        }
        "deep" => {
            for i in 0..4 {
                let next = format!("{id}-deep-{i}");
                mapping.insert(
                    next.clone(),
                    node(
                        &next,
                        Some(&parent),
                        "assistant",
                        "SYNTHETIC intervening context",
                    ),
                );
                parent = next;
            }
        }
        "sibling" => parent = root,
        "fork" => {
            let sibling = format!("{id}-sibling");
            mapping.insert(sibling.clone(), node(&sibling, Some(&p), "user", "Maybe."));
        }
        _ => {}
    }
    mapping.insert(
        u.clone(),
        node(
            &u,
            if case["shape"] == "missing" {
                None
            } else {
                Some(&parent)
            },
            "user",
            case["response"].as_str().unwrap(),
        ),
    );
    json!({"id":format!("synthetic-f1-{id}"),"title":"SYNTHETIC confirmation expectations","current_node":u,"mapping":mapping})
}

#[test]
fn frozen_semantic_and_graph_golden_set() {
    let truth: Value =
        serde_json::from_slice(include_bytes!("fixtures/f1-responses.json")).unwrap();
    let cases = truth["cases"].as_array().unwrap();
    let f = Fixture::new();
    f.add(
        &Value::Array(cases.iter().map(conversation).collect()),
        TimestampUnit::Seconds,
        true,
    );
    let before = fingerprint(&f.core());
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let mut rows = vec![];
    let (
        mut tp,
        mut fp,
        mut fn_count,
        mut classification_ok,
        mut target_ok,
        mut branch_ok,
        mut unresolved_ok,
    ) = (0, 0, 0, 0, 0, 0, 0);
    let (mut delegation, mut delegation_ok, mut ack, mut ack_ok, mut unresolved) = (0, 0, 0, 0, 0);
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let response_id = f.id(&format!("{id}-u"));
        let target_id = f.id(&format!("{id}-p"));
        let message = r.get_message(&response_id).unwrap().unwrap();
        let mut q = EvidenceQuery::new(if case["shape"] == "missing" {
            "choice"
        } else {
            "SYNTHETIC F1 ROOT"
        });
        q.retrieval.filter.conversation_id = Some(message.conversation_id.clone());
        q.retrieval.mode = QueryMode::LiteralPhrase;
        q.retrieval.limit = 40;
        let legacy = p.build_evidence_bundle(&q, &EvidenceOptions::r1()).unwrap();
        let (bundle, trace) = p
            .build_evidence_bundle_with_trace(
                &q,
                &EvidenceOptions::r1_f1(),
                TraceOptions::default(),
            )
            .unwrap();
        assert_eq!(
            legacy.selected_evidence, bundle.selected_evidence,
            "{id}: ranking/selection changed"
        );
        assert_eq!(legacy.records, bundle.records);
        assert_eq!(legacy.budget, bundle.budget);
        assert_eq!(
            bundle,
            p.build_evidence_bundle(&q, &EvidenceOptions::r1_f1())
                .unwrap()
        );
        let report = bundle.confirmation.as_ref().unwrap();
        assert_eq!(report, &p.confirmation_trace(&bundle).unwrap());
        let decision = report
            .decisions
            .iter()
            .find(|d| d.response_canonical_id == response_id)
            .unwrap_or_else(|| panic!("{id}: response missing from selected graph"));
        let relation = report
            .relations
            .iter()
            .find(|r| r.source_message_id == response_id);
        let actual_type = serde_json::to_value(decision.classification.response_type).unwrap();
        let actual_kind = relation.map(|r| r.relation.kind.as_str());
        let expected_kind = case["expected_relation"].as_str();
        let correct_class = actual_type == case["expected_type"];
        classification_ok += usize::from(correct_class);
        let correct_target = if expected_kind.is_some() {
            decision.resolved_target_id.as_ref() == Some(&target_id)
        } else {
            decision.resolved_target_id.is_none()
        };
        target_ok += usize::from(correct_target);
        let correct_branch = relation.is_none_or(|r| {
            !r.branch.verified_path.is_empty()
                && !r.branch.cross_branch_risk
                && r.branch.verified_path.first().unwrap().child_node_digest
                    == sha256(format!("{id}-u").as_bytes())
                && r.branch.verified_path.last().unwrap().parent_node_digest
                    == sha256(format!("{id}-p").as_bytes())
        });
        branch_ok += usize::from(correct_branch);
        let predicted = actual_kind == Some("explicit_confirmation");
        let expected = expected_kind == Some("explicit_confirmation");
        tp += usize::from(predicted && expected);
        fp += usize::from(predicted && !expected);
        fn_count += usize::from(!predicted && expected);
        if case["expected_type"] == "delegated_decision" {
            delegation += 1;
            delegation_ok += usize::from(correct_class);
        }
        if case["expected_type"] == "positive_acknowledgment" {
            ack += 1;
            ack_ok += usize::from(correct_class);
        }
        if expected_kind.is_none() {
            unresolved += 1;
            unresolved_ok +=
                usize::from(actual_kind.is_none() && decision.resolved_target_id.is_none());
        }
        let failure_ok = case["failure"].is_null()
            || decision.resolution_failure_reason.as_deref() == case["failure"].as_str();
        rows.push(json!({"case":id,"expected_type":case["expected_type"],"actual_type":actual_type,"expected_relation":expected_kind,"actual_relation":actual_kind,"decision":decision.decision_reason,"classification_correct":correct_class,"target_correct":correct_target,"branch_correct":correct_branch,"failure_reason_correct":failure_ok,"pass":correct_class && correct_target && correct_branch && failure_ok && actual_kind == expected_kind}));
        // No raw response, query or graph key in either diagnostic surface.
        let serialized = serde_json::to_string(&trace).unwrap();
        assert!(!serialized.contains(case["response"].as_str().unwrap()));
        assert!(!serialized.contains(&format!("{id}-u")));
        for relation in &report.relations {
            assert!(relation
                .supporting_evidence_ids
                .iter()
                .all(|id| bundle.records.iter().any(|r| &r.evidence_id == id)));
            assert!(bundle
                .records
                .iter()
                .any(|r| r.evidence_id == relation.relation.from_evidence
                    && r.message.canonical_id == relation.source_message_id));
            assert!(bundle
                .records
                .iter()
                .any(|r| r.evidence_id == relation.relation.to_evidence
                    && r.message.canonical_id == relation.target_message_id));
        }
    }
    let metrics = json!({"samples":cases.len(),"rule_version":RESPONSE_RULES,"policy_version":CONFIRMATION_POLICY_F1,"ground_truth_sha256":sha256(include_bytes!("fixtures/f1-responses.json")),"explicit_confirmation":{"tp":tp,"fp":fp,"fn":fn_count,"precision":if tp+fp>0 {Some(tp as f64/(tp+fp)as f64)}else{None},"recall":if tp+fn_count>0 {Some(tp as f64/(tp+fn_count)as f64)}else{None}},"classification_correct":classification_ok,"delegation":{"correct":delegation_ok,"samples":delegation},"acknowledgment":{"correct":ack_ok,"samples":ack},"target_resolution":{"correct":target_ok,"samples":cases.len()},"branch_handling":{"correct":branch_ok,"samples":cases.len()},"unresolved":{"correct":unresolved_ok,"samples":unresolved},"rows":rows});
    println!("F1_METRICS {metrics}");
    assert!(
        metrics["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["pass"] == true),
        "semantic golden failures: {metrics}"
    );
    assert_eq!(before, fingerprint(&f.core()));
}

#[test]
fn policies_roundtrip_traces_and_tamper_rejection() {
    let f = Fixture::new();
    f.setup(TimestampUnit::Seconds);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let q = EvidenceQuery::new("SYNTHETIC");
    let mut cli_cases = vec![];
    for (name, options) in [
        ("c2", EvidenceOptions::original_c2()),
        ("r1", EvidenceOptions::r1()),
        ("r1-f1", EvidenceOptions::r1_f1()),
    ] {
        let bundle = p.build_evidence_bundle(&q, &options).unwrap();
        let wire = serde_json::to_vec(&bundle).unwrap();
        let parsed: EvidenceBundle = serde_json::from_slice(&wire).unwrap();
        assert_eq!(bundle, parsed);
        p.validate_bundle(&parsed).unwrap();
        cli_cases.push((name, bundle.clone(), p.confirmation_trace(&bundle).unwrap()));
        if name != "r1-f1" {
            assert!(!String::from_utf8(wire)
                .unwrap()
                .contains("confirmation_policy"));
            assert!(bundle.confirmation.is_none());
        } else {
            let mut bad = bundle.clone();
            bad.confirmation.as_mut().unwrap().decisions[0].decision_reason = "forged".into();
            assert!(p.validate_bundle(&bad).is_err());
            assert!(p.confirmation_trace(&bad).is_err());
        }
    }
    let mut invalid = EvidenceOptions::r1_f1();
    invalid.confirmation_policy = Some("unknown".into());
    assert_eq!(
        p.build_evidence_bundle(&q, &invalid).unwrap_err().0,
        "invalid_confirmation_policy"
    );
    drop(r);
    for (name, bundle, expected_trace) in cli_cases {
        let output = f.cli(&[
            "evidence",
            "--query",
            "SYNTHETIC",
            "--limit",
            "10",
            "--policy",
            name,
        ]);
        assert!(output.status.success());
        assert_eq!(
            serde_json::from_slice::<EvidenceBundle>(&output.stdout).unwrap(),
            bundle
        );
        let trace = f.cli(&[
            "evidence",
            "--query",
            "SYNTHETIC",
            "--limit",
            "10",
            "--policy",
            name,
            "--confirmation-trace",
        ]);
        assert!(trace.status.success());
        assert_eq!(
            serde_json::from_slice::<ConfirmationReport>(&trace.stdout).unwrap(),
            expected_trace
        );
    }
    assert!(!f
        .cli(&["evidence", "--query", "SYNTHETIC", "--policy", "unknown"])
        .status
        .success());
    assert!(!f
        .cli(&[
            "evidence",
            "--query",
            "SYNTHETIC",
            "--trace",
            "--confirmation-trace"
        ])
        .status
        .success());
}

#[test]
fn ordinary_questions_are_not_possible_confirmations() {
    for text in [
        "What is your name?",
        "你的名字是什么？",
        "名前は何ですか？",
        "If there is a problem, tell me.",
    ] {
        assert_eq!(
            classify_response(text).response_type,
            ResponseType::Unresolved
        );
    }
}

#[test]
fn name_reference_and_disjunction_fail_closed() {
    for (parent, reason) in [
        ("I propose: blue.", "unresolved_name_reference"),
        ("我建议名字叫小夏或小秋。", "ambiguous_target_content"),
    ] {
        let f = Fixture::new();
        let c = json!({"id":"guard","parent":parent,"response":"我确认这个名字"});
        f.add(&json!([conversation(&c)]), TimestampUnit::Seconds, true);
        let r = f.reader();
        let p = EvidenceProcessor::new(&r);
        let mut q = EvidenceQuery::new("SYNTHETIC F1 ROOT");
        q.retrieval.mode = QueryMode::LiteralPhrase;
        let b = p
            .build_evidence_bundle(&q, &EvidenceOptions::r1_f1())
            .unwrap();
        let report = b.confirmation.unwrap();
        assert!(report.relations.is_empty());
        assert_eq!(report.decisions[0].decision_reason, reason);
    }
}

#[test]
fn activated_default_is_versioned_with_explicit_legacy_fallback() {
    assert_eq!(EvidenceOptions::default(), EvidenceOptions::r1_f1());
    assert_eq!(SelectionOptions::default().version, SELECTION_POLICY_R1);
    let old = serde_json::to_value(EvidenceOptions::original_c2()).unwrap();
    assert!(old.get("confirmation_policy").is_none());
    assert_eq!(
        serde_json::from_value::<EvidenceOptions>(old).unwrap(),
        EvidenceOptions::original_c2()
    );
    let f = Fixture::new();
    f.setup(TimestampUnit::Seconds);
    let default = f.cli(&["evidence", "--query", "SYNTHETIC"]);
    let explicit = f.cli(&["evidence", "--query", "SYNTHETIC", "--policy", "r1-f1"]);
    assert!(default.status.success() && explicit.status.success());
    assert_eq!(default.stdout, explicit.stdout);
    let tiny = f.cli(&["evidence", "--query", "SYNTHETIC", "--max-characters", "1"]);
    let b: EvidenceBundle = serde_json::from_slice(&tiny.stdout).unwrap();
    assert!(b.records.is_empty());
    assert!(b.confirmation.unwrap().relations.is_empty());
    assert!(b.selection_report.unwrap().fallback_used);
}
