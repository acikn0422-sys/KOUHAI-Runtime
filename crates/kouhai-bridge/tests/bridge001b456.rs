#![cfg(unix)]
use kouhai_bridge::{
    archive::{canonical_import as ci, Archive},
    canonical::{Fidelity, Field, Provenance},
    importer::{report::ImportReport, AdapterOptions, TimestampUnit},
    sha256,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};
struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Self {
        let p = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-b456-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
    fn target(&self) -> PathBuf {
        self.0.join("archive")
    }
    fn source(&self) -> PathBuf {
        self.0.join("input.json")
    }
    fn setup(&self) {
        ci::init(&self.target()).unwrap();
        fs::write(self.source(), fixture()).unwrap();
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn fixture() -> Vec<u8> {
    include_bytes!("../../../examples/bridge001a/inputs/ordinary.json").to_vec()
}
fn options() -> AdapterOptions {
    AdapterOptions {
        namespace: "fixture-account".into(),
        batch_label: "import".into(),
        input_path_hint: Field::Missing,
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    }
}
fn import(t: &TestDir, commit: bool) -> ImportReport {
    ci::import(&t.source(), &options(), Some(&t.target()), commit)
}
fn db(t: &TestDir) -> Connection {
    Connection::open(t.target().join("index.sqlite")).unwrap()
}
fn count(t: &TestDir, table: &str) -> i64 {
    db(t)
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
fn rewrite(t: &TestDir, f: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_slice(&fixture()).unwrap();
    f(&mut v);
    fs::write(t.source(), serde_json::to_vec(&v).unwrap()).unwrap();
}
fn snapshot(root: &Path) -> BTreeMap<String, (String, u64, u32, u64, i64, i64)> {
    fn walk(root: &Path, p: &Path, out: &mut BTreeMap<String, (String, u64, u32, u64, i64, i64)>) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            let m = fs::symlink_metadata(&p).unwrap();
            let digest = if m.is_dir() {
                walk(root, &p, out);
                "directory".into()
            } else {
                sha256(&fs::read(&p).unwrap())
            };
            out.insert(
                p.strip_prefix(root).unwrap().to_string_lossy().into(),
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
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
fn cli(t: &TestDir, cmd: &str, point: Option<&str>) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
    c.args(["bridge", cmd, "--target"]).arg(t.target());
    if cmd == "import" {
        c.arg("--source").arg(t.source()).args([
            "--namespace",
            "fixture-account",
            "--synthetic",
            "--commit",
            "--json",
        ]);
    } else {
        c.arg("--json");
    }
    if let Some(p) = point {
        c.env("KOUHAI_CANONICAL_FAILPOINT", p);
    }
    c.output().unwrap()
}
#[test]
fn dry_run_preserves_bytes_metadata_and_nonexistent_target() {
    let t = TestDir::new();
    t.setup();
    let before = snapshot(&t.target());
    let r = import(&t, false);
    assert_eq!(
        r.final_status,
        "dry_run",
        "{}",
        serde_json::to_string(&r).unwrap()
    );
    assert_eq!(r.counts.new_records, Some(4));
    assert_eq!(before, snapshot(&t.target()));
    assert_eq!(count(&t, "ci_attempts"), 0);
    let missing = t.0.join("missing");
    let r = ci::import(&t.source(), &options(), Some(&missing), false);
    assert_eq!(r.final_status, "runtime_failed");
    assert!(!missing.exists());
}
#[test]
fn commit_reimport_and_overlap_preserve_all_observations() {
    let t = TestDir::new();
    t.setup();
    let r = import(&t, true);
    assert_eq!(
        r.final_status,
        "committed",
        "{}",
        serde_json::to_string(&r).unwrap()
    );
    assert_eq!(count(&t, "ci_records"), 4);
    assert_eq!(count(&t, "ci_observations"), 4);
    ci::verify(&t.target()).unwrap();
    let files = snapshot(&t.target().join("canonical-import"));
    let r = import(&t, true);
    assert_eq!(r.final_status, "no_op");
    assert!(r.previously_committed_batch);
    assert_eq!(r.counts.unchanged_records, Some(4));
    assert!(r.integrity.manifest_sha256.is_some());
    assert_eq!(files, snapshot(&t.target().join("canonical-import")));
    rewrite(&t, |v| {
        v[0]["mapping"]["u1"]["message"]["metadata"]["request_id"] = json!("nonsemantic")
    });
    let r = import(&t, true);
    assert_eq!(r.final_status, "committed");
    assert_eq!(r.counts.new_records, Some(0));
    assert_eq!(r.counts.unchanged_records, Some(4));
    assert_eq!(count(&t, "ci_records"), 4);
    assert_eq!(count(&t, "ci_observations"), 8);
    assert_eq!(count(&t, "ci_batches"), 2);
    ci::verify(&t.target()).unwrap();
    assert_eq!(ci::history(&t.target()).unwrap().len(), 3);
}
#[test]
fn conflict_is_quarantined_without_overwrite() {
    let t = TestDir::new();
    t.setup();
    assert_eq!(import(&t, true).final_status, "committed");
    let before = snapshot(&t.target().join("canonical-import"));
    rewrite(&t, |v| {
        v[0]["mapping"]["u1"]["message"]["content"]["parts"] = json!(["SENSITIVE_SYNTHETIC_BODY"])
    });
    let dry = import(&t, false);
    assert_eq!(dry.final_status, "rejected");
    assert_eq!(count(&t, "ci_quarantine"), 0);
    let r = import(&t, true);
    assert_eq!(r.final_status, "rejected");
    assert_eq!(r.counts.conflicts, Some(1));
    assert_eq!(r.counts.committed_records, 0);
    assert_eq!(before, snapshot(&t.target().join("canonical-import")));
    assert_eq!(count(&t, "ci_records"), 4);
    let (raw, details): (Vec<u8>, String) = db(&t)
        .query_row("SELECT raw,details FROM ci_quarantine", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(raw, fs::read(t.source()).unwrap());
    let q: Value = serde_json::from_str(&details).unwrap();
    assert_eq!(q["source_sha256"], sha256(&raw));
    let report = serde_json::to_string(&r).unwrap();
    assert!(!report.contains("SENSITIVE_SYNTHETIC_BODY"));
    assert!(!report.contains(t.0.to_str().unwrap()));
    assert!(r
        .validation
        .diagnostics
        .iter()
        .any(|d| d.code == "persisted_identity_conflict" && d.canonical_identity.is_some()));
    ci::verify(&t.target()).unwrap();
}
#[test]
fn malformed_input_quarantine_and_unknown_counts() {
    let t = TestDir::new();
    t.setup();
    fs::write(t.source(), b"[{broken").unwrap();
    let before = snapshot(&t.target());
    let r = import(&t, false);
    assert_eq!(r.final_status, "rejected");
    assert_eq!(r.counts.messages_seen, None);
    assert_eq!(before, snapshot(&t.target()));
    let r = import(&t, true);
    assert_eq!(r.final_status, "rejected");
    assert!(r.validation.fatal_count > 0);
    assert_eq!(count(&t, "ci_records"), 0);
    assert_eq!(count(&t, "ci_quarantine"), 1);
}
#[test]
fn invalid_graph_and_duplicate_identity_reject_entire_batch() {
    for mutation in 0..3 {
        let t = TestDir::new();
        t.setup();
        rewrite(&t, |v| match mutation {
            0 => v[0]["mapping"]["u1"]["parent"] = json!("absent"),
            1 => v[0]["mapping"]["a1"]["message"]["id"] = json!("msg-u1"),
            _ => {
                v[0]["mapping"]["u1"]["message"]
                    .as_object_mut()
                    .unwrap()
                    .remove("id");
            }
        });
        let r = import(&t, true);
        assert_eq!(r.final_status, "rejected");
        assert!(r.validation.error_count > 0);
        assert_eq!(count(&t, "ci_records"), 0);
        assert_eq!(r.counts.committed_records, 0);
    }
}
#[test]
fn unknown_metadata_and_unsupported_content_preserved() {
    let t = TestDir::new();
    t.setup();
    rewrite(&t, |v| {
        v[0]["mapping"]["u1"]["message"]["metadata"]["future"] = json!({"opaque":true});
        v[0]["mapping"]["u1"]["message"]["content"] =
            json!({"content_type":"future","payload":"retained"});
    });
    let r = import(&t, true);
    assert_eq!(
        r.final_status,
        "committed",
        "{}",
        serde_json::to_string(&r).unwrap()
    );
    assert!(r.validation.warning_count > 0);
    let raw = t
        .target()
        .join("canonical-import")
        .join(format!("{}.raw", r.batch_id.unwrap()));
    assert_eq!(fs::read(raw).unwrap(), fs::read(t.source()).unwrap());
    ci::verify(&t.target()).unwrap();
}
#[test]
fn identical_text_different_identity_stays_distinct() {
    let t = TestDir::new();
    t.setup();
    import(&t, true);
    rewrite(&t, |v| v[0]["id"] = json!("other-conversation"));
    let r = import(&t, true);
    assert_eq!(r.counts.new_records, Some(4));
    assert_eq!(count(&t, "ci_records"), 8);
}
#[test]
fn permissions_and_symlink_boundaries() {
    let t = TestDir::new();
    t.setup();
    import(&t, true);
    for (_, (_, _, mode, _, _, _)) in snapshot(&t.target()) {
        assert_eq!(mode & 0o077, 0);
    }
    let alias = t.0.join("alias");
    symlink(t.target(), &alias).unwrap();
    let r = ci::import(&t.source(), &options(), Some(&alias), true);
    assert_eq!(r.final_status, "runtime_failed");
    let link = t.0.join("source-link");
    symlink(t.source(), &link).unwrap();
    assert_eq!(
        ci::import(&link, &options(), None, false).final_status,
        "runtime_failed"
    );
    let report = t.0.join("report.json");
    let r = import(&t, false);
    ci::write_report(&report, &r).unwrap();
    assert!(ci::write_report(&report, &r).is_err());
    let escape = t.0.join("report-link");
    symlink(&report, &escape).unwrap();
    assert!(ci::write_report(&escape, &r).is_err());
}
#[test]
fn corrupted_files_and_metadata_fail_closed() {
    for tamper in 0..3 {
        let t = TestDir::new();
        t.setup();
        let r = import(&t, true);
        if tamper == 0 {
            let p = t
                .target()
                .join("canonical-import")
                .join(format!("{}.raw", r.batch_id.unwrap()));
            fs::write(p, b"corrupted").unwrap();
        } else if tamper == 1 {
            db(&t)
                .execute("UPDATE ci_observations SET source_end=0", [])
                .unwrap();
        } else {
            db(&t)
                .execute("UPDATE ci_batches SET source_sha=?1", ["0".repeat(64)])
                .unwrap();
        }
        assert!(ci::verify(&t.target()).is_err());
        assert_eq!(import(&t, true).final_status, "runtime_failed");
        assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
    }
}
#[test]
fn legacy_archive_reads_remain_separate() {
    let t = TestDir::new();
    t.setup();
    import(&t, true);
    let status = Archive::open(&t.target()).unwrap().status().unwrap();
    assert_eq!(status.entity_count, 0);
    assert!(status.snapshots.is_empty());
    assert_eq!(count(&t, "entities"), 0);
}
#[test]
fn synthetic_only_commit_does_not_grant_consent() {
    let t = TestDir::new();
    t.setup();
    let mut o = options();
    o.provenance = Provenance::ClaimedOriginalExport;
    let r = ci::import(&t.source(), &o, Some(&t.target()), true);
    assert_eq!(r.final_status, "rejected");
    assert_eq!(count(&t, "ci_records"), 0);
}
#[test]
fn strict_cli_modes_exit_codes_and_report() {
    let t = TestDir::new();
    t.setup();
    for args in [
        vec!["bridge", "import"],
        vec!["bridge", "recover"],
        vec!["bridge", "init", "--target"],
        vec!["bridge", "import", "--commit", "--dry-run"],
        vec!["bridge", "verify", "--target", "x", "--commit"],
    ] {
        let p = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(p.status.code(), Some(2));
    }
    let p = cli(&t, "import", None);
    assert!(p.status.success(), "{}", String::from_utf8_lossy(&p.stderr));
    let r: ImportReport = serde_json::from_slice(&p.stdout).unwrap();
    assert_eq!(r.final_status, "committed");
    fs::write(t.source(), b"{").unwrap();
    assert_eq!(cli(&t, "import", None).status.code(), Some(3));
}
#[test]
fn independent_process_lock_and_concurrent_commits() {
    use std::os::fd::AsRawFd;
    let t = TestDir::new();
    t.setup();
    let lock = fs::File::open(t.target().join("lock")).unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let r = cli(&t, "import", None);
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&r.stdout).contains("store_busy"));
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) };
    drop(lock);
    let command = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
        c.args(["bridge", "import", "--target"])
            .arg(t.target())
            .arg("--source")
            .arg(t.source())
            .args([
                "--namespace",
                "fixture-account",
                "--synthetic",
                "--commit",
                "--json",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        c.spawn().unwrap()
    };
    let a = command();
    let b = command();
    let a = a.wait_with_output().unwrap();
    let b = b.wait_with_output().unwrap();
    assert!(a.status.success() || b.status.success());
    assert!([Some(0), Some(2)].contains(&a.status.code()));
    assert!([Some(0), Some(2)].contains(&b.status.code()));
    ci::verify(&t.target()).unwrap();
    assert_eq!(count(&t, "ci_records"), 4);
    assert_eq!(count(&t, "ci_observations"), 4);
}
#[cfg(feature = "fault-injection")]
#[test]
fn subprocess_crash_matrix_and_repeated_recovery() {
    for point in [
        "staging_start",
        "staging",
        "before_commit",
        "committing",
        "after_first_publish",
        "before_sqlite_commit",
        "after_sqlite_commit",
        "finalization",
    ] {
        let t = TestDir::new();
        t.setup();
        let crash = cli(&t, "import", Some(point));
        assert_eq!(
            crash.status.code(),
            Some(86),
            "{point}: {}",
            String::from_utf8_lossy(&crash.stdout)
        );
        let before_sql = !matches!(point, "after_sqlite_commit" | "finalization");
        // Do not open a read-write SQLite connection here: that would silently recover
        // the hot journal before the actual recovery process is tested.
        if point != "before_sqlite_commit" {
            assert_eq!(
                count(&t, "ci_records"),
                if before_sql { 0 } else { 4 },
                "{point}"
            );
        }
        let untouched = snapshot(&t.target());
        let read = import(&t, false);
        assert_eq!(untouched, snapshot(&t.target()));
        assert!(read
            .validation
            .diagnostic_codes
            .contains_key("recovery_required"));
        let recovered_process = cli(&t, "recover", None);
        assert!(
            recovered_process.status.success(),
            "{point}: {}",
            String::from_utf8_lossy(&recovered_process.stdout)
        );
        let recover: ImportReport = serde_json::from_slice(&recovered_process.stdout).unwrap();
        assert_eq!(
            recover.final_status,
            "recovered",
            "{point}: {}",
            serde_json::to_string(&recover).unwrap()
        );
        ci::verify(&t.target()).unwrap();
        let snap = snapshot(&t.target());
        assert_eq!(ci::recover(&t.target()).final_status, "recovered");
        assert_eq!(
            snap,
            snapshot(&t.target()),
            "repeat recovery wrote at {point}"
        );
        let retry = import(&t, true);
        assert!(
            ["committed", "no_op"].contains(&retry.final_status.as_str()),
            "{point}: {}",
            serde_json::to_string(&retry).unwrap()
        );
        assert_eq!(count(&t, "ci_records"), 4);
        assert_eq!(count(&t, "ci_observations"), 4);
        ci::verify(&t.target()).unwrap();
        assert!(fs::read_dir(t.target().join("canonical-import"))
            .unwrap()
            .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    }
}
#[cfg(feature = "fault-injection")]
#[test]
fn recovery_itself_can_crash_and_repeat() {
    for point in ["staging", "after_first_publish", "after_sqlite_commit"] {
        let t = TestDir::new();
        t.setup();
        assert_eq!(cli(&t, "import", Some(point)).status.code(), Some(86));
        assert_eq!(cli(&t, "recover", Some("recovery")).status.code(), Some(86));
        assert_eq!(ci::recover(&t.target()).final_status, "recovered");
        ci::verify(&t.target()).unwrap();
        let before = snapshot(&t.target());
        ci::recover(&t.target());
        assert_eq!(before, snapshot(&t.target()));
    }
}
#[cfg(feature = "fault-injection")]
#[test]
fn recovery_does_not_delete_unowned_or_corrupt_evidence() {
    let t = TestDir::new();
    t.setup();
    assert_eq!(
        cli(&t, "import", Some("after_first_publish")).status.code(),
        Some(86)
    );
    let unowned = t.target().join("canonical-import/unowned.raw");
    fs::write(&unowned, b"keep-me").unwrap();
    fs::set_permissions(&unowned, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
    assert_eq!(fs::read(unowned).unwrap(), b"keep-me");
}

#[test]
fn unsupported_schema_and_absent_extension_are_readonly_failures() {
    let t = TestDir::new();
    t.setup();
    db(&t)
        .execute(
            "UPDATE metadata SET value='future' WHERE key='canonical_store_version'",
            [],
        )
        .unwrap();
    let before = snapshot(&t.target());
    assert_eq!(import(&t, false).final_status, "runtime_failed");
    assert_eq!(before, snapshot(&t.target()));
    let old = t.0.join("legacy");
    drop(Archive::init(&old).unwrap());
    let before = snapshot(&old);
    assert_eq!(
        ci::import(&t.source(), &options(), Some(&old), false).final_status,
        "runtime_failed"
    );
    assert_eq!(before, snapshot(&old));
}
#[cfg(feature = "fault-injection")]
#[test]
fn crash_preserves_previously_committed_records_and_recovery_audit() {
    let t = TestDir::new();
    t.setup();
    let first = import(&t, true);
    assert_eq!(first.final_status, "committed");
    let before = snapshot(&t.target().join("canonical-import"));
    rewrite(&t, |v| v[0]["id"] = json!("second-conversation"));
    assert_eq!(
        cli(&t, "import", Some("after_sqlite_commit")).status.code(),
        Some(86)
    );
    assert_eq!(cli(&t, "recover", None).status.code(), Some(0));
    ci::verify(&t.target()).unwrap();
    assert_eq!(count(&t, "ci_records"), 8);
    let after = snapshot(&t.target().join("canonical-import"));
    for (path, state) in before {
        assert_eq!(after[&path], state);
    }
    let history = ci::history(&t.target()).unwrap();
    assert!(history
        .iter()
        .any(|r| r.final_status == "committed" && r.transaction.recovery_status == "recovered"));
    assert_eq!(
        db(&t)
            .query_row("SELECT sum(recovered) FROM ci_batches", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
#[cfg(feature = "fault-injection")]
#[test]
fn tampered_staging_fails_without_publishing_or_discarding_evidence() {
    let t = TestDir::new();
    t.setup();
    assert_eq!(
        cli(&t, "import", Some("before_commit")).status.code(),
        Some(86)
    );
    let name = fs::read_dir(t.target().join("canonical-import"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".raw.tmp"))
        .unwrap();
    fs::write(&name, b"tampered").unwrap();
    let before = snapshot(&t.target());
    assert_eq!(ci::recover(&t.target()).final_status, "recovery_required");
    assert_eq!(before, snapshot(&t.target()));
    assert_eq!(count(&t, "ci_records"), 0);
}

#[cfg(not(feature = "fault-injection"))]
#[test]
fn production_build_ignores_test_failpoint_environment() {
    let t = TestDir::new();
    t.setup();
    let result = cli(&t, "import", Some("staging"));
    assert!(result.status.success());
    ci::verify(&t.target()).unwrap();
}

#[test]
fn failed_report_export_still_exposes_durable_commit_status() {
    let t = TestDir::new();
    t.setup();
    let report = t.0.join("existing.json");
    fs::write(&report, b"keep-existing").unwrap();
    let p = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
        .args(["bridge", "import", "--target"])
        .arg(t.target())
        .arg("--source")
        .arg(t.source())
        .args([
            "--namespace",
            "fixture-account",
            "--synthetic",
            "--commit",
            "--json",
            "--report",
        ])
        .arg(&report)
        .output()
        .unwrap();
    assert_eq!(p.status.code(), Some(2));
    let r: ImportReport = serde_json::from_slice(&p.stdout).unwrap();
    assert_eq!(r.final_status, "committed");
    assert_eq!(fs::read(report).unwrap(), b"keep-existing");
    ci::verify(&t.target()).unwrap();
}

#[test]
fn different_batches_compete_for_the_same_target_and_retry_safely() {
    let t = TestDir::new();
    t.setup();
    let second = t.0.join("second.json");
    let mut value: Value = serde_json::from_slice(&fixture()).unwrap();
    value[0]["id"] = json!("second-concurrent-conversation");
    fs::write(&second, serde_json::to_vec(&value).unwrap()).unwrap();
    let spawn = |source: &Path| {
        Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .args(["bridge", "import", "--target"])
            .arg(t.target())
            .arg("--source")
            .arg(source)
            .args([
                "--namespace",
                "fixture-account",
                "--synthetic",
                "--commit",
                "--json",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn(&t.source());
    let b = spawn(&second);
    for output in [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()] {
        assert!([Some(0), Some(2)].contains(&output.status.code()));
        let report: ImportReport = serde_json::from_slice(&output.stdout).unwrap();
        if output.status.code() == Some(2) {
            assert!(report
                .validation
                .diagnostic_codes
                .contains_key("store_busy"));
        }
    }
    for source in [t.source(), second] {
        let r = ci::import(&source, &options(), Some(&t.target()), true);
        assert!(["committed", "no_op"].contains(&r.final_status.as_str()));
    }
    ci::verify(&t.target()).unwrap();
    assert_eq!(count(&t, "ci_records"), 8);
    assert_eq!(count(&t, "ci_observations"), 8);
}
