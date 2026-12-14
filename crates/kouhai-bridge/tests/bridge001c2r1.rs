#![cfg(unix)]
#[path = "support/c2_fixture.rs"]
mod fixture;
use fixture::*;
use kouhai_bridge::{evidence::*, importer::TimestampUnit};
#[test]
fn trace_observes_five_stages_without_changing_output_or_leaking_body() {
    let f = Fixture::new();
    f.setup(TimestampUnit::Seconds);
    let r = f.reader();
    let p = EvidenceProcessor::new(&r);
    let q = EvidenceQuery::new("SYNTHETIC");
    let o = EvidenceOptions::default();
    let expected = p.build_evidence_bundle(&q, &o).unwrap();
    let labels = TraceOptions {
        relevant_ids: [f.id("u")].into_iter().collect(),
        critical_ids: [f.id("a-response")].into_iter().collect(),
        ..Default::default()
    };
    let (actual, trace) = p
        .build_evidence_bundle_with_trace(&q, &o, labels.clone())
        .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(
        p.build_evidence_bundle_with_trace(&q, &o, labels).unwrap(),
        (actual, trace.clone())
    );
    for stage in [
        "c1_retrieval",
        "c2_reconstruction",
        "c2_ranking",
        "c2_selection",
        "evidence_bundle",
    ] {
        assert!(trace
            .events
            .iter()
            .any(|e| e.stage == stage && e.decision == "coverage_summary"));
    }
    let text = serde_json::to_string(&trace).unwrap();
    for private in [
        "SYNTHETIC",
        "海辺の記憶",
        "synthetic-author",
        "a-response",
        "z-response",
    ] {
        assert!(!text.contains(private), "body or raw node key in trace");
    }
    let (_, tiny) = p
        .build_evidence_bundle_with_trace(
            &q,
            &o,
            TraceOptions {
                max_events: 2,
                max_bytes: 700,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(tiny.truncated && tiny.omitted_events > 0);
    assert!(serde_json::to_vec(&tiny).unwrap().len() <= 700);
    assert!(p
        .build_evidence_bundle_with_trace(
            &q,
            &o,
            TraceOptions {
                relevant_ids: ["secret-token-not-an-id".into()].into_iter().collect(),
                ..Default::default()
            }
        )
        .is_err());
    let mut tiny_o = o;
    tiny_o.selection.max_characters = 1;
    let (_, trace) = p
        .build_evidence_bundle_with_trace(&q, &tiny_o, TraceOptions::default())
        .unwrap();
    assert!(trace
        .events
        .iter()
        .any(|e| e.stage == "c2_selection" && e.details["reason_code"] == "max_characters"));
}
#[test]
fn trace_cli_is_redacted_and_off_by_default() {
    let f = Fixture::new();
    f.setup(TimestampUnit::Seconds);
    let trace = f.cli(&[
        "evidence",
        "--query",
        "SYNTHETIC",
        "--trace",
        "--format",
        "json",
    ]);
    assert!(trace.status.success());
    let v: serde_json::Value = serde_json::from_slice(&trace.stdout).unwrap();
    assert_eq!(v["schema_version"], TRACE_VERSION);
    assert!(v.get("records").is_none());
    assert!(!String::from_utf8(trace.stdout)
        .unwrap()
        .contains("海辺の記憶"));
    let plain = f.cli(&["evidence", "--query", "SYNTHETIC"]);
    let v: serde_json::Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(v["schema_version"], SCHEMA);
    assert!(v.get("events").is_none());
    assert!(!f
        .cli(&["evidence", "--query", "SYNTHETIC", "--trace", "--trace"])
        .status
        .success());
}

#[test]
fn r1_reports_when_the_critical_anchor_cannot_fit() {
    let fixture = Fixture::new();
    fixture.setup(TimestampUnit::Seconds);
    let reader = fixture.reader();
    let processor = EvidenceProcessor::new(&reader);
    let query = EvidenceQuery::new("SYNTHETIC");
    let mut options = EvidenceOptions::default();
    options.selection.version = SELECTION_POLICY_R1.into();

    let bundle = processor.build_evidence_bundle(&query, &options).unwrap();
    let report = bundle.selection_report.as_ref().unwrap();
    assert_eq!(report.critical_anchors.len(), 1);
    assert!(report.critical_anchors[0].retained);
    processor.validate_bundle(&bundle).unwrap();

    options.selection.max_characters = 1;
    let bundle = processor.build_evidence_bundle(&query, &options).unwrap();
    let report = bundle.selection_report.as_ref().unwrap();
    assert_eq!(report.status, "partial");
    assert!(report.fallback_used);
    assert_eq!(
        report.fallback_reason.as_deref(),
        Some("critical_anchor_excluded_by_selection")
    );
    assert_eq!(report.critical_anchors.len(), 1);
    assert!(!report.critical_anchors[0].retained);
    assert!(bundle.records.is_empty());
    assert_eq!(bundle.budget.character_count, 0);
    processor.validate_bundle(&bundle).unwrap();
}
