//! No-network by default. Full private output only on explicit inspect --full.
use kouhai_bridge::{
    compiler::*,
    evidence::*,
    retrieval::*,
    smoke::{self, storage, *},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, ffi::OsString, path::Path};
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    schema_version: String,
    evidence_query: EvidenceQuery,
    evidence_options: EvidenceOptions,
    bundle_digest: String,
    snapshot_digest: String,
    upstream_exclusions: Value,
    compile_request: CompileRequest,
    staging_profile: ModelProfile,
    provider_profile: DeepSeekFlashModelProfile,
    limits: SmokeTestLimits,
    negative_control: bool,
    #[serde(default)]
    projection: Projection,
    payload_digest: String,
    approval_digest: String,
}
fn output(v: &impl Serialize) -> Result<String> {
    serde_json::to_string_pretty(v)
        .map(|s| s + "\n")
        .map_err(|_| Error("INVALID_SCHEMA"))
}
fn replay(saved: &Saved, core: &Path) -> Result<SmokeTestPreparation> {
    if saved.schema_version != smoke::SCHEMA
        || saved.staging_profile != ModelProfile::synthetic(131072)
    {
        return Err(Error("INVALID_SCHEMA"));
    }
    let reader = HistoryReader::open(core)?;
    let processor = EvidenceProcessor::new(&reader);
    // Replay query/options through C1/C2; never round-trip floating-point rankings
    // into a trusted bundle. Bind the resulting exact bundle and snapshot digests.
    let bundle = processor.build_evidence_bundle(&saved.evidence_query, &saved.evidence_options)?;
    if bundle.content_digest != saved.bundle_digest
        || bundle.snapshot_digest != saved.snapshot_digest
        || serde_json::to_value(&bundle.exclusions).map_err(|_| Error("INVALID_SCHEMA"))?
            != saved.upstream_exclusions
    {
        return Err(Error("INVALID_SOURCE_MAP"));
    }
    let v =
        VerifiedEvidence::verify(&processor, &bundle).map_err(|_| Error("INVALID_SOURCE_MAP"))?;
    let c = compile(&v, &saved.compile_request, &saved.staging_profile)?;
    let p = SmokeTestPreparation::prepare_projected(
        &c,
        &saved.provider_profile,
        &saved.limits,
        saved.negative_control,
        saved.projection,
    )?;
    if saved.payload_digest != p.payload_digest() || saved.approval_digest != p.approval_digest() {
        return Err(Error("AUTHORIZATION_MISMATCH"));
    }
    Ok(p)
}
pub fn run(args: &[OsString]) -> Result<String> {
    let s = args
        .iter()
        .map(|v| v.to_str().ok_or(Error("INVALID_CONFIGURATION")))
        .collect::<Result<Vec<_>>>()?;
    let cmd = *s.get(1).ok_or(Error("INVALID_CONFIGURATION"))?;
    if cmd == "credential-check" {
        if s.len() != 2 {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        let _key = Credential::from_environment()?;
        return output(
            &json!({"schema_version":smoke::SCHEMA,"credential_status":"CONFIGURED","key_value":"REDACTED","external_model_called":false}),
        );
    }
    if cmd == "--help" {
        return Ok("memory smoke prepare|inspect|validate|review-privacy|approve|execute|inspect-response|cancel|forget --dir /private/tmp/kouhai-smoke-NAME --target CORE\nprepare: --query TEXT --terms PHRASE [--required-ids JSON_ARRAY] [--projection full|compact|minimal] [--provenance-ids JSON_ARRAY] [--forbid-ids JSON_ARRAY] [--input-cap N --output-cap N] [--negative-control] [--mock] [--dry-run]\ninspect: [--full] (explicit private stdout; local only)\nreview-privacy: --reviewed --agree-third-party --approve-sha DIGEST (local transfer-scope receipt only)\napprove: --reviewed --agree-third-party --approve-sha DIGEST (15-minute local one-use grant)\nexecute: --send --approval-id RECEIPT_ID (default refuses); --dry-run never sends\nExecution requires the pinned Flash-1017 budget, review receipt and single-use grant. Full inspection does not authorize transmission. inspect-response/cancel/forget need no Core. credential-check reports local key status.\n".into());
    }
    let allowed: &[&str] = match cmd {
        "prepare" => &[
            "--dir",
            "--target",
            "--query",
            "--terms",
            "--required-ids",
            "--provenance-ids",
            "--projection",
            "--forbid-ids",
            "--input-cap",
            "--output-cap",
            "--negative-control",
            "--mock",
            "--dry-run",
            "--format",
        ],
        "inspect-response" => &["--dir", "--full", "--format"],
        "inspect" => &["--dir", "--target", "--full", "--format"],
        "validate" => &["--dir", "--target", "--mock", "--dry-run", "--format"],
        "review-privacy" | "approve" => &[
            "--dir",
            "--target",
            "--reviewed",
            "--agree-third-party",
            "--approve-sha",
            "--format",
        ],
        "execute" => &[
            "--dir",
            "--target",
            "--send",
            "--approval-id",
            "--dry-run",
            "--format",
        ],
        "cancel" | "forget" => &["--dir", "--format"],
        _ => return Err(Error("INVALID_CONFIGURATION")),
    };
    let switches = [
        "--negative-control",
        "--mock",
        "--dry-run",
        "--full",
        "--reviewed",
        "--agree-third-party",
        "--send",
    ];
    let mut f = BTreeMap::new();
    let mut i = 2;
    while i < s.len() {
        let k = s[i];
        if !allowed.contains(&k) {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        let switch = switches.contains(&k);
        let v = if switch {
            ""
        } else {
            *s.get(i + 1).ok_or(Error("INVALID_CONFIGURATION"))?
        };
        if f.insert(k, v).is_some() {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        i += if switch { 1 } else { 2 };
    }
    let required = |k| f.get(k).copied().ok_or(Error("INVALID_CONFIGURATION"));
    if f.get("--format").is_some_and(|v| *v != "json") {
        return Err(Error("INVALID_SCHEMA"));
    }
    let dir = Path::new(required("--dir")?);
    if cmd == "cancel" || cmd == "forget" {
        if cmd == "cancel" {
            storage::cancel(dir)?
        } else {
            storage::forget(dir)?
        };
        return output(
            &json!({"schema_version":smoke::SCHEMA,"status":"CANCELLED","private_payload_unlinked":cmd=="forget","external_model_called":false}),
        );
    }
    if cmd == "inspect-response" {
        let r: Value = storage::read(dir, "response.json")?;
        if f.contains_key("--full") {
            return output(&r);
        }
        return output(&r["summary"]);
    }
    let core = Path::new(required("--target")?);
    if cmd == "prepare" {
        let profile = DeepSeekFlashModelProfile::default();
        let mut limits = SmokeTestLimits::default();
        if let Some(v) = f.get("--input-cap") {
            limits.input_cap = v.parse().map_err(|_| Error("INVALID_CONFIGURATION"))?;
        }
        if let Some(v) = f.get("--output-cap") {
            limits.output_cap = v.parse().map_err(|_| Error("INVALID_CONFIGURATION"))?;
        }
        limits.validate(&profile)?;
        let mut q = EvidenceQuery::new(required("--query")?);
        q.retrieval.text = required("--terms")?.into();
        q.retrieval.mode = QueryMode::LiteralPhrase;
        q.retrieval.limit = 40;
        q.intent = QueryIntent::HistoricalOrigin;
        let reader = HistoryReader::open(core)?;
        let processor = EvidenceProcessor::new(&reader);
        let b = processor.build_evidence_bundle(&q, &EvidenceOptions::default())?;
        let ids = |key| -> Result<Vec<String>> {
            if let Some(path) = f.get(key) {
                serde_json::from_slice(&kouhai_bridge::read_input_with_limit(
                    Path::new(path),
                    100000,
                )?)
                .map_err(|_| Error("INVALID_SCHEMA"))
            } else {
                Ok(vec![])
            }
        };
        let forbidden = ids("--forbid-ids")?;
        if b.records
            .iter()
            .any(|r| forbidden.contains(&r.message.canonical_id))
        {
            return Err(Error("EVIDENCE_SELECTION_REJECTED"));
        }
        let mut request = CompileRequest::new(&q.query);
        request.control.push(ControlInstruction {
            role: ControlRole::System,
            content: PERSONA.into(),
        });
        let projection = match f.get("--projection").copied().unwrap_or("full") {
            "full" => Projection::Full,
            "compact" => Projection::Compact,
            "minimal" => Projection::Minimal,
            _ => return Err(Error("INVALID_CONFIGURATION")),
        };
        // Explicitly distinguish requirements on sent bodies from local provenance.
        let id_flag = match projection {
            Projection::Full if !f.contains_key("--provenance-ids") => "--required-ids",
            Projection::Compact | Projection::Minimal if !f.contains_key("--required-ids") => {
                "--provenance-ids"
            }
            _ => return Err(Error("INVALID_CONFIGURATION")),
        };
        request.required_canonical_ids = ids(id_flag)?;
        request.bounded_evidence_question = !request.required_canonical_ids.is_empty();
        request.reserved_output_tokens = limits.output_cap;
        request.minimum_output_tokens = 1;
        let staging = ModelProfile::synthetic(131072);
        let v = VerifiedEvidence::verify(&processor, &b)?;
        let c = compile(&v, &request, &staging)?;
        let negative = f.contains_key("--negative-control");
        let p =
            SmokeTestPreparation::prepare_projected(&c, &profile, &limits, negative, projection)?;
        let saved = Saved {
            schema_version: smoke::SCHEMA.into(),
            evidence_query: b.request.clone(),
            evidence_options: b.options.clone(),
            bundle_digest: b.content_digest.clone(),
            snapshot_digest: b.snapshot_digest.clone(),
            upstream_exclusions: serde_json::to_value(&b.exclusions)
                .map_err(|_| Error("INVALID_SCHEMA"))?,
            compile_request: request,
            staging_profile: staging,
            provider_profile: profile,
            limits,
            negative_control: negative,
            projection,
            payload_digest: p.payload_digest().into(),
            approval_digest: p.approval_digest().into(),
        };
        storage::create(dir)?;
        storage::write_new(dir, "preparation.json", &saved)?;
        let mut preview = p.preview();
        preview["upstream_excluded_evidence"] = saved.upstream_exclusions.clone();
        if f.contains_key("--mock") {
            preview["mock"] = p.mock()?;
        }
        return output(&preview);
    }
    // The approved sources must still be inspectable for claim-level review after
    // a successful or uncertain delivery. Only this read-only command may replay them.
    let consumed_inspection = cmd == "inspect" && storage::exists(dir, "consumed.json")?;
    if consumed_inspection {
        if storage::exists(dir, "cancelled.json")? {
            return Err(Error("CANCELLED"));
        }
    } else {
        storage::ensure_active(dir)?;
    }
    let saved: Saved = storage::read(dir, "preparation.json")?;
    let p = replay(&saved, core)?;
    let mut preview = p.preview();
    preview["upstream_excluded_evidence"] = saved.upstream_exclusions.clone();
    if storage::exists(dir, "review.json")? {
        let receipt: Value = storage::read(dir, "review.json")?;
        if receipt["approval_digest"] != p.approval_digest()
            || receipt["payload_digest"] != p.payload_digest()
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        preview["privacy_review_status"] = json!("DISPLAYED_LOCALLY_NOT_YET_ATTESTED");
        if storage::exists(dir, "privacy.json")? {
            p.require_privacy_receipt(dir)?;
            preview["privacy_review_status"] = json!("APPROVED");
        }
        if storage::exists(dir, "approval.json")? {
            let grant: Approval = storage::read(dir, "approval.json")?;
            p.require_privacy_receipt(dir)?;
            p.validate_grant_scope(Some(&grant), &storage::location(dir)?)?;
            preview["authorization_expires_unix"] = json!(grant.expires_at);
            preview["privacy_review_status"] = json!("REVIEW_ATTESTED");
            preview["authorization_status"] =
                match p.validate_for_execution(Some(&grant), &storage::location(dir)?) {
                    Ok(()) => json!("EXPLICIT_APPROVAL_RECORDED"),
                    Err(Error("AUTHORIZATION_EXPIRED")) => json!("EXPIRED"),
                    Err(e) => return Err(e),
                };
        }
    }
    if consumed_inspection {
        let marker: Value = storage::read(dir, "consumed.json")?;
        if marker["approval_digest"] != p.approval_digest()
            || !matches!(
                preview["authorization_status"].as_str(),
                Some("EXPLICIT_APPROVAL_RECORDED" | "EXPIRED")
            )
            || marker["approval_id"] != storage::read::<Approval>(dir, "approval.json")?.approval_id
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        preview["authorization_status"] = json!("CONSUMED");
        preview["consumed_approval_id"] = marker["approval_id"].clone();
        preview["execution_mode"] = json!("POST_ATTEMPT_INSPECTION");
        preview["request_status"] = json!("ATTEMPT_CONSUMED");
        // Consumption precedes I/O. Only a saved response establishes receipt.
        let received = storage::exists(dir, "response.json")?;
        preview["external_model_called"] = if received { json!(true) } else { Value::Null };
        preview["execution_state"] = if received {
            let response: Value = storage::read(dir, "response.json")?;
            if response["request_digest"] != p.payload_digest()
                || response["approval_id"] != marker["approval_id"]
            {
                return Err(Error("AUTHORIZATION_MISMATCH"));
            }
            response["execution_state"].clone()
        } else if storage::exists(dir, "outcome.json")? {
            let outcome: Value = storage::read(dir, "outcome.json")?;
            if outcome["request_digest"] != p.payload_digest()
                || outcome["approval_id"] != marker["approval_id"]
            {
                return Err(Error("AUTHORIZATION_MISMATCH"));
            }
            preview["attempt_outcome"] = outcome.clone();
            outcome["execution_state"].clone()
        } else {
            json!("EXECUTION_OUTCOME_UNKNOWN")
        };
        preview["response_status"] = json!(if received {
            "RECEIVED"
        } else {
            "NO_SAVED_RESPONSE"
        });
        let accepted = preview["execution_state"] == "SUCCEEDED";
        preview["usage_status"] = json!(if accepted {
            "RECEIVED_WITHIN_BOUND"
        } else if received {
            "RECEIVED_OUTSIDE_APPROVED_ACCOUNTING"
        } else {
            "UNKNOWN"
        });
        preview["evaluation_status"] = json!(if accepted {
            "NEEDS_HUMAN_REVIEW"
        } else {
            "NOT_RUN"
        });
    }
    match cmd {
        "inspect" => {
            if f.contains_key("--full") {
                if !storage::exists(dir, "review.json")? {
                    storage::write_new(
                        dir,
                        "review.json",
                        &json!({"approval_digest":p.approval_digest(),"payload_digest":p.payload_digest(),"status":"DISPLAYED_LOCALLY_NOT_YET_ATTESTED"}),
                    )?;
                }
                if preview["privacy_review_status"] == "UNREVIEWED" {
                    preview["privacy_review_status"] = json!("DISPLAYED_LOCALLY_NOT_YET_ATTESTED");
                }
                // Human-requested private display, never used by default logs or reports.
                return output(
                    &json!({"review_manifest":preview,"exact_payload_utf8":std::str::from_utf8(p.payload()).map_err(|_|Error("INVALID_SCHEMA"))?,"local_source_map":p.source_map()}),
                );
            }
        }
        "validate" => {
            preview["validation_status"] = json!("PASS_OFFLINE_SOURCE_REPLAY");
            if f.contains_key("--mock") {
                preview["mock"] = p.mock()?;
            }
        }
        "review-privacy" | "approve" => {
            let _lock = storage::exclusive(dir)?;
            storage::ensure_active(dir)?;
            let review: Value =
                storage::read(dir, "review.json").map_err(|_| Error("UNREVIEWED_PAYLOAD"))?;
            if review["approval_digest"] != p.approval_digest() {
                return Err(Error("AUTHORIZATION_MISMATCH"));
            }
            if cmd == "review-privacy" {
                if !f.contains_key("--reviewed") || !f.contains_key("--agree-third-party") {
                    return Err(Error("UNREVIEWED_PAYLOAD"));
                }
                if required("--approve-sha")? != p.approval_digest() {
                    return Err(Error("AUTHORIZATION_MISMATCH"));
                }
                storage::write_new(
                    dir,
                    "privacy.json",
                    &json!({"status":"APPROVED",
                    "approval_digest":p.approval_digest(),"payload_digest":p.payload_digest(),"location":storage::location(dir)?}),
                )?;
                preview["privacy_review_status"] = json!("APPROVED");
                return output(&preview);
            }
            p.require_privacy_receipt(dir)?;
            let a = Approval::explicit(
                &p,
                storage::location(dir)?,
                f.contains_key("--reviewed"),
                f.contains_key("--agree-third-party"),
                required("--approve-sha")?,
            )?;
            storage::write_new(dir, "approval.json", &a)?;
            preview["authorization_status"] = json!("EXPLICIT_APPROVAL_RECORDED");
            preview["privacy_review_status"] = json!("REVIEW_ATTESTED");
            preview["approval_id"] = json!(a.approval_id);
            preview["authorization_expires_unix"] = json!(a.expires_at);
        }
        "execute" => {
            if f.contains_key("--dry-run") {
                preview["request_status"] = json!("DRY_RUN_NOT_SENT");
                return output(&preview);
            }
            if !f.contains_key("--send") {
                return Err(Error("AUTHORIZATION_MISSING"));
            }
            let a: Approval =
                storage::read(dir, "approval.json").map_err(|_| Error("AUTHORIZATION_MISSING"))?;
            if f.get("--approval-id").copied() != Some(a.approval_id.as_str()) {
                return Err(Error("AUTHORIZATION_MISMATCH"));
            }
            let response = p.execute(Some(&a), dir)?;
            preview["response"] = response.safe_summary();
            preview["evaluation"] = evaluate_answer(&p, &response);
            preview["request_status"] = json!("SENT_ONCE");
            preview["external_model_called"] = json!(true);
            preview["response_status"] = json!("RECEIVED");
            preview["execution_mode"] = json!("EXPLICIT_SINGLE_POST");
            preview["usage_status"] = json!("RECEIVED_WITHIN_BOUND");
            preview["evaluation_status"] = json!("NEEDS_HUMAN_REVIEW");
            preview["authorization_status"] = json!("CONSUMED");
            preview["privacy_review_status"] = json!("REVIEW_ATTESTED");
        }
        _ => return Err(Error("INVALID_CONFIGURATION")),
    }
    output(&preview)
}
