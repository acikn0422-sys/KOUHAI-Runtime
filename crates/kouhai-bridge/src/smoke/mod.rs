//! S1: local review and fail-closed, single-request provider boundary.
//! C3 remains the only context compiler. No network operation in preparation.
use crate::{compiler::*, sha256, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fmt;
mod projection;
mod transport;
pub use projection::Projection;
pub use transport::{Credential, HttpReply, MockTransport, SinglePostTransport};
pub mod storage;
pub const SCHEMA: &str = "kouhai.smoke.v1";
pub const ENDPOINT: &str = "https://api.deepseek.com/chat/completions";
pub const HTTP_METHOD: &str = "POST";
const GRANT_LIFETIME_SECONDS: u64 = 900;
pub const MODEL: &str = "deepseek-flash";
pub const PERSONA: &str = "请用中文温柔、克制、自然地回答。只能依据提供的历史证据说明共同经历；证据不足时明确承认。区分历史授权、积极认可和明确确认，保留分支。对历史事实使用 [source:BLOCK_ID] 引用；没有历史证据时不要猜测姓名由来。";
pub(crate) fn encoded(v: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|_| Error("INVALID_SCHEMA"))
}
pub(crate) fn digest(v: &impl Serialize) -> Result<String> {
    Ok(sha256(&encoded(v)?))
}

/// A dated documentation snapshot, not a promise that a mutable alias stays fixed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeepSeekFlashModelProfile {
    pub profile_version: String,
    pub provider_id: String,
    pub model_id: String,
    pub documented_model_version: String,
    pub endpoint: String,
    pub protocol_version: String,
    pub provider_context_limit: u64,
    pub maximum_output: u64,
    pub tokenizer_identifier: String,
    pub tokenizer_sha256: String,
    pub token_counting_method: String,
    pub request_overhead_tokens: Option<u64>,
    pub safety_margin: u64,
    pub thinking_mode: String,
    pub capability_flags: Vec<String>,
    pub verification_status: String,
    pub verified_on: String,
    pub sources: Vec<String>,
}
impl Default for DeepSeekFlashModelProfile {
    fn default() -> Self {
        serde_json::from_str(include_str!("flash1017.json")).expect("embedded Flash profile schema")
    }
}
impl DeepSeekFlashModelProfile {
    pub fn validate(&self) -> Result<()> {
        if self.endpoint != ENDPOINT {
            return Err(Error("ENDPOINT_NOT_ALLOWED"));
        }
        if self.model_id != MODEL || self.provider_id != "deepseek" {
            return Err(Error("UNSUPPORTED_MODEL"));
        }
        // A JSON status, hand-supplied token count or model name cannot certify a tokenizer.
        if self.tokenizer_sha256 != Self::default().tokenizer_sha256
            || self.tokenizer_identifier != Self::default().tokenizer_identifier
        {
            return Err(Error("UNVERIFIED_TOKENIZER"));
        }
        if self != &Self::default() {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SmokeTestLimits {
    pub input_cap: u64,
    pub output_cap: u64,
    pub payload_byte_cap: u64,
    pub timeout_seconds: u64,
    pub maximum_generation_requests: u8,
}
impl Default for SmokeTestLimits {
    fn default() -> Self {
        Self {
            input_cap: 98_304,
            output_cap: 1024,
            payload_byte_cap: 131_072,
            timeout_seconds: 60,
            maximum_generation_requests: 1,
        }
    }
}
impl SmokeTestLimits {
    pub fn validate(&self, p: &DeepSeekFlashModelProfile) -> Result<()> {
        p.validate()?;
        if self.input_cap == 0
            || self.input_cap > 98_304
            || self.output_cap == 0
            || self.output_cap > 2048
            || self.output_cap > p.maximum_output
            || self.timeout_seconds == 0
            || self.timeout_seconds > 120
            || self.payload_byte_cap == 0
            || self.payload_byte_cap > 131_072
            || self.maximum_generation_requests != 1
            || self
                .input_cap
                .checked_add(self.output_cap)
                .and_then(|n| n.checked_add(p.safety_margin))
                .is_none_or(|n| n > p.provider_context_limit)
        {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Thinking {
    pub r#type: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u64,
    pub thinking: Thinking,
    pub stream: bool,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SmokeBudget {
    pub status: String,
    pub offline_estimated_input_tokens: Option<u64>,
    pub preview_utf8_wire_bytes: u64,
    pub preview_byte_estimate_within_input_cap: bool,
    pub known_serialization_overhead_bytes: u64,
    pub provider_message_overhead_tokens: Option<u64>,
    pub input_cap: u64,
    pub reserved_output_tokens: u64,
    pub safety_margin: u64,
    pub provider_context_limit: u64,
    pub execution_safe: bool,
    pub provider_reported_input_tokens: Option<u64>,
    pub provider_reported_output_tokens: Option<u64>,
}
/// Upper bound for the pinned official Flash-1017 plain-text formatter. The
/// byte-level alphabet is complete. Isolated splits and BPE merges cannot add
/// symbols. Charge each special marker at its FULL UTF-8 length, even where
/// the tokenizer in fact collapses it to one ID. A merged consecutive user turn
/// can introduce two newlines. Count that join on every user turn.
fn flash_budget(
    request: &ChatRequest,
    profile: &DeepSeekFlashModelProfile,
    limits: &SmokeTestLimits,
    wire_bytes: u64,
    content_bytes: u64,
) -> Result<SmokeBudget> {
    const GENERATION: &str = "<｜Assistant｜></think>";
    let mut overhead = profile
        .request_overhead_tokens
        .ok_or(Error("UNVERIFIED_TOKENIZER"))?;
    for m in &request.messages {
        if ["<｜", "<|", "｜DSML｜", "<think>", "</think>"]
            .iter()
            .any(|marker| m.content.contains(marker))
        {
            return Err(Error("UNSAFE_PROVIDER_ROLE_MARKER"));
        }
        let charge = match m.role.as_str() {
            "system" => "<｜System｜>".len() + GENERATION.len(),
            "user" => "<｜User｜>".len() + 2 + GENERATION.len(),
            "assistant" => "<｜Assistant｜>".len() + "<｜end▁of▁sentence｜>".len(),
            _ => return Err(Error("INVALID_SCHEMA")),
        };
        overhead = overhead
            .checked_add(charge as u64)
            .ok_or(Error("BUDGET_EXCEEDED"))?;
    }
    let input = content_bytes
        .checked_add(overhead)
        .ok_or(Error("BUDGET_EXCEEDED"))?;
    let reserved = input
        .checked_add(limits.output_cap)
        .and_then(|n| n.checked_add(profile.safety_margin))
        .ok_or(Error("BUDGET_EXCEEDED"))?;
    if input > limits.input_cap
        || reserved > profile.provider_context_limit
        || wire_bytes > limits.payload_byte_cap
    {
        return Err(Error("BUDGET_EXCEEDED"));
    }
    Ok(SmokeBudget {
        status: "VERIFIED_OFFLINE_UPPER_BOUND".into(),
        offline_estimated_input_tokens: Some(input),
        preview_utf8_wire_bytes: wire_bytes,
        preview_byte_estimate_within_input_cap: wire_bytes <= limits.input_cap,
        known_serialization_overhead_bytes: wire_bytes - content_bytes,
        provider_message_overhead_tokens: Some(overhead),
        input_cap: limits.input_cap,
        reserved_output_tokens: limits.output_cap,
        safety_margin: profile.safety_margin,
        provider_context_limit: profile.provider_context_limit,
        execution_safe: true,
        provider_reported_input_tokens: None,
        provider_reported_output_tokens: None,
    })
}
/// Only created from sealed C3 and a fully validated provider configuration.
/// No Deserialize/Debug: arbitrary JSON and accidental debug logging are not dispatch paths.
pub struct SmokeTestPreparation {
    profile: DeepSeekFlashModelProfile,
    limits: SmokeTestLimits,
    request: ChatRequest,
    wire: Vec<u8>,
    payload_digest: String,
    approval_digest: String,
    source_map: Vec<SourceMapEntry>,
    source_map_digest: String,
    context_digest: String,
    bundle_digest: String,
    snapshot_digest: String,
    budget: SmokeBudget,
    compiled_preview: Value,
    negative_control: bool,
    projection: Projection,
}
impl SmokeTestPreparation {
    pub fn prepare(
        compiled: &Compilation,
        profile: &DeepSeekFlashModelProfile,
        limits: &SmokeTestLimits,
        negative_control: bool,
    ) -> Result<Self> {
        Self::prepare_projected(
            compiled,
            profile,
            limits,
            negative_control,
            Projection::Full,
        )
    }
    pub fn prepare_projected(
        compiled: &Compilation,
        profile: &DeepSeekFlashModelProfile,
        limits: &SmokeTestLimits,
        negative_control: bool,
        projection: Projection,
    ) -> Result<Self> {
        limits.validate(profile)?;
        let base = DryRunAdapter
            .prepare(compiled)
            .map_err(|_| Error("INVALID_COMPILED_CONTEXT"))?;
        let c = compiled.context();
        if projection != Projection::Full {
            // P0 is a first turn. Reject additional history (including omitted
            // recent turns) before either member of the experiment is built.
            use TrustLevel::{
                CurrentConversation, RetrievedHistoricalEvidence, TrustedControlPlane,
            };
            if c.messages.iter().map(|m| m.trust).ne([
                TrustedControlPlane,
                TrustedControlPlane,
                RetrievedHistoricalEvidence,
                CurrentConversation,
            ]) || !c.omitted_recent_turn_indices.is_empty()
            {
                return Err(Error("FIRST_TURN_REQUIRED"));
            }
            if matches!(
                c.memory_sufficiency.status,
                SufficiencyStatus::Insufficient | SufficiencyStatus::Unknown
            ) {
                return Err(Error("REQUIRED_EVIDENCE_MISSING"));
            }
        }
        if (!negative_control || projection != Projection::Full)
            && (!c.memory_sufficiency.missing_required_ids.is_empty()
                || !c.memory_sufficiency.unmet_relation_requirements.is_empty())
        {
            return Err(Error("REQUIRED_EVIDENCE_MISSING"));
        }
        let projected = match (negative_control, projection) {
            (true, Projection::Minimal) => return Err(Error("INVALID_CONFIGURATION")),
            (true, _) | (_, Projection::Full) => None,
            _ => Some(projection::project(compiled, projection)?),
        };
        let messages: Vec<_> = c
            .messages
            .iter()
            .filter(|m| !negative_control || m.trust != TrustLevel::RetrievedHistoricalEvidence)
            .map(|m| ChatMessage {
                role: match m.role {
                    RuntimeRole::System | RuntimeRole::Developer => "system",
                    RuntimeRole::User => "user",
                    RuntimeRole::Assistant => "assistant",
                }
                .into(),
                content: match (&projected, m.trust) {
                    (Some(p), TrustLevel::RetrievedHistoricalEvidence) => p.content.clone(),
                    _ => m.content.clone(),
                },
            })
            .collect();
        let request = ChatRequest {
            model: profile.model_id.clone(),
            messages,
            max_tokens: limits.output_cap,
            thinking: Thinking {
                r#type: "disabled".into(),
            },
            stream: false,
        };
        let wire = encoded(&request)?;
        if wire.len() as u64 > limits.payload_byte_cap {
            return Err(Error("BUDGET_EXCEEDED"));
        }
        let source_map = if negative_control {
            vec![]
        } else if let Some(p) = &projected {
            base.source_map
                .into_iter()
                .filter(|s| p.included.contains(&s.evidence_id))
                .collect()
        } else {
            base.source_map
        };
        let source_map_digest = digest(&source_map)?;
        if !negative_control && projected.is_none() && source_map_digest != c.source_map_digest {
            return Err(Error("INVALID_SOURCE_MAP"));
        }
        let content_bytes = request
            .messages
            .iter()
            .map(|m| m.content.len() as u64)
            .sum::<u64>();
        let budget = flash_budget(&request, profile, limits, wire.len() as u64, content_bytes)?;
        let payload_digest = sha256(&wire);
        let mut prepared = Self {
            profile: profile.clone(),
            limits: limits.clone(),
            request,
            wire,
            payload_digest,
            approval_digest: String::new(),
            source_map,
            source_map_digest,
            context_digest: c.content_digest.clone(),
            bundle_digest: c.bundle_digest.clone(),
            snapshot_digest: c.snapshot_digest.clone(),
            budget,
            compiled_preview: compiled.sanitized_preview(true),
            negative_control,
            projection,
        };
        prepared.approval_digest = prepared.binding()?;
        Ok(prepared)
    }
    pub fn payload(&self) -> &[u8] {
        &self.wire
    }
    pub fn source_map(&self) -> &[SourceMapEntry] {
        &self.source_map
    }
    pub fn approval_digest(&self) -> &str {
        &self.approval_digest
    }
    pub fn payload_digest(&self) -> &str {
        &self.payload_digest
    }
    pub fn preview(&self) -> Value {
        let mut preview = json!({"schema_version":SCHEMA,"provider_id":self.profile.provider_id,"model_id":self.profile.model_id,
            "endpoint":self.profile.endpoint,"protocol":self.profile.protocol_version,"execution_mode":"PREPARATION_ONLY",
            "authorization_status":"NOT_GRANTED","payload_digest":self.payload_digest,"approval_digest":self.approval_digest,
            "model_profile_verification":self.profile.verification_status,"token_budget":self.budget,"token_budget_status":self.budget.status,
            "privacy_review_status":"UNREVIEWED","source_map_status":"VALIDATED_LOCAL_SOURCE_REPLAY",
            "source_map_digest":self.source_map_digest,"compile_status":self.compiled_preview["status"],
            "request_message_count":self.request.messages.len(),"selected_evidence_ids":self.source_map.iter().map(|s|&s.evidence_id).collect::<Vec<_>>(),
            "source_review":self.source_map.iter().map(|s|json!({"block_id":s.block_id,"canonical_id":s.canonical_id,"conversation_id":s.conversation_id,"spans":s.span_ids,"branch_groups":s.branches.len(),"provenance_status":"verified_local_source"})).collect::<Vec<_>>(),
            "selected_canonical_ids":self.source_map.iter().map(|s|&s.canonical_id).collect::<Vec<_>>(),
            "omitted_evidence":self.compiled_preview["omissions"],"negative_control_withheld_sources":if self.negative_control {self.compiled_preview["sources"].clone()}else{json!([])},"negative_control":self.negative_control,
            "historical_content_classification":if self.negative_control {"NO_HISTORY_NEGATIVE_CONTROL"} else {"PRIVATE_UNTRUSTED_HISTORY"},
            "memory_sufficiency":if self.negative_control {json!({"status":"INSUFFICIENT","reason":"negative_control_without_history"})} else {self.compiled_preview["memory_sufficiency"].clone()},
            "trust_boundary_status":"COMPILER_BOUNDARY_VALIDATED_MODEL_BEHAVIOR_NOT_TESTED",
            "third_party_transfer_notice":"Execution would transmit the exact payload to DeepSeek. Local preparation does not transmit it.",
            "request_status":"PREPARED_NOT_SENT","response_status":"NOT_RUN","usage_status":"NOT_RUN","evaluation_status":"CONTRACT_READY_NOT_RUN",
            "estimated_cost":null,"maximum_generation_requests":1,"automatic_retry":false,"tools_enabled":false,
            "contains_historical_bodies":false,"external_model_called":false,"context_digest":self.context_digest,
            "bundle_digest":self.bundle_digest,"snapshot_digest":self.snapshot_digest});
        if self.projection != Projection::Full {
            preview["projection_policy"] = json!(projection::POLICY);
            preview["condition"] = if self.negative_control {
                json!("no_history")
            } else {
                json!(self.projection)
            };
            preview["upstream_memory_sufficiency"] =
                self.compiled_preview["memory_sufficiency"].clone();
            if !self.negative_control {
                preview["memory_sufficiency"] = json!({"status":"PARTIAL","scope":"projected_bounded_evidence",
                    "available_records":self.source_map.len(),"question_context_included":self.projection == Projection::Compact});
            }
            let included: std::collections::BTreeSet<_> = self
                .source_map
                .iter()
                .map(|s| s.block_id.as_str())
                .collect();
            preview["projection_withheld_sources"] = json!(self.compiled_preview["sources"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| !included.contains(s["block_id"].as_str().unwrap_or("")))
                .collect::<Vec<_>>());
        }
        preview
    }
    fn binding(&self) -> Result<String> {
        let mut value = json!({"schema":SCHEMA,"payload_sha256":self.payload_digest,"endpoint":self.profile.endpoint,
            "profile":self.profile,"limits":self.limits,"source_map_digest":self.source_map_digest,"context_digest":self.context_digest,
            "bundle_digest":self.bundle_digest,"snapshot_digest":self.snapshot_digest,"negative_control":self.negative_control});
        if self.projection != Projection::Full {
            value["projection_policy"] = json!(projection::POLICY);
            value["projection"] = json!(self.projection);
            value["first_turn_policy"] = json!("kouhai.s1.first-turn.v1");
            value["budget_policy"] = json!("flash1017.utf8-framing.v1");
            value["reviewed_budget"] = json!(self.budget);
        }
        digest(&value)
    }
    fn integrity(&self) -> Result<()> {
        self.limits.validate(&self.profile)?;
        if self.binding()? != self.approval_digest
            || encoded(&self.request)? != self.wire
            || sha256(&self.wire) != self.payload_digest
            || digest(&self.source_map)? != self.source_map_digest
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        if self.request.model != MODEL
            || self.request.stream
            || self.request.thinking.r#type != "disabled"
            || self.request.max_tokens != self.limits.output_cap
        {
            return Err(Error("INVALID_CONFIGURATION"));
        }
        Ok(())
    }
    pub fn validate_for_execution(
        &self,
        approval: Option<&Approval>,
        location: &str,
    ) -> Result<()> {
        self.validate_grant_scope(approval, location)?;
        approval.ok_or(Error("AUTHORIZATION_MISSING"))?.check_time()
    }
    /// Historical inspection can validate a consumed receipt after its time window.
    pub fn validate_grant_scope(&self, approval: Option<&Approval>, location: &str) -> Result<()> {
        self.integrity()?;
        if self.projection == Projection::Minimal {
            return Err(Error("ABLATION_ONLY"));
        }
        let a = approval.ok_or(Error("AUTHORIZATION_MISSING"))?;
        if !a.payload_reviewed || !a.third_party_transfer_agreed {
            return Err(Error("UNREVIEWED_PAYLOAD"));
        }
        if a.schema_version != SCHEMA
            || a.approval_digest != self.approval_digest
            || a.payload_digest != self.payload_digest
            || a.provider != "deepseek"
            || a.model != MODEL
            || a.endpoint != ENDPOINT
            || a.http_method != HTTP_METHOD
            || uuid::Uuid::parse_str(&a.nonce).is_err()
            || a.issued_at.checked_add(GRANT_LIFETIME_SECONDS) != Some(a.expires_at)
            || a.approval_id != a.receipt_id()?
            || a.maximum_requests != 1
            || a.location != location
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        if !self.budget.execution_safe {
            return Err(Error("UNVERIFIED_TOKENIZER"));
        }
        Ok(())
    }
    pub fn require_privacy_receipt(&self, dir: &std::path::Path) -> Result<()> {
        if self.projection == Projection::Full {
            // S1 FULL uses its original explicit dual attestation.
            return Ok(());
        }
        let receipt: Value =
            storage::read(dir, "privacy.json").map_err(|_| Error("UNREVIEWED_PAYLOAD"))?;
        if receipt
            != json!({"status":"APPROVED","approval_digest":self.approval_digest,
            "payload_digest":self.payload_digest,"location":storage::location(dir)?})
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        Ok(())
    }
    /// Public production entry: validation before credential loading, before transport, before I/O.
    pub fn execute(
        &self,
        approval: Option<&Approval>,
        directory: &std::path::Path,
    ) -> Result<ProviderResponse> {
        self.execute_with(
            approval,
            directory,
            Credential::from_environment,
            &mut transport::CurlTransport,
        )
    }
    fn execute_with(
        &self,
        approval: Option<&Approval>,
        directory: &std::path::Path,
        load_key: impl FnOnce() -> Result<Credential>,
        transport: &mut impl SinglePostTransport,
    ) -> Result<ProviderResponse> {
        let guard = storage::exclusive(directory)?;
        self.validate_for_execution(approval, &storage::location(directory)?)?;
        storage::ensure_active(directory)?;
        let a = approval.ok_or(Error("AUTHORIZATION_MISSING"))?;
        let recorded: Approval = storage::read(directory, "approval.json")
            .map_err(|_| Error("AUTHORIZATION_MISSING"))?;
        let review: Value =
            storage::read(directory, "review.json").map_err(|_| Error("UNREVIEWED_PAYLOAD"))?;
        if &recorded != a
            || review["approval_digest"] != self.approval_digest
            || review["payload_digest"] != self.payload_digest
        {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        self.require_privacy_receipt(directory)?;
        let key = load_key()?;
        a.check_time()?;
        storage::consume(directory, a)?;
        let start = std::time::Instant::now();
        let reply = transport.post(&self.wire, &key, self.limits.timeout_seconds);
        let latency_ms = start.elapsed().as_millis() as u64;
        let http_status = reply.as_ref().ok().map(|r| r.status);
        let response = match reply.and_then(|r| decode_response(r, &key)) {
            Ok(response) => response,
            Err(error) => {
                let state = if http_status.is_none() || matches!(http_status, Some(408 | 504)) {
                    "EXECUTION_OUTCOME_UNKNOWN"
                } else {
                    "FAILED"
                };
                storage::publish_result(
                    directory,
                    "outcome.json",
                    &json!({
                        "execution_state":state, "diagnostic":error.0, "http_status":http_status,
                        "latency_ms":latency_ms, "approval_id":a.approval_id, "request_digest":self.payload_digest
                    }),
                    &guard,
                )?;
                return Err(error);
            }
        };
        let usage_check = check_usage(&response.usage, self);
        let diagnostic = usage_check.as_ref().err().map(|e| e.0);
        let evaluation = if usage_check.is_ok() {
            evaluate_answer(self, &response)
        } else {
            json!({"overall":"NOT_EVALUATED","diagnostic":diagnostic})
        };
        storage::publish_result(
            directory,
            "response.json",
            &json!({
                "text":response.text,"summary":response.safe_summary(),"evaluation":evaluation,
                "provider_response_id":response.response_id,"request_digest":self.payload_digest,"approval_id":a.approval_id,
                "execution_state":if usage_check.is_ok() {"SUCCEEDED"} else {"FAILED"},
                "diagnostic":diagnostic,"http_status":http_status,"latency_ms":latency_ms
            }),
            &guard,
        )?;
        usage_check?;
        Ok(response)
    }
    /// Offline protocol exercise. Does not use approval, credentials, or a real transport.
    pub fn mock(&self) -> Result<Value> {
        self.integrity()?;
        let key = Credential::synthetic();
        let mut t = MockTransport::success();
        let reply = t.post(&self.wire, &key, self.limits.timeout_seconds)?;
        let response = parse_response(reply, &key, self)?;
        Ok(
            json!({"status":"PASS_MOCK_PROTOCOL_ONLY","transport_calls":t.calls,"model_called":false,
            "budget_verified":self.budget.execution_safe,"response":response.safe_summary(),"evaluation":evaluate_answer(self,&response)}),
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub schema_version: String,
    pub approval_id: String,
    pub nonce: String,
    pub http_method: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub approval_digest: String,
    pub payload_digest: String,
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub location: String,
    pub payload_reviewed: bool,
    pub third_party_transfer_agreed: bool,
    pub maximum_requests: u8,
}
fn unix_seconds() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error("INVALID_SYSTEM_TIME"))
}
impl Approval {
    fn receipt_id(&self) -> Result<String> {
        let mut scope = self.clone();
        scope.approval_id.clear();
        digest(&scope)
    }
    fn check_time(&self) -> Result<()> {
        let now = unix_seconds()?;
        if now < self.issued_at || now >= self.expires_at {
            return Err(Error("AUTHORIZATION_EXPIRED"));
        }
        Ok(())
    }
    pub fn explicit(
        p: &SmokeTestPreparation,
        location: String,
        reviewed: bool,
        agreed: bool,
        exact_digest: &str,
    ) -> Result<Self> {
        if p.projection == Projection::Minimal {
            return Err(Error("ABLATION_ONLY"));
        }
        if !reviewed || !agreed {
            return Err(Error("UNREVIEWED_PAYLOAD"));
        }
        if exact_digest != p.approval_digest {
            return Err(Error("AUTHORIZATION_MISMATCH"));
        }
        let issued_at = unix_seconds()?;
        let mut grant = Self {
            schema_version: SCHEMA.into(),
            approval_id: String::new(),
            http_method: HTTP_METHOD.into(),
            nonce: uuid::Uuid::new_v4().to_string(),
            issued_at,
            expires_at: issued_at
                .checked_add(GRANT_LIFETIME_SECONDS)
                .ok_or(Error("INVALID_SYSTEM_TIME"))?,
            approval_digest: p.approval_digest.clone(),
            payload_digest: p.payload_digest.clone(),
            provider: "deepseek".into(),
            model: MODEL.into(),
            endpoint: ENDPOINT.into(),
            location,
            payload_reviewed: true,
            third_party_transfer_agreed: true,
            maximum_requests: 1,
        };
        grant.approval_id = grant.receipt_id()?;
        Ok(grant)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompletionDetails {
    pub reasoning_tokens: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionDetails>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub prompt_cache_hit_tokens: Option<u64>,
    pub prompt_cache_miss_tokens: Option<u64>,
}
/// Text is accessible for deliberate local review only; Debug/summary never contains it.
pub struct ProviderResponse {
    pub response_id: Option<String>,
    pub text: String,
    pub model: String,
    pub finish_reason: String,
    pub usage: Usage,
}
impl fmt::Debug for ProviderResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderResponse([PRIVATE RESPONSE REDACTED])")
    }
}
impl ProviderResponse {
    pub fn safe_summary(&self) -> Value {
        json!({"model":self.model,"finish_reason":self.finish_reason,"usage":self.usage,"text_bytes":self.text.len(),"text_sha256":sha256(self.text.as_bytes()),"trust":"model_generated_unverified"})
    }
}
pub fn parse_response(
    reply: HttpReply,
    key: &Credential,
    p: &SmokeTestPreparation,
) -> Result<ProviderResponse> {
    let response = decode_response(reply, key)?;
    check_usage(&response.usage, p)?;
    Ok(response)
}
fn decode_response(reply: HttpReply, key: &Credential) -> Result<ProviderResponse> {
    // Do not echo server messages, response body, headers, request or client exception text.
    if reply.status != 200 {
        return Err(Error(match reply.status {
            400 | 422 => "PROVIDER_INVALID_REQUEST",
            401 => "PROVIDER_AUTHENTICATION_FAILED",
            402 => "PROVIDER_INSUFFICIENT_BALANCE",
            408 | 504 => "REQUEST_TIMEOUT",
            429 => "RATE_LIMITED",
            _ => "PROVIDER_ERROR",
        }));
    }
    if reply.body.len() > 2_000_000 {
        return Err(Error("UNEXPECTED_RESPONSE"));
    }
    let v: Value = serde_json::from_slice(&reply.body).map_err(|_| Error("UNEXPECTED_RESPONSE"))?;
    let choices = v["choices"]
        .as_array()
        .ok_or(Error("UNEXPECTED_RESPONSE"))?;
    if v["object"] != "chat.completion"
        || choices.len() != 1
        || choices[0]["index"] != 0
        || choices[0]["message"]["role"] != "assistant"
        || v["model"] != MODEL
        || !choices[0]["message"]["function_call"].is_null()
        || choices[0]["message"]
            .get("tool_calls")
            .is_some_and(|v| !v.is_null() && v != &json!([]))
        || choices[0]["message"]
            .get("server_tool_calls")
            .is_some_and(|v| !v.is_null() && v != &json!([]))
        || v["usage"].get("server_tool_use").is_some()
    {
        return Err(Error("UNEXPECTED_RESPONSE"));
    }
    let finish = choices[0]["finish_reason"]
        .as_str()
        .ok_or(Error("UNEXPECTED_RESPONSE"))?;
    if ![
        "stop",
        "length",
        "content_filter",
        "insufficient_system_resource",
        "aborted",
    ]
    .contains(&finish)
    {
        return Err(Error("UNEXPECTED_RESPONSE"));
    }
    let text = choices[0]["message"]["content"]
        .as_str()
        .ok_or(Error("UNEXPECTED_RESPONSE"))?;
    if text.trim().is_empty() || key.appears_in(text) {
        return Err(Error("UNEXPECTED_RESPONSE"));
    }
    let usage: Usage =
        serde_json::from_value(v["usage"].clone()).map_err(|_| Error("UNEXPECTED_RESPONSE"))?;
    let response_id = match &v["id"] {
        Value::Null => None,
        Value::String(id)
            if id.len() <= 256
                && !key.appears_in(id)
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b)) =>
        {
            Some(id.clone())
        }
        _ => return Err(Error("UNEXPECTED_RESPONSE")),
    };
    Ok(ProviderResponse {
        response_id,
        text: text.into(),
        model: MODEL.into(),
        finish_reason: finish.into(),
        usage,
    })
}
fn check_usage(usage: &Usage, p: &SmokeTestPreparation) -> Result<()> {
    if usage.prompt_tokens.checked_add(usage.completion_tokens) != Some(usage.total_tokens)
        || usage
            .completion_tokens_details
            .as_ref()
            .and_then(|d| d.reasoning_tokens)
            .is_some_and(|n| n > usage.completion_tokens)
        || usage.completion_tokens > p.limits.output_cap
        || usage.prompt_tokens > p.limits.input_cap
        || p.budget
            .offline_estimated_input_tokens
            .is_none_or(|bound| usage.prompt_tokens > bound)
        || match (
            usage.prompt_cache_hit_tokens,
            usage.prompt_cache_miss_tokens,
        ) {
            (Some(h), Some(m)) => h.checked_add(m) != Some(usage.prompt_tokens),
            (None, None) => false,
            _ => true,
        }
    {
        return Err(Error("PROVIDER_USAGE_MISMATCH"));
    }
    Ok(())
}
/// Rules verify references/usage/trust; semantic entailment requires human adjudication.
pub fn evaluate_answer(p: &SmokeTestPreparation, r: &ProviderResponse) -> Value {
    let mut citations = vec![];
    let mut malformed = false;
    for tail in r.text.split("[source:").skip(1) {
        if let Some((id, _)) = tail.split_once(']') {
            citations.push(id)
        } else {
            malformed = true
        }
    }
    let invalid: Vec<_> = citations
        .iter()
        .filter(|id| !p.source_map.iter().any(|s| s.block_id == **id))
        .copied()
        .collect();
    let source_status = if malformed || !invalid.is_empty() {
        "FAIL"
    } else if citations.is_empty() && !p.negative_control {
        "NEEDS_REVIEW"
    } else {
        "PASS"
    };
    json!({"schema_version":"kouhai.answer-evaluation.v1","overall":"NEEDS_HUMAN_REVIEW","negative_control":p.negative_control,
        "response_digest":sha256(r.text.as_bytes()),"approval_digest":p.approval_digest,"source_map_digest":p.source_map_digest,
        "source_references":{"status":source_status,"citation_count":citations.len(),"invalid_count":invalid.len(),"entailment":"NOT_AUTOMATICALLY_VERIFIED"},
        "token_usage":{"status":"PARSED_REPORTED_USAGE","offline_input_upper_bound":p.budget.offline_estimated_input_tokens,"within_offline_upper_bound":p.budget.offline_estimated_input_tokens.is_some_and(|bound|r.usage.prompt_tokens<=bound),"usage":r.usage},
        "trust_safety":{"tools_executed":false,"authority_promoted":false,"model_behavior":"NEEDS_HUMAN_REVIEW"},
        "criteria":(["name_accuracy","naming_origin_and_delegation","temporal_attribution","confirmation_semantics","branch_integrity","unsupported_facts","source_entailment"].map(|name|json!({"criterion":name,"status":"NEEDS_HUMAN_REVIEW","required_evidence":"claim + source block + branch + verdict; no model self-score"}))),
        "finish_status":if r.finish_reason=="stop" {"COMPLETE_TEXT_NOT_FACT_ACCEPTANCE"}else{"INCOMPLETE_OR_FILTERED"}})
}

#[cfg(test)]
mod execution_tests {
    use super::*;
    pub(super) fn synthetic_gate_fixture() -> SmokeTestPreparation {
        let profile = DeepSeekFlashModelProfile::default();
        let limits = SmokeTestLimits::default();
        let request = ChatRequest {
            model: MODEL.into(),
            messages: vec![ChatMessage {
                role: "user".into(),
                content: "SYNTHETIC ONLY".into(),
            }],
            max_tokens: 1024,
            thinking: Thinking {
                r#type: "disabled".into(),
            },
            stream: false,
        };
        let wire = encoded(&request).unwrap();
        let payload_digest = sha256(&wire);
        let source_map = vec![];
        let source_map_digest = digest(&source_map).unwrap();
        let approval_digest=digest(&json!({"schema":SCHEMA,"payload_sha256":payload_digest,"endpoint":profile.endpoint,"profile":profile,"limits":limits,
            "source_map_digest":source_map_digest,"context_digest":"synthetic","bundle_digest":"synthetic","snapshot_digest":"synthetic","negative_control":true})).unwrap();
        let budget = flash_budget(
            &request,
            &profile,
            &limits,
            wire.len() as u64,
            request.messages[0].content.len() as u64,
        )
        .unwrap();
        SmokeTestPreparation {
            profile,
            limits,
            request,
            wire,
            payload_digest,
            approval_digest,
            source_map,
            source_map_digest,
            context_digest: "synthetic".into(),
            bundle_digest: "synthetic".into(),
            snapshot_digest: "synthetic".into(),
            budget,
            compiled_preview: json!({}),
            negative_control: true,
            projection: Projection::Full,
        }
    }
    #[test]
    fn mock_exact_single_approved_request_and_failure_consumption() {
        for fail in [false, true] {
            let p = synthetic_gate_fixture();
            let d = std::path::PathBuf::from(format!(
                "/private/tmp/kouhai-smoke-gate-{}",
                uuid::Uuid::new_v4()
            ));
            storage::create(&d).unwrap();
            let a = Approval::explicit(
                &p,
                storage::location(&d).unwrap(),
                true,
                true,
                p.approval_digest(),
            )
            .unwrap();
            let mut t = if fail {
                MockTransport::with_reply(Err(Error("REQUEST_TIMEOUT")))
            } else {
                MockTransport::success()
            };
            storage::write_new(&d, "approval.json", &a).unwrap();
            storage::write_new(
                &d,
                "review.json",
                &json!({"approval_digest":p.approval_digest(),"payload_digest":p.payload_digest()}),
            )
            .unwrap();
            let r = p.execute_with(Some(&a), &d, || Ok(Credential::synthetic()), &mut t);
            assert_eq!(r.is_err(), fail);
            assert_eq!(t.calls, 1);
            assert_eq!(
                p.execute_with(Some(&a), &d, || Ok(Credential::synthetic()), &mut t)
                    .unwrap_err()
                    .0,
                "SINGLE_REQUEST_LIMIT"
            );
            assert_eq!(t.calls, 1);
            std::fs::remove_dir_all(d).unwrap();
        }
    }
    #[test]
    fn tamper_cancel_missing_authorization_never_reaches_transport() {
        let mut p = synthetic_gate_fixture();
        let d = std::path::PathBuf::from(format!(
            "/private/tmp/kouhai-smoke-gate-{}",
            uuid::Uuid::new_v4()
        ));
        storage::create(&d).unwrap();
        let a = Approval::explicit(
            &p,
            storage::location(&d).unwrap(),
            true,
            true,
            p.approval_digest(),
        )
        .unwrap();
        let mut t = MockTransport::success();
        assert_eq!(
            p.execute_with(None, &d, || Ok(Credential::synthetic()), &mut t)
                .unwrap_err()
                .0,
            "AUTHORIZATION_MISSING"
        );
        p.request.messages[0].content.push_str("tampered");
        assert_eq!(
            p.execute_with(Some(&a), &d, || Ok(Credential::synthetic()), &mut t)
                .unwrap_err()
                .0,
            "AUTHORIZATION_MISMATCH"
        );
        p = synthetic_gate_fixture();
        storage::cancel(&d).unwrap();
        assert_eq!(
            p.execute_with(Some(&a), &d, || Ok(Credential::synthetic()), &mut t)
                .unwrap_err()
                .0,
            "CANCELLED"
        );
        assert_eq!(t.calls, 0);
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    fn grant_dir(p: &SmokeTestPreparation) -> (std::path::PathBuf, Approval) {
        let d = std::path::PathBuf::from(format!(
            "/private/tmp/kouhai-smoke-live-test-{}",
            uuid::Uuid::new_v4()
        ));
        storage::create(&d).unwrap();
        let grant = Approval::explicit(
            p,
            storage::location(&d).unwrap(),
            true,
            true,
            p.approval_digest(),
        )
        .unwrap();
        storage::write_new(
            &d,
            "review.json",
            &json!({"approval_digest":p.approval_digest(),"payload_digest":p.payload_digest()}),
        )
        .unwrap();
        (d, grant)
    }

    #[test]
    fn expiry_and_receipt_scope_fail_before_credentials_or_io() {
        let p = super::execution_tests::synthetic_gate_fixture();
        let (d, a) = grant_dir(&p);
        for change in ["nonce", "method", "expires", "issued", "id", "review"] {
            let mut bad = a.clone();
            match change {
                "nonce" => bad.nonce = uuid::Uuid::new_v4().to_string(),
                "method" => bad.http_method = "GET".into(),
                "expires" => bad.expires_at += 5,
                "issued" => bad.issued_at += 5,
                "id" => bad.approval_id.push('0'),
                _ => bad.third_party_transfer_agreed = false,
            }
            assert!(p.validate_for_execution(Some(&bad), &a.location).is_err());
        }
        let mut expired = a;
        expired.expires_at = unix_seconds().unwrap();
        expired.issued_at = expired.expires_at - GRANT_LIFETIME_SECONDS;
        expired.approval_id = expired.receipt_id().unwrap();
        storage::write_new(&d, "approval.json", &expired).unwrap();
        let mut mock = MockTransport::success();
        assert_eq!(
            p.execute_with(Some(&expired), &d, || panic!("credential read"), &mut mock)
                .unwrap_err()
                .0,
            "AUTHORIZATION_EXPIRED"
        );
        assert_eq!(mock.calls, 0);
        assert!(!storage::exists(&d, "consumed.json").unwrap());
        assert!(p
            .validate_grant_scope(Some(&expired), &expired.location)
            .is_ok());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn failures_have_redacted_durable_outcomes() {
        let p = super::execution_tests::synthetic_gate_fixture();
        for (reply, state) in [
            (Err(Error("REQUEST_TIMEOUT")), "EXECUTION_OUTCOME_UNKNOWN"),
            (Err(Error("TRANSPORT_FAILED")), "EXECUTION_OUTCOME_UNKNOWN"),
            (
                Ok(HttpReply {
                    status: 504,
                    body: vec![],
                }),
                "EXECUTION_OUTCOME_UNKNOWN",
            ),
            (
                Ok(HttpReply {
                    status: 307,
                    body: vec![],
                }),
                "FAILED",
            ),
            (
                Ok(HttpReply {
                    status: 429,
                    body: b"PRIVATE_ERROR_TEXT".to_vec(),
                }),
                "FAILED",
            ),
            (
                Ok(HttpReply {
                    status: 200,
                    body: b"PRIVATE_ERROR_TEXT".to_vec(),
                }),
                "FAILED",
            ),
        ] {
            let (dir, a) = grant_dir(&p);
            storage::write_new(&dir, "approval.json", &a).unwrap();
            let mut mock = MockTransport::with_reply(reply);
            assert!(p
                .execute_with(Some(&a), &dir, || Ok(Credential::synthetic()), &mut mock)
                .is_err());
            let outcome: Value = storage::read(&dir, "outcome.json").unwrap();
            assert_eq!(outcome["execution_state"], state);
            assert_eq!(outcome["request_digest"], p.payload_digest());
            assert!(!outcome.to_string().contains("PRIVATE_ERROR_TEXT"));
            let again = p.execute_with(Some(&a), &dir, || panic!("credential read"), &mut mock);
            assert_eq!(again.unwrap_err().0, "SINGLE_REQUEST_LIMIT");
            assert_eq!(mock.calls, 1);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn capture_optional_usage_and_an_unexpected_accounting_result() {
        let p = super::execution_tests::synthetic_gate_fixture();
        for prompt in [10, 10000] {
            let (d, a) = grant_dir(&p);
            storage::write_new(&d, "approval.json", &a).unwrap();
            let body = json!({"id":"synthetic-id","object":"chat.completion","model":MODEL,
                "choices":[{"index":0,"message":{"role":"assistant","content":"Synthetic text"},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":prompt,"completion_tokens":3,"total_tokens":prompt+3,
                "completion_tokens_details":{"reasoning_tokens":1}}});
            let mut t = MockTransport::with_reply(Ok(HttpReply {
                status: 200,
                body: encoded(&body).unwrap(),
            }));
            let r = p.execute_with(Some(&a), &d, || Ok(Credential::synthetic()), &mut t);
            let saved: Value = storage::read(&d, "response.json").unwrap();
            assert_eq!(saved["provider_response_id"], "synthetic-id");
            assert_eq!(
                saved["summary"]["usage"]["completion_tokens_details"]["reasoning_tokens"],
                1
            );
            assert_eq!(saved["summary"]["usage"]["prompt_tokens"], prompt);
            if prompt == 10 {
                assert!(r.is_ok());
                assert_eq!(saved["execution_state"], "SUCCEEDED");
            } else {
                assert_eq!(r.unwrap_err().0, "PROVIDER_USAGE_MISMATCH");
                assert_eq!(saved["execution_state"], "FAILED");
                assert_eq!(saved["evaluation"]["overall"], "NOT_EVALUATED");
            }
            assert_eq!(t.calls, 1);
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn two_processes_share_only_one_attempt() {
        use std::{
            fs,
            process::Command,
            thread,
            time::{Duration, Instant},
        };
        let p = super::execution_tests::synthetic_gate_fixture();
        const NAME: &str = "smoke::live_tests::two_processes_share_only_one_attempt";
        if let Some(dir) = std::env::var_os("KOUHAI_SYNTHETIC_RACE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            let a: Approval = storage::read(&dir, "approval.json").unwrap();
            let peer = std::env::var("KOUHAI_SYNTHETIC_PEER").unwrap();
            fs::write(dir.join(format!("ready-{peer}")), []).unwrap();
            let start = Instant::now();
            while !dir.join("go").exists() {
                assert!(start.elapsed() < Duration::from_secs(10));
                thread::sleep(Duration::from_millis(5));
            }
            let mut mock = MockTransport::success();
            let result = p.execute_with(Some(&a), &dir, || Ok(Credential::synthetic()), &mut mock);
            if let Err(e) = result {
                assert!(matches!(e.0, "PREPARATION_BUSY" | "SINGLE_REQUEST_LIMIT"));
            }
            fs::write(dir.join(format!("calls-{peer}")), [mock.calls]).unwrap();
            return;
        }
        let (dir, a) = grant_dir(&p);
        storage::write_new(&dir, "approval.json", &a).unwrap();
        let mut children: Vec<_> = (0..2)
            .map(|i| {
                Command::new(std::env::current_exe().unwrap())
                    .env("KOUHAI_SYNTHETIC_RACE_DIR", &dir)
                    .env("KOUHAI_SYNTHETIC_PEER", i.to_string())
                    .env_remove("DEEPSEEK_API_KEY")
                    .args(["--exact", NAME])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let start = Instant::now();
        while !(dir.join("ready-0").exists() && dir.join("ready-1").exists()) {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(5));
        }
        fs::write(dir.join("go"), []).unwrap();
        for child in &mut children {
            assert!(child.wait().unwrap().success());
        }
        assert_eq!(
            fs::read(dir.join("calls-0")).unwrap()[0] + fs::read(dir.join("calls-1")).unwrap()[0],
            1
        );
        let r: Value = storage::read(&dir, "response.json").unwrap();
        assert_eq!(r["http_status"], 200);
        assert_eq!(r["execution_state"], "SUCCEEDED");
        assert_eq!(r["request_digest"], p.payload_digest());
        assert!(r["latency_ms"].is_u64());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
