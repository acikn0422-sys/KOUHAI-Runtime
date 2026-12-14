//! Provider-neutral, strictly offline boundary. There is deliberately no HTTP
//! client, credential discovery, tool dispatcher, telemetry, or send method.
use super::*;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ResponseBoundary {
    pub output_trust: TrustLevel,
    pub context_digest: String,
    pub source_map_digest: String,
    pub allowed_source_block_ids: Vec<String>,
    pub tool_execution_authorized: bool,
    pub external_call_authorized: bool,
}
#[derive(Debug, Serialize)]
pub struct PreparedRequest {
    pub contract: String,
    pub provider: String,
    pub model: String,
    /// Exactly the model-input serialization counted by the compiler.
    pub wire_input: String,
    pub reserved_output_tokens: u64,
    pub budget: TokenBudgetReport,
    /// Local sidecar, not a second hidden model-input payload.
    pub source_map: Vec<SourceMapEntry>,
    pub response_boundary: ResponseBoundary,
}
pub trait RuntimeAdapter {
    fn prepare(&self, compiled: &Compilation) -> Result<PreparedRequest>;
}
pub struct DryRunAdapter;
impl RuntimeAdapter for DryRunAdapter {
    fn prepare(&self, compiled: &Compilation) -> Result<PreparedRequest> {
        let c = compiled.context();
        if c.schema_version != SCHEMA || c.adapter_contract != ADAPTER || c.policy_version != POLICY
        {
            return Err(Error("context_adapter_schema_mismatch"));
        }
        c.model_profile
            .validate()
            .map_err(|_| Error("context_adapter_unsupported_profile"))?;
        if !matches!(c.status, CompileStatus::Complete | CompileStatus::Partial)
            || !c.token_budget.safe
        {
            return Err(Error("context_not_dispatchable"));
        }
        let wire_input = token::wire(&c.messages)?;
        if token::count(&wire_input) != c.token_budget.input_tokens
            || digest(&c.source_map)? != c.source_map_digest
        {
            return Err(Error("context_adapter_integrity_failed"));
        }
        for m in &c.messages {
            let valid = match m.trust {
                TrustLevel::TrustedControlPlane => {
                    matches!(m.role, RuntimeRole::System | RuntimeRole::Developer)
                }
                TrustLevel::CurrentConversation => {
                    matches!(m.role, RuntimeRole::User | RuntimeRole::Assistant)
                }
                TrustLevel::RetrievedHistoricalEvidence => m.role == RuntimeRole::User,
                _ => false,
            };
            if !valid {
                return Err(Error("context_adapter_role_violation"));
            }
        }
        Ok(PreparedRequest {
            contract: ADAPTER.into(),
            provider: c.model_profile.provider.clone(),
            model: c.model_profile.model.clone(),
            wire_input,
            reserved_output_tokens: c.token_budget.reserved_output,
            budget: c.token_budget.clone(),
            source_map: c.source_map.clone(),
            response_boundary: ResponseBoundary {
                output_trust: TrustLevel::ModelGeneratedOutput,
                context_digest: c.content_digest.clone(),
                source_map_digest: c.source_map_digest.clone(),
                allowed_source_block_ids: c.source_map.iter().map(|s| s.block_id.clone()).collect(),
                tool_execution_authorized: false,
                external_call_authorized: false,
            },
        })
    }
}
#[derive(Debug, Serialize)]
pub struct MockResponse {
    pub contract: String,
    pub text: String,
    pub boundary: ResponseBoundary,
    pub model_called: bool,
}
pub struct MockAdapter;
impl MockAdapter {
    pub fn respond(&self, compiled: &Compilation) -> Result<MockResponse> {
        let r = DryRunAdapter.prepare(compiled)?;
        Ok(MockResponse {
            contract: ADAPTER.into(),
            text: "MOCK ONLY: context accepted; no historical answer generated.".into(),
            boundary: r.response_boundary,
            model_called: false,
        })
    }
}
impl Compilation {
    /// Allowlist projection: never serializes messages, arbitrary metadata,
    /// historical node keys, source paths, current query or control text.
    pub fn sanitized_preview(&self, show_sources: bool) -> serde_json::Value {
        let c = &self.context;
        serde_json::json!({
            "schema_version":"kouhai.context-preview.v1", "compiled_schema":c.schema_version,
            "adapter_contract":c.adapter_contract,"context_policy":c.policy_version,
            "evidence_policy":c.evidence_policy,"request_digest":c.request_digest,
            "bundle_digest":c.bundle_digest,"snapshot_digest":c.snapshot_digest,"content_digest":c.content_digest,
            "source_map_digest":c.source_map_digest,"status":c.status,"token_budget":c.token_budget,
            "required_budget_on_failure":c.required_budget_on_failure,
            "coverage":c.coverage,"memory_sufficiency":c.memory_sufficiency,"diagnostics":c.diagnostics,
            "messages":c.messages.iter().map(|m| serde_json::json!({"role":m.role,"trust":m.trust,"utf8_bytes":m.content.len()})).collect::<Vec<_>>(),
            "omissions":c.omissions,"omitted_recent_turn_indices":c.omitted_recent_turn_indices,
            "sources": if show_sources { c.source_map.iter().map(|s| serde_json::json!({
                "block_id":s.block_id,"canonical_id":s.canonical_id,"evidence_id":s.evidence_id,"span_ids":s.span_ids,
                "conversation_id":s.conversation_id,"content_state":s.content_state,"content_ranges":s.content_ranges,
                "source_hashes":s.sources.iter().map(|v| serde_json::json!({"source_sha256":v.source_sha256,"version_sha256":v.version_sha256})).collect::<Vec<_>>()
            })).collect::<Vec<_>>() } else { vec![] },
            "external_model_called":false,"tool_execution_enabled":false,"contains_historical_bodies":false,
        })
    }
}
