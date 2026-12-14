//! Full-output fixture helper; refuses non-synthetic provenance before stdout.
use kouhai_bridge::{compiler::*, evidence::*, retrieval::*};
use std::path::Path;
fn run() -> kouhai_bridge::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 2 {
        return Err(kouhai_bridge::Error("invalid_arguments"));
    }
    let reader = HistoryReader::open(Path::new(&args[1]))?;
    let p = EvidenceProcessor::new(&reader);
    let b = p.build_evidence_bundle(
        &EvidenceQuery::new("SYNTHETIC"),
        &EvidenceOptions::default(),
    )?;
    if b.records.is_empty()
        || b.records.iter().any(|r| {
            r.message
                .sources
                .iter()
                .any(|s| s.provenance["provenance"] != "synthetic")
        })
    {
        return Err(kouhai_bridge::Error("synthetic_provenance_required"));
    }
    let verified = VerifiedEvidence::verify(&p, &b)?;
    let c = compile(
        &verified,
        &CompileRequest::new(&b.request.query),
        &ModelProfile::synthetic(131072),
    )?;
    println!(
        "{}",
        serde_json::to_string(&c).map_err(|_| kouhai_bridge::Error("serialization_failed"))?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{}", e.0);
        std::process::exit(1);
    }
}
