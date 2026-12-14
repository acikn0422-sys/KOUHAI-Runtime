//! A real, completely specified *synthetic* tokenizer: each UTF-8 byte maps to
//! token ID 0..255. This is not a tokenizer or a capacity claim for a cloud model.
use super::*;

pub const TOKENIZER: &str = "kouhai.synthetic.utf8-byte";
pub const TOKENIZER_VERSION: &str = "1";
pub const SERIALIZATION: &str = "kouhai.runtime.messages-json.v1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModelProfile {
    pub provider: String,
    pub model: String,
    pub synthetic: bool,
    pub max_context_tokens: u64,
    pub max_output_tokens: u64,
    pub tokenizer: String,
    pub tokenizer_version: String,
    pub serialization: String,
    pub overhead: OverheadPolicy,
    pub safety_margin: u64,
    pub capabilities: Capabilities,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub system: bool,
    pub developer: bool,
    pub tools: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OverheadPolicy {
    pub request_tokens: u64,
    pub per_message_tokens: u64,
    pub tool_metadata_reservation: u64,
    /// True only for the fully defined synthetic serialization.
    pub exact_known_serialization: bool,
}
impl ModelProfile {
    pub fn synthetic(window: u64) -> Self {
        Self {
            provider: "synthetic-offline".into(),
            model: format!("synthetic-byte-{window}"),
            synthetic: true,
            max_context_tokens: window,
            max_output_tokens: 2048.min(window / 4),
            tokenizer: TOKENIZER.into(),
            tokenizer_version: TOKENIZER_VERSION.into(),
            serialization: SERIALIZATION.into(),
            overhead: OverheadPolicy {
                request_tokens: 0,
                per_message_tokens: 0,
                tool_metadata_reservation: 0,
                exact_known_serialization: true,
            },
            safety_margin: 32,
            capabilities: Capabilities {
                system: true,
                developer: true,
                tools: false,
            },
        }
    }
    pub fn validate(&self) -> std::result::Result<(), CompileStatus> {
        if self.provider.is_empty()
            || self.model.is_empty()
            || self.max_context_tokens == 0
            || self.max_output_tokens == 0
            || self.max_output_tokens >= self.max_context_tokens
            || self.safety_margin >= self.max_context_tokens
            || !self.capabilities.system
            || self.capabilities.tools
            || self.serialization != SERIALIZATION
            || self
                .overhead
                .request_tokens
                .checked_add(self.overhead.tool_metadata_reservation)
                .and_then(|n| {
                    self.overhead
                        .per_message_tokens
                        .checked_mul(1035)
                        .and_then(|m| n.checked_add(m))
                })
                .and_then(|n| n.checked_add(self.safety_margin))
                .and_then(|n| n.checked_add(self.max_context_tokens))
                .is_none()
            || (self.overhead.exact_known_serialization
                && (self.overhead.request_tokens != 0
                    || self.overhead.per_message_tokens != 0
                    || self.overhead.tool_metadata_reservation != 0))
        {
            return Err(CompileStatus::InvalidModelProfile);
        }
        // No name-based inference, fallback tokenizer, API key discovery or network.
        if !self.synthetic
            || self.provider != "synthetic-offline"
            || self.tokenizer != TOKENIZER
            || self.tokenizer_version != TOKENIZER_VERSION
        {
            return Err(CompileStatus::UnsupportedTokenizer);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CountAccuracy {
    ExactForKnownSerialization,
    ConservativeEstimate,
    Unsupported,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct BudgetCategories {
    pub trusted_instructions: u64,
    pub current_user: u64,
    pub recent_conversation: u64,
    pub retrieved_evidence: u64,
    pub source_metadata: u64,
    pub message_serialization: u64,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TokenBudgetReport {
    pub accuracy: CountAccuracy,
    pub tokenizer: String,
    pub tokenizer_version: String,
    pub serialization: String,
    pub categories: BudgetCategories,
    pub input_tokens: u64,
    pub input_limit: u64,
    pub reserved_output: u64,
    pub required_overhead: u64,
    pub safety_margin: u64,
    pub total_reserved: u64,
    pub context_window: u64,
    pub safe: bool,
    pub scope: String,
}
pub fn tokenize_synthetic(text: &str) -> impl Iterator<Item = u32> + '_ {
    text.bytes().map(u32::from)
}
pub(super) fn count(text: &str) -> u64 {
    tokenize_synthetic(text).count() as u64
}
pub(super) fn wire(messages: &[RuntimeMessage]) -> Result<String> {
    json(&serde_json::json!({"messages": messages}))
}
pub(super) fn budget(
    profile: &ModelProfile,
    request: &CompileRequest,
    messages: &[RuntimeMessage],
    mut categories: BudgetCategories,
) -> Result<TokenBudgetReport> {
    let supported = profile.validate().is_ok();
    let input = if supported {
        count(&wire(messages)?)
    } else {
        0
    };
    let add = |a: u64, b: u64| {
        a.checked_add(b)
            .ok_or(Error("invalid_token_budget_overflow"))
    };
    let per = if !supported {
        0
    } else {
        profile
            .overhead
            .per_message_tokens
            .checked_mul(messages.len() as u64)
            .ok_or(Error("invalid_token_budget_overflow"))?
    };
    let overhead = if !supported {
        0
    } else {
        add(
            add(per, profile.overhead.request_tokens)?,
            profile.overhead.tool_metadata_reservation,
        )?
    };
    let reserved = request
        .reserved_output_tokens
        .saturating_add(overhead)
        .saturating_add(profile.safety_margin);
    let total = input.saturating_add(reserved);
    let parts = categories.trusted_instructions
        + categories.current_user
        + categories.recent_conversation
        + categories.retrieved_evidence
        + categories.source_metadata;
    categories.message_serialization = input.saturating_sub(parts);
    Ok(TokenBudgetReport {
        accuracy: if !supported {
            CountAccuracy::Unsupported
        } else if profile.overhead.exact_known_serialization {
            CountAccuracy::ExactForKnownSerialization
        } else {
            CountAccuracy::ConservativeEstimate
        },
        tokenizer: profile.tokenizer.clone(),
        tokenizer_version: profile.tokenizer_version.clone(),
        serialization: profile.serialization.clone(),
        categories,
        input_tokens: input,
        input_limit: profile.max_context_tokens.saturating_sub(reserved),
        reserved_output: request.reserved_output_tokens,
        required_overhead: overhead,
        safety_margin: profile.safety_margin,
        total_reserved: total,
        context_window: profile.max_context_tokens,
        safe: supported
            && total <= profile.max_context_tokens
            && request.reserved_output_tokens > 0
            && request.reserved_output_tokens <= profile.max_output_tokens
            && request.reserved_output_tokens >= request.minimum_output_tokens,
        scope: "synthetic offline wire only; no provider billing or remote request guarantee"
            .into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokenizer_counts_utf8_tokens_and_json_escaping() {
        assert_eq!(tokenize_synthetic("小春🙂").collect::<Vec<_>>().len(), 10);
        assert_eq!(count("a"), 1);
        assert_eq!(count(&json(&"\"\n").unwrap()), 6);
    }
    #[test]
    fn profile_does_not_infer_capacity_or_fallback() {
        let mut p = ModelProfile::synthetic(8192);
        assert!(p.validate().is_ok());
        p.tokenizer_version = "future".into();
        assert_eq!(p.validate(), Err(CompileStatus::UnsupportedTokenizer));
        p.max_output_tokens = p.max_context_tokens;
        assert_eq!(p.validate(), Err(CompileStatus::InvalidModelProfile));
    }
}
