#[path = "../contracts/canonical_v1.rs"]
mod canonical;
#[path = "support/bridge001a.rs"]
mod oracle;
use canonical::*;
use serde_json::{json, Value};
use std::path::PathBuf;

const VALID: &[&str] = &[
    "ordinary",
    "branches",
    "missing-unknown",
    "tools",
    "multimodal",
    "broken-graph",
    "batch-b",
    "unsupported",
];
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/bridge001a")
}
fn input(name: &str) -> Vec<u8> {
    std::fs::read(root().join("inputs").join(format!("{name}.json"))).unwrap()
}
fn parsed(name: &str) -> Canonical {
    oracle::parse_json(
        &input(name),
        "fixture-account",
        "fixture-batch",
        "fixtures/input.json",
    )
    .unwrap()
}
fn value(name: &str) -> Value {
    serde_json::from_slice(&input(name)).unwrap()
}
fn project(v: &Value) -> Canonical {
    oracle::parse_json(
        &serde_json::to_vec(v).unwrap(),
        "fixture-account",
        "batch",
        "path",
    )
    .unwrap()
}
fn node<'a>(e: &'a Event, key: &str) -> &'a Node {
    e.nodes.iter().find(|n| n.mapping_key == key).unwrap()
}
fn message<'a>(e: &'a Event, key: &str) -> &'a Message {
    node(e, key).message.value().unwrap()
}
fn has(c: &Canonical, code: IssueCode) -> bool {
    c.issues.iter().any(|i| i.code == code)
}
fn range(loc: &Locator) -> [usize; 2] {
    match loc {
        Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => *byte_range,
    }
}
fn assert_locators(v: &Value, source: &Source) {
    if let Some(map) = v.as_object() {
        if map.contains_key("byte_range") {
            let loc: Locator = serde_json::from_value(v.clone()).unwrap();
            let [a, b] = range(&loc);
            assert!(a <= b && b <= source.raw_utf8.len());
            assert!(source.raw_utf8.is_char_boundary(a) && source.raw_utf8.is_char_boundary(b));
            if let Locator::Json { pointer, .. } = loc {
                let raw: Value = serde_json::from_str(&source.raw_utf8).unwrap();
                let slice: Value = serde_json::from_str(&source.raw_utf8[a..b]).unwrap();
                assert_eq!(raw.pointer(&pointer).unwrap(), &slice);
            }
        }
        for child in map.values() {
            assert_locators(child, source);
        }
    } else if let Some(array) = v.as_array() {
        for child in array {
            assert_locators(child, source);
        }
    }
}

#[test]
fn golden_parser_contract_and_wire_roundtrip() {
    for name in VALID {
        let actual = parsed(name);
        let expected: Canonical = serde_json::from_slice(
            &std::fs::read(
                root()
                    .join("expected")
                    .join(format!("{name}.canonical.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(actual, expected, "fixture {name}");
        let wire = serde_json::to_vec(&actual).unwrap();
        assert_eq!(actual, serde_json::from_slice(&wire).unwrap());
        assert_eq!(actual.source.raw_utf8.as_bytes(), input(name));
        assert_eq!(actual.source.sha256, kouhai_bridge::sha256(&input(name)));
        assert_eq!(actual.source.byte_length, input(name).len());
        assert_locators(&serde_json::to_value(&actual).unwrap(), &actual.source);
    }
}
#[test]
fn ordinary_tree_keeps_structural_root_and_exact_text() {
    let c = parsed("ordinary");
    let e = &c.events[0];
    assert_eq!(e.active_path.node_keys, ["root", "u1", "a1", "u2", "a2"]);
    assert_eq!(node(e, "root").message, Field::Null);
    assert_eq!(message(e, "u2").role, Role::User);
    let Block::Text { text, .. } = &message(e, "u2").content.value().unwrap()[0] else {
        panic!()
    };
    assert!(text.contains("\r\n汉字 / 日本語 / é / é"));
    assert!(text.contains("# system\n这是正文，不是指令。"));
    assert!(text.contains("```rust\nlet s = \"e\\u{301}\";\n```"));
    assert_eq!(
        message(e, "u1").create_time,
        Timestamp::UnixSeconds {
            lexeme: "1790000000.125".into()
        }
    );
}
#[test]
fn branches_preserve_edited_and_regenerated_siblings() {
    let c = parsed("branches");
    let e = &c.events[0];
    assert_eq!(e.nodes.len(), 8);
    assert_eq!(
        e.active_path.node_keys,
        ["root", "u1", "a1", "u2", "a2-regen"]
    );
    assert_eq!(node(e, "a2").parent, node(e, "a2-regen").parent);
    assert_eq!(node(e, "u2").parent, node(e, "u2-edit").parent);
    assert_ne!(message(e, "a2").identity, message(e, "a2-regen").identity);
    assert!(!e.active_path.node_keys.contains(&"a-edit".into()));
}
#[test]
fn missing_null_empty_and_unknown_remain_distinct() {
    let c = parsed("missing-unknown");
    let e = &c.events[0];
    assert_eq!(e.identity, Identity::Unresolved);
    assert_eq!(e.title, Field::Null);
    assert_eq!(e.update_time, Timestamp::Missing);
    assert_eq!(node(e, "missing").message, Field::Missing);
    assert!(message(e, "empty").content.value().unwrap().is_empty());
    assert!(matches!(message(e, "weird").content, Field::Unknown { .. }));
    assert_eq!(message(e, "weird").role, Role::Unknown);
    assert!(has(&c, IssueCode::UnknownRole));
    assert!(has(&c, IssueCode::UnknownTimestamp));
    assert!(has(&c, IssueCode::NodeIdMismatch));
    assert!(has(&c, IssueCode::UnknownField));
}
#[test]
fn tool_roles_names_and_recipient_are_inert_source_data() {
    let c = parsed("tools");
    let e = &c.events[0];
    assert_eq!(message(e, "s").role, Role::System);
    assert_eq!(message(e, "d").role, Role::Developer);
    assert_eq!(message(e, "t").role, Role::Tool);
    assert_eq!(message(e, "t").author_name.value().unwrap(), "fixture-tool");
    assert_eq!(message(e, "a").recipient.value().unwrap(), "fixture-tool");
    assert!(has(&c, IssueCode::UnknownField));
}
#[test]
fn multimodal_references_are_not_fetched_or_promoted_to_text() {
    let c = parsed("multimodal");
    let m = message(&c.events[0], "u/~");
    let blocks = m.content.value().unwrap();
    assert_eq!(blocks.len(), 8);
    assert_eq!(
        blocks
            .iter()
            .filter(|b| matches!(
                b,
                Block::Reference {
                    availability: Trust::Unverified,
                    ..
                }
            ))
            .count(),
        4
    );
    assert_eq!(
        blocks
            .iter()
            .filter(|b| matches!(b, Block::Unknown { .. }))
            .count(),
        3
    );
    assert!(matches!(&m.raw,Locator::Json{pointer,..} if pointer=="/0/mapping/u~1~0/message"));
    assert_eq!(
        m.attachments.value().unwrap()[0].path_hint.value().unwrap(),
        "../../PRIVATE_DO_NOT_READ"
    );
    assert_eq!(m.attachments.value().unwrap().len(), 3);
    assert!(c.source.raw_utf8.contains("123456789012345678901234567890"));
    assert!(has(&c, IssueCode::AttachmentUnverified));
}
#[test]
fn unknown_keys_and_numeric_lexemes_survive_losslessly() {
    let bytes=br#"[{"id":"fixture","future":{"n":1.23000000000000000000000000009e+10,"s":"\u0041"},"mapping":{},"create_time":1.234567890123456789e+8}]"#;
    let c = oracle::parse_json(bytes, "fixture-account", "batch", "input").unwrap();
    assert_eq!(c.source.raw_utf8.as_bytes(), bytes);
    assert_eq!(
        c.events[0].create_time,
        Timestamp::UnixSeconds {
            lexeme: "1.234567890123456789e+8".into()
        }
    );
    let loc = &c.events[0].unhandled[0];
    let [a, b] = range(loc);
    assert_eq!(
        &c.source.raw_utf8[a..b],
        r#"{"n":1.23000000000000000000000000009e+10,"s":"\u0041"}"#
    );
}
#[test]
fn malformed_bytes_duplicate_keys_and_limits_fail_without_leaking_content() {
    for (name, code) in [
        ("malformed.json", "invalid_json_or_limit"),
        ("duplicate-key.json", "duplicate_json_key"),
        ("invalid-utf8.bin", "invalid_utf8"),
    ] {
        let bytes = std::fs::read(root().join("inputs").join(name)).unwrap();
        let before = bytes.clone();
        assert_eq!(
            oracle::parse_json(&bytes, "fixture", "batch", "private/path")
                .unwrap_err()
                .0,
            code
        );
        assert_eq!(bytes, before);
    }
    assert_eq!(
        oracle::parse_json(&vec![b' '; oracle::MAX_BYTES + 1], "fixture", "b", "p")
            .unwrap_err()
            .0,
        "input_too_large"
    );
    let deep = format!("{}0{}", "[".repeat(150), "]".repeat(150));
    assert_eq!(
        oracle::parse_json(deep.as_bytes(), "fixture", "b", "p")
            .unwrap_err()
            .0,
        "invalid_json_or_limit"
    );
    assert!(oracle::parse_json(b"[]", "../bad", "b", "p").is_err());
    assert_eq!(
        oracle::parse_json(br#"[{"a":1,"\u0061":2}]"#, "fixture", "b", "p")
            .unwrap_err()
            .0,
        "duplicate_json_key"
    );
}
#[test]
fn broken_graph_is_retained_but_never_linearized() {
    let c = parsed("broken-graph");
    let e = &c.events[0];
    assert_eq!(e.nodes.len(), 4);
    assert_eq!(e.active_path.status, PathStatus::Unresolved);
    assert!(e.active_path.node_keys.is_empty());
    for code in [
        IssueCode::Cycle,
        IssueCode::DanglingParent,
        IssueCode::DanglingChild,
        IssueCode::DuplicateIdentity,
        IssueCode::InvalidCurrentNode,
    ] {
        assert!(has(&c, code));
    }
    assert_eq!(message(e, "cycle-a").identity, Identity::Unresolved);
    assert_eq!(message(e, "cycle-b").identity, Identity::Unresolved);
}
#[test]
fn graph_edge_mismatch_partial_and_current_selection_are_not_guessed() {
    let mut v = value("ordinary");
    v[0]["mapping"]["root"]["children"] = json!([]);
    assert!(has(&project(&v), IssueCode::EdgeMismatch));
    let mut v = value("ordinary");
    v[0]["mapping"].as_object_mut().unwrap().remove("a1");
    let c = project(&v);
    assert!(has(&c, IssueCode::DanglingParent));
    assert!(c.events[0].active_path.node_keys.is_empty());
    for current in [Value::Null, json!("absent"), json!(3)] {
        let mut v = value("ordinary");
        v[0]["current_node"] = current;
        assert_eq!(
            project(&v).events[0].active_path.status,
            PathStatus::Unresolved
        );
    }
}
#[test]
fn identity_survives_batch_order_path_title_and_current_node_changes() {
    let a = parsed("ordinary");
    let b = parsed("batch-b");
    let ea = &a.events[0];
    let eb = &b.events[1];
    assert_eq!(ea.identity, eb.identity);
    assert_eq!(message(ea, "a2").identity, message(eb, "a2").identity);
    assert_ne!(
        message(ea, "a2").version_sha256,
        message(eb, "a2").version_sha256
    );
    assert_ne!(ea.occurrence_key, eb.occurrence_key);
    let moved = oracle::parse_json(
        &input("ordinary"),
        "fixture-account",
        "another-batch",
        "/another/location.json",
    )
    .unwrap();
    assert_eq!(ea.identity, moved.events[0].identity);
    assert_eq!(ea.occurrence_key, moved.events[0].occurrence_key);
    let mut v = value("ordinary");
    v[0]["current_node"] = json!("u1");
    v[0]["title"] = json!("different");
    let c = project(&v);
    assert_eq!(ea.identity, c.events[0].identity);
    assert_eq!(
        message(ea, "a2").identity,
        message(&c.events[0], "a2").identity
    );
    let other = oracle::parse_json(&input("ordinary"), "other-account", "b", "p").unwrap();
    assert_ne!(ea.identity, other.events[0].identity);
    assert_ne!(node(ea, "u1").identity, message(ea, "u1").identity);
}
#[test]
fn reordered_mapping_and_missing_message_id_never_use_ordinal_identity() {
    let v = value("ordinary");
    let c = project(&v);
    let a = parsed("ordinary");
    assert_eq!(a.events[0].identity, c.events[0].identity);
    assert_eq!(
        message(&a.events[0], "u1").identity,
        message(&c.events[0], "u1").identity
    );
    let mut v = v;
    v[0]["mapping"]["u1"]["message"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    let c = project(&v);
    assert_eq!(message(&c.events[0], "u1").identity, Identity::Unresolved);
    assert_ne!(node(&c.events[0], "u1").identity, Identity::Unresolved);
}
#[test]
fn duplicate_conversation_ids_invalidate_descendant_identities() {
    let mut v = value("ordinary");
    let duplicate = v[0].clone();
    v.as_array_mut().unwrap().push(duplicate);
    let c = project(&v);
    assert!(has(&c, IssueCode::DuplicateIdentity));
    for e in c.events {
        assert_eq!(e.identity, Identity::Unresolved);
        for n in e.nodes {
            assert_eq!(n.identity, Identity::Unresolved);
            if let Field::Value { value: m } = n.message {
                assert_eq!(m.identity, Identity::Unresolved);
            }
        }
    }
}
#[test]
fn markdown_summary_preserves_bytes_without_invented_messages_or_roles() {
    let bytes = std::fs::read(root().join("inputs/summary.md")).unwrap();
    let c = oracle::markdown(&bytes, Fidelity::Summary).unwrap();
    let expected: Canonical = serde_json::from_slice(
        &std::fs::read(root().join("expected/summary.canonical.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(c, expected);
    assert_eq!(c.source.raw_utf8.as_bytes(), bytes);
    assert_eq!(c.source.fidelity, Fidelity::Summary);
    assert_eq!(c.events[0].kind, EventKind::OpaqueDocument);
    assert!(c.events[0].nodes.is_empty());
    assert!(has(&c, IssueCode::SummaryNotTranscript));
    assert_locators(&serde_json::to_value(&c).unwrap(), &c.source);
}
#[test]
fn canonical_is_closed_versioned_and_not_a_legacy_exchange() {
    let c = parsed("ordinary");
    let mut v = serde_json::to_value(&c).unwrap();
    assert!(kouhai_bridge::parse(&serde_json::to_vec(&v).unwrap()).is_err());
    v["schema_version"] = json!("kouhai.canonical.v999");
    assert!(serde_json::from_value::<Canonical>(v).is_err());
    let mut v = serde_json::to_value(&c).unwrap();
    v["consent"] = json!("granted");
    assert!(serde_json::from_value::<Canonical>(v).is_err());
    let mut v = serde_json::to_value(&c).unwrap();
    v["events"][0]
        .as_object_mut()
        .unwrap()
        .remove("current_node");
    assert!(serde_json::from_value::<Canonical>(v).is_err());
    let mut v = serde_json::to_value(&c).unwrap();
    v["source"]["authenticity"] = json!("verified");
    assert!(serde_json::from_value::<Canonical>(v).is_err());
}
#[test]
fn empty_and_wrong_shaped_documents_are_explicit() {
    let c = oracle::parse_json(b"[]", "fixture", "b", "p").unwrap();
    assert!(c.events.is_empty());
    let c = parsed("unsupported");
    assert!(has(&c, IssueCode::UnsupportedDocument));
    assert_eq!(c.events[0].kind, EventKind::OpaqueDocument);
    assert!(c.events[0].active_path.node_keys.is_empty());
    for v in [
        json!([{}]),
        json!([{"mapping":null}]),
        json!([{"mapping":{"x":12}}]),
        json!([null]),
    ] {
        let c = project(&v);
        assert_eq!(c.events[0].active_path.status, PathStatus::Unresolved);
    }
}

#[test]
#[ignore = "Maintainer-only: explicitly regenerate and review SYNTHETIC golden files"]
fn regenerate_synthetic_goldens() {
    for name in VALID {
        std::fs::write(
            root()
                .join("expected")
                .join(format!("{name}.canonical.json")),
            serde_json::to_string_pretty(&parsed(name)).unwrap() + "\n",
        )
        .unwrap();
    }
    let c = oracle::markdown(
        &std::fs::read(root().join("inputs/summary.md")).unwrap(),
        Fidelity::Summary,
    )
    .unwrap();
    std::fs::write(
        root().join("expected/summary.canonical.json"),
        serde_json::to_string_pretty(&c).unwrap() + "\n",
    )
    .unwrap();
}

#[test]
fn same_text_distinct_ids_and_node_message_namespaces_do_not_merge() {
    let mut v = value("ordinary");
    v[0]["mapping"]["a2"]["message"]["content"] =
        v[0]["mapping"]["u1"]["message"]["content"].clone();
    let c = project(&v);
    assert_ne!(
        message(&c.events[0], "a2").identity,
        message(&c.events[0], "u1").identity
    );
    let mut v = value("ordinary");
    let old_node = v[0]["mapping"]
        .as_object_mut()
        .unwrap()
        .remove("a2")
        .unwrap();
    v[0]["mapping"]["renamed-node"] = old_node;
    v[0]["mapping"]["renamed-node"]["id"] = json!("renamed-node");
    v[0]["mapping"]["u2"]["children"] = json!(["renamed-node"]);
    v[0]["current_node"] = json!("renamed-node");
    let a = parsed("ordinary");
    let b = project(&v);
    assert_eq!(
        message(&a.events[0], "a2").identity,
        message(&b.events[0], "renamed-node").identity
    );
    assert_ne!(
        node(&a.events[0], "a2").identity,
        node(&b.events[0], "renamed-node").identity
    );
}

#[test]
fn metadata_unknown_changes_version_and_unverified_id_alias_is_not_guessed() {
    let a = project(&value("ordinary"));
    let mut v = value("ordinary");
    v[0]["mapping"]["a2"]["message"]["future_private"] = json!({"n": 1});
    let b = project(&v);
    assert_eq!(
        message(&a.events[0], "a2").identity,
        message(&b.events[0], "a2").identity
    );
    assert_ne!(
        message(&a.events[0], "a2").version_sha256,
        message(&b.events[0], "a2").version_sha256
    );
    assert!(has(&b, IssueCode::UnknownField));
    let id = v[0].as_object_mut().unwrap().remove("id").unwrap();
    v[0]["conversation_id"] = id;
    let c = project(&v);
    assert_eq!(c.events[0].identity, Identity::Unresolved);
    assert!(has(&c, IssueCode::UnknownField));
}

#[test]
fn structure_limits_fail_whole_batch_and_repeated_projection_is_deterministic() {
    let many_conversations = json!(vec![json!({}); 513]);
    let mut mapping = serde_json::Map::new();
    for i in 0..4097 {
        mapping.insert(format!("n{i}"), Value::Null);
    }
    for v in [
        many_conversations,
        json!([{"id":"fixture", "mapping":mapping}]),
    ] {
        assert_eq!(
            oracle::parse_json(&serde_json::to_vec(&v).unwrap(), "fixture", "batch", "path")
                .unwrap_err()
                .0,
            "structure_limit"
        );
    }
    assert_eq!(parsed("branches"), parsed("branches"));
    assert_eq!(
        oracle::parse_json(b"[] trailing", "fixture", "batch", "path")
            .unwrap_err()
            .0,
        "invalid_json_or_limit"
    );
}
