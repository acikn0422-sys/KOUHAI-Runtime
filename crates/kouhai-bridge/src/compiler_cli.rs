//! C3 on the existing memory router. Stdout is always a body-free dry-run.
use kouhai_bridge::{compiler::*, evidence::*, retrieval::*, Error, Result};
use std::{collections::BTreeMap, ffi::OsString, path::Path};
pub fn run(args: &[OsString]) -> Result<String> {
    let strings = args
        .iter()
        .map(|a| a.to_str().ok_or(Error("invalid_utf8")))
        .collect::<Result<Vec<_>>>()?;
    let mut flags = BTreeMap::new();
    let mut i = 1;
    while i < strings.len() {
        let k = strings[i];
        let switch = ["--dry-run", "--explain", "--show-sources", "--mock"].contains(&k);
        if !switch
            && ![
                "--target",
                "--query",
                "--terms",
                "--mode",
                "--intent",
                "--model-profile",
                "--profile-json",
                "--format",
                "--policy",
                "--reserved-output",
                "--minimum-output",
                "--from",
                "--until",
            ]
            .contains(&k)
        {
            return Err(Error("invalid_argument"));
        }
        let v = if switch {
            ""
        } else {
            *strings.get(i + 1).ok_or(Error("missing_argument"))?
        };
        if flags.insert(k, v).is_some() {
            return Err(Error("duplicate_argument"));
        }
        i += if switch { 1 } else { 2 };
    }
    let required = |k| {
        flags
            .get(k)
            .copied()
            .ok_or(Error("explicit_argument_required"))
    };
    if flags.get("--format").is_some_and(|v| *v != "json") {
        return Err(Error("invalid_format"));
    }
    if flags
        .get("--policy")
        .is_some_and(|v| !["default", "r1-f1"].contains(v))
    {
        return Err(Error("invalid_context_evidence_policy"));
    }
    let profile: ModelProfile = match (flags.get("--model-profile"), flags.get("--profile-json")) {
        (Some(name), None) => ModelProfile::synthetic(match *name {
            "test-8k" => 8192,
            "test-32k" => 32768,
            "test-128k" => 131072,
            _ => return Err(Error("invalid_model_profile_name")),
        }),
        (None, Some(path)) => serde_json::from_slice(&kouhai_bridge::read_input_with_limit(
            Path::new(path),
            65536,
        )?)
        .map_err(|_| Error("invalid_model_profile_json"))?,
        _ => return Err(Error("invalid_model_profile_arguments")),
    };
    let mut q = EvidenceQuery::new(required("--query")?);
    q.retrieval.text = flags.get("--terms").copied().unwrap_or(&q.query).into();
    q.retrieval.limit = 40;
    q.retrieval.mode = match flags.get("--mode").copied().unwrap_or("terms") {
        "terms" => QueryMode::LiteralTerms,
        "phrase" => QueryMode::LiteralPhrase,
        _ => return Err(Error("invalid_query_mode")),
    };
    q.intent = match flags.get("--intent").copied().unwrap_or("unknown") {
        "origin" => QueryIntent::HistoricalOrigin,
        "current" => QueryIntent::CurrentState,
        "general" => QueryIntent::GeneralRelevance,
        "unknown" => QueryIntent::Unknown,
        _ => return Err(Error("invalid_query_intent")),
    };
    let mut request = CompileRequest::new(&q.query);
    for (key, target) in [
        ("--reserved-output", &mut request.reserved_output_tokens),
        ("--minimum-output", &mut request.minimum_output_tokens),
    ] {
        if let Some(v) = flags.get(key) {
            *target = v.parse().map_err(|_| Error("invalid_number"))?;
        }
    }
    request.required_time_range = match (flags.get("--from"), flags.get("--until")) {
        (None, None) => None,
        (Some(a), Some(b)) => Some(TimeRange {
            from_unix_seconds: a.parse().map_err(|_| Error("invalid_time_range"))?,
            until_unix_seconds: b.parse().map_err(|_| Error("invalid_time_range"))?,
        }),
        _ => return Err(Error("invalid_time_range")),
    };
    let reader = HistoryReader::open(Path::new(required("--target")?))?;
    let processor = EvidenceProcessor::new(&reader);
    let bundle = processor.build_evidence_bundle(&q, &EvidenceOptions::default())?;
    let verified = VerifiedEvidence::verify(&processor, &bundle)?;
    let compiled = compile(&verified, &request, &profile)?;
    let mut preview = compiled.sanitized_preview(flags.contains_key("--show-sources"));
    if compiled.context().token_budget.safe {
        let prepared = DryRunAdapter.prepare(&compiled)?;
        preview["adapter_validated"] = true.into();
        preview["response_boundary"] = serde_json::to_value(prepared.response_boundary)
            .map_err(|_| Error("serialization_failed"))?;
        if flags.contains_key("--mock") {
            preview["mock"] = serde_json::to_value(MockAdapter.respond(&compiled)?)
                .map_err(|_| Error("serialization_failed"))?;
        }
    } else {
        preview["adapter_validated"] = false.into();
    }
    serde_json::to_string_pretty(&preview)
        .map(|s| s + "\n")
        .map_err(|_| Error("serialization_failed"))
}
