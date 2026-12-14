use kouhai_bridge::{
    canonical::{Fidelity, Field, Provenance, Version},
    importer::{
        import_file, normalize, normalize_with_limits, read_source_with_limits, source, validation,
        AdapterOptions, ImportLimits, TimestampUnit,
    },
    read_input, read_input_with_limit, sha256,
};
use serde_json::{json, Value};

fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "limit-fixture".into(),
        batch_label: "limit-test".into(),
        input_path_hint: Field::Missing,
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn conversation(id: usize, text: &str) -> Value {
    json!({
        "id": format!("c{id}"), "current_node": "n",
        "mapping": {"n": {
            "id": "n", "parent": null, "children": [],
            "message": {"id": format!("m{id}"), "author": {"role": "user"},
                "content": {"content_type": "text", "parts": [text]}}
        }}
    })
}

#[test]
fn canonical_default_accepts_over_two_mib_without_changing_legacy_cap() {
    let bytes =
        serde_json::to_vec(&json!([conversation(0, &"x".repeat(3 * 1024 * 1024))])).unwrap();
    assert!(bytes.len() > kouhai_bridge::MAX_BYTES);
    assert_eq!(kouhai_bridge::MAX_BYTES, 2 * 1024 * 1024);
    let normalized = normalize(&bytes, &options()).unwrap();
    assert_eq!(normalized.summary().messages, 1);
    assert_eq!(normalized.canonical().source.raw_utf8.as_bytes(), bytes);
    assert_eq!(normalized.canonical().source.sha256, sha256(&bytes));
    assert_eq!(normalized.limits(), ImportLimits::DEFAULT);
    assert_eq!(
        normalized.canonical().schema_version,
        Version::KouhaiCanonicalV2
    );
    assert_eq!(validation::validate(&normalized).fatal_count, 0);
}

#[test]
fn byte_limits_accept_exact_boundary_and_reject_one_more() {
    let bytes = serde_json::to_vec(&json!([conversation(0, "synthetic")])).unwrap();
    let limits = ImportLimits {
        max_bytes: bytes.len(),
        ..ImportLimits::DEFAULT
    };
    assert!(source::parse_with_limits(&bytes, &options(), limits).is_ok());
    let mut larger = bytes;
    larger.push(b' ');
    assert_eq!(
        source::parse_with_limits(&larger, &options(), limits)
            .err()
            .unwrap()
            .code,
        "input_too_large"
    );
    assert_eq!(
        source::parse(&vec![b' '; ImportLimits::DEFAULT.max_bytes + 1], &options())
            .err()
            .unwrap()
            .code,
        "input_too_large"
    );
}

#[test]
fn configured_conversation_limit_survives_normalization_and_revalidation() {
    let bytes = serde_json::to_vec(
        &(0..513)
            .map(|i| conversation(i, "synthetic"))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(
        normalize(&bytes, &options()).err().unwrap().code,
        "structure_limit"
    );
    let limits = ImportLimits {
        max_conversations: 513,
        ..ImportLimits::DEFAULT
    };
    let normalized = normalize_with_limits(&bytes, &options(), limits).unwrap();
    assert_eq!(normalized.summary().conversations, 513);
    assert_eq!(normalized.summary().messages, 513);
    assert_eq!(normalized.limits(), limits);
    let result = validation::validate(&normalized);
    assert_eq!(result.fatal_count, 0);
    assert_eq!(result.error_count, 0);
}

#[test]
fn node_limit_counts_all_conversations_and_is_configurable() {
    let bytes = serde_json::to_vec(&json!([
        {"mapping": {"a": {}, "b": {}}},
        {"mapping": {"c": {}, "d": {}}}
    ]))
    .unwrap();
    let limits = ImportLimits {
        max_nodes: 4,
        ..ImportLimits::DEFAULT
    };
    let adapted = source::parse_with_limits(&bytes, &options(), limits).unwrap();
    assert_eq!(
        adapted
            .events()
            .iter()
            .map(|e| e.nodes.len())
            .sum::<usize>(),
        4
    );
    assert_eq!(adapted.limits(), limits);
    assert_eq!(
        source::parse_with_limits(
            &bytes,
            &options(),
            ImportLimits {
                max_nodes: 3,
                ..limits
            }
        )
        .err()
        .unwrap()
        .code,
        "structure_limit"
    );
    let mapping: serde_json::Map<String, Value> =
        (0..4097).map(|i| (format!("n{i}"), json!({}))).collect();
    let bytes = serde_json::to_vec(&json!([{"mapping": mapping}])).unwrap();
    assert_eq!(
        source::parse(&bytes, &options()).err().unwrap().code,
        "structure_limit"
    );
    assert!(source::parse_with_limits(
        &bytes,
        &options(),
        ImportLimits {
            max_nodes: 4097,
            ..ImportLimits::DEFAULT
        }
    )
    .is_ok());
}

#[test]
fn invalid_limits_and_unknown_configuration_fields_are_rejected() {
    let defaults = ImportLimits::DEFAULT;
    for limits in [
        ImportLimits {
            max_bytes: 0,
            ..defaults
        },
        ImportLimits {
            max_bytes: ImportLimits::HARD_MAX.max_bytes + 1,
            ..defaults
        },
        ImportLimits {
            max_conversations: 0,
            ..defaults
        },
        ImportLimits {
            max_conversations: ImportLimits::HARD_MAX.max_conversations + 1,
            ..defaults
        },
        ImportLimits {
            max_nodes: 0,
            ..defaults
        },
        ImportLimits {
            max_nodes: ImportLimits::HARD_MAX.max_nodes + 1,
            ..defaults
        },
    ] {
        assert_eq!(limits.validate().unwrap_err().code, "invalid_import_limits");
        assert_eq!(
            normalize_with_limits(b"[]", &options(), limits)
                .err()
                .unwrap()
                .code,
            "invalid_import_limits"
        );
        assert!(
            serde_json::from_value::<ImportLimits>(serde_json::to_value(limits).unwrap()).is_err()
        );
    }
    for limits in [defaults, ImportLimits::HARD_MAX] {
        assert!(limits.validate().is_ok());
        assert_eq!(
            serde_json::from_value::<ImportLimits>(serde_json::to_value(limits).unwrap()).unwrap(),
            limits
        );
    }
    let mut unknown = serde_json::to_value(defaults).unwrap();
    unknown["unbounded"] = json!(true);
    assert!(serde_json::from_value::<ImportLimits>(unknown).is_err());
}

#[cfg(unix)]
#[test]
fn bounded_reader_keeps_no_symlink_and_legacy_size_guards() {
    use std::{
        fs,
        os::unix::fs::{symlink, MetadataExt, PermissionsExt},
        path::PathBuf,
    };
    struct TestDir(PathBuf);
    impl Drop for TestDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let temp = TestDir(
        std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-b7-limits-{}", uuid::Uuid::new_v4())),
    );
    fs::create_dir(&temp.0).unwrap();
    fs::set_permissions(&temp.0, fs::Permissions::from_mode(0o700)).unwrap();
    let source = temp.0.join("source.json");
    let bytes =
        serde_json::to_vec(&json!([conversation(0, &"x".repeat(3 * 1024 * 1024))])).unwrap();
    fs::write(&source, &bytes).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    let before = fs::metadata(&source).unwrap();
    assert_eq!(read_input(&source).unwrap_err().0, "input_too_large");
    assert_eq!(read_input_with_limit(&source, bytes.len()).unwrap(), bytes);
    assert_eq!(
        read_input_with_limit(&source, bytes.len() - 1)
            .unwrap_err()
            .0,
        "input_too_large"
    );
    assert_eq!(
        import_file(&source, &options()).unwrap().summary().messages,
        1
    );
    let link = temp.0.join("source-link.json");
    symlink(&source, &link).unwrap();
    assert_eq!(
        read_input_with_limit(&link, ImportLimits::DEFAULT.max_bytes)
            .unwrap_err()
            .0,
        "input_open_failed"
    );
    let dir_link = temp.0.join("dir-link");
    symlink(&temp.0, &dir_link).unwrap();
    assert!(read_input_with_limit(
        &dir_link.join("source.json"),
        ImportLimits::DEFAULT.max_bytes
    )
    .is_err());
    assert_eq!(
        read_input_with_limit(&temp.0, ImportLimits::DEFAULT.max_bytes)
            .unwrap_err()
            .0,
        "input_not_regular_file"
    );
    for max_bytes in [0, ImportLimits::HARD_MAX.max_bytes + 1, usize::MAX] {
        assert_eq!(
            read_input_with_limit(&source, max_bytes).unwrap_err().0,
            "invalid_input_limit"
        );
        assert_eq!(
            read_source_with_limits(
                &source,
                &options(),
                ImportLimits {
                    max_bytes,
                    ..ImportLimits::DEFAULT
                }
            )
            .err()
            .unwrap()
            .code,
            "invalid_import_limits"
        );
    }
    let after = fs::metadata(&source).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.mode(), after.mode());
    assert_eq!(before.mtime(), after.mtime());
    assert_eq!(before.mtime_nsec(), after.mtime_nsec());
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn capacity_version_changes_without_changing_message_identity_or_content() {
    let bytes = serde_json::to_vec(&json!([conversation(0, "same message")])).unwrap();
    let small = normalize(&bytes, &options()).unwrap();
    let mut padded = vec![b' '; 2 * 1024 * 1024];
    padded.extend_from_slice(&bytes);
    let large = normalize(&padded, &options()).unwrap();
    assert_eq!(small.canonical().schema_version, Version::KouhaiCanonicalV1);
    assert_eq!(large.canonical().schema_version, Version::KouhaiCanonicalV2);
    assert_ne!(
        small.canonical().source.sha256,
        large.canonical().source.sha256
    );
    assert_eq!(
        small.records()[0].canonical_id,
        large.records()[0].canonical_id
    );
    assert_eq!(
        small.records()[0].content_sha256,
        large.records()[0].content_sha256
    );
    assert!(validation::validate(&large).passed());
}
