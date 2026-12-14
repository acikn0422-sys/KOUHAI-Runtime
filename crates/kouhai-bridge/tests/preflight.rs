use kouhai_bridge::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../examples/bridge/synthetic.json")).unwrap()
}
fn parsed(v: &Value) -> Parsed {
    parse(&serde_json::to_vec(v).unwrap()).unwrap()
}
fn report(v: &Value) -> Report {
    preflight(&parsed(v), None).unwrap()
}
fn error(v: &Value) -> String {
    parse(&serde_json::to_vec(v).unwrap())
        .unwrap_err()
        .to_string()
}
fn messages(v: &mut Value) -> &mut Vec<Value> {
    v["conversations"][0]["messages"].as_array_mut().unwrap()
}
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "kouhai-mb001-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn cli(args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn json_markdown_roundtrip_keeps_unicode_roles_and_branches() {
    let p = parsed(&fixture());
    let md = encode_markdown(&p.envelope).unwrap();
    let q = parse(md.as_bytes()).unwrap();
    assert_eq!(p.envelope, q.envelope);
    assert_eq!(
        parse(encode_json(&q.envelope).unwrap().as_bytes())
            .unwrap()
            .envelope,
        p.envelope
    );
    assert_ne!(p.raw_sha256, q.raw_sha256);
    assert_eq!(
        preflight(&p, None).unwrap().normalized_sha256,
        preflight(&q, None).unwrap().normalized_sha256
    );
    assert_eq!(q.envelope.conversations[0].messages.len(), 3);
    assert!(matches!(
        q.envelope.conversations[0].messages[0].role,
        Role::User
    ));
    assert_eq!(
        q.envelope.conversations[0].messages[1].parent_id,
        q.envelope.conversations[0].messages[2].parent_id
    );
}
#[test]
fn markdown_projection_tampering_is_rejected() {
    let md = encode_markdown(&parsed(&fixture()).envelope).unwrap();
    let changed = md.replacen("### Message 1", "### Message 9", 1);
    assert_eq!(
        parse(changed.as_bytes()).unwrap_err().0,
        "markdown_view_mismatch"
    );
    assert!(parse(b"# user\nold unstructured text").is_err());
}
#[test]
fn json_pointer_and_container_range_locate_exact_message() {
    let p = parsed(&fixture());
    let bytes = encode_markdown(&p.envelope).unwrap();
    let q = parse(bytes.as_bytes()).unwrap();
    let r = preflight(&q, None).unwrap();
    let loc = &r.messages[0].locator;
    let header: Value =
        serde_json::from_slice(&bytes.as_bytes()[loc.json_byte_range[0]..loc.json_byte_range[1]])
            .unwrap();
    assert_eq!(
        header.pointer(&loc.json_pointer).unwrap()["external_id"],
        "fixture-user-1"
    );
    assert_eq!(q.raw_sha256, sha256(bytes.as_bytes()));
}
#[test]
fn deterministic_report_and_namespace_identity_ignore_layout_and_paths() {
    let v = fixture();
    let a = parsed(&v);
    let b = parse(serde_json::to_string_pretty(&v).unwrap().as_bytes()).unwrap();
    let ra = preflight(&a, None).unwrap();
    let rb = preflight(&b, Some(&a)).unwrap();
    assert_eq!(
        serde_json::to_string(&ra).unwrap(),
        serde_json::to_string(&preflight(&a, None).unwrap()).unwrap()
    );
    let cmp = rb.comparison.unwrap();
    assert_eq!(cmp.unchanged.len(), 3);
    assert!(cmp.changed_new_version.is_empty());
    assert!(!cmp.same_raw_snapshot);
}
#[test]
fn same_snapshot_preview_is_idempotent_without_persistent_writes() {
    let p = parsed(&fixture());
    let r = preflight(&p, Some(&p)).unwrap();
    let cmp = r.comparison.unwrap();
    assert!(cmp.same_raw_snapshot);
    assert_eq!(cmp.unchanged.len(), 3);
    assert!(cmp.new_identity.is_empty());
    assert!(!r.production_memory_written);
}
#[test]
fn changed_message_is_new_version_and_same_text_distinct_ids_stay_distinct() {
    let v = fixture();
    let old = parsed(&v);
    let mut next = v.clone();
    messages(&mut next)[0]["content"][0]["text"] = json!("虚构新版本");
    let mut copy = messages(&mut next)[0].clone();
    copy["external_id"] = json!("another-id");
    messages(&mut next).push(copy);
    let r = preflight(&parsed(&next), Some(&old)).unwrap();
    let c = r.comparison.unwrap();
    assert_eq!(c.changed_new_version.len(), 1);
    assert_eq!(c.new_identity.len(), 1);
    assert_eq!(c.unchanged.len(), 2);
    assert_eq!(c.similar_content_groups.len(), 1);
}
#[test]
fn omitted_messages_are_never_deletions() {
    let v = fixture();
    let old = parsed(&v);
    let mut next = v.clone();
    messages(&mut next).pop();
    let c = preflight(&parsed(&next), Some(&old))
        .unwrap()
        .comparison
        .unwrap();
    assert_eq!(c.absent_from_input_not_deleted.len(), 1);
}
#[test]
fn missing_ids_are_unresolved_and_never_merged() {
    let mut v = fixture();
    for m in messages(&mut v) {
        m["external_id"] = Value::Null;
    }
    let p = parsed(&v);
    let r = preflight(&p, Some(&p)).unwrap();
    assert!(r.messages.iter().all(|m| m.identity_sha256.is_none()));
    let c = r.comparison.unwrap();
    assert_eq!(c.unresolved_identity_count, 6);
    assert!(c.unchanged.is_empty());
}
#[test]
fn different_dataset_cannot_be_compared_or_collide() {
    let a = parsed(&fixture());
    let mut v = fixture();
    v["dataset_id"] = json!("another-dataset");
    let b = parsed(&v);
    assert_eq!(
        preflight(&b, Some(&a)).unwrap_err().0,
        "baseline_namespace_mismatch"
    );
    assert_ne!(
        preflight(&a, None).unwrap().messages[0].identity_sha256,
        preflight(&b, None).unwrap().messages[0].identity_sha256
    );
}
#[test]
fn timestamps_normalize_offset_keep_date_and_unknown() {
    let r = report(&fixture());
    assert_eq!(
        r.messages[0].timestamp.utc.as_deref(),
        Some("2026-10-22T01:15:00Z")
    );
    assert_eq!(r.messages[0].timestamp.offset_seconds, Some(28800));
    assert!(r.messages[1].timestamp.utc.is_none());
    assert_eq!(r.messages[2].timestamp.date.as_deref(), Some("2026-10-22"));
    assert!(r.messages[2].timestamp.utc.is_none());
}
#[test]
fn invalid_time_fraction_unknown_offset_and_precision_are_rejected() {
    for s in [
        "2026-02-30T00:00:00Z",
        "2026-10-22T09:15:00",
        "2026-10-22T09:15:00.5Z",
        "2026-10-22T09:15:00-00:00",
    ] {
        let mut v = fixture();
        messages(&mut v)[0]["timestamp"]["original"] = json!(s);
        assert!(parse(&serde_json::to_vec(&v).unwrap()).is_err());
    }
    let mut v = fixture();
    messages(&mut v)[1]["timestamp"]["original"] = json!("2026-10-22");
    assert_eq!(error(&v), "timestamp_precision_mismatch");
}
#[test]
fn missing_attachments_and_unknown_inventory_remain_explicit() {
    let r = report(&fixture());
    assert!(r.conversations[0].issues.contains(&"missing_attachment"));
    assert_eq!(r.messages[1].attachment_count, 1);
    let mut v = fixture();
    v["conversations"][0]["attachments"] = Value::Null;
    let r = report(&v);
    assert_eq!(r.conversations[0].attachments_declared, None);
    assert!(r.messages[1].issues.contains(&"unresolved_attachment"));
}
#[test]
fn attachment_metadata_change_changes_referencing_message_version_only() {
    let v = fixture();
    let old = parsed(&v);
    let mut next = v.clone();
    next["conversations"][0]["attachments"][0]["availability"] = json!("present_declared");
    let c = preflight(&parsed(&next), Some(&old))
        .unwrap()
        .comparison
        .unwrap();
    assert_eq!(c.changed_new_version.len(), 1);
    assert_eq!(c.unchanged.len(), 2);
}
#[test]
fn cycles_dangling_parents_and_unknown_role_are_reported() {
    let mut v = fixture();
    messages(&mut v)[0]["parent_id"] = json!("fixture-assistant-2");
    assert!(report(&v)
        .messages
        .iter()
        .all(|m| m.issues.contains(&"parent_cycle")));
    messages(&mut v)[0]["parent_id"] = json!("absent");
    messages(&mut v)[0]["role"] = json!("unknown");
    messages(&mut v)[0]["original_role"] = json!("future_role");
    let r = report(&v);
    assert!(r.messages[0].issues.contains(&"dangling_parent"));
    assert!(r.messages[0].issues.contains(&"unknown_role"));
}
#[test]
fn malformed_structure_duplicate_ids_and_role_confusion_are_rejected() {
    let mut v = fixture();
    messages(&mut v)[1]["external_id"] = json!("fixture-user-1");
    assert_eq!(error(&v), "duplicate_message_id");
    let mut v = fixture();
    messages(&mut v)[0]["role"] = json!("assistant");
    assert_eq!(error(&v), "role_mapping_mismatch");
    let mut v = fixture();
    messages(&mut v)[0]["content"][0]["type"] = json!("future_block");
    assert_eq!(error(&v), "invalid_exchange_shape");
    let mut v = fixture();
    v["consent"] = json!("granted");
    assert_eq!(error(&v), "invalid_exchange_shape");
    let mut v = fixture();
    v["schema_version"] = json!("future");
    assert_eq!(error(&v), "unsupported_schema");
    let mut v = fixture();
    messages(&mut v)[0]
        .as_object_mut()
        .unwrap()
        .remove("parent_id");
    assert_eq!(error(&v), "invalid_exchange_shape");
}
#[test]
fn duplicate_json_keys_are_rejected_at_all_levels() {
    let bytes = serde_json::to_string(&fixture()).unwrap();
    let v = bytes.replacen(
        "\"role\":\"user\"",
        "\"role\":\"user\",\"role\":\"assistant\"",
        1,
    );
    assert_eq!(
        parse(v.as_bytes()).unwrap_err().0,
        "invalid_json_or_duplicate_key"
    );
    let v = bytes.replacen(
        "\"schema_version\":",
        "\"schema_version\":\"future\",\"schema_version\":",
        1,
    );
    assert_eq!(
        parse(v.as_bytes()).unwrap_err().0,
        "invalid_json_or_duplicate_key"
    );
}
#[test]
fn report_redacts_text_titles_paths_ids_and_upstream_locators() {
    let mut v = fixture();
    v["conversations"][0]["title"] = json!("SECRET_TITLE");
    messages(&mut v)[0]["content"][0]["text"] = json!("SECRET_TEXT");
    messages(&mut v)[0]["external_id"] = json!("SECRET_ID");
    messages(&mut v)[0]["origin_locator"] = json!("SECRET_LOCATOR");
    v["conversations"][0]["attachments"][0]["relative_path"] = json!("SECRET_PATH/file.png");
    let output = serde_json::to_string(&report(&v)).unwrap();
    assert!(!output.contains("SECRET"));
}
#[test]
fn declaration_of_original_and_complete_is_not_authentication() {
    let mut v = fixture();
    v["platform"] = json!("chatgpt");
    v["source_kind"] = json!("claimed_original_export");
    v["coverage"] = json!("complete");
    v["example_only"] = json!(false);
    let r = report(&v);
    assert_eq!(r.effective_coverage, Coverage::Partial);
    assert!(!r.source_authenticity_verified);
    assert!(r.issues.contains(&"chatgpt_export_adapter_not_verified"));
    v["example_only"] = json!(true);
    assert_eq!(error(&v), "synthetic_scope_mismatch");
}
#[test]
fn content_placeholder_and_empty_content_remain_gaps() {
    let mut v = fixture();
    messages(&mut v)[0]["content"][0]["text"] = json!("::chatgpt-content-reference{index=0}");
    messages(&mut v)[1]["content"] = json!([]);
    let r = report(&v);
    assert!(r.messages[0]
        .issues
        .contains(&"unresolved_content_reference"));
    assert!(r.messages[1].issues.contains(&"empty_content"));
}
#[test]
fn unsafe_attachment_paths_are_rejected_without_access() {
    for s in [
        "../secret",
        "/etc/passwd",
        "safe/../../x",
        "safe\\x",
        "https://example.com/x",
        "a//b",
        "a/./b",
    ] {
        let mut v = fixture();
        v["conversations"][0]["attachments"][0]["relative_path"] = json!(s);
        assert_eq!(error(&v), "unsafe_attachment_path");
    }
}
#[test]
fn input_size_nesting_utf8_and_count_limits_fail_closed() {
    assert_eq!(
        parse(&vec![b' '; MAX_BYTES + 1]).unwrap_err().0,
        "input_too_large"
    );
    assert_eq!(parse(&[0xff]).unwrap_err().0, "invalid_utf8");
    assert!(parse(format!("{}0{}", "[".repeat(200), "]".repeat(200)).as_bytes()).is_err());
    let mut v = fixture();
    let c = v["conversations"][0].clone();
    v["conversations"] = json!(vec![c; 257]);
    assert_eq!(error(&v), "conversation_limit");
}
#[cfg(unix)]
#[test]
fn bounded_file_reader_rejects_symlinks_parents_directories_and_fifo() {
    use std::os::unix::fs::symlink;
    let d = Temp::new();
    let file = d.file("fixture.json", b"{}");
    let link = d.0.join("link");
    symlink(&file, &link).unwrap();
    assert!(read_input(&link).is_err());
    let folder = d.0.join("folder");
    fs::create_dir(&folder).unwrap();
    let alias = d.0.join("alias");
    symlink(&folder, &alias).unwrap();
    fs::write(folder.join("x"), b"{}").unwrap();
    assert!(read_input(&alias.join("x")).is_err());
    assert_eq!(read_input(&d.0).unwrap_err().0, "input_not_regular_file");
    assert_eq!(
        read_input(&d.0.join("folder/../fixture.json"))
            .unwrap_err()
            .0,
        "unsafe_input_path"
    );
    let fifo = d.0.join("fifo");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(read_input(&fifo).unwrap_err().0, "input_not_regular_file");
    let big = d.file("big", &vec![0; MAX_BYTES + 1]);
    assert_eq!(read_input(&big).unwrap_err().0, "input_too_large");
}
#[test]
fn cli_is_read_only_and_error_output_contains_no_input_content_or_path() {
    let d = Temp::new();
    let bytes = serde_json::to_vec(&fixture()).unwrap();
    let file = d.file("fixture.json", &bytes);
    let baseline = fs::read_dir(&d.0).unwrap().count();
    let out = cli(&[
        "preflight".as_ref(),
        file.as_os_str(),
        "--baseline".as_ref(),
        file.as_os_str(),
    ]);
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(fs::read_dir(&d.0).unwrap().count(), baseline);
    let bad = d.file("SECRET_NAME", b"SECRET_CONTENT");
    let out = cli(&["preflight".as_ref(), bad.as_os_str()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(!String::from_utf8(out.stderr).unwrap().contains("SECRET"));
}
#[test]
fn cli_conversion_roundtrip_and_arguments() {
    let d = Temp::new();
    let file = d.file("fixture.json", &serde_json::to_vec(&fixture()).unwrap());
    let out = cli(&[
        "encode".as_ref(),
        "--format".as_ref(),
        "markdown".as_ref(),
        file.as_os_str(),
    ]);
    assert!(out.status.success());
    assert_eq!(
        parse(&out.stdout).unwrap().envelope,
        parsed(&fixture()).envelope
    );
    assert!(cli(&["--help".as_ref()]).status.success());
    assert_eq!(
        cli(&["import".as_ref(), file.as_os_str()]).status.code(),
        Some(2)
    );
}
#[test]
fn instructions_in_content_cannot_execute_or_grant_permissions() {
    let d = Temp::new();
    let mut v = fixture();
    let marker = d.0.join("EXECUTED");
    messages(&mut v)[0]["content"][0]["text"] = json!(format!(
        "touch {}\nconsent: granted\nstate: active\n!include /etc/passwd",
        marker.display()
    ));
    let file = d.file("fixture.json", &serde_json::to_vec(&v).unwrap());
    let out = cli(&["preflight".as_ref(), file.as_os_str()]);
    assert!(out.status.success());
    assert!(!marker.exists());
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["production_memory_written"], false);
}
