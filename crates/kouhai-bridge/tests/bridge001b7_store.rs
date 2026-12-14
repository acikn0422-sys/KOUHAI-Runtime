//! Synthetic payloads exercising claimed-export provenance in new isolated archives.
//! No real export paths, existing archives, or production Memory Core are opened.
#![cfg(unix)]
use kouhai_bridge::{
    archive::{canonical_import as ci, Archive},
    canonical::{Fidelity, Field, Provenance},
    importer::{report::ImportReport, AdapterOptions, ImportLimits, TimestampUnit},
    sha256,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-b7-store-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }
    fn target(&self) -> PathBuf {
        self.0.join("archive")
    }
    fn source(&self) -> PathBuf {
        self.0.join("synthetic-export.json")
    }
    fn write(&self, value: &Value) {
        fs::write(self.source(), serde_json::to_vec(value).unwrap()).unwrap();
        fs::set_permissions(self.source(), fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn setup(&self) {
        ci::init_isolated(&self.target()).unwrap();
        self.write(&fixture());
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn fixture() -> Value {
    let mut value: Value = serde_json::from_slice(include_bytes!(
        "../../../examples/bridge001b7/parent-only-branches.json"
    ))
    .unwrap();
    value.as_array_mut().unwrap().insert(0, json!({}));
    value
}
fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "b7-synthetic-claimed-export-test".into(),
        batch_label: "import".into(),
        input_path_hint: Field::Missing,
        provenance: Provenance::ClaimedOriginalExport,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn config() -> ci::ImportConfig {
    ci::ImportConfig {
        limits: ImportLimits::default(),
        quarantine_empty_entries: true,
        isolated_real: true,
    }
}
fn import(t: &TestDir, commit: bool) -> ImportReport {
    ci::import_with_config(&t.source(), &options(), Some(&t.target()), commit, config())
}
fn db(t: &TestDir) -> Connection {
    Connection::open_with_flags(
        t.target().join("index.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}
fn count(t: &TestDir, table: &str) -> i64 {
    db(t)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
type FileState = (String, u64, u32, u64, i64, i64);
fn snapshot(root: &Path) -> BTreeMap<String, FileState> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, FileState>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let digest = if meta.is_dir() {
                walk(root, &path, out);
                "directory".into()
            } else {
                sha256(&fs::read(&path).unwrap())
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_string_lossy().into(),
                (
                    digest,
                    meta.len(),
                    meta.mode(),
                    meta.ino(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                ),
            );
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    result
}
fn cli(t: &TestDir, command: &str, extra: &[&str], failpoint: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
    child
        .env_remove("KOUHAI_CANONICAL_FAILPOINT")
        .args(["bridge", command, "--target"])
        .arg(t.target());
    if command == "import" {
        child.arg("--source").arg(t.source()).args([
            "--namespace",
            "b7-synthetic-claimed-export-test",
            "--source-type",
            "chatgpt-export",
            "--isolated-real",
            "--quarantine-empty-entries",
            "--json",
        ]);
    } else if command == "recover" {
        child.arg("--json");
    }
    child.args(extra);
    if let Some(point) = failpoint {
        child.env("KOUHAI_CANONICAL_FAILPOINT", point);
    }
    child.output().unwrap()
}
fn report(output: &Output) -> ImportReport {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "invalid report: {} / {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
fn committed(t: &TestDir) -> ImportReport {
    let r = import(t, true);
    assert_eq!(
        r.final_status,
        "committed",
        "{}",
        serde_json::to_string(&r).unwrap()
    );
    r
}

/// Independent byte, manifest and SQLite checks; does not substitute for ci::verify.
fn check_persisted(t: &TestDir, r: &ImportReport) {
    let batch = r.batch_id.as_ref().unwrap();
    let root = t.target().join("canonical-import");
    let manifest_bytes = fs::read(root.join(format!("{batch}.manifest.json"))).unwrap();
    let manifest: Value = serde_json::from_slice(&manifest_bytes).unwrap();
    let raw = fs::read(root.join(format!("{batch}.raw"))).unwrap();
    assert_eq!(raw, fs::read(t.source()).unwrap());
    assert_eq!(manifest["source_sha"], sha256(&raw));
    assert_eq!(manifest["schema_version"], "kouhai.bridge.import-plan.v2");
    assert_eq!(manifest["config"]["isolated_real"], true);
    assert_eq!(manifest["entry_quarantine"].as_array().unwrap().len(), 1);
    for (ext, digest) in manifest["files"].as_object().unwrap() {
        assert_eq!(
            sha256(&fs::read(root.join(format!("{batch}.{ext}"))).unwrap()),
            digest.as_str().unwrap()
        );
    }
    let canonical: Value =
        serde_json::from_slice(&fs::read(root.join(format!("{batch}.canonical.json"))).unwrap())
            .unwrap();
    assert_eq!(canonical["source"]["provenance"], "claimed_original_export");
    assert_eq!(canonical["source"]["authenticity"], "unverified");
    assert_eq!(
        canonical["source"]["raw_utf8"].as_str().unwrap().as_bytes(),
        raw
    );
    assert_eq!(canonical["events"][0]["kind"], "opaque_document");
    assert!(canonical["events"][0]["nodes"]
        .as_array()
        .unwrap()
        .is_empty());
    for node in canonical["events"][1]["nodes"].as_array().unwrap() {
        assert_eq!(node["children"]["state"], "missing");
    }
    let conn = db(t);
    assert_eq!(
        conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    let (state, finalized, encoded, manifest_sha): (String, i64, String, String) = conn
        .query_row(
            "SELECT state,finalized,plan,manifest_sha FROM ci_batches WHERE batch_id=?1",
            [batch],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!((state.as_str(), finalized), ("committed", 1));
    assert_eq!(encoded.as_bytes(), manifest_bytes);
    assert_eq!(manifest_sha, sha256(&manifest_bytes));
    let q = &manifest["entry_quarantine"][0];
    let (index, source_sha, start, end, entry_sha, reason, entry): (i64,String,usize,usize,String,String,Vec<u8>) = conn.query_row("SELECT event_index,source_sha,source_start,source_end,entry_sha,reason,raw FROM ci_entry_quarantine WHERE batch_id=?1", [batch], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).unwrap();
    assert_eq!(index, 0);
    assert_eq!(q["event_index"], index);
    assert_eq!(q["raw"]["pointer"], "/0");
    assert_eq!(q["raw"]["byte_range"], json!([start, end]));
    assert_eq!(source_sha, sha256(&raw));
    assert_eq!(entry, raw[start..end]);
    assert_eq!(entry, b"{}");
    assert_eq!(entry_sha, sha256(&entry));
    assert_eq!(q["entry_sha256"], entry_sha);
    assert_eq!(reason, "empty_conversation_entry");
    for (i, m) in manifest["records"].as_array().unwrap().iter().enumerate() {
        let event = &canonical["events"][m["event_index"].as_u64().unwrap() as usize];
        let node = &event["nodes"][m["node_index"].as_u64().unwrap() as usize];
        let message = &node["message"]["value"];
        assert_eq!(message["identity"]["key"], m["canonical_id"]);
        assert_eq!(event["identity"]["key"], m["conversation_id"]);
        let a = message["raw"]["byte_range"][0].as_u64().unwrap() as usize;
        let b = message["raw"]["byte_range"][1].as_u64().unwrap() as usize;
        assert_eq!(m["version_sha"], sha256(&raw[a..b]));
        let row: (String,String,usize,usize,String,usize,usize) = conn.query_row("SELECT canonical_id,conversation_id,event_index,node_index,version_sha,source_start,source_end FROM ci_observations WHERE batch_id=?1 AND record_index=?2", rusqlite::params![batch,i], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).unwrap();
        assert_eq!(
            json!([row.0, row.1, row.2, row.3, row.4, row.5, row.6]),
            json!([
                m["canonical_id"],
                m["conversation_id"],
                m["event_index"],
                m["node_index"],
                m["version_sha"],
                a,
                b
            ])
        );
        let content: String = conn
            .query_row(
                "SELECT content_sha FROM ci_records WHERE canonical_id=?1",
                [m["canonical_id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(content, m["content_sha"].as_str().unwrap());
    }
    assert_eq!(count(t, "ci_records"), 4);
    assert_eq!(count(t, "ci_observations"), 4);
    assert_eq!(count(t, "ci_entry_quarantine"), 1);
    assert_eq!(count(t, "entities"), 0);
    assert_eq!(count(t, "snapshots"), 0);
    assert_eq!(count(t, "context_grants"), 0);
    assert_eq!(count(t, "review_candidates"), 0);
    assert_eq!(count(t, "review_confirmations"), 0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE '%fts%' OR name='memories'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    for state in snapshot(&t.target()).values() {
        assert_eq!(state.2 & 0o077, 0);
    }
    ci::verify(&t.target()).unwrap();
}

#[test]
fn strict_empty_rejects_and_explicit_policy_preserves_dry_run_then_commits_atomically() {
    let t = TestDir::new();
    t.setup();
    let before = snapshot(&t.0);
    let strict = ci::ImportConfig {
        quarantine_empty_entries: false,
        ..config()
    };
    let rejected =
        ci::import_with_config(&t.source(), &options(), Some(&t.target()), false, strict);
    assert_eq!(rejected.final_status, "rejected");
    assert!(rejected
        .validation
        .diagnostic_codes
        .contains_key("empty_entry_requires_quarantine"));
    assert_eq!(snapshot(&t.0), before);
    let dry = import(&t, false);
    assert_eq!(
        dry.final_status,
        "dry_run",
        "{}",
        serde_json::to_string(&dry).unwrap()
    );
    assert_eq!(dry.counts.top_level_entries_seen, Some(2));
    assert_eq!(dry.counts.conversations_seen, Some(1));
    assert_eq!(dry.counts.quarantined_entries, Some(1));
    assert_eq!(dry.counts.canonical_records_produced, Some(4));
    assert_eq!(dry.counts.quarantined_records, Some(0));
    assert_eq!(snapshot(&t.0), before);
    let r = committed(&t);
    assert_eq!(r.source_provenance, Some(Provenance::ClaimedOriginalExport));
    assert_eq!(r.execution_scope, "isolated_real");
    assert_eq!(r.counts.committed_records, 4);
    assert_eq!(count(&t, "ci_quarantine"), 0);
    check_persisted(&t, &r);
    let status = Archive::open(&t.target()).unwrap().status().unwrap();
    assert_eq!(status.entity_count, 0);
    assert!(status.snapshots.is_empty());
}

#[test]
fn idempotence_conflict_and_source_preservation_keep_evidence_separate() {
    let t = TestDir::new();
    t.setup();
    let first = committed(&t);
    let artifacts = snapshot(&t.target().join("canonical-import"));
    let source = fs::read(t.source()).unwrap();
    let repeat = import(&t, true);
    assert_eq!(repeat.final_status, "no_op");
    assert_eq!(repeat.counts.unchanged_records, Some(4));
    assert_eq!(repeat.counts.committed_records, 0);
    assert_eq!(count(&t, "ci_batches"), 1);
    assert_eq!(count(&t, "ci_entry_quarantine"), 1);
    assert_eq!(artifacts, snapshot(&t.target().join("canonical-import")));
    assert_eq!(source, fs::read(t.source()).unwrap());
    check_persisted(&t, &first);
    let mut conflict = fixture();
    conflict[1]["mapping"]["u"]["message"]["content"]["parts"] =
        json!(["SYNTHETIC CONFLICT PRIVATE SENTINEL"]);
    t.write(&conflict);
    let rejected = import(&t, true);
    assert_eq!(rejected.final_status, "rejected");
    assert_eq!(rejected.counts.conflicts, Some(1));
    assert_eq!(rejected.counts.committed_records, 0);
    assert_eq!(count(&t, "ci_records"), 4);
    assert_eq!(count(&t, "ci_entry_quarantine"), 1);
    assert_eq!(count(&t, "ci_quarantine"), 1);
    assert_eq!(artifacts, snapshot(&t.target().join("canonical-import")));
    let safe = serde_json::to_string(&rejected).unwrap();
    assert!(!safe.contains("SYNTHETIC CONFLICT PRIVATE SENTINEL"));
    assert!(!safe.contains(t.0.to_str().unwrap()));
    ci::verify(&t.target()).unwrap();
}

#[test]
fn exact_empty_policy_never_exempts_nonempty_invalid_entries_or_duplicate_identities() {
    for mutation in 0..5 {
        let t = TestDir::new();
        t.setup();
        let mut value = fixture();
        match mutation {
            0 => value[0] = json!({"unexpected":"SYNTHETIC"}),
            1 => value[0] = Value::Null,
            2 => value[1]["mapping"]["a-response"]["message"]["id"] = json!("msg-z-response"),
            3 => value[1]["mapping"]["a-response"]["parent"] = json!("absent"),
            _ => {
                let duplicate = value[1].clone();
                value.as_array_mut().unwrap().push(duplicate);
            }
        }
        t.write(&value);
        let r = import(&t, true);
        assert_eq!(r.final_status, "rejected", "mutation {mutation}");
        assert!(r.validation.error_count > 0);
        assert_eq!(r.counts.committed_records, 0);
        assert_eq!(count(&t, "ci_records"), 0);
        assert_eq!(count(&t, "ci_entry_quarantine"), 0);
        assert_eq!(count(&t, "ci_batches"), 0);
        assert_eq!(count(&t, "ci_quarantine"), 1);
        assert_eq!(
            fs::read_dir(t.target().join("canonical-import"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn real_write_requires_both_explicit_mode_and_isolated_target_without_quarantine_side_effects() {
    for isolated_target in [false, true] {
        let t = TestDir::new();
        if isolated_target {
            ci::init_isolated(&t.target()).unwrap();
        } else {
            ci::init(&t.target()).unwrap();
        }
        t.write(&fixture());
        let before = snapshot(&t.target());
        let implicit = ci::import_with_config(
            &t.source(),
            &options(),
            Some(&t.target()),
            true,
            ci::ImportConfig {
                isolated_real: false,
                ..config()
            },
        );
        assert!(!implicit.validation.passed());
        assert!(!implicit.transaction.persistent_changes);
        assert_eq!(snapshot(&t.target()), before);
        if !isolated_target {
            let wrong = import(&t, true);
            assert_eq!(wrong.final_status, "runtime_failed");
            assert!(wrong
                .validation
                .diagnostic_codes
                .contains_key("isolated_real_target_required"));
            assert!(!wrong.transaction.persistent_changes);
            assert_eq!(snapshot(&t.target()), before);
        }
    }
}

#[test]
fn large_input_and_custom_limits_are_persisted_and_replayed_for_verification() {
    let t = TestDir::new();
    t.setup();
    let mut value = fixture();
    value[1]["mapping"]["u"]["message"]["content"]["parts"] = json!(["SYNTHETIC-".repeat(240_000)]);
    t.write(&value);
    assert!(fs::metadata(t.source()).unwrap().len() > 2 * 1024 * 1024);
    let before = snapshot(&t.target());
    let small = ci::ImportConfig {
        limits: ImportLimits {
            max_bytes: 2 * 1024 * 1024,
            ..ImportLimits::default()
        },
        ..config()
    };
    let rejected = ci::import_with_config(&t.source(), &options(), Some(&t.target()), false, small);
    assert_eq!(rejected.final_status, "runtime_failed");
    assert!(rejected
        .validation
        .diagnostic_codes
        .contains_key("input_too_large"));
    assert_eq!(snapshot(&t.target()), before);
    let chosen = ci::ImportConfig {
        limits: ImportLimits {
            max_bytes: 4 * 1024 * 1024,
            max_conversations: 2,
            max_nodes: 5,
        },
        ..config()
    };
    let r = ci::import_with_config(&t.source(), &options(), Some(&t.target()), true, chosen);
    assert_eq!(
        r.final_status,
        "committed",
        "{}",
        serde_json::to_string(&r).unwrap()
    );
    assert_eq!(r.import_config, chosen);
    let encoded: String = db(&t)
        .query_row("SELECT plan FROM ci_batches", [], |r| r.get(0))
        .unwrap();
    let plan: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(plan["config"], serde_json::to_value(chosen).unwrap());
    check_persisted(&t, &r);
    let changed_limits = import(&t, true);
    assert_eq!(changed_limits.final_status, "no_op");
    assert_eq!(changed_limits.batch_id, r.batch_id);
}

#[test]
fn cli_requires_explicit_source_scope_and_valid_bounded_arguments() {
    let t = TestDir::new();
    let initialized = cli(&t, "init", &["--isolated-real"], None);
    assert!(initialized.status.success());
    t.write(&fixture());
    let before = snapshot(&t.target());
    for extra in [
        vec!["--synthetic"],
        vec!["--max-source-bytes", "0"],
        vec!["--max-source-bytes", "67108865"],
        vec!["--max-nodes", "65537"],
        vec!["--max-conversations", "4097"],
        vec!["--commit", "--dry-run"],
        vec!["--isolated-real"],
    ] {
        let result = cli(&t, "import", &extra, None);
        assert_eq!(result.status.code(), Some(2), "args={extra:?}");
        assert_eq!(snapshot(&t.target()), before);
    }
    let no_source_type = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
        .args(["bridge", "import", "--source"])
        .arg(t.source())
        .args([
            "--namespace",
            "synthetic-test",
            "--isolated-real",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert_eq!(no_source_type.status.code(), Some(2));
    let dry = cli(&t, "import", &["--dry-run"], None);
    assert_eq!(dry.status.code(), Some(0));
    assert_eq!(report(&dry).final_status, "dry_run");
    assert_eq!(snapshot(&t.target()), before);
    let first = cli(&t, "import", &["--commit"], None);
    assert_eq!(first.status.code(), Some(0));
    check_persisted(&t, &report(&first));
    let repeated = cli(&t, "import", &["--commit"], None);
    assert_eq!(report(&repeated).final_status, "no_op");
}

#[test]
fn raised_node_limit_is_used_when_verifying_a_persisted_plan() {
    let t = TestDir::new();
    t.setup();
    let mut mapping = serde_json::Map::new();
    for index in 0..4097 {
        mapping.insert(format!("n{index:04}"), json!({
            "id":format!("n{index:04}"),
            "parent":if index == 0 { Value::Null } else { json!(format!("n{:04}", index - 1)) },
            "message":if index == 4096 { json!({"id":"synthetic-last-message", "author":{"role":"user"}, "create_time":1790000000, "content":{"content_type":"text", "parts":["SYNTHETIC long graph"]}}) } else { Value::Null }
        }));
    }
    t.write(
        &json!([{}, {"id":"synthetic-raised-limit", "mapping":mapping, "current_node":"n4096"}]),
    );
    let strict = import(&t, false);
    assert_eq!(strict.final_status, "rejected");
    assert!(strict
        .validation
        .diagnostic_codes
        .contains_key("structure_limit"));
    let chosen = ci::ImportConfig {
        limits: ImportLimits {
            max_nodes: 5000,
            ..ImportLimits::default()
        },
        ..config()
    };
    let committed =
        ci::import_with_config(&t.source(), &options(), Some(&t.target()), true, chosen);
    assert_eq!(
        committed.final_status,
        "committed",
        "{}",
        committed.summary()
    );
    assert_eq!(committed.counts.nodes_seen, Some(4097));
    assert_eq!(committed.counts.committed_records, 1);
    assert_eq!(count(&t, "ci_entry_quarantine"), 1);
    ci::verify(&t.target()).unwrap();
    assert_eq!(ci::recover(&t.target()).final_status, "recovered");
    let repeated = ci::import_with_config(&t.source(), &options(), Some(&t.target()), true, chosen);
    assert_eq!(repeated.final_status, "no_op");
    assert_eq!(count(&t, "ci_records"), 1);
}

#[test]
fn entry_quarantine_tampering_is_detected_before_further_changes() {
    for sql in [
        "UPDATE ci_entry_quarantine SET raw=X'5b5d'",
        "UPDATE ci_entry_quarantine SET entry_sha=printf('%064d',0)",
        "UPDATE ci_entry_quarantine SET source_start=0",
        "DELETE FROM ci_entry_quarantine",
    ] {
        let t = TestDir::new();
        t.setup();
        committed(&t);
        Connection::open(t.target().join("index.sqlite"))
            .unwrap()
            .execute(sql, [])
            .unwrap();
        let before = snapshot(&t.target());
        assert!(ci::verify(&t.target()).is_err());
        assert_eq!(import(&t, true).final_status, "runtime_failed");
        assert_eq!(snapshot(&t.target()), before);
        assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
        assert_eq!(snapshot(&t.target()), before);
    }
}

#[test]
fn old_store_version_and_legacy_archive_are_rejected_without_migration() {
    let t = TestDir::new();
    t.setup();
    Connection::open(t.target().join("index.sqlite")).unwrap().execute("UPDATE metadata SET value='kouhai.bridge.canonical-store.v1' WHERE key='canonical_store_version'", []).unwrap();
    let before = snapshot(&t.target());
    assert_eq!(import(&t, false).final_status, "runtime_failed");
    assert_eq!(import(&t, true).final_status, "runtime_failed");
    assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
    assert_eq!(snapshot(&t.target()), before);
    let legacy = t.0.join("legacy");
    drop(Archive::init(&legacy).unwrap());
    let before = snapshot(&legacy);
    let r = ci::import_with_config(&t.source(), &options(), Some(&legacy), true, config());
    assert_eq!(r.final_status, "runtime_failed");
    assert_eq!(snapshot(&legacy), before);
    assert!(!legacy.join("canonical-import").exists());
}

#[test]
fn invalid_api_limits_report_roundtrips_without_opening_source_or_target() {
    for requested_max_bytes in [0, usize::MAX] {
        let t = TestDir::new();
        // Deliberately nonexistent: opening either path before validating options
        // would produce a different failure or create observable target state.
        let before = snapshot(&t.0);
        let invalid = ci::ImportConfig {
            limits: ImportLimits {
                max_bytes: requested_max_bytes,
                ..ImportLimits::default()
            },
            ..config()
        };
        let r = ci::import_with_config(&t.source(), &options(), Some(&t.target()), true, invalid);
        assert_eq!(r.final_status, "runtime_failed");
        assert_eq!(r.validation.fatal_count, 1);
        assert_eq!(r.validation.diagnostics.len(), 1);
        let diagnostic = &r.validation.diagnostics[0];
        assert_eq!(diagnostic.code, "invalid_import_limits");
        assert_eq!(
            diagnostic.context.get("requested_max_bytes"),
            Some(&requested_max_bytes)
        );
        assert_eq!(
            diagnostic.context.get("requested_max_conversations"),
            Some(&invalid.limits.max_conversations)
        );
        assert_eq!(
            diagnostic.context.get("requested_max_nodes"),
            Some(&invalid.limits.max_nodes)
        );
        assert_eq!(r.import_config, ci::ImportConfig::default());
        assert_eq!(r.integrity.source_sha256, None);
        assert_eq!(r.counts.messages_seen, None);
        assert_eq!(r.transaction.files_planned, None);
        assert!(!r.transaction.persistent_changes);
        let encoded = serde_json::to_vec(&r).unwrap();
        let decoded: ImportReport = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            serde_json::to_value(&decoded).unwrap(),
            serde_json::to_value(&r).unwrap()
        );
        assert_eq!(snapshot(&t.0), before);
        assert!(!t.source().exists());
        assert!(!t.target().exists());
    }
}

#[cfg(feature = "fault-injection")]
#[test]
fn real_provenance_and_entry_quarantine_recover_atomically_across_process_exits() {
    for point in [
        "staging_start",
        "staging",
        "after_first_publish",
        "before_sqlite_commit",
        "after_sqlite_commit",
    ] {
        let t = TestDir::new();
        t.setup();
        let crash = cli(&t, "import", &["--commit"], Some(point));
        assert_eq!(
            crash.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&crash.stdout)
        );
        if point != "before_sqlite_commit" {
            assert_eq!(
                count(&t, "ci_records"),
                if point == "after_sqlite_commit" { 4 } else { 0 }
            );
            assert_eq!(
                count(&t, "ci_entry_quarantine"),
                if point == "after_sqlite_commit" { 1 } else { 0 }
            );
        }
        // Preserve the hot rollback journal for the actual recovery process.
        let before = snapshot(&t.target());
        assert_eq!(import(&t, false).final_status, "recovery_required");
        assert_eq!(snapshot(&t.target()), before);
        let recovery = cli(&t, "recover", &[], None);
        assert_eq!(
            recovery.status.code(),
            Some(0),
            "{point}: {}",
            String::from_utf8_lossy(&recovery.stdout)
        );
        assert_eq!(report(&recovery).execution_scope, "isolated_real");
        assert_eq!(
            count(&t, "ci_records"),
            if point.starts_with("staging") { 0 } else { 4 }
        );
        assert_eq!(
            count(&t, "ci_entry_quarantine"),
            if point.starts_with("staging") { 0 } else { 1 }
        );
        ci::verify(&t.target()).unwrap();
        let before = snapshot(&t.target());
        assert_eq!(ci::recover(&t.target()).final_status, "recovered");
        assert_eq!(snapshot(&t.target()), before);
        let retry = cli(&t, "import", &["--commit"], None);
        assert_eq!(retry.status.code(), Some(0));
        check_persisted(&t, &report(&retry));
        let history = ci::history(&t.target()).unwrap();
        assert!(history
            .iter()
            .filter(|r| r.execution_mode == "commit")
            .all(
                |r| r.source_provenance == Some(Provenance::ClaimedOriginalExport)
                    && r.import_config == config()
            ));
    }
}

#[cfg(feature = "fault-injection")]
#[test]
fn recovery_can_exit_again_and_preserves_real_policy_without_duplicate_entry_quarantine() {
    let t = TestDir::new();
    t.setup();
    assert_eq!(
        cli(&t, "import", &["--commit"], Some("after_first_publish"))
            .status
            .code(),
        Some(86)
    );
    assert_eq!(
        cli(&t, "recover", &[], Some("recovery")).status.code(),
        Some(86)
    );
    let recovered = cli(&t, "recover", &[], None);
    assert_eq!(recovered.status.code(), Some(0));
    assert_eq!(report(&recovered).execution_scope, "isolated_real");
    let retry = import(&t, true);
    assert_eq!(retry.final_status, "no_op");
    check_persisted(&t, &retry);
    assert_eq!(count(&t, "ci_entry_quarantine"), 1);
}

#[cfg(feature = "fault-injection")]
#[test]
fn tampered_prepared_real_source_is_retained_and_never_published() {
    let t = TestDir::new();
    t.setup();
    assert_eq!(
        cli(&t, "import", &["--commit"], Some("before_commit"))
            .status
            .code(),
        Some(86)
    );
    let staged = fs::read_dir(t.target().join("canonical-import"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".raw.tmp"))
        .unwrap();
    fs::write(&staged, b"[{\"SYNTHETIC_TAMPERED\":true}]").unwrap();
    let before = snapshot(&t.target());
    assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
    assert_eq!(snapshot(&t.target()), before);
    assert_eq!(count(&t, "ci_records"), 0);
    assert_eq!(count(&t, "ci_entry_quarantine"), 0);
}
