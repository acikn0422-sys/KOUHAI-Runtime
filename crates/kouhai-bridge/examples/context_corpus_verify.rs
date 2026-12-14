//! Re-resolve the frozen full-corpus identity inventory through read-only C1.
//! No body/locator output; this verifies the supplied inventory, not unseen upstream history.
use kouhai_bridge::{retrieval::*, sha256};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};
fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let a: Vec<_> = std::env::args().collect();
    if a.len() != 3 {
        return Err("arguments_required".into());
    }
    let bytes = std::fs::read(&a[2])?;
    let labels: Value = serde_json::from_slice(&bytes)?;
    let reader = HistoryReader::open(Path::new(&a[1]))?;
    let mut seen = BTreeSet::new();
    let mut conversations = BTreeSet::new();
    let mut indexed = 0;
    for row in labels["records"].as_array().ok_or("labels_invalid")? {
        let id = row["id"].as_str().ok_or("label_id_missing")?;
        if !seen.insert(id) {
            return Err("duplicate_inventory_id".into());
        }
        let m = reader.get_message(id)?.ok_or("inventory_source_missing")?;
        if m.canonical_id != id
            || m.conversation_id
                != row["conversation_id"]
                    .as_str()
                    .ok_or("conversation_label_missing")?
            || (m.index_status == "indexed")
                != row["indexed"].as_bool().ok_or("index_label_missing")?
            || !m.sources.iter().any(|s| {
                s.source_sha256 == row["source_sha256"].as_str().unwrap_or("")
                    && s.version_sha256 == row["version_sha256"].as_str().unwrap_or("")
                    && s.resolution == "verified_local_source"
            })
        {
            return Err("inventory_source_mismatch".into());
        }
        indexed += usize::from(m.index_status == "indexed");
        conversations.insert(m.conversation_id);
    }
    Ok(
        json!({"status":"PASS","scope":"all frozen inventory identities individually re-resolved by C1; complete Core file fingerprint checked separately","snapshot_digest":reader.snapshot_digest(),"ground_truth_sha256":sha256(&bytes),"canonical_messages":seen.len(),"conversations":conversations.len(),"indexed":indexed,"non_indexable":seen.len()-indexed,"source_verification_count":seen.len(),"contains_bodies":false}),
    )
}
fn main() {
    match run() {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(_) => {
            eprintln!("corpus_verification_failed");
            std::process::exit(1)
        }
    }
}
