//! Synthetic-only integration of the production Core APIs. Never opens production paths.
#![cfg(unix)]
use kouhai_bridge::{
    archive::canonical_import as ci,
    canonical::{Fidelity, Field, Provenance},
    core_import as core, core_storage,
    importer::{AdapterOptions, TimestampUnit},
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
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-b8-import-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
    fn archive(&self) -> PathBuf {
        self.0.join("evidence")
    }
    fn core(&self) -> PathBuf {
        self.0.join("core")
    }
    fn add(&self, value: &Value) {
        let path = self.0.join(format!("source-{}.json", uuid::Uuid::new_v4()));
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let options = AdapterOptions {
            namespace: "b8-fixture".into(),
            batch_label: "import".into(),
            input_path_hint: Field::Missing,
            provenance: Provenance::Synthetic,
            fidelity: Fidelity::VerbatimRecord,
            time_unit: TimestampUnit::Seconds,
        };
        let report = ci::import_with_config(
            &path,
            &options,
            Some(&self.archive()),
            true,
            ci::ImportConfig {
                quarantine_empty_entries: true,
                ..Default::default()
            },
        );
        assert_eq!(report.final_status, "committed");
    }
    fn setup(&self, value: &Value) {
        ci::init(&self.archive()).unwrap();
        self.add(value);
        core_storage::init(&self.core(), true).unwrap();
    }
    fn db(&self) -> Connection {
        Connection::open_with_flags(
            self.core().join("memory.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }
    fn count(&self, table: &str) -> u64 {
        self.db()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn cli(&self, command: &str, failpoint: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
        child
            .env_remove("KOUHAI_CORE_FAILPOINT")
            .args(["core", command, "--target"])
            .arg(self.core());
        if command == "import" {
            child.arg("--source").arg(self.archive()).arg("--commit");
        }
        if command == "rebuild-index" {
            child.arg("--commit");
        }
        if let Some(point) = failpoint {
            child.env("KOUHAI_CORE_FAILPOINT", point);
        }
        child.output().unwrap()
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn fixture() -> Value {
    serde_json::from_slice(include_bytes!(
        "../../../examples/bridge001b7/parent-only-branches.json"
    ))
    .unwrap()
}
type FileState = (String, u64, u32, u64, i64, i64);
fn snapshot(root: &Path) -> BTreeMap<String, FileState> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<String, FileState>) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let m = fs::symlink_metadata(&path).unwrap();
            let digest = if m.is_dir() {
                walk(root, &path, out);
                "directory".into()
            } else {
                sha256(&fs::read(&path).unwrap())
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_string_lossy().into(),
                (
                    digest,
                    m.len(),
                    m.mode(),
                    m.ino(),
                    m.mtime(),
                    m.mtime_nsec(),
                ),
            );
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    result
}

#[test]
fn dry_run_mapping_graph_provenance_and_body_free_report() {
    let t = TestDir::new();
    let mut value = fixture();
    value.as_array_mut().unwrap().insert(0, json!({}));
    t.setup(&value);
    let source_before = snapshot(&t.archive());
    let target_before = snapshot(&t.core());
    let dry = core::import(&t.archive(), &t.core(), false).unwrap();
    assert_eq!(dry.new_records, 4);
    assert_eq!(dry.quarantined_entries, 1);
    assert_eq!(dry.warnings_by_category.get("graph_structural"), Some(&1));
    assert_eq!(target_before, snapshot(&t.core()));
    assert_eq!(source_before, snapshot(&t.archive()));
    let report = core::import(&t.archive(), &t.core(), true).unwrap();
    assert_eq!(report.status, "committed");
    assert_eq!(report.canonical_records, 4);
    assert_eq!(report.source_nodes, 5);
    assert_eq!(report.structural_nodes, 1);
    assert_eq!(report.fts5_records, 4);
    assert_eq!(report.semantic_memories, 0);
    assert_eq!(t.count("sources"), 0);
    assert_eq!(t.count("events"), 0);
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("SYNTHETIC"));
    let db = t.db();
    let mut st = db
        .prepare(
            "SELECT canonical_id,canonical_json,graph_json,provenance_json FROM evidence_messages",
        )
        .unwrap();
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (id, node, graph, provenance) = row.unwrap();
        let node: Value = serde_json::from_str(&node).unwrap();
        let graph: Value = serde_json::from_str(&graph).unwrap();
        let provenance: Value = serde_json::from_str(&provenance).unwrap();
        assert_eq!(node["message"]["value"]["identity"]["key"], id);
        assert!(node.get("parent").is_some());
        assert_eq!(node["children"]["state"], "missing");
        assert!(graph.get("active_path").is_some());
        assert!(graph.get("nodes").is_none());
        assert_eq!(provenance["namespace"], "b8-fixture");
        assert_eq!(provenance["provenance"], "synthetic");
    }
    assert_eq!(core::verify(&t.core()).unwrap().quarantined_entries, 1);
    assert_eq!(source_before, snapshot(&t.archive()));
}

#[test]
fn identical_reimport_and_overlap_retain_observations_without_duplicates() {
    let t = TestDir::new();
    t.setup(&fixture());
    core::import(&t.archive(), &t.core(), true).unwrap();
    let artifacts = snapshot(&t.core().join("archive"));
    let manifests = snapshot(&t.core().join("manifests"));
    let repeat = core::import(&t.archive(), &t.core(), true).unwrap();
    assert_eq!(repeat.status, "no_op");
    assert_eq!(repeat.new_records, 0);
    assert_eq!(repeat.unchanged_records, 4);
    assert_eq!(t.count("evidence_attempts"), 2);
    assert_eq!(artifacts, snapshot(&t.core().join("archive")));
    assert_eq!(manifests, snapshot(&t.core().join("manifests")));
    let mut overlap = fixture();
    overlap[0]["title"] = json!("SYNTHETIC changed snapshot title");
    t.add(&overlap);
    let overlap = core::import(&t.archive(), &t.core(), true).unwrap();
    assert_eq!(overlap.new_records, 0);
    assert_eq!(overlap.sqlite_records, 4);
    assert_eq!(overlap.sqlite_observations, 8);
    assert_eq!(overlap.fts5_records, 4);
    core::verify(&t.core()).unwrap();
}

#[test]
fn conflict_rejects_all_new_batches_and_records_attempt_without_overwrite() {
    let target = TestDir::new();
    target.setup(&fixture());
    core::import(&target.archive(), &target.core(), true).unwrap();
    let other = TestDir::new();
    let mut conflict = fixture();
    conflict[0]["mapping"]["u"]["message"]["content"]["parts"] = json!(["SYNTHETIC conflict"]);
    other.setup(&conflict);
    let artifacts = snapshot(&target.core().join("archive"));
    assert_eq!(
        core::import(&other.archive(), &target.core(), false)
            .unwrap_err()
            .0,
        "core_identity_conflict"
    );
    assert_eq!(
        core::import(&other.archive(), &target.core(), true)
            .unwrap_err()
            .0,
        "core_identity_conflict"
    );
    assert_eq!(target.count("evidence_messages"), 4);
    assert_eq!(target.count("evidence_batches"), 1);
    assert_eq!(target.count("evidence_attempts"), 2);
    assert_eq!(artifacts, snapshot(&target.core().join("archive")));
    core::verify(&target.core()).unwrap();
}

#[test]
fn same_text_different_identity_and_nontext_status_are_preserved() {
    let t = TestDir::new();
    let mut value = fixture();
    for key in ["u", "a-final"] {
        value[0]["mapping"][key]["message"]["content"]["parts"] = json!(["SYNTHETIC same body"]);
    }
    value[0]["mapping"]["a-response"]["message"]["content"]["parts"] = json!([" \n\t"]);
    value[0]["mapping"]["z-response"]["message"]["content"] = json!({"content_type":"multimodal_text","parts":[{"content_type":"image_asset_pointer","asset_pointer":"https://invalid.example/never-fetch"}]});
    t.setup(&value);
    let r = core::import(&t.archive(), &t.core(), true).unwrap();
    assert_eq!(r.canonical_records, 4);
    assert_eq!(r.fts5_records, 2);
    assert_eq!(r.non_indexable_records, 2);
    assert_eq!(r.external_reference_only_records, 1);
    assert_eq!(r.restoration["metadata_reference_only"], 1);
    assert_eq!(r.restoration["fully_preserved"], 1);
    let whitespace: String = t
        .db()
        .query_row(
            "SELECT canonical_json FROM evidence_messages WHERE source_node_id='a-response'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let node: Value = serde_json::from_str(&whitespace).unwrap();
    assert_eq!(
        node["message"]["value"]["content"]["value"][0]["text"],
        " \n\t"
    );
    core::verify(&t.core()).unwrap();
}

#[test]
fn unsupported_content_stops_core_gate_and_corrupt_archive_is_rejected() {
    let t = TestDir::new();
    let mut value = fixture();
    value[0]["mapping"]["u"]["message"]["content"] =
        json!({"content_type":"future_unknown","opaque":"SYNTHETIC opaque"});
    t.setup(&value);
    let before = snapshot(&t.core());
    assert_eq!(
        core::import(&t.archive(), &t.core(), true).unwrap_err().0,
        "core_unsupported_content_requires_review"
    );
    assert_eq!(before, snapshot(&t.core()));
    let file = fs::read_dir(t.archive().join("canonical-import"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "raw"))
        .unwrap();
    fs::write(&file, b"[]").unwrap();
    assert!(core::import(&t.archive(), &t.core(), true).is_err());
    assert_eq!(before, snapshot(&t.core()));
}

#[test]
fn nul_text_rejects_without_losing_source_or_mutating_core() {
    let t = TestDir::new();
    let mut value = fixture();
    value[0]["mapping"]["u"]["message"]["content"]["parts"] =
        json!(["SYNTHETIC before\u{0000}after"]);
    t.setup(&value);
    let source_before = snapshot(&t.archive());
    let target_before = snapshot(&t.core());
    assert_eq!(
        core::import(&t.archive(), &t.core(), true).unwrap_err().0,
        "core_unindexable_nul_text"
    );
    assert_eq!(source_before, snapshot(&t.archive()));
    assert_eq!(target_before, snapshot(&t.core()));
}

#[test]
fn full_backup_restore_query_repeat_and_index_rebuild() {
    let t = TestDir::new();
    t.setup(&fixture());
    core::import(&t.archive(), &t.core(), true).unwrap();
    let backup = t.0.join("backup");
    let restored = t.0.join("restored");
    core_storage::backup(&t.core(), &backup).unwrap();
    core_storage::restore(&backup, &restored).unwrap();
    assert_eq!(core::verify(&restored).unwrap().sqlite_records, 4);
    assert_eq!(
        core::import(&t.archive(), &restored, true).unwrap().status,
        "no_op"
    );
    let db = Connection::open(restored.join("memory.sqlite")).unwrap();
    let found: u64 = db
        .query_row(
            "SELECT count(*) FROM evidence_fts WHERE evidence_fts MATCH 'SYNTHETIC'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(found, 4);
    db.execute("DELETE FROM evidence_fts", []).unwrap();
    drop(db);
    assert!(core::verify(&restored).is_err());
    assert_eq!(core::rebuild_index(&restored).unwrap().fts5_records, 4);
}

#[cfg(feature = "fault-injection")]
#[test]
fn crash_windows_recover_repeatedly_without_partial_visibility() {
    for point in [
        "staging_start",
        "staging_files",
        "prepared",
        "after_first_publish",
        "after_manifest_publish",
        "before_sqlite_commit",
        "after_sqlite_commit",
        "before_finalization",
    ] {
        let t = TestDir::new();
        t.setup(&fixture());
        let crashed = t.cli("import", Some(point));
        assert_eq!(
            crashed.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&crashed.stderr)
        );
        if point != "before_sqlite_commit" {
            assert_eq!(
                t.count("evidence_messages"),
                if ["after_sqlite_commit", "before_finalization"].contains(&point) {
                    4
                } else {
                    0
                }
            );
        }
        let before = snapshot(&t.core());
        assert!(core::import(&t.archive(), &t.core(), false).is_err());
        assert_eq!(before, snapshot(&t.core()));
        let recovered = t.cli("recover", None);
        assert!(
            recovered.status.success(),
            "{point}: {}",
            String::from_utf8_lossy(&recovered.stderr)
        );
        core::verify(&t.core()).unwrap();
        let before = snapshot(&t.core());
        core::recover(&t.core()).unwrap();
        assert_eq!(before, snapshot(&t.core()));
        core::import(&t.archive(), &t.core(), true).unwrap();
        assert_eq!(t.count("evidence_messages"), 4);
        assert_eq!(t.count("evidence_fts"), 4);
        core::verify(&t.core()).unwrap();
    }
}

#[cfg(feature = "fault-injection")]
#[test]
fn recovery_and_index_rebuild_can_be_interrupted() {
    let t = TestDir::new();
    t.setup(&fixture());
    assert_eq!(t.cli("import", Some("prepared")).status.code(), Some(86));
    assert_eq!(
        t.cli("recover", Some("recovery_finalization"))
            .status
            .code(),
        Some(86)
    );
    assert!(t.cli("recover", None).status.success());
    assert_eq!(
        t.cli("rebuild-index", Some("index_rebuild")).status.code(),
        Some(86)
    );
    assert!(t.cli("recover", None).status.success());
    assert_eq!(core::verify(&t.core()).unwrap().fts5_records, 4);
}

#[test]
fn concurrent_imports_serialize_and_default_build_ignores_failpoints() {
    let t = TestDir::new();
    t.setup(&fixture());
    let other = TestDir::new();
    let mut other_value = fixture();
    other_value[0]["title"] = json!("SYNTHETIC separate source snapshot");
    other.setup(&other_value);
    let start = |source: &Path| {
        Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .args(["core", "import", "--source"])
            .arg(source)
            .arg("--target")
            .arg(t.core())
            .arg("--commit")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start(&t.archive());
    let second = start(&other.archive());
    let a = first.wait_with_output().unwrap();
    let b = second.wait_with_output().unwrap();
    assert!(a.status.success() || b.status.success());
    assert!([Some(0), Some(6)].contains(&a.status.code()));
    assert!([Some(0), Some(6)].contains(&b.status.code()));
    assert_eq!(core::verify(&t.core()).unwrap().sqlite_records, 4);
    #[cfg(not(feature = "fault-injection"))]
    assert!(t.cli("import", Some("staging_start")).status.success());
}

#[cfg(feature = "fault-injection")]
#[test]
fn crashing_new_batch_preserves_previously_committed_unrelated_records_and_files() {
    for point in [
        "after_first_publish",
        "before_sqlite_commit",
        "after_sqlite_commit",
        "before_finalization",
    ] {
        let t = TestDir::new();
        t.setup(&fixture());
        core::import(&t.archive(), &t.core(), true).unwrap();
        let old_files = snapshot(&t.core().join("archive"));
        let old_manifests = snapshot(&t.core().join("manifests"));
        let old_rows: Vec<(String, String, String, String, String)> = {
            let db = t.db();
            let mut statement = db.prepare("SELECT canonical_id,content_sha,canonical_json,provenance_json,graph_json FROM evidence_messages ORDER BY canonical_id").unwrap();
            let rows = statement
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        let mut added = fixture();
        added[0]["id"] = json!("synthetic-unrelated-second-conversation");
        t.add(&added);
        let source_before = snapshot(&t.archive());
        assert_eq!(
            t.cli("import", Some(point)).status.code(),
            Some(86),
            "{point}"
        );
        assert!(t.cli("recover", None).status.success(), "{point}");
        let report = core::verify(&t.core()).unwrap();
        assert_eq!(report.sqlite_records, 8, "{point}");
        assert_eq!(report.fts5_records, 8, "{point}");
        let current_files = snapshot(&t.core().join("archive"));
        let current_manifests = snapshot(&t.core().join("manifests"));
        for (name, state) in old_files {
            assert_eq!(current_files[&name], state, "{point}");
        }
        for (name, state) in old_manifests {
            assert_eq!(current_manifests[&name], state, "{point}");
        }
        let db = t.db();
        for (id, content, canonical, provenance, graph) in old_rows {
            let after: (String, String, String, String) = db.query_row("SELECT content_sha,canonical_json,provenance_json,graph_json FROM evidence_messages WHERE canonical_id=?1", [&id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
            assert_eq!(after, (content, canonical, provenance, graph), "{point}");
        }
        assert_eq!(source_before, snapshot(&t.archive()));
        assert_eq!(
            core::import(&t.archive(), &t.core(), true)
                .unwrap()
                .new_records,
            0
        );
    }
}
