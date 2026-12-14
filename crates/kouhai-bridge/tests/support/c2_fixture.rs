#![allow(dead_code)]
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
pub struct Fixture(pub PathBuf);
impl Fixture {
    pub fn new() -> Self {
        let p = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-c1-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
    pub fn core(&self) -> PathBuf {
        self.0.join("core")
    }
    pub fn setup(&self, unit: TimestampUnit) {
        let mut v: Value = serde_json::from_slice(include_bytes!(
            "../../../../examples/bridge001b7/parent-only-branches.json"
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
    pub fn add(&self, v: &Value, unit: TimestampUnit, init: bool) {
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
    pub fn db(&self) -> Connection {
        Connection::open(self.core().join("memory.sqlite")).unwrap()
    }
    pub fn id(&self, node: &str) -> String {
        self.db()
            .query_row(
                "SELECT canonical_id FROM evidence_messages WHERE source_node_id=?1",
                [node],
                |r| r.get(0),
            )
            .unwrap()
    }
    pub fn reader(&self) -> HistoryReader {
        HistoryReader::open(&self.core()).unwrap()
    }
    pub fn cli(&self, args: &[&str]) -> std::process::Output {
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
pub fn fingerprint(p: &Path) -> BTreeMap<String, String> {
    pub fn visit(root: &Path, p: &Path, m: &mut BTreeMap<String, String>) {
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
