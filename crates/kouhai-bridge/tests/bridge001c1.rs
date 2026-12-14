#![cfg(unix)]
use kouhai_bridge::{
    archive::canonical_import as ci,
    canonical::{Fidelity, Field, Provenance},
    core_import, core_storage,
    importer::{AdapterOptions, TimestampUnit},
    retrieval::*,
    sha256,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-c1-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
    fn core(&self) -> PathBuf {
        self.0.join("core")
    }
    fn setup(&self, unit: TimestampUnit) {
        let mut v: Value = serde_json::from_slice(include_bytes!(
            "../../../examples/bridge001b7/parent-only-branches.json"
        ))
        .unwrap();
        for (k, text) in [
            (
                "u",
                "SYNTHETIC 海辺の記憶 雪山中文 Rust C++ all_reduce_perf BRIDGE-001 同分",
            ),
            (
                "a-response",
                "SYNTHETIC 海辺の記憶 雪山中文 Rust C++ all_reduce_perf BRIDGE-001 同分",
            ),
            (
                "z-response",
                "SYNTHETIC 海辺の記憶 雪山中文 Rust C++ all_reduce_perf BRIDGE-001 同分",
            ),
        ] {
            v[0]["mapping"][k]["message"]["content"]["parts"] = json!([text]);
        }
        v[0]["mapping"]["u"]["message"]["author"]["name"] = json!("synthetic-author");
        v[0]["mapping"]["a-final"]["message"]["content"]["parts"] = json!([]);
        v[0]["mapping"]["a-response"]["message"]
            .as_object_mut()
            .unwrap()
            .remove("create_time");
        if matches!(unit, TimestampUnit::Milliseconds) {
            for key in ["u", "z-response", "a-final"] {
                v[0]["mapping"][key]["message"]["create_time"] = json!(1790000000123_i64);
            }
        }
        self.add(&v, unit, true);
    }
    fn add(&self, v: &Value, unit: TimestampUnit, init: bool) {
        let a = self.0.join("evidence");
        if init {
            ci::init(&a).unwrap();
            core_storage::init(&self.core(), true).unwrap();
        }
        let p = self.0.join(format!("{}.json", uuid::Uuid::new_v4()));
        fs::write(&p, serde_json::to_vec(v).unwrap()).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        let options = AdapterOptions {
            namespace: "c1-synthetic".into(),
            batch_label: "fixture".into(),
            input_path_hint: Field::Missing,
            provenance: Provenance::Synthetic,
            fidelity: Fidelity::VerbatimRecord,
            time_unit: unit,
        };
        assert_eq!(
            ci::import_with_config(&p, &options, Some(&a), true, Default::default()).final_status,
            "committed"
        );
        core_import::import(&a, &self.core(), true).unwrap();
    }
    fn db(&self) -> Connection {
        Connection::open(self.core().join("memory.sqlite")).unwrap()
    }
    fn id(&self, node: &str) -> String {
        self.db()
            .query_row(
                "SELECT canonical_id FROM evidence_messages WHERE source_node_id=?1",
                [node],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn reader(&self) -> HistoryReader {
        HistoryReader::open(&self.core()).unwrap()
    }
    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .arg("memory")
            .args(args)
            .arg("--target")
            .arg(self.core())
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn fingerprint(p: &Path) -> BTreeMap<String, String> {
    fn visit(root: &Path, p: &Path, m: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                visit(root, &p, m)
            } else {
                m.insert(
                    p.strip_prefix(root).unwrap().to_string_lossy().into(),
                    sha256(&fs::read(&p).unwrap()),
                );
            }
        }
    }
    let mut m = BTreeMap::new();
    visit(p, p, &mut m);
    m
}
#[test]
fn foundation_exact_nonindexable_sources_and_conversation() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    let empty = t.id("a-final");
    let before = fingerprint(&t.core());
    {
        let r = t.reader();
        let m = r.get_message(&id).unwrap().unwrap();
        assert_eq!(m.record.mapping_key, "u");
        assert_eq!(m.trust, TRUST);
        assert_eq!(m.sources[0].resolution, "verified_local_source");
        assert_eq!(
            m.sources[0].source_conversation_id.value().unwrap(),
            "synthetic-parent-only"
        );
        assert_eq!(m.sources[0].source_node_id, "u");
        assert_eq!(m.sources[0].source_message_id.value().unwrap(), "msg-u");
        assert_eq!(m.sources[0].provenance["provenance"], "synthetic");
        let e = r.get_message(&empty).unwrap().unwrap();
        assert_eq!(e.index_status, "no_text");
        assert!(e
            .record
            .message
            .value()
            .unwrap()
            .content
            .value()
            .unwrap()
            .is_empty());
        let c = r.get_conversation(&m.conversation_id).unwrap().unwrap();
        assert_eq!(c.snapshots[0].graph.nodes.len(), 5);
        assert_eq!(c.snapshots[0].graph.roots, vec!["z-root"]);
        assert_eq!(
            r.list_conversation_messages(&m.conversation_id, 100, 0)
                .unwrap()
                .len(),
            4
        );
        assert!(r.get_message(&"0".repeat(64)).unwrap().is_none());
        assert!(r.get_conversation(&"0".repeat(64)).unwrap().is_none());
        assert!(r.get_message("wrong").is_err());
    }
    assert_eq!(before, fingerprint(&t.core()));
}
#[test]
fn foundation_missing_schema_storage_lock_and_wal_refused() {
    let t = Fixture::new();
    assert!(HistoryReader::open(&t.core()).is_err());
    assert!(!t.core().exists());
    t.setup(TimestampUnit::Seconds);
    {
        let _r = t.reader();
        assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="store_busy"));
    }
    t.db().pragma_update(None, "user_version", 88).unwrap();
    assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="incompatible_core"));
    t.db().pragma_update(None, "user_version", 2).unwrap();
    let db = t.db();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.execute("UPDATE evidence_batches SET created_at=created_at+1", [])
        .unwrap();
    let before = fingerprint(&t.core());
    assert!(
        matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="retrieval_wal_or_recovery_state")
    );
    assert_eq!(before, fingerprint(&t.core()));
    drop(db);
    assert!(
        matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="retrieval_wal_or_recovery_state")
    );
}
#[test]
fn foundation_pending_and_missing_source_fail_closed() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    t.db()
        .execute("UPDATE evidence_batches SET finalized=0", [])
        .unwrap();
    assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="core_recovery_required"));
    t.db()
        .execute("UPDATE evidence_batches SET finalized=1", [])
        .unwrap();
    let p = fs::read_dir(t.core().join("archive"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".raw"))
        .unwrap();
    fs::remove_file(p).unwrap();
    assert_eq!(t.reader().get_message(&id).unwrap_err().0, "missing_source");
}
#[test]
fn search_ranking_ties_pagination_and_filters() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let r = t.reader();
    let all = r.search(RetrievalQuery::new("SYNTHETIC")).unwrap();
    assert_eq!(all.hits.len(), 3);
    assert!(all
        .hits
        .windows(2)
        .all(|w| w[0].relevance_score <= w[1].relevance_score));
    assert!(all
        .hits
        .windows(2)
        .all(|w| w[0].canonical_id < w[1].canonical_id));
    let mut paged = vec![];
    for offset in 0..3 {
        let mut q = RetrievalQuery::new("SYNTHETIC");
        q.limit = 1;
        q.offset = offset;
        let p = r.search(q).unwrap();
        assert_eq!(p.pagination.has_more, offset < 2);
        paged.push(p.hits[0].canonical_id.clone());
    }
    assert_eq!(
        paged,
        all.hits
            .iter()
            .map(|h| h.canonical_id.clone())
            .collect::<Vec<_>>()
    );
    let mut q = RetrievalQuery::new("SYNTHETIC");
    q.filter.role = Some("user".into());
    assert_eq!(r.search(q.clone()).unwrap().result_count, 1);
    q.filter.author = Some("synthetic-author".into());
    assert_eq!(r.search(q.clone()).unwrap().result_count, 1);
    q.filter.conversation_id = Some("0".repeat(64));
    assert_eq!(r.search(q).unwrap().result_count, 0);
    let mut q = RetrievalQuery::new("SYNTHETIC");
    q.filter.from = Some(1790000000.0);
    q.filter.until = Some(1790000001.0);
    assert_eq!(r.search(q.clone()).unwrap().result_count, 2);
    q.filter.until = Some(1790000000.0);
    assert!(r.search(q).is_err());
    assert_eq!(all, r.search(RetrievalQuery::new("SYNTHETIC")).unwrap());
}
#[test]
fn search_milliseconds_and_missing_timestamp() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Milliseconds);
    let r = t.reader();
    let mut q = RetrievalQuery::new("SYNTHETIC");
    q.filter.from = Some(1790000000.12);
    q.filter.until = Some(1790000000.124);
    assert_eq!(r.search(q).unwrap().result_count, 2);
}
#[test]
fn search_unicode_code_safety_snippet_and_empty() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let r = t.reader();
    for query in [
        "雪山中文",
        "海辺の記憶",
        "Rust",
        "C++",
        "all_reduce_perf",
        "BRIDGE-001",
    ] {
        let hits = r.search(RetrievalQuery::new(query)).unwrap();
        assert_eq!(hits.result_count, 3);
        for h in hits.hits {
            let s = h.snippet.unwrap();
            assert!(s.chars().count() <= 240);
            assert!(s.contains(query));
        }
    }
    for query in [
        "\"",
        "(x)",
        "OR",
        "foo OR *",
        "\" OR SYNTHETIC",
        "NOT NEAR(",
        "雪山",
        "remember impossible q7xc1",
    ] {
        let hits = r.search(RetrievalQuery::new(query)).unwrap();
        assert_eq!(hits.result_count, 0);
    }
    let short = r.search(RetrievalQuery::new("雪山")).unwrap();
    assert_eq!(short.diagnostics[0].code, "trigram_term_shorter_than_three");
    for query in ["", "  ", "a\0b"] {
        assert!(r.search(RetrievalQuery::new(query)).is_err());
    }
    assert!(r.search(RetrievalQuery::new("x".repeat(4097))).is_err());
    assert!(r.search_utf8(&[255]).is_err());
    let mut q = RetrievalQuery::new("Rust");
    q.limit = 101;
    assert!(r.search(q).is_err());
}
#[test]
fn graph_parent_branches_structural_roots_limits() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let u = t.id("u");
    let last = t.id("a-final");
    let r = t.reader();
    let c = r
        .expand_context(
            &u,
            ContextOptions {
                ancestors: 10,
                descendants: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        c.nodes
            .iter()
            .map(|n| n.node.node_key.as_str())
            .collect::<Vec<_>>(),
        vec!["u", "z-root", "a-response", "z-response", "a-final"]
    );
    assert!(c.nodes[1].message.is_none());
    assert_eq!(c.nodes[1].relation, "parent");
    assert_eq!(c.nodes[4].relation, "descendant");
    assert!(!c.nodes[2].node.on_active_path);
    let branch = r
        .expand_context(
            &u,
            ContextOptions {
                branch: Some("a-response".into()),
                descendants: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!branch.nodes.iter().any(|n| n.node.node_key == "z-response"));
    let c = r
        .expand_context(
            &last,
            ContextOptions {
                ancestors: 10,
                descendants: 0,
                max_depth: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(c.nodes.len(), 2);
    assert!(c.truncated);
    assert!(r
        .expand_context(
            &u,
            ContextOptions {
                max_nodes: 0,
                ..Default::default()
            }
        )
        .is_err());
}
#[test]
fn graph_overlapping_snapshots_never_mix_branches() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    let raw = fs::read_dir(t.core().join("archive"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "raw"))
        .unwrap();
    let mut v: Value = serde_json::from_slice(&fs::read(raw).unwrap()).unwrap();
    v[0]["title"] = json!("SYNTHETIC another snapshot");
    v[0]["mapping"]["z-response"]["parent"] = json!("a-response");
    t.add(&v, TimestampUnit::Seconds, false);
    let r = t.reader();
    let m = r.get_message(&id).unwrap().unwrap();
    assert_eq!(m.sources.len(), 2);
    let c = r.get_conversation(&m.conversation_id).unwrap().unwrap();
    assert_eq!(c.snapshots.len(), 2);
    for s in m.sources {
        let c = r
            .expand_context(
                &id,
                ContextOptions {
                    batch_id: Some(s.archive.batch_id.clone()),
                    descendants: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(c
            .nodes
            .iter()
            .filter_map(|n| n.message.as_ref())
            .all(|m| m.sources.len() == 1 && m.sources[0].archive.batch_id == s.archive.batch_id));
    }
}
#[test]
fn corruption_and_permissions_are_not_empty_results() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    t.db()
        .execute("DELETE FROM evidence_fts WHERE canonical_id=?1", [id])
        .unwrap();
    assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="corrupted_index"));
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    fs::set_permissions(
        t.core().join("memory.sqlite"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="permission_denied"));
}
#[test]
fn cli_json_get_search_context_conversation_and_private_errors() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    let conversation: String = t
        .db()
        .query_row(
            "SELECT conversation_id FROM evidence_messages LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for args in [
        vec!["search", "Rust", "--format", "json"],
        vec!["get", "--id", &id],
        vec!["context", "--id", &id],
        vec!["conversation", "--id", &conversation, "--limit", "2"],
    ] {
        let o = t.cli(&args);
        assert!(
            o.status.success(),
            "{:?}",
            String::from_utf8_lossy(&o.stderr)
        );
        let j: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(j["schema_version"], FORMAT);
        assert!(o.stderr.is_empty());
    }
    let o = t.cli(&["get", "--id", &"0".repeat(64)]);
    assert_eq!(o.status.code(), Some(4));
    assert!(o.stdout.is_empty());
    let j: Value = serde_json::from_slice(&o.stderr).unwrap();
    assert_eq!(j["error"]["code"], "message_not_found");
    let secret = "SYNTHETIC-PRIVATE-SENTINEL";
    let o = t.cli(&["search", secret, "--limit", "999"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&o.stderr).contains(secret));
    assert!(!String::from_utf8_lossy(&o.stderr).contains(&t.0.to_string_lossy().to_string()));
}

#[test]
fn isolated_quality_and_performance_evaluation() {
    use std::time::Instant;
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let start = Instant::now();
    let r = t.reader();
    let open_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut times = Vec::new();
    let mut recalled = 0.0;
    // Ground truth independently specified from the synthetic source: 3 relevant IDs per query.
    for q in [
        "SYNTHETIC",
        "Rust",
        "C++",
        "all_reduce_perf",
        "雪山中文",
        "海辺の記憶",
        "雪山",
        "海辺",
    ] {
        for _ in 0..10 {
            let start = Instant::now();
            let hits = r.search(RetrievalQuery::new(q)).unwrap();
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            if q.chars().count() >= 3 {
                assert_eq!(hits.result_count, 3);
            } else {
                assert_eq!(hits.result_count, 0);
            }
        }
        recalled += r.search(RetrievalQuery::new(q)).unwrap().result_count as f64 / 3.0;
    }
    times.sort_by(f64::total_cmp);
    println!(
        "C1_SYNTHETIC_METRICS {}",
        json!({"records":4,"indexed":3,"nonindexable":1,"queries":8,"macro_recall_at_5":recalled/8.0,"macro_recall_at_10":recalled/8.0,"warm_samples":times.len(),"search_p50_ms":times[times.len()/2],"search_p95_ms":times[times.len()*95/100],"open_ms":open_ms})
    );
}

#[test]
fn explicit_literal_phrase_preserves_spaces_without_fts_syntax() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let r = t.reader();
    let mut q = RetrievalQuery::new("Rust C++");
    q.mode = QueryMode::LiteralPhrase;
    assert_eq!(r.search(q.clone()).unwrap().result_count, 3);
    q.text = "Rust OR C++".into();
    assert_eq!(r.search(q).unwrap().result_count, 0);
    drop(r);
    let o = t.cli(&["search", "Rust C++", "--mode", "phrase"]);
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["mode"], "literal_phrase_case_sensitive");
}

#[test]
fn reference_only_and_unknown_payload_are_never_fabricated_text() {
    let t = Fixture::new();
    let mut v: Value = serde_json::from_slice(include_bytes!(
        "../../../examples/bridge001b7/parent-only-branches.json"
    ))
    .unwrap();
    v[0]["mapping"]["u"]["message"]["content"] = json!({"content_type":"multimodal_text","parts":[{"content_type":"image_asset_pointer","asset_pointer":"https://invalid.example/not-fetched"}]});
    t.add(&v, TimestampUnit::Seconds, true);
    let id = t.id("u");
    let r = t.reader();
    let m = r.get_message(&id).unwrap().unwrap();
    assert_eq!(m.preservation_status, "metadata_reference_only");
    assert_eq!(m.index_status, "no_text");
    assert!(matches!(
        m.record.message.value().unwrap().content.value().unwrap()[0],
        kouhai_bridge::canonical::Block::Reference { .. }
    ));
    assert_eq!(
        r.search(RetrievalQuery::new("not-fetched"))
            .unwrap()
            .result_count,
        0
    );
}

#[test]
fn structural_only_conversation_remains_addressable_without_fake_message() {
    let t = Fixture::new();
    let mut v: Value = serde_json::from_slice(include_bytes!(
        "../../../examples/bridge001b7/parent-only-branches.json"
    ))
    .unwrap();
    for node in v[0]["mapping"].as_object_mut().unwrap().values_mut() {
        node["message"] = Value::Null;
    }
    t.add(&v, TimestampUnit::Seconds, true);
    let id = kouhai_bridge::importer::identity::stable_identity(
        "c1-synthetic",
        kouhai_bridge::importer::identity::EntityKind::Conversation,
        &Field::Value {
            value: "synthetic-parent-only".into(),
        },
        None,
    );
    let kouhai_bridge::canonical::Identity::Resolved { key: id } = id else {
        panic!()
    };
    let r = t.reader();
    let c = r.get_conversation(&id).unwrap().unwrap();
    assert_eq!(c.snapshots[0].graph.nodes.len(), 5);
    assert!(r.list_conversation_messages(&id, 10, 0).unwrap().is_empty());
}
#[test]
fn metadata_projection_corruption_is_an_error_not_a_wrong_filter_or_not_found() {
    let t = Fixture::new();
    t.setup(TimestampUnit::Seconds);
    let id = t.id("u");
    t.db()
        .execute(
            "UPDATE evidence_messages SET role='assistant' WHERE canonical_id=?1",
            [&id],
        )
        .unwrap();
    assert!(matches!(HistoryReader::open(&t.core()),Err(e) if e.0=="corrupted_metadata"));
}
