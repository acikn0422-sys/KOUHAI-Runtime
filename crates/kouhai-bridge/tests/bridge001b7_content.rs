use kouhai_bridge::{
    canonical::{Block, EventKind, Fidelity, Field, Identity, IssueCode, Locator, Provenance},
    importer::{normalize, validation, AdapterOptions, Normalized, TimestampUnit},
    sha256,
};
use serde_json::{json, Value};

fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "structured-content-fixture".into(),
        batch_label: "structured-content-test".into(),
        input_path_hint: Field::Missing,
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn input(content: Value) -> Vec<u8> {
    serde_json::to_vec(&json!([{
        "id": "conversation", "current_node": "n",
        "mapping": {"n": {"id": "n", "parent": null, "children": [],
            "message": {"id": "message", "author": {"role": "assistant"}, "content": content}
        }}
    }]))
    .unwrap()
}
fn thoughts() -> Value {
    json!({
        "content_type": "thoughts", "source_analysis_msg_id": "unresolved-external-reference",
        "thoughts": [{"content": "Synthetic detail \"quoted\" 水", "summary": "Synthetic summary",
            "chunks": ["Synthetic chunk"], "finished": true}]
    })
}
fn message(n: &Normalized) -> &kouhai_bridge::canonical::Message {
    n.canonical().events[0].nodes[0].message.value().unwrap()
}
fn check_locator(bytes: &[u8], locator: &Locator, pointer: &str, expected: &Value) {
    let Locator::Json {
        pointer: actual,
        byte_range: [a, b],
    } = locator
    else {
        panic!("expected JSON source location");
    };
    assert_eq!(actual, pointer);
    assert_eq!(
        &serde_json::from_slice::<Value>(&bytes[*a..*b]).unwrap(),
        expected
    );
    let source: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(source.pointer(actual).unwrap(), expected);
}

#[test]
fn reasoning_recap_has_exact_text_locator_and_preserves_raw_type() {
    let text = "Synthetic recap \"quoted\" 水\nline";
    let bytes = input(json!({"content_type": "reasoning_recap", "content": text}));
    let normalized = normalize(&bytes, &options()).unwrap();
    let message = message(&normalized);
    let blocks = message.content.value().unwrap();
    assert_eq!(blocks.len(), 1);
    let Block::Text { text: actual, raw } = &blocks[0] else {
        panic!("expected text");
    };
    assert_eq!(actual, text);
    check_locator(
        &bytes,
        raw,
        "/0/mapping/n/message/content/content",
        &json!(text),
    );
    assert!(message.unhandled.iter().any(|locator| matches!(locator,
        Locator::Json { pointer, .. } if pointer == "/0/mapping/n/message/content/content_type")));
    assert_eq!(normalized.summary().messages, 1);
    assert_eq!(normalized.canonical().source.raw_utf8.as_bytes(), bytes);
    assert_eq!(normalized.canonical().source.sha256, sha256(&bytes));
    assert!(!normalized
        .canonical()
        .issues
        .iter()
        .any(|issue| issue.code == IssueCode::UnknownPayload));
}

#[test]
fn thoughts_project_content_and_retain_every_auxiliary_locator_without_graph_edges() {
    let content = thoughts();
    let bytes = input(content.clone());
    let normalized = normalize(&bytes, &options()).unwrap();
    let message = message(&normalized);
    let blocks = message.content.value().unwrap();
    assert_eq!(blocks.len(), 1);
    let Block::Text { text, raw } = &blocks[0] else {
        panic!("expected text");
    };
    assert_eq!(text, content["thoughts"][0]["content"].as_str().unwrap());
    check_locator(
        &bytes,
        raw,
        "/0/mapping/n/message/content/thoughts/0/content",
        &content["thoughts"][0]["content"],
    );
    for (tail, value) in [
        ("content_type", &content["content_type"]),
        ("source_analysis_msg_id", &content["source_analysis_msg_id"]),
        ("thoughts/0/summary", &content["thoughts"][0]["summary"]),
        ("thoughts/0/chunks", &content["thoughts"][0]["chunks"]),
        ("thoughts/0/finished", &content["thoughts"][0]["finished"]),
    ] {
        let pointer = format!("/0/mapping/n/message/content/{tail}");
        let locator = message
            .unhandled
            .iter()
            .find(|locator| {
                matches!(locator,
            Locator::Json { pointer: actual, .. } if actual == &pointer)
            })
            .unwrap();
        check_locator(&bytes, locator, &pointer, value);
    }
    assert_eq!(normalized.summary().nodes, 1);
    assert_eq!(normalized.summary().messages, 1);
    assert_eq!(
        normalized.canonical().events[0].nodes[0].parent,
        Field::Null
    );
    assert_eq!(
        normalized.canonical().events[0].nodes[0]
            .children
            .value()
            .unwrap()
            .len(),
        0
    );
    let validation = validation::validate(&normalized);
    assert_eq!(validation.fatal_count, 0);
    assert_eq!(validation.error_count, 0);
}

#[test]
fn empty_thoughts_is_an_explicit_empty_block_list_not_a_missing_message() {
    let mut content = thoughts();
    content["thoughts"] = json!([]);
    let normalized = normalize(&input(content), &options()).unwrap();
    assert_eq!(message(&normalized).content, Field::Value { value: vec![] });
    assert_eq!(normalized.summary().messages, 1);
    assert!(!normalized
        .canonical()
        .issues
        .iter()
        .any(|issue| issue.code == IssueCode::UnknownPayload));
}

#[test]
fn unrecognized_structured_shapes_remain_unknown_with_original_source() {
    let mut cases = vec![
        json!({"content_type": "reasoning_recap"}),
        json!({"content_type": "reasoning_recap", "content": null}),
        json!({"content_type": "reasoning_recap", "content": 3}),
        json!({"content_type": "reasoning_recap", "content": "kept", "new_field": true}),
    ];
    for (pointer, wrong) in [
        ("/source_analysis_msg_id", Value::Null),
        ("/thoughts", json!({})),
        ("/thoughts/0/content", json!(false)),
        ("/thoughts/0/summary", json!(1)),
        ("/thoughts/0/finished", json!("true")),
        ("/thoughts/0/chunks", json!([{"unknown": "chunk"}])),
    ] {
        let mut content = thoughts();
        *content.pointer_mut(pointer).unwrap() = wrong;
        cases.push(content);
    }
    let mut unknown_item = thoughts();
    unknown_item["thoughts"][0]["new_field"] = json!("preserve");
    cases.push(unknown_item);
    let mut missing_item = thoughts();
    missing_item["thoughts"][0]
        .as_object_mut()
        .unwrap()
        .remove("summary");
    cases.push(missing_item);
    for content in cases {
        let bytes = input(content.clone());
        let normalized = normalize(&bytes, &options()).unwrap();
        let Field::Unknown { raw } = &message(&normalized).content else {
            panic!("unsupported shape became text");
        };
        check_locator(&bytes, raw, "/0/mapping/n/message/content", &content);
        assert_eq!(normalized.canonical().source.raw_utf8.as_bytes(), bytes);
        assert_eq!(normalized.summary().messages, 1);
        assert!(normalized
            .canonical()
            .issues
            .iter()
            .any(|issue| issue.code == IssueCode::UnknownPayload));
    }
}

#[test]
fn auxiliary_metadata_changes_digest_without_changing_message_identity() {
    let original = normalize(&input(thoughts()), &options()).unwrap();
    for (pointer, changed) in [
        ("/source_analysis_msg_id", json!("other-reference")),
        ("/thoughts/0/summary", json!("Other synthetic summary")),
        ("/thoughts/0/chunks", json!(["Other synthetic chunk"])),
        ("/thoughts/0/finished", json!(false)),
    ] {
        let mut content = thoughts();
        *content.pointer_mut(pointer).unwrap() = changed;
        let updated = normalize(&input(content), &options()).unwrap();
        assert_eq!(
            original.records()[0].canonical_id,
            updated.records()[0].canonical_id
        );
        assert_ne!(
            original.records()[0].content_sha256,
            updated.records()[0].content_sha256
        );
    }
}

#[test]
fn exact_empty_entries_are_opaque_and_default_validation_rejects_them() {
    let bytes = b"[ {}, {\n }, {\"id\":\"still-a-conversation\",\"mapping\":{}} ]";
    let normalized = normalize(bytes, &options()).unwrap();
    assert_eq!(normalized.canonical().events.len(), 3);
    for (index, event) in normalized.canonical().events[..2].iter().enumerate() {
        assert_eq!(event.kind, EventKind::OpaqueDocument);
        assert_eq!(event.identity, Identity::Unresolved);
        assert_eq!(event.external_id, Field::Missing);
        assert!(event.nodes.is_empty());
        check_locator(bytes, &event.raw, &format!("/{index}"), &json!({}));
        assert_eq!(event.unhandled, vec![event.raw.clone()]);
    }
    assert_eq!(
        normalized.canonical().events[2].kind,
        EventKind::ConversationSnapshot
    );
    assert_eq!(normalized.summary().conversations, 1);
    assert_eq!(normalized.summary().messages, 0);
    assert_eq!(normalized.canonical().source.raw_utf8.as_bytes(), bytes);
    assert!(validation::validate(&normalized).error_count > 0);
}
