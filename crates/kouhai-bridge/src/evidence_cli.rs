//! C2 commands are routed from the existing memory CLI, with explicit read-only targets.
use kouhai_bridge::{evidence::*, retrieval::*, Error, Result};
use std::{collections::BTreeMap, ffi::OsString, path::Path};
pub fn run(args: &[OsString]) -> Result<String> {
    let strings = args
        .iter()
        .map(|a| a.to_str().ok_or(Error("invalid_utf8")))
        .collect::<Result<Vec<_>>>()?;
    let cmd = strings[0];
    let mut flags = BTreeMap::new();
    let mut i = 1;
    let common = [
        "--target",
        "--ancestors",
        "--descendants",
        "--max-depth",
        "--max-nodes",
        "--format",
    ];
    let query_flags = [
        "--query",
        "--terms",
        "--mode",
        "--intent",
        "--limit",
        "--max-spans",
        "--max-messages",
        "--max-characters",
        "--per-conversation",
        "--max-candidates",
        "--policy",
    ];
    while i < strings.len() {
        let key = strings[i];
        if (key == "--explain" && cmd == "rank")
            || (["--trace", "--confirmation-trace"].contains(&key) && cmd == "evidence")
        {
            if flags.insert(key, "").is_some() {
                return Err(Error("duplicate_argument"));
            }
            i += 1;
            continue;
        }
        if !common.contains(&key)
            && !(cmd == "reconstruct" && ["--id", "--batch"].contains(&key))
            && !(cmd != "reconstruct" && query_flags.contains(&key))
        {
            return Err(Error("invalid_argument"));
        }
        let value = *strings.get(i + 1).ok_or(Error("missing_argument"))?;
        if flags.insert(key, value).is_some() {
            return Err(Error("duplicate_argument"));
        }
        i += 2;
    }
    let required = |key| {
        flags
            .get(key)
            .copied()
            .ok_or(Error("explicit_argument_required"))
    };
    let number = |key, default: usize| -> Result<usize> {
        flags
            .get(key)
            .map(|s| s.parse().map_err(|_| Error("invalid_number")))
            .unwrap_or(Ok(default))
    };
    if flags.get("--format").is_some_and(|f| *f != "json") {
        return Err(Error("invalid_format"));
    }
    let reader = HistoryReader::open(Path::new(required("--target")?))?;
    let p = EvidenceProcessor::new(&reader);
    let mut o = match flags.get("--policy").copied().unwrap_or("default") {
        "default" => EvidenceOptions::default(),
        "c2" => EvidenceOptions::original_c2(),
        "r1" => EvidenceOptions::r1(),
        "r1-f1" => EvidenceOptions::r1_f1(),
        _ => return Err(Error("invalid_runtime_policy")),
    };
    if flags.contains_key("--trace") && flags.contains_key("--confirmation-trace") {
        return Err(Error("conflicting_trace_options"));
    }
    o.reconstruction.ancestors = number("--ancestors", o.reconstruction.ancestors)?;
    o.reconstruction.descendants = number("--descendants", o.reconstruction.descendants)?;
    o.reconstruction.max_depth = number("--max-depth", o.reconstruction.max_depth)?;
    o.reconstruction.max_nodes = number("--max-nodes", o.reconstruction.max_nodes)?;
    o.selection.max_expansion_depth = o.reconstruction.max_depth;
    let value = if cmd == "reconstruct" {
        let mut c = Candidate::exact(required("--id")?);
        c.batch_id = flags.get("--batch").map(|s| s.to_string());
        let reconstructed = p.reconstruct(&[c], o.reconstruction)?;
        let records = p.resolve_span_messages(&reconstructed.spans[0])?;
        serde_json::json!({"schema_version":RECONSTRUCTION,"reconstruction":reconstructed,"records":records,"trust":TRUST})
    } else {
        let mut q = EvidenceQuery::new(required("--query")?);
        q.retrieval.text = flags
            .get("--terms")
            .copied()
            .unwrap_or(&q.query)
            .to_string();
        q.intent = match flags.get("--intent").copied().unwrap_or("unknown") {
            "origin" => QueryIntent::HistoricalOrigin,
            "current" => QueryIntent::CurrentState,
            "general" => QueryIntent::GeneralRelevance,
            "unknown" => QueryIntent::Unknown,
            _ => return Err(Error("invalid_query_intent")),
        };
        q.retrieval.mode = match flags.get("--mode").copied().unwrap_or("terms") {
            "terms" => QueryMode::LiteralTerms,
            "phrase" => QueryMode::LiteralPhrase,
            _ => return Err(Error("invalid_query_mode")),
        };
        q.retrieval.limit = number("--limit", 40)?
            .try_into()
            .map_err(|_| Error("invalid_pagination"))?;
        o.selection.max_spans = number("--max-spans", o.selection.max_spans)?;
        o.selection.max_messages = number("--max-messages", o.selection.max_messages)?;
        o.selection.max_characters = number("--max-characters", o.selection.max_characters)?;
        o.selection.max_per_conversation =
            number("--per-conversation", o.selection.max_per_conversation)?;
        o.selection.max_total_candidates =
            number("--max-candidates", o.selection.max_total_candidates)?;
        if cmd == "rank" {
            // Rank command goes through the same configured bounded retrieval as evidence.
            let bundle = p.build_evidence_bundle(&q, &o)?;
            let hits = reader.search(bundle.effective_retrieval.clone())?;
            let candidates = hits
                .hits
                .iter()
                .enumerate()
                .map(|(i, h)| Candidate::from_hit(h, i + 1))
                .collect::<Vec<_>>();
            let spans = p.reconstruct(&candidates, o.reconstruction.clone())?;
            serde_json::json!({"schema_version":RANKING_POLICY,"snapshot_digest":reader.snapshot_digest(),"query":q,"policy":o.ranking,"ranked":p.rank(&q,spans.spans,&o.ranking)?,"diagnostics":hits.diagnostics})
        } else if flags.contains_key("--confirmation-trace") {
            let bundle = p.build_evidence_bundle(&q, &o)?;
            serde_json::to_value(p.confirmation_trace(&bundle)?)
                .map_err(|_| Error("serialization_failed"))?
        } else if flags.contains_key("--trace") {
            // Trace mode intentionally omits the private bundle and query text.
            let (_, trace) = p.build_evidence_bundle_with_trace(&q, &o, TraceOptions::default())?;
            serde_json::to_value(trace).map_err(|_| Error("serialization_failed"))?
        } else {
            serde_json::to_value(p.build_evidence_bundle(&q, &o)?)
                .map_err(|_| Error("serialization_failed"))?
        }
    };
    serde_json::to_string_pretty(&value)
        .map(|s| s + "\n")
        .map_err(|_| Error("serialization_failed"))
}
