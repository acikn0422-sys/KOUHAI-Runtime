#![cfg(unix)]
use kouhai_bridge::{archive::Archive, parse, preflight, sha256};
use serde_json::{json, Value};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn fixture() -> Vec<u8> {
    include_bytes!("../../../examples/bridge/synthetic.json").to_vec()
}
fn value() -> Value {
    serde_json::from_slice(&fixture()).unwrap()
}
fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}
fn dataset(b: &[u8]) -> String {
    preflight(&parse(b).unwrap(), None)
        .unwrap()
        .dataset_identity_sha256
}
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "kouhai-mb002-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn store(&self) -> PathBuf {
        self.0.join("archive")
    }
    fn input(&self, b: &[u8]) -> PathBuf {
        let p = self.0.join("input.json");
        fs::write(&p, b).unwrap();
        p
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn invoke(args: &[&std::ffi::OsStr], point: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
    c.args(args).env_remove("KOUHAI_BRIDGE_FAILPOINT");
    if let Some(p) = point {
        c.env("KOUHAI_BRIDGE_FAILPOINT", p);
    }
    c.output().unwrap()
}
fn unrelated() -> Vec<u8> {
    let mut v = value();
    v["dataset_id"] = json!("another-dataset");
    v["conversations"][0]["external_id"] = json!("different-conversation");
    for m in v["conversations"][0]["messages"].as_array_mut().unwrap() {
        let old = m["external_id"].as_str().unwrap().to_string();
        m["external_id"] = json!(format!("different-{old}"));
        if let Some(p) = m["parent_id"].as_str() {
            let p = p.to_string();
            m["parent_id"] = json!(format!("different-{p}"));
        }
        for b in m["content"].as_array_mut().unwrap() {
            if let Some(t) = b["text"].as_str() {
                let t = t.to_string();
                b["text"] = json!(format!("different {t}"));
            }
        }
    }
    v["conversations"][0]["current_node"] = json!("different-fixture-assistant-2");
    bytes(&v)
}
#[test]
fn original_bytes_markdown_and_mapping_survive_reopen() {
    let t = Temp::new();
    let root = t.store();
    let input = fixture();
    let mut a = Archive::init(&root).unwrap();
    let result = a.ingest(&input).unwrap();
    assert_eq!(
        fs::read(root.join(format!("objects/{}.raw", result.raw_sha))).unwrap(),
        input
    );
    let md = fs::read(root.join(format!("objects/{}.md", result.raw_sha))).unwrap();
    assert_eq!(
        parse(&md).unwrap().envelope,
        parse(&input).unwrap().envelope
    );
    let before = a.status().unwrap();
    assert_eq!(before.mappings.len(), 3);
    assert_eq!(before.entity_count, 4);
    assert_eq!(before.version_count, 3);
    for m in &before.mappings {
        let value: Value =
            serde_json::from_slice(&input[m.byte_start as usize..m.byte_end as usize]).unwrap();
        assert!(value.pointer(&m.pointer).is_some());
    }
    drop(a);
    let mut a = Archive::open(&root).unwrap();
    let after = a.status().unwrap();
    assert_eq!(
        serde_json::to_value(before.mappings).unwrap(),
        serde_json::to_value(after.mappings).unwrap()
    );
    assert_eq!(after.snapshots[0].source_id, result.source_id);
}
#[test]
fn repeated_input_reuses_source_batch_entities_and_versions() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    let first = a.ingest(&fixture()).unwrap();
    let second = a.ingest(&fixture()).unwrap();
    assert!(second.reused_snapshot);
    assert_eq!(first.source_id, second.source_id);
    assert_eq!(first.batch_id, second.batch_id);
    assert_eq!(second.new_entities, 0);
    assert_eq!(second.new_versions, 0);
    assert_eq!(a.status().unwrap().snapshots.len(), 1);
}
#[test]
fn layout_and_json_markdown_changes_keep_stable_message_ids() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    a.ingest(&fixture()).unwrap();
    let first = a.status().unwrap();
    let compact = bytes(&value());
    let second = a.ingest(&compact).unwrap();
    assert!(!second.reused_snapshot);
    assert_eq!(second.new_entities, 0);
    assert_eq!(second.new_versions, 0);
    let md = kouhai_bridge::encode_markdown(&parse(&fixture()).unwrap().envelope).unwrap();
    a.ingest(md.as_bytes()).unwrap();
    let status = a.status().unwrap();
    assert_eq!(status.snapshots.len(), 3);
    assert_eq!(status.entity_count, 4);
    assert_eq!(status.version_count, 3);
    let ids: Vec<_> = first
        .mappings
        .iter()
        .map(|m| (&m.message_id, &m.version_id))
        .collect();
    for m in &status.mappings {
        assert!(ids.contains(&(&m.message_id, &m.version_id)));
    }
}
#[test]
fn edited_message_retains_old_version_and_branches() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    a.ingest(&fixture()).unwrap();
    let first = a.status().unwrap();
    let mut v = value();
    v["conversations"][0]["messages"][0]["content"][0]["text"] = json!("新的虚构修订");
    let changed = a.ingest(&bytes(&v)).unwrap();
    assert_eq!(changed.new_entities, 0);
    assert_eq!(changed.new_versions, 1);
    let status = a.status().unwrap();
    assert_eq!(status.snapshots.len(), 2);
    assert_eq!(status.version_count, 4);
    let old = &first.mappings[0];
    let new = status
        .mappings
        .iter()
        .find(|m| m.raw_sha == changed.raw_sha && m.pointer == old.pointer)
        .unwrap();
    assert_eq!(new.message_id, old.message_id);
    assert_ne!(new.version_id, old.version_id);
}
#[test]
fn different_ids_same_text_are_not_merged_and_omission_is_not_delete() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    a.ingest(&fixture()).unwrap();
    let mut v = value();
    let mut copy = v["conversations"][0]["messages"][0].clone();
    copy["external_id"] = json!("new-id-same-text");
    v["conversations"][0]["messages"]
        .as_array_mut()
        .unwrap()
        .push(copy);
    a.ingest(&bytes(&v)).unwrap();
    assert_eq!(a.status().unwrap().entity_count, 5);
    v["conversations"][0]["messages"] = json!([]);
    v["conversations"][0]["current_node"] = Value::Null;
    a.ingest(&bytes(&v)).unwrap();
    let status = a.status().unwrap();
    assert_eq!(status.snapshots.len(), 3);
    assert_eq!(status.version_count, 4);
}
#[test]
fn missing_ids_are_stable_only_within_exact_snapshot() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    let mut v = value();
    v["conversations"][0]["external_id"] = Value::Null;
    for m in v["conversations"][0]["messages"].as_array_mut().unwrap() {
        m["external_id"] = Value::Null;
    }
    let b = bytes(&v);
    a.ingest(&b).unwrap();
    assert!(a.ingest(&b).unwrap().reused_snapshot);
    let pretty = serde_json::to_vec_pretty(&v).unwrap();
    a.ingest(&pretty).unwrap();
    assert_eq!(a.status().unwrap().entity_count, 8);
}
#[test]
fn source_path_rename_is_irrelevant_and_input_untouched() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let input = t.input(&fixture());
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            input.as_os_str(),
        ],
        None,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let moved = t.0.join("renamed.json");
    fs::rename(&input, &moved).unwrap();
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            moved.as_os_str(),
        ],
        None,
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["reused_snapshot"], true);
    assert_eq!(fs::read(&moved).unwrap(), fixture());
}
#[test]
fn non_synthetic_rejected_before_creating_any_archive_row() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    let mut v = value();
    v["platform"] = json!("chatgpt");
    v["coverage"] = json!("partial");
    v["source_kind"] = json!("manual_transcript");
    v["example_only"] = json!(false);
    assert_eq!(
        a.ingest(&bytes(&v)).unwrap_err().0,
        "archive_synthetic_only"
    );
    assert!(a.status().unwrap().snapshots.is_empty());
    drop(a);
    let input = t.input(&bytes(&v));
    let out = invoke(
        &[
            "archive-import".as_ref(),
            t.0.join("does-not-exist").as_os_str(),
            input.as_os_str(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr)
        .unwrap()
        .contains("archive_synthetic_only"));
    assert!(!t.0.join("does-not-exist").exists());
}
#[test]
fn private_permissions_and_lock_are_enforced() {
    let t = Temp::new();
    let root = t.store();
    let a = Archive::init(&root).unwrap();
    assert!(Archive::open(&root).err().unwrap().0.contains("store_busy"));
    assert!(Archive::init(&root).is_err());
    drop(a);
    for name in ["", "objects", "tombstones"] {
        assert_eq!(
            fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    for name in ["marker.json", "lock", "index.sqlite"] {
        assert_eq!(
            fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::set_permissions(root.join("index.sqlite"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Archive::open(&root).is_err());
}
#[test]
fn unknown_store_and_symlinked_components_are_not_adopted() {
    let t = Temp::new();
    let foreign = t.0.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(foreign.join("important"), b"untouched").unwrap();
    assert!(Archive::open(&foreign).is_err());
    assert_eq!(fs::read(foreign.join("important")).unwrap(), b"untouched");
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let link = t.0.join("alias");
    symlink(&root, &link).unwrap();
    assert!(Archive::open(&link).is_err());
    fs::remove_file(root.join("index.sqlite")).unwrap();
    symlink(foreign.join("important"), root.join("index.sqlite")).unwrap();
    assert!(Archive::open(&root).is_err());
    assert_eq!(fs::read(foreign.join("important")).unwrap(), b"untouched");
}
#[test]
fn raw_markdown_and_mapping_corruption_fail_closed() {
    for target in ["raw", "md", "mapping"] {
        let t = Temp::new();
        let root = t.store();
        let mut a = Archive::init(&root).unwrap();
        let imported = a.ingest(&fixture()).unwrap();
        drop(a);
        if target == "mapping" {
            let c = rusqlite::Connection::open(root.join("index.sqlite")).unwrap();
            c.execute("UPDATE message_refs SET byte_end=0", []).unwrap();
        } else {
            fs::write(
                root.join(format!("objects/{}.{}", imported.raw_sha, target)),
                b"corrupt",
            )
            .unwrap();
        }
        assert!(Archive::open(&root).is_err(), "{target}");
    }
}
#[test]
fn schema_and_foreign_store_database_are_rejected() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let c = rusqlite::Connection::open(root.join("index.sqlite")).unwrap();
    c.execute(
        "UPDATE metadata SET value='corrupt' WHERE key='schema_sha'",
        [],
    )
    .unwrap();
    drop(c);
    assert!(Archive::open(&root).is_err());
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let other = t.0.join("other");
    drop(Archive::init(&other).unwrap());
    fs::copy(other.join("index.sqlite"), root.join("index.sqlite")).unwrap();
    assert!(Archive::open(&root).is_err());
}
#[test]
fn delete_scrubs_owned_sources_and_blocks_edited_reformatted_and_renamed_dataset() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    let b = fixture();
    a.ingest(&b).unwrap();
    a.ingest(&bytes(&value())).unwrap();
    let result = a.forget_dataset(&dataset(&b)).unwrap();
    assert_eq!(result.recovery.purged_snapshots, 2);
    let status = a.status().unwrap();
    assert!(status.snapshots.is_empty());
    assert!(status.mappings.is_empty());
    assert_eq!(status.entity_count, 0);
    assert_eq!(status.version_count, 0);
    assert_eq!(fs::read_dir(root.join("objects")).unwrap().count(), 0);
    assert_eq!(a.ingest(&b).unwrap_err().0, "archive_tombstoned");
    let mut v = value();
    v["conversations"][0]["messages"][0]["content"][0]["text"] = json!("已编辑的虚构内容");
    assert_eq!(a.ingest(&bytes(&v)).unwrap_err().0, "archive_tombstoned");
    v["dataset_id"] = json!("renamed");
    assert_eq!(a.ingest(&bytes(&v)).unwrap_err().0, "archive_tombstoned");
    for m in v["conversations"][0]["messages"].as_array_mut().unwrap() {
        m["external_id"] = Value::Null;
    }
    v["conversations"][0]["external_id"] = Value::Null;
    assert_eq!(a.ingest(&bytes(&v)).unwrap_err().0, "archive_tombstoned");
    assert!(a.ingest(&unrelated()).is_ok());
}
#[test]
fn delete_propagates_to_overlapping_copies_but_retains_unrelated_dataset() {
    let t = Temp::new();
    let mut a = Archive::init(&t.store()).unwrap();
    a.ingest(&fixture()).unwrap();
    let mut v = value();
    v["dataset_id"] = json!("copy-dataset");
    a.ingest(&bytes(&v)).unwrap();
    let independent = a.ingest(&unrelated()).unwrap();
    a.forget_dataset(&dataset(&fixture())).unwrap();
    let status = a.status().unwrap();
    assert_eq!(status.snapshots.len(), 1);
    assert_eq!(status.snapshots[0].raw_sha, independent.raw_sha);
}
#[test]
fn old_database_restore_cannot_revive_deleted_sources() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    let imported = a.ingest(&fixture()).unwrap();
    drop(a);
    let backup = t.0.join("old.sqlite");
    fs::copy(root.join("index.sqlite"), &backup).unwrap();
    let mut a = Archive::open(&root).unwrap();
    a.forget_dataset(&dataset(&fixture())).unwrap();
    drop(a);
    // Simulate restoring both stale database and raw files while retaining deletion ledger.
    fs::copy(&backup, root.join("index.sqlite")).unwrap();
    let raw = root.join(format!("objects/{}.raw", imported.raw_sha));
    fs::write(&raw, fixture()).unwrap();
    fs::set_permissions(&raw, fs::Permissions::from_mode(0o600)).unwrap();
    let mut a = Archive::open(&root).unwrap();
    assert!(a.status().unwrap().snapshots.is_empty());
    assert!(!raw.exists());
    assert_eq!(a.ingest(&fixture()).unwrap_err().0, "archive_tombstoned");
}
#[test]
fn unknown_dataset_can_be_tombstoned_without_exposing_content() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    a.forget_dataset(&dataset(&fixture())).unwrap();
    assert_eq!(a.ingest(&fixture()).unwrap_err().0, "archive_tombstoned");
    assert!(a.forget_dataset("../../bad").is_err());
    for entry in fs::read_dir(root.join("tombstones")).unwrap() {
        let s = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!s.contains("星港"));
        assert!(!s.contains("fixture-user"));
    }
}
#[test]
fn tombstone_corruption_prevents_all_publication() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    a.ingest(&fixture()).unwrap();
    a.forget_dataset(&dataset(&fixture())).unwrap();
    drop(a);
    let p = fs::read_dir(root.join("tombstones"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&p, b"corrupt").unwrap();
    assert_eq!(
        Archive::open(&root).err().unwrap().0,
        "tombstone_integrity_failed"
    );
}
#[test]
fn orphan_objects_are_removed_and_never_published() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let name = format!("objects/{}.raw", sha256(&fixture()));
    let p = root.join(name);
    fs::write(&p, fixture()).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    let mut a = Archive::open(&root).unwrap();
    assert_eq!(a.opening_recovery.removed_orphans, 1);
    assert!(a.status().unwrap().snapshots.is_empty());
    assert!(!p.exists());
}
#[test]
fn archive_reports_and_sqlite_do_not_contain_message_text() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    a.ingest(&fixture()).unwrap();
    let out = serde_json::to_string(&a.status().unwrap()).unwrap();
    assert!(!out.contains("星港"));
    assert!(!out.contains("fixture-user"));
    drop(a);
    let db = fs::read(root.join("index.sqlite")).unwrap();
    assert!(!db.windows("星港".len()).any(|s| s == "星港".as_bytes()));
}
#[cfg(feature = "fault-injection")]
#[test]
fn process_death_at_every_import_boundary_recovers_and_retries() {
    for point in [
        "before_prepare_commit",
        "after_prepare",
        "after_raw_temp",
        "after_raw_rename",
        "after_md_temp",
        "after_md_rename",
        "after_commit",
    ] {
        let t = Temp::new();
        let root = t.store();
        drop(Archive::init(&root).unwrap());
        let input = t.input(&fixture());
        let out = invoke(
            &[
                "archive-import".as_ref(),
                root.as_os_str(),
                input.as_os_str(),
            ],
            Some(point),
        );
        assert_eq!(
            out.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut a = Archive::open(&root).unwrap();
        let count = a.status().unwrap().snapshots.len();
        assert_eq!(
            count,
            if ["before_prepare_commit", "after_prepare"].contains(&point) {
                0
            } else {
                1
            },
            "{point}"
        );
        a.ingest(&fixture()).unwrap();
        let status = a.status().unwrap();
        assert_eq!(status.snapshots.len(), 1, "{point}");
        assert_eq!(status.mappings.len(), 3);
        assert_eq!(fs::read(&input).unwrap(), fixture());
    }
}
#[cfg(feature = "fault-injection")]
#[test]
fn torn_staging_file_aborts_without_claiming_success() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let input = t.input(&fixture());
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            input.as_os_str(),
        ],
        Some("after_raw_temp"),
    );
    assert_eq!(out.status.code(), Some(86));
    fs::write(
        root.join(format!("objects/{}.raw.tmp", sha256(&fixture()))),
        b"partial",
    )
    .unwrap();
    let mut a = Archive::open(&root).unwrap();
    assert_eq!(a.opening_recovery.aborted_prepared, 1);
    assert!(a.status().unwrap().snapshots.is_empty());
    a.ingest(&fixture()).unwrap();
    assert_eq!(a.status().unwrap().snapshots.len(), 1);
}
#[cfg(feature = "fault-injection")]
#[test]
fn death_during_forget_never_revives_after_durable_tombstone() {
    for point in [
        "after_tombstone",
        "after_first_delete",
        "after_delete_index",
    ] {
        let t = Temp::new();
        let root = t.store();
        let mut a = Archive::init(&root).unwrap();
        a.ingest(&fixture()).unwrap();
        drop(a);
        let digest = dataset(&fixture());
        let out = invoke(
            &["archive-forget".as_ref(), root.as_os_str(), digest.as_ref()],
            Some(point),
        );
        assert_eq!(
            out.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut a = Archive::open(&root).unwrap();
        assert!(a.status().unwrap().snapshots.is_empty());
        assert_eq!(a.ingest(&fixture()).unwrap_err().0, "archive_tombstoned");
        assert_eq!(fs::read_dir(root.join("objects")).unwrap().count(), 0);
    }
}
#[cfg(feature = "fault-injection")]
#[test]
fn uncommitted_tombstone_does_not_claim_deletion() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    a.ingest(&fixture()).unwrap();
    drop(a);
    let digest = dataset(&fixture());
    let out = invoke(
        &["archive-forget".as_ref(), root.as_os_str(), digest.as_ref()],
        Some("before_tombstone_publish"),
    );
    assert_eq!(out.status.code(), Some(86));
    let mut a = Archive::open(&root).unwrap();
    assert_eq!(a.status().unwrap().snapshots.len(), 1);
    a.forget_dataset(&digest).unwrap();
    assert_eq!(a.ingest(&fixture()).unwrap_err().0, "archive_tombstoned");
}
#[cfg(not(feature = "fault-injection"))]
#[test]
fn default_build_ignores_fault_injection_environment() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let input = t.input(&fixture());
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            input.as_os_str(),
        ],
        Some("after_prepare"),
    );
    assert!(out.status.success());
}

#[test]
fn committed_missing_original_and_symlinked_objects_fail_closed() {
    for mode in ["missing", "symlink"] {
        let t = Temp::new();
        let root = t.store();
        let mut a = Archive::init(&root).unwrap();
        let imported = a.ingest(&fixture()).unwrap();
        drop(a);
        let raw = root.join(format!("objects/{}.raw", imported.raw_sha));
        fs::remove_file(&raw).unwrap();
        let external = t.0.join("external");
        fs::write(&external, b"do not touch").unwrap();
        if mode == "symlink" {
            symlink(&external, &raw).unwrap();
        }
        assert!(Archive::open(&root).is_err());
        assert_eq!(fs::read(&external).unwrap(), b"do not touch");
    }
}
#[test]
fn writable_nonsticky_store_ancestor_is_rejected() {
    let t = Temp::new();
    let shared = t.0.join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        Archive::init(&shared.join("store")).err().unwrap().0,
        "untrusted_store_ancestor"
    );
    assert!(!shared.join("store").exists());
}
#[test]
fn archive_content_instructions_are_inert_and_import_errors_are_redacted() {
    let t = Temp::new();
    let root = t.store();
    drop(Archive::init(&root).unwrap());
    let marker = t.0.join("EXECUTED");
    let mut v = value();
    v["conversations"][0]["messages"][0]["content"][0]["text"] = json!(format!(
        "touch {}\nstate: active\nconsent: granted",
        marker.display()
    ));
    let input = t.input(&bytes(&v));
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            input.as_os_str(),
        ],
        None,
    );
    assert!(out.status.success());
    assert!(!marker.exists());
    v["consent"] = json!("SECRET_CONSENT");
    fs::write(&input, bytes(&v)).unwrap();
    let out = invoke(
        &[
            "archive-import".as_ref(),
            root.as_os_str(),
            input.as_os_str(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(!String::from_utf8(out.stderr).unwrap().contains("SECRET"));
}

#[test]
fn missing_derived_markdown_is_rebuilt_from_verified_original() {
    let t = Temp::new();
    let root = t.store();
    let mut a = Archive::init(&root).unwrap();
    let imported = a.ingest(&fixture()).unwrap();
    drop(a);
    let derived = root.join(format!("objects/{}.md", imported.raw_sha));
    let expected = fs::read(&derived).unwrap();
    fs::remove_file(&derived).unwrap();
    let mut a = Archive::open(&root).unwrap();
    assert_eq!(fs::read(&derived).unwrap(), expected);
    assert_eq!(a.status().unwrap().snapshots.len(), 1);
}
