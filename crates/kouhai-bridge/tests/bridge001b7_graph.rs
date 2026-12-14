//! Synthetic-only acceptance for absent children and strict explicit graph claims.
use kouhai_bridge::canonical::{Fidelity, Field, IssueCode, PathStatus, Provenance};
use kouhai_bridge::importer::{
    self, graph::GraphStatus, AdapterOptions, Normalized, TimestampUnit,
};
use serde_json::{json, Value};

const PARENT_ONLY: &[u8] =
    include_bytes!("../../../examples/bridge001b7/parent-only-branches.json");

fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "b7-graph-synthetic".into(),
        batch_label: "synthetic-parent-only".into(),
        input_path_hint: Field::Missing,
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn fixture() -> Value {
    serde_json::from_slice(PARENT_ONLY).unwrap()
}
fn normalize(value: &Value) -> Normalized {
    importer::normalize(&serde_json::to_vec(value).unwrap(), &options()).unwrap()
}
fn has(n: &Normalized, issue: IssueCode) -> bool {
    n.canonical().issues.iter().any(|i| i.code == issue)
}
fn rejected(n: &Normalized) {
    assert!(!importer::validation::validate(n).passed());
    assert_eq!(
        n.canonical().events[0].active_path.status,
        PathStatus::Unresolved
    );
}
fn keys(n: &Normalized, indices: &[usize]) -> Vec<String> {
    indices
        .iter()
        .map(|&i| n.canonical().events[0].nodes[i].mapping_key.clone())
        .collect()
}

#[test]
fn parent_only_retains_source_fields_branches_and_resolves_selected_path() {
    let n = importer::normalize(PARENT_ONLY, &options()).unwrap();
    let e = &n.canonical().events[0];
    let graph = &n.graphs()[0];
    assert_eq!(n.canonical().source.raw_utf8.as_bytes(), PARENT_ONLY);
    assert!(e.nodes.iter().all(|node| node.children == Field::Missing));
    assert_eq!(graph.status, GraphStatus::Tree);
    assert_eq!(
        keys(&n, &graph.traversal),
        ["z-root", "u", "a-response", "a-final", "z-response"]
    );
    assert_eq!(
        keys(&n, &graph.source_order),
        ["z-root", "u", "z-response", "a-response", "a-final"]
    );
    assert_eq!(keys(&n, &graph.branch_points), ["u"]);
    assert_eq!(graph.parent_derived_children, (0..5).collect::<Vec<_>>());
    assert!(graph.unreachable.is_empty());
    assert_eq!(e.active_path.node_keys, ["z-root", "u", "z-response"]);
    assert_eq!(e.active_path.status, PathStatus::Resolved);
    assert_eq!(n.records().len(), 4);
    let validation = importer::validation::validate(&n);
    assert!(validation.passed());
    let observations: Vec<_> = validation
        .diagnostics
        .iter()
        .filter(|d| d.code == "parent_derived_children")
        .collect();
    assert_eq!(observations.len(), 5);
    assert!(observations
        .iter()
        .all(|d| d.severity == importer::validation::Severity::Info));
}

#[test]
fn mixed_children_keep_identity_content_and_branch_order() {
    let missing = normalize(&fixture());
    let mut value = fixture();
    value[0]["mapping"]["z-root"]["children"] = json!(["u"]);
    value[0]["mapping"]["u"]["children"] = json!(["z-response", "a-response"]);
    value[0]["mapping"]["a-final"]["children"] = json!([]);
    let mixed = normalize(&value);
    assert!(importer::validation::validate(&mixed).passed());
    assert_eq!(missing.graphs()[0].traversal, mixed.graphs()[0].traversal);
    assert_eq!(
        missing.graphs()[0].branch_points,
        mixed.graphs()[0].branch_points
    );
    assert_eq!(
        keys(&mixed, &mixed.graphs()[0].parent_derived_children),
        ["a-response", "z-response"]
    );
    for (a, b) in missing.records().iter().zip(mixed.records()) {
        assert_eq!(a.canonical_id, b.canonical_id);
        assert_eq!(a.content_sha256, b.content_sha256);
    }
}

#[test]
fn explicit_empty_children_are_not_repaired_from_parent() {
    let mut value = fixture();
    value[0]["mapping"]["u"]["children"] = json!([]);
    let n = normalize(&value);
    rejected(&n);
    assert!(has(&n, IssueCode::EdgeMismatch));
    assert_eq!(n.graphs()[0].unreachable.len(), 3);
    assert_eq!(n.graphs()[0].traversal.len(), 5);
    assert!(!keys(&n, &n.graphs()[0].parent_derived_children).contains(&"u".into()));
}

#[test]
fn null_and_unknown_children_do_not_receive_missing_field_fallback() {
    for children in [Value::Null, json!("not-an-array"), json!(7)] {
        let mut value = fixture();
        value[0]["mapping"]["u"]["children"] = children;
        let n = normalize(&value);
        rejected(&n);
        assert!(has(&n, IssueCode::MissingField));
        assert!(has(&n, IssueCode::EdgeMismatch));
        assert!(!keys(&n, &n.graphs()[0].parent_derived_children).contains(&"u".into()));
    }
}

#[test]
fn dangling_missing_and_invalid_parents_remain_unreliable() {
    for parent in [Some(json!("absent")), None, Some(json!(7))] {
        let mut value = fixture();
        let node = value[0]["mapping"]["a-response"].as_object_mut().unwrap();
        node.remove("parent");
        if let Some(parent) = parent {
            node.insert("parent".into(), parent);
        }
        let n = normalize(&value);
        rejected(&n);
        assert_eq!(n.graphs()[0].status, GraphStatus::Unreliable);
        assert_eq!(n.graphs()[0].unreachable.len(), 2);
        assert_eq!(n.graphs()[0].traversal.len(), 5);
        assert!(has(&n, IssueCode::DanglingParent) || has(&n, IssueCode::MissingField));
    }
}

#[test]
fn disconnected_parent_cycle_and_self_cycle_are_detected() {
    let mut value = fixture();
    value[0]["mapping"]["a-response"]["parent"] = json!("a-final");
    let n = normalize(&value);
    rejected(&n);
    assert!(has(&n, IssueCode::Cycle));
    assert_eq!(n.graphs()[0].unreachable.len(), 2);
    assert_eq!(n.graphs()[0].traversal.len(), 5);
    let mut value = fixture();
    value[0]["mapping"]["u"]["parent"] = json!("u");
    let n = normalize(&value);
    rejected(&n);
    assert!(has(&n, IssueCode::Cycle));
    assert_eq!(n.graphs()[0].traversal.len(), 5);
}

#[test]
fn explicit_children_dangling_duplicate_mismatch_and_child_only_cycle_are_rejected() {
    for (key, children, expected) in [
        ("u", json!(["absent"]), IssueCode::DanglingChild),
        (
            "u",
            json!(["a-response", "a-response", "z-response"]),
            IssueCode::EdgeMismatch,
        ),
        (
            "u",
            json!(["a-final", "a-response", "z-response"]),
            IssueCode::EdgeMismatch,
        ),
        ("z-response", json!(["u"]), IssueCode::Cycle),
    ] {
        let mut value = fixture();
        value[0]["mapping"][key]["children"] = children;
        let n = normalize(&value);
        rejected(&n);
        assert!(has(&n, expected));
        assert_eq!(n.graphs()[0].traversal.len(), 5);
    }
}

#[test]
fn duplicate_embedded_node_ids_and_message_ids_are_blocking() {
    let mut value = fixture();
    value[0]["mapping"]["a-response"]["id"] = json!("z-response");
    let n = normalize(&value);
    let validation = importer::validation::validate(&n);
    assert!(!validation.passed());
    assert_eq!(
        validation
            .diagnostics
            .iter()
            .filter(|d| d.code == "duplicate_source_node_id"
                && d.severity == importer::validation::Severity::Error)
            .count(),
        2
    );
    let mut value = fixture();
    value[0]["mapping"]["a-response"]["message"]["id"] = json!("msg-z-response");
    let n = normalize(&value);
    assert!(!importer::validation::validate(&n).passed());
    assert!(has(&n, IssueCode::DuplicateIdentity));
}

#[test]
fn unique_embedded_alias_keeps_existing_warning_without_overriding_mapping_identity() {
    let mut value = fixture();
    value[0]["mapping"]["u"]["id"] = json!("unique-embedded-alias");
    let n = normalize(&value);
    assert!(has(&n, IssueCode::NodeIdMismatch));
    assert!(importer::validation::validate(&n).passed());
    assert_eq!(
        n.canonical().events[0].active_path.node_keys,
        ["z-root", "u", "z-response"]
    );
}

#[test]
fn invalid_selection_does_not_claim_a_resolved_path_and_multiple_roots_stay_a_forest() {
    for current in [None, Some(Value::Null), Some(json!("absent"))] {
        let mut value = fixture();
        value[0].as_object_mut().unwrap().remove("current_node");
        if let Some(current) = current {
            value[0]["current_node"] = current;
        }
        let n = normalize(&value);
        rejected(&n);
        assert!(has(&n, IssueCode::InvalidCurrentNode));
        assert_eq!(n.graphs()[0].traversal.len(), 5);
    }
    let mut value = fixture();
    value[0]["mapping"]["a-response"]["parent"] = Value::Null;
    let n = normalize(&value);
    assert_eq!(n.graphs()[0].status, GraphStatus::Forest);
    assert_eq!(n.graphs()[0].roots.len(), 2);
    assert!(n.graphs()[0].unreachable.is_empty());
    assert_eq!(
        n.canonical().events[0].active_path.status,
        PathStatus::Unresolved
    );
}

#[test]
fn long_parent_only_chain_is_iterative_and_deterministic() {
    let mut mapping = serde_json::Map::new();
    for i in 0..2000 {
        mapping.insert(
            format!("n{i:04}"),
            json!({
                "id": format!("n{i:04}"),
                "parent": if i == 0 { Value::Null } else { json!(format!("n{:04}", i - 1)) },
                "message": null
            }),
        );
    }
    let value =
        json!([{"id":"synthetic-long-parent-only", "current_node":"n1999", "mapping":mapping}]);
    let a = normalize(&value);
    let b = normalize(&value);
    assert!(a == b);
    assert_eq!(a.graphs()[0].status, GraphStatus::Tree);
    assert_eq!(a.graphs()[0].traversal.len(), 2000);
    assert_eq!(a.graphs()[0].parent_derived_children.len(), 2000);
    assert_eq!(a.canonical().events[0].active_path.node_keys.len(), 2000);
}
