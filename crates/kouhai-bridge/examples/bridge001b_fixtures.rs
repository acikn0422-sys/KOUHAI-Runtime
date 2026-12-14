//! Fixed SYNTHETIC fixtures only. No arbitrary file paths or production state.
//! Default output: redacted counts. --canonical: synthetic canonical JSON for offline QA.
use kouhai_bridge::canonical::{Fidelity, Field, Provenance};
use kouhai_bridge::importer::{import_file, reconcile::Reconciler, AdapterOptions, TimestampUnit};
use serde_json::json;
use std::path::PathBuf;
fn main() {
    let options = AdapterOptions {
        namespace: "fixture-account".into(),
        batch_label: "fixture-batch".into(),
        input_path_hint: Field::Value {
            value: "fixtures/input.json".into(),
        },
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        time_unit: TimestampUnit::Seconds,
    };
    let canonical = std::env::args().nth(1).as_deref() == Some("--canonical");
    let mut output = vec![];
    for name in [
        "ordinary",
        "branches",
        "missing-unknown",
        "tools",
        "multimodal",
        "broken-graph",
        "batch-b",
        "unsupported",
    ] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/bridge001a/inputs")
            .join(format!("{name}.json"))
            .canonicalize()
            .unwrap();
        let first = import_file(&path, &options).unwrap();
        let second = import_file(&path, &options).unwrap();
        assert!(first == second, "synthetic determinism failure");
        if canonical {
            output.push(json!({"fixture":name,"canonical":first.canonical()}));
        } else {
            let mut dedup = Reconciler::new();
            let initial = dedup.reconcile(&first);
            let repeated = dedup.reconcile(&second);
            output.push(json!({"fixture":name,"summary":first.summary(),"deterministic":true,"first":initial,"repeat":repeated}));
        }
    }
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
}
