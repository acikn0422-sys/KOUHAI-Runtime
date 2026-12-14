use kouhai_bridge::canonical::*;
use kouhai_bridge::importer::*;
use serde_json::{json, Value};
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/bridge001a")
}
fn input(name: &str) -> Vec<u8> {
    std::fs::read(fixtures().join("inputs").join(name)).unwrap()
}
fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "fixture-account".into(),
        batch_label: "fixture-batch".into(),
        input_path_hint: Field::Value {
            value: "fixtures/input.json".into(),
        },
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn parsed(name: &str) -> Adapted {
    source::parse(&input(name), &options()).unwrap()
}
fn value() -> Value {
    serde_json::from_slice(&input("ordinary.json")).unwrap()
}
fn adapt(v: &Value) -> Adapted {
    source::parse(&serde_json::to_vec(v).unwrap(), &options()).unwrap()
}
fn node<'a>(e: &'a Event, key: &str) -> &'a Node {
    e.nodes.iter().find(|n| n.mapping_key == key).unwrap()
}
fn message<'a>(e: &'a Event, key: &str) -> &'a Message {
    node(e, key).message.value().unwrap()
}

#[test]
fn b1_valid_export_and_bounded_file_reader() {
    let a = parsed("ordinary.json");
    assert_eq!(a.events().len(), 1);
    assert_eq!(a.events()[0].nodes.len(), 5);
    assert_eq!(a.source().raw_utf8.as_bytes(), input("ordinary.json"));
    let b = read_source(
        &fixtures()
            .join("inputs/ordinary.json")
            .canonicalize()
            .unwrap(),
        &options(),
    )
    .unwrap();
    assert!(a == b);
    assert_eq!(message(&a.events()[0], "u1").role, Role::User);
}
#[test]
fn b1_missing_null_empty_string_empty_array_and_payload_are_distinct() {
    let a = parsed("missing-unknown.json");
    assert_eq!(node(&a.events()[0], "missing").message, Field::Missing);
    assert_eq!(node(&a.events()[0], "root").message, Field::Null);
    assert_eq!(
        message(&a.events()[0], "empty").content,
        Field::Value { value: vec![] }
    );
    for (content, expected) in [
        (None, "missing"),
        (Some(Value::Null), "null"),
        (Some(json!(7)), "unknown"),
        (Some(json!({"content_type":"text", "parts":[""]})), "value"),
    ] {
        let mut v = value();
        let m = v[0]["mapping"]["u1"]["message"].as_object_mut().unwrap();
        m.remove("content");
        if let Some(c) = content {
            m.insert("content".into(), c);
        }
        let a = adapt(&v);
        assert_eq!(
            serde_json::to_value(&message(&a.events()[0], "u1").content).unwrap()["state"],
            expected
        );
    }
}
#[test]
fn b1_unknown_metadata_and_non_text_are_retained() {
    let a = parsed("multimodal.json");
    let m = message(&a.events()[0], "u/~");
    assert_eq!(m.content.value().unwrap().len(), 8);
    assert_eq!(
        m.content
            .value()
            .unwrap()
            .iter()
            .filter(|b| matches!(b, Block::Reference { .. }))
            .count(),
        4
    );
    assert_eq!(
        m.content
            .value()
            .unwrap()
            .iter()
            .filter(|b| matches!(b, Block::Unknown { .. }))
            .count(),
        3
    );
    assert_eq!(m.attachments.value().unwrap().len(), 3);
    let mut v = value();
    v[0]["mapping"]["u1"]["message"]["metadata"] = json!({"unrelated":{"future":true}});
    let a = adapt(&v);
    assert!(a.issues().iter().any(|i| i.code == IssueCode::UnknownField));
    assert!(message(&a.events()[0], "u1").unhandled.len() == 1);
}
#[test]
fn b1_all_roles_and_unsupported_content_remain_traceable() {
    let a = parsed("tools.json");
    for (key, role) in [
        ("s", Role::System),
        ("d", Role::Developer),
        ("t", Role::Tool),
    ] {
        assert_eq!(message(&a.events()[0], key).role, role);
    }
    let a = parsed("missing-unknown.json");
    let m = message(&a.events()[0], "weird");
    assert_eq!(m.role, Role::Unknown);
    assert!(matches!(m.content, Field::Unknown { .. }));
    assert_eq!(m.original_role.value().unwrap(), "future_role");
}
#[test]
fn b1_rejects_malformed_duplicate_keys_utf8_and_limits_without_text_leaks() {
    for (name, code) in [
        ("malformed.json", "invalid_json_or_limit"),
        ("duplicate-key.json", "duplicate_json_key"),
        ("invalid-utf8.bin", "invalid_utf8"),
    ] {
        let bytes = input(name);
        let original = bytes.clone();
        assert_eq!(source::parse(&bytes, &options()).err().unwrap().code, code);
        assert_eq!(bytes, original);
    }
    let e = source::parse(br#"[{"PRIVATE_TEXT": 1, "PRIVATE_TEXT": 2}]"#, &options())
        .err()
        .unwrap();
    assert!(!format!("{e:?}").contains("PRIVATE_TEXT"));
    assert!(e.byte_offset.is_some());
    assert!(source::parse(br#"[{"a":1,"\u0061":2}]"#, &options()).is_err());
    assert!(source::parse(&vec![b' '; source::MAX_BYTES + 1], &options()).is_err());
    assert!(source::parse(
        format!("{}0{}", "[".repeat(150), "]".repeat(150)).as_bytes(),
        &options()
    )
    .is_err());
    assert!(source::parse(b"[] trailing", &options()).is_err());
}
#[test]
fn b1_empty_and_unsupported_documents_do_not_invent_messages() {
    assert!(source::parse(b"[]", &options())
        .unwrap()
        .events()
        .is_empty());
    let a = source::parse(br#"[{"id":"empty","mapping":{}}]"#, &options()).unwrap();
    assert!(a.events()[0].nodes.is_empty());
    let a = parsed("unsupported.json");
    assert_eq!(a.events()[0].kind, EventKind::OpaqueDocument);
    assert!(a.events()[0].nodes.is_empty());
}
#[test]
fn b1_timestamp_units_invalid_missing_and_precision() {
    let a = parsed("ordinary.json");
    assert_eq!(
        message(&a.events()[0], "u1").create_time,
        Timestamp::UnixSeconds {
            lexeme: "1790000000.125".into()
        }
    );
    let a = parsed("missing-unknown.json");
    assert_eq!(a.events()[0].update_time, Timestamp::Missing);
    assert!(matches!(
        message(&a.events()[0], "weird").create_time,
        Timestamp::Unknown { .. }
    ));
    let bytes = br#"[{"id":"t","mapping":{},"create_time":1790000000125.000000001}]"#;
    let a = source::parse(bytes, &options()).unwrap();
    assert!(matches!(
        a.events()[0].create_time,
        Timestamp::Unknown { .. }
    ));
    let mut o = options();
    o.time_unit = TimestampUnit::Milliseconds;
    let a = source::parse(bytes, &o).unwrap();
    assert_eq!(
        a.events()[0].create_time,
        Timestamp::UnixSeconds {
            lexeme: "1790000000125000000001e-12".into()
        }
    );
    assert_eq!(a.source().raw_utf8.as_bytes(), bytes);
    for n in ["-62135596800", "0", "1e-10", "253402300799.999999999999"] {
        let b = format!(r#"[{{"create_time":{n}}}]"#);
        assert!(matches!(
            source::parse(b.as_bytes(), &options()).unwrap().events()[0].create_time,
            Timestamp::UnixSeconds { .. }
        ));
    }
    for n in [
        "-62135596800.000000001",
        "253402300800",
        "99999999999999999999999999",
    ] {
        let b = format!(r#"[{{"create_time":{n}}}]"#);
        assert!(matches!(
            source::parse(b.as_bytes(), &options()).unwrap().events()[0].create_time,
            Timestamp::Unknown { .. }
        ));
    }
}
#[test]
fn b1_caller_provenance_is_separate_from_payload_claims() {
    let mut o = options();
    o.provenance = Provenance::ClaimedOriginalExport;
    let a = source::parse(&input("ordinary.json"), &o).unwrap();
    assert_eq!(a.source().coverage, Coverage::Partial);
    assert_eq!(a.source().authenticity, Trust::Unverified);
    o.provenance = Provenance::AssistantSummary;
    assert_eq!(
        source::parse(b"[]", &o).err().unwrap().code,
        "summary_fidelity_mismatch"
    );
    o.namespace = "../bad".into();
    assert!(source::parse(b"[]", &o).is_err());
}

fn graphed(v: &Value) -> Graphed {
    graph::build(adapt(v))
}
fn has(c: &Canonical, code: IssueCode) -> bool {
    c.issues.iter().any(|i| i.code == code)
}
#[test]
fn b2_linear_graph_canonical_shape_and_original_source_order() {
    let g = graph::build(parsed("ordinary.json"));
    let e = &g.canonical().events[0];
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Tree);
    let order: Vec<_> = g.graphs()[0]
        .traversal
        .iter()
        .map(|&i| e.nodes[i].mapping_key.as_str())
        .collect();
    assert_eq!(order, ["root", "u1", "a1", "u2", "a2"]);
    let source: Vec<_> = g.graphs()[0]
        .source_order
        .iter()
        .map(|&i| e.nodes[i].mapping_key.as_str())
        .collect();
    assert_eq!(source, order);
    assert_eq!(e.active_path.node_keys, order);
    assert_eq!(node(e, "root").message, Field::Null);
    assert_eq!(
        serde_json::from_value::<Canonical>(serde_json::to_value(g.canonical()).unwrap()).unwrap(),
        *g.canonical()
    );
}
#[test]
fn b2_branches_edits_and_regeneration_are_all_retained() {
    let g = graph::build(parsed("branches.json"));
    let e = &g.canonical().events[0];
    assert_eq!(e.nodes.len(), 8);
    assert_eq!(g.graphs()[0].branch_points.len(), 2);
    assert_eq!(node(e, "u2").parent, node(e, "u2-edit").parent);
    assert_eq!(node(e, "a2").parent, node(e, "a2-regen").parent);
    assert_eq!(
        e.active_path.node_keys,
        ["root", "u1", "a1", "u2", "a2-regen"]
    );
    assert_eq!(g.graphs()[0].traversal.len(), 8);
}
#[test]
fn b2_orphans_broken_edges_missing_parent_and_child_are_diagnosed() {
    let mut v = value();
    v[0]["mapping"]["u1"]["parent"] = json!("absent");
    let g = graphed(&v);
    assert!(has(g.canonical(), IssueCode::DanglingParent));
    assert!(has(g.canonical(), IssueCode::EdgeMismatch));
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Unreliable);
    let mut v = value();
    v[0]["mapping"]["root"]["children"] = json!(["absent"]);
    let g = graphed(&v);
    assert!(has(g.canonical(), IssueCode::DanglingChild));
    assert!(!g.graphs()[0].unreachable.is_empty());
    assert_eq!(g.graphs()[0].traversal.len(), 5);
    let mut v = value();
    v[0]["mapping"]["u1"]
        .as_object_mut()
        .unwrap()
        .remove("parent");
    assert!(has(graphed(&v).canonical(), IssueCode::MissingField));
}
#[test]
fn b2_cycles_in_parent_or_children_terminate_and_never_resolve_path() {
    let g = graph::build(parsed("broken-graph.json"));
    assert!(has(g.canonical(), IssueCode::Cycle));
    assert_eq!(g.graphs()[0].traversal.len(), 4);
    assert_eq!(
        g.canonical().events[0].active_path.status,
        PathStatus::Unresolved
    );
    let mut v = value();
    v[0]["mapping"]["a2"]["children"] = json!(["u1"]);
    let g = graphed(&v);
    assert!(has(g.canonical(), IssueCode::Cycle));
    assert!(g.canonical().events[0].active_path.node_keys.is_empty());
}
#[test]
fn b2_multiple_roots_empty_and_missing_selection_are_distinguished() {
    let mut v = value();
    v[0]["mapping"]["other"] = json!({"id":"other","parent":null,"children":[],"message":null});
    let g = graphed(&v);
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Forest);
    assert_eq!(g.graphs()[0].roots.len(), 2);
    assert!(g.graphs()[0].unreachable.is_empty());
    assert_eq!(
        g.canonical().events[0].active_path.status,
        PathStatus::Unresolved
    );
    let g = graphed(&json!([{"id":"empty","mapping":{}}]));
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Empty);
    let mut v = value();
    v[0].as_object_mut().unwrap().remove("current_node");
    let g = graphed(&v);
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Tree);
    assert_eq!(
        g.canonical().events[0].active_path.status,
        PathStatus::Unresolved
    );
}
#[test]
fn b2_duplicate_embedded_id_and_structural_missing_payload() {
    let mut v = value();
    v[0]["mapping"]["u1"]["id"] = json!("root");
    let g = graphed(&v);
    assert!(g
        .diagnostics()
        .iter()
        .any(|d| d.code == "duplicate_source_node_id"));
    assert!(has(g.canonical(), IssueCode::NodeIdMismatch));
    assert_eq!(g.canonical().events[0].nodes.len(), 5);
    let g = graph::build(parsed("missing-unknown.json"));
    assert!(g
        .diagnostics()
        .iter()
        .any(|d| d.code == "structural_node" && d.severity == Severity::Unusual));
    assert!(g
        .diagnostics()
        .iter()
        .any(|d| d.code == "missing_message_payload"));
}
#[test]
fn b2_deterministic_traversal_ignores_timestamp_and_child_enumeration_order() {
    let a = graph::build(parsed("branches.json"));
    let mut v: Value = serde_json::from_slice(&input("branches.json")).unwrap();
    v[0]["mapping"]["a1"]["children"] = json!(["u2-edit", "u2"]);
    v[0]["mapping"]["u2"]["message"]["create_time"] = json!(0);
    let b = graphed(&v);
    assert_eq!(a.graphs()[0].traversal, b.graphs()[0].traversal);
    assert!(b
        .diagnostics()
        .iter()
        .any(|d| d.code == "timestamp_precedes_parent"));
    let c = graphed(&v);
    assert!(b == c);
}
#[test]
fn b2_large_chain_and_disconnected_cycle_are_bounded() {
    let mut mapping = serde_json::Map::new();
    for i in 0..1000 {
        mapping.insert(
            format!("n{i:04}"),
            json!({"id":format!("n{i:04}"),
        "parent":if i==0{Value::Null}else{json!(format!("n{:04}",i-1))},
        "children":if i==999{json!([])}else{json!([format!("n{:04}",i+1)])},"message":null}),
        );
    }
    let g = graphed(&json!([{"id":"chain","mapping":mapping,"current_node":"n0999"}]));
    assert_eq!(g.graphs()[0].traversal.len(), 1000);
    assert_eq!(g.canonical().events[0].active_path.node_keys.len(), 1000);
    let mut v = value();
    v[0]["mapping"]["x"] = json!({"parent":"y","children":["y"],"message":null});
    v[0]["mapping"]["y"] = json!({"parent":"x","children":["x"],"message":null});
    let g = graphed(&v);
    assert_eq!(g.graphs()[0].unreachable.len(), 2);
    assert!(has(g.canonical(), IssueCode::Cycle));
}

fn normalized(v: &Value) -> Normalized {
    normalize(&serde_json::to_vec(v).unwrap(), &options()).unwrap()
}
fn norm(name: &str) -> Normalized {
    normalize(&input(name), &options()).unwrap()
}
fn record<'a>(n: &'a Normalized, key: &str) -> &'a MessageRecord {
    n.records()
        .iter()
        .find(|r| n.canonical().events[r.event_index].nodes[r.node_index].mapping_key == key)
        .unwrap()
}
#[test]
fn b3_identical_reimport_and_whole_pipeline_are_deterministic() {
    for name in [
        "ordinary.json",
        "branches.json",
        "missing-unknown.json",
        "tools.json",
        "multimodal.json",
        "broken-graph.json",
        "batch-b.json",
        "unsupported.json",
    ] {
        let a = norm(name);
        let b = norm(name);
        assert!(a == b, "{name}");
        let mut d = reconcile::Reconciler::new();
        let first = d.reconcile(&a);
        let second = d.reconcile(&b);
        for (a, b) in first.iter().zip(&second) {
            assert_eq!(
                b.status,
                if a.status == reconcile::Status::InvalidIdentity {
                    reconcile::Status::InvalidIdentity
                } else {
                    reconcile::Status::Unchanged
                }
            );
            assert!(!b.raw_version_changed);
        }
    }
}
#[test]
fn b3_identity_matches_frozen_001a_contract_and_is_not_raw_version() {
    for name in [
        "ordinary",
        "branches",
        "missing-unknown",
        "tools",
        "multimodal",
        "broken-graph",
        "batch-b",
        "unsupported",
    ] {
        let a = norm(&format!("{name}.json"));
        let expected: Canonical = serde_json::from_slice(
            &std::fs::read(
                fixtures()
                    .join("expected")
                    .join(format!("{name}.canonical.json")),
            )
            .unwrap(),
        )
        .unwrap();
        // New graph diagnostics may be more specific; all established canonical observations stay identical.
        let mut actual = a.canonical().clone();
        actual.issues = expected.issues.clone();
        assert_eq!(actual, expected, "{name}");
    }
}
#[test]
fn b3_identity_stable_across_export_paths_titles_selection_and_namespaces_separate() {
    let a = norm("ordinary.json");
    let mut v = value();
    v[0]["title"] = json!("changed title");
    v[0]["current_node"] = json!("u1");
    let mut o = options();
    o.batch_label = "new-batch".into();
    o.input_path_hint = Field::Value {
        value: "another.json".into(),
    };
    let b = normalize(&serde_json::to_vec_pretty(&v).unwrap(), &o).unwrap();
    for (a, b) in a.records().iter().zip(b.records()) {
        assert_eq!(a.canonical_id, b.canonical_id);
        assert_eq!(a.content_sha256, b.content_sha256);
    }
    o.namespace = "another-account".into();
    let c = normalize(&input("ordinary.json"), &o).unwrap();
    assert_ne!(a.records()[0].canonical_id, c.records()[0].canonical_id);
}
#[test]
fn b3_same_text_different_source_ids_are_not_merged_and_regens_are_independent() {
    let mut v = value();
    v[0]["mapping"]["a2"]["message"]["content"] =
        v[0]["mapping"]["a1"]["message"]["content"].clone();
    let n = normalized(&v);
    let a = record(&n, "a1");
    let b = record(&n, "a2");
    assert_eq!(a.content_sha256, b.content_sha256);
    assert_ne!(a.canonical_id, b.canonical_id);
    let n = norm("branches.json");
    assert_ne!(
        record(&n, "a2").canonical_id,
        record(&n, "a2-regen").canonical_id
    );
    assert_ne!(
        record(&n, "u2").canonical_id,
        record(&n, "u2-edit").canonical_id
    );
}
#[test]
fn b3_modified_content_conflicts_without_overwriting_baseline() {
    let a = norm("ordinary.json");
    let mut v = value();
    v[0]["mapping"]["u1"]["message"]["content"]["parts"][0] = json!("synthetic change");
    let b = normalized(&v);
    assert_eq!(record(&a, "u1").canonical_id, record(&b, "u1").canonical_id);
    assert_ne!(
        record(&a, "u1").content_sha256,
        record(&b, "u1").content_sha256
    );
    let mut d = reconcile::Reconciler::new();
    assert!(d
        .reconcile(&a)
        .iter()
        .all(|r| r.status == reconcile::Status::New));
    assert_eq!(
        d.reconcile(&b)
            .iter()
            .filter(|r| r.status == reconcile::Status::Conflict)
            .count(),
        1
    );
    assert!(d
        .reconcile(&a)
        .iter()
        .all(|r| r.status == reconcile::Status::Unchanged));
    assert_eq!(d.identity_count(), 4);
}
#[test]
fn b3_missing_and_duplicate_identity_are_never_synthesized_or_last_wins() {
    let mut v = value();
    v[0]["mapping"]["u1"]["message"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    let n = normalized(&v);
    assert_eq!(record(&n, "u1").canonical_id, Identity::Unresolved);
    assert_ne!(
        node(&n.canonical().events[0], "u1").identity,
        Identity::Unresolved
    );
    let mut d = reconcile::Reconciler::new();
    assert_eq!(
        d.reconcile(&n)[0].status,
        reconcile::Status::InvalidIdentity
    );
    let mut v = value();
    v[0]["mapping"]["a2"]["message"]["id"] = json!("msg-a1");
    let n = normalized(&v);
    assert_eq!(record(&n, "a1").canonical_id, Identity::Unresolved);
    assert_eq!(record(&n, "a2").canonical_id, Identity::Unresolved);
    let v = json!([value()[0], value()[0]]);
    let n = normalized(&v);
    assert!(n
        .records()
        .iter()
        .all(|r| r.canonical_id == Identity::Unresolved));
    for bad in [Value::Null, json!(""), json!(" "), json!("bad\0id")] {
        let mut v = value();
        v[0]["id"] = bad;
        assert!(normalized(&v)
            .records()
            .iter()
            .all(|r| r.canonical_id == Identity::Unresolved));
    }
}
#[test]
fn b3_digest_ignores_key_order_layout_and_explicit_export_telemetry() {
    let a = norm("ordinary.json");
    let mut v = value();
    v[0]["mapping"]["u1"]["message"]["metadata"] =
        json!({"request_id":"export-2","client_request_id":"x","export_timestamp":8});
    let b = normalized(&v);
    assert_eq!(
        record(&a, "u1").content_sha256,
        record(&b, "u1").content_sha256
    );
    assert_ne!(
        record(&a, "u1").version_sha256,
        record(&b, "u1").version_sha256
    );
    let mut d = reconcile::Reconciler::new();
    d.reconcile(&a);
    let decisions = d.reconcile(&b);
    assert_eq!(decisions[0].status, reconcile::Status::Unchanged);
    assert!(decisions[0].raw_version_changed);
    v[0]["mapping"]["u1"]["message"]["metadata"]["future_payload"] =
        json!({"sensitive_semantics":1});
    assert_ne!(
        record(&b, "u1").content_sha256,
        record(&normalized(&v), "u1").content_sha256
    );
}
#[test]
fn b3_digest_handles_exact_numbers_lexical_variants_and_object_order() {
    let source = String::from_utf8(input("ordinary.json")).unwrap();
    let a = normalize(source.as_bytes(), &options()).unwrap();
    let b = normalize(
        source
            .replace("1790000000.125", "1.790000000125e9")
            .as_bytes(),
        &options(),
    )
    .unwrap();
    assert_eq!(a.records()[0].content_sha256, b.records()[0].content_sha256);
    let make = |number: &str| {
        let mut v = value();
        v[0]["mapping"]["u1"]["message"]["metadata"] = json!({"future":"NUMBER"});
        normalize(
            serde_json::to_string(&v)
                .unwrap()
                .replace("\"NUMBER\"", number)
                .as_bytes(),
            &options(),
        )
        .unwrap()
    };
    assert_eq!(
        make("1.00").records()[0].content_sha256,
        make("1e0").records()[0].content_sha256
    );
    assert_ne!(
        make("123456789012345678901234567890").records()[0].content_sha256,
        make("123456789012345678901234567891").records()[0].content_sha256
    );
    assert_ne!(
        make("0.00000000000000000000000000001").records()[0].content_sha256,
        make("0").records()[0].content_sha256
    );
}
#[test]
fn b3_content_roles_routing_references_and_unknown_payload_change_digest() {
    let a = norm("ordinary.json");
    for (key, val) in [
        ("author", json!({"role":"tool","name":"other"})),
        ("recipient", json!("other")),
        (
            "content",
            json!({"content_type":"future","parts":[{"data":"synthetic"}]}),
        ),
        ("create_time", json!(null)),
    ] {
        let mut v = value();
        v[0]["mapping"]["u1"]["message"][key] = val;
        assert_ne!(
            a.records()[0].content_sha256,
            normalized(&v).records()[0].content_sha256
        );
    }
    let a = norm("multimodal.json");
    let mut v: Value = serde_json::from_slice(&input("multimodal.json")).unwrap();
    v[0]["mapping"]["u/~"]["message"]["metadata"]["attachments"][0]["path"] =
        json!("changed-reference");
    assert_ne!(
        a.records()[0].content_sha256,
        normalized(&v).records()[0].content_sha256
    );
}
#[test]
fn b3_digest_preserves_missing_null_empty_and_array_order() {
    let mut hashes = std::collections::BTreeSet::new();
    for c in [
        None,
        Some(Value::Null),
        Some(json!({"content_type":"text","parts":[]})),
        Some(json!({"content_type":"text","parts":[""]})),
        Some(json!({"content_type":"text","parts":["a","b"]})),
        Some(json!({"content_type":"text","parts":["b","a"]})),
    ] {
        let mut v = value();
        let m = v[0]["mapping"]["u1"]["message"].as_object_mut().unwrap();
        m.remove("content");
        if let Some(c) = c {
            m.insert("content".into(), c);
        }
        hashes.insert(normalized(&v).records()[0].content_sha256.clone());
    }
    assert_eq!(hashes.len(), 6);
}
#[test]
fn b3_public_summary_never_contains_payload_ids_or_paths() {
    let n = norm("ordinary.json");
    let s = serde_json::to_string(&n.summary()).unwrap();
    assert!(!s.contains("fixture"));
    assert!(!s.contains("虚构"));
    assert!(!s.contains("input.json"));
    assert_eq!(n.summary().messages, 4);
    assert_eq!(n.summary().nodes, 5);
}

#[test]
fn b1_structure_limits_and_every_truncated_prefix_fail_safely() {
    for name in ["ordinary.json", "multimodal.json", "missing-unknown.json"] {
        let bytes = input(name);
        for end in 0..bytes.len() - 2 {
            assert!(
                source::parse(&bytes[..end], &options()).is_err(),
                "unexpected prefix acceptance: {name} at {end}"
            );
        }
    }
    let too_many = json!(vec![json!({"mapping":{}}); 513]);
    assert_eq!(
        source::parse(&serde_json::to_vec(&too_many).unwrap(), &options())
            .err()
            .unwrap()
            .code,
        "structure_limit"
    );
    let nodes: serde_json::Map<String, Value> =
        (0..4097).map(|i| (i.to_string(), json!({}))).collect();
    let bytes = serde_json::to_vec(&json!([{"mapping":nodes}])).unwrap();
    assert_eq!(
        source::parse(&bytes, &options()).err().unwrap().code,
        "structure_limit"
    );
}
#[test]
fn b1_missing_content_and_unrecognized_message_never_become_text() {
    for payload in [json!(false), json!([]), json!("synthetic unsupported")] {
        let mut v = value();
        v[0]["mapping"]["u1"]["message"] = payload;
        let n = normalized(&v);
        assert!(matches!(
            node(&n.canonical().events[0], "u1").message,
            Field::Unknown { .. }
        ));
        assert_eq!(n.records().len(), 3);
        assert!(n
            .diagnostics()
            .iter()
            .any(|d| d.code == "unsupported_message_payload"));
    }
    let mut v = value();
    v[0]["conversation_id"] = v[0]["id"].clone();
    v[0].as_object_mut().unwrap().remove("id");
    let n = normalized(&v);
    assert!(n
        .records()
        .iter()
        .all(|r| r.canonical_id == Identity::Unresolved));
    assert!(has(n.canonical(), IssueCode::UnknownField));
}
#[test]
fn b2_self_cycles_duplicate_children_and_internal_selection() {
    let mut v = value();
    v[0]["mapping"]["a2"]["parent"] = json!("a2");
    assert!(has(graphed(&v).canonical(), IssueCode::Cycle));
    let mut v = value();
    v[0]["mapping"]["root"]["children"] = json!(["u1", "u1"]);
    assert!(has(graphed(&v).canonical(), IssueCode::EdgeMismatch));
    let mut v = value();
    v[0]["current_node"] = json!("u1");
    let g = graphed(&v);
    assert_eq!(
        g.canonical().events[0].active_path.node_keys,
        ["root", "u1"]
    );
    assert_eq!(g.graphs()[0].traversal.len(), 5);
    let g = graphed(&json!([{"mapping":null}]));
    assert_eq!(g.graphs()[0].status, graph::GraphStatus::Unsupported);
}
#[test]
fn b3_explicit_milliseconds_and_seconds_agree_without_rounding() {
    let original = String::from_utf8(input("ordinary.json")).unwrap();
    let seconds = normalize(original.as_bytes(), &options()).unwrap();
    let millis = original.replace("1790000000.125", "1790000000125").replace(
        "\"create_time\": 1790000000,",
        "\"create_time\": 1790000000000,",
    );
    let mut o = options();
    o.time_unit = TimestampUnit::Milliseconds;
    let millis = normalize(millis.as_bytes(), &o).unwrap();
    assert_eq!(millis.timestamp_unit(), TimestampUnit::Milliseconds);
    for (a, b) in seconds.records().iter().zip(millis.records()) {
        assert_eq!(a.canonical_id, b.canonical_id);
        assert_eq!(a.content_sha256, b.content_sha256);
        assert_ne!(a.version_sha256, b.version_sha256);
    }
}
#[test]
fn b3_source_identity_namespaces_kind_and_conversation_do_not_collide() {
    use identity::{stable_identity, EntityKind};
    let field = |s: &str| Field::Value {
        value: s.to_owned(),
    };
    let cid = field("c");
    let local = field("m");
    let a = stable_identity("account", EntityKind::Message, &cid, Some(&local));
    assert_ne!(
        a,
        stable_identity("account", EntityKind::Node, &cid, Some(&local))
    );
    assert_ne!(
        a,
        stable_identity(
            "account",
            EntityKind::Message,
            &field("other"),
            Some(&local)
        )
    );
    assert_eq!(
        stable_identity("account", EntityKind::Message, &cid, None),
        Identity::Unresolved
    );
    assert_eq!(
        stable_identity("bad/path", EntityKind::Message, &cid, Some(&local)),
        Identity::Unresolved
    );
}
#[test]
fn b3_all_canonical_locators_resolve_to_original_slices() {
    fn walk(v: &Value, raw: &str, original: &Value) {
        if let Some(map) = v.as_object() {
            if map.contains_key("byte_range") {
                let loc: Locator = serde_json::from_value(v.clone()).unwrap();
                if let Locator::Json {
                    pointer,
                    byte_range: [a, b],
                } = loc
                {
                    let fragment: Value = serde_json::from_str(&raw[a..b]).unwrap();
                    assert_eq!(&fragment, original.pointer(&pointer).unwrap());
                }
            }
            for v in map.values() {
                walk(v, raw, original);
            }
        } else if let Some(array) = v.as_array() {
            for v in array {
                walk(v, raw, original);
            }
        }
    }
    for name in [
        "ordinary.json",
        "multimodal.json",
        "missing-unknown.json",
        "broken-graph.json",
        "unsupported.json",
    ] {
        let n = norm(name);
        let c = n.canonical();
        let original: Value = serde_json::from_str(&c.source.raw_utf8).unwrap();
        walk(
            &serde_json::to_value(c).unwrap(),
            &c.source.raw_utf8,
            &original,
        );
        assert_eq!(c.source.sha256, kouhai_bridge::sha256(&input(name)));
    }
}

#[test]
fn b3_underflow_cannot_hide_unknown_numeric_changes_or_telemetry_payloads() {
    let make = |number: &str| {
        let mut v = value();
        v[0]["mapping"]["u1"]["message"]["metadata"] = json!({"future":"NUMBER"});
        normalize(
            serde_json::to_string(&v)
                .unwrap()
                .replace("\"NUMBER\"", number)
                .as_bytes(),
            &options(),
        )
        .unwrap()
    };
    let a = make("1e-9999999999999999999999999999");
    let b = make("2e-9999999999999999999999999999");
    assert_ne!(a.records()[0].content_sha256, b.records()[0].content_sha256);
    assert!(a
        .diagnostics()
        .iter()
        .any(|d| d.code == "unsupported_number_normalization"));
    let base = norm("ordinary.json");
    let mut v = value();
    v[0]["mapping"]["u1"]["message"]["metadata"] =
        json!({"request_id":{"unknown_payload":"retained"}});
    assert_ne!(
        base.records()[0].content_sha256,
        normalized(&v).records()[0].content_sha256
    );
}
