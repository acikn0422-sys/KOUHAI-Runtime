//! Offline dynamic adapter. The only executable transport is LIVE-001's concrete MockTransport.
// No credential lookup, network client, spool, Approval creation or execution entry point.
use super::*;
use context::{digest, sha, Compiled, Intent};
use kouhai_bridge::smoke::{
    self, ChatRequest, DeepSeekFlashModelProfile, SmokeTestLimits, Thinking,
};
pub struct Preview {
    body: Vec<u8>,
    binding: Value,
    pub request_sha: String,
    intent: Intent,
    limit: SmokeTestLimits,
    estimate: u64,
}
pub fn prepare(c: &Compiled) -> Result<Preview> {
    let p = DeepSeekFlashModelProfile::default();
    let limit = SmokeTestLimits::default();
    limit.validate(&p).map_err(|e| e.0)?;
    if digest(&c.messages) != c.digest || c.estimate > limit.input_cap {
        return Err("INTEGRITY");
    }
    if c.messages.iter().any(|m| {
        ["<｜", "<|", "｜DSML｜", "<think>", "</think>"]
            .iter()
            .any(|s| m.content.contains(s))
    }) {
        return Err("UNSAFE_PROVIDER_ROLE_MARKER");
    }
    let request = ChatRequest {
        model: p.model_id.clone(),
        messages: c.messages.clone(),
        max_tokens: limit.output_cap,
        thinking: Thinking {
            r#type: "disabled".into(),
        },
        stream: false,
    };
    let body = serde_json::to_vec(&request).map_err(|_| INVALID)?;
    if body.len() as u64 > c.estimate || body.len() as u64 > limit.payload_byte_cap {
        return Err("BUDGET_EXCEEDED");
    }
    let request_sha = sha(&body);
    let binding = json!({"schema":"kouhai.dynamic.offline.v1","scope":c.intent,"id":c.id,"session":"main","seq":c.seq,"mode":c.domain,"source":c.provider,"model":p.model_id,"provider":p.provider_id,"endpoint":p.endpoint,"method":smoke::HTTP_METHOD,"context_sha256":c.digest,"request_sha256":request_sha,"sources_sha256":digest(&c.trace),"limits":limit,"requests":1});
    Ok(Preview {
        body,
        binding,
        request_sha,
        intent: c.intent,
        limit,
        estimate: c.estimate,
    })
}
// A draft is deliberately not an executable authorization. No mapping from a smoke grant.
struct Scope<'a> {
    binding: &'a Value,
    intent: Intent,
    expires: i64,
    reviewed: bool,
}
impl Preview {
    fn authorize(&self, scope: Option<Scope<'_>>, now: i64) -> Result<()> {
        if sha(&self.body) != self.request_sha || self.binding["request_sha256"] != self.request_sha
        {
            return Err("INTEGRITY");
        }
        let a = scope.ok_or("AUTHORIZATION_MISSING")?;
        if !a.reviewed
            || a.binding != &self.binding
            || a.intent != self.intent
            || a.expires <= now
            || a.expires.saturating_sub(now) > 900
        {
            return Err("AUTHORIZATION_MISMATCH");
        }
        if self.binding["mode"] != "REAL" || self.binding["source"] != "LIVE" {
            return Err("TEST_DATA_FORBIDDEN");
        }
        let remaining = match self.intent {
            Intent::Reactive => REAL_REACTIVE,
            Intent::Proactive => REAL_PROACTIVE,
        };
        if remaining == 0 {
            return Err("BUDGET_EXHAUSTED");
        }
        Err("LIVE_TRANSPORT_DISABLED")
    }
    // No dynamic live constructor accepts a Dry-run preview, even if authentication is forged.
    fn live_body(&self, scope: Option<Scope<'_>>, now: i64) -> Result<&[u8]> {
        self.authorize(scope, now)?;
        Err("LIVE_TRANSPORT_DISABLED")
    }
    pub fn blocked(&self, now: i64) -> Result<&'static str> {
        self.live_body(None, now)
            .err()
            .ok_or("LIVE_TRANSPORT_DISABLED")
    }
    // Consuming self prevents retry even on an unknown timeout. No generic transport parameter.

    pub fn stub(
        self,
        transport: &mut smoke::MockTransport,
        cancelled: &AtomicBool,
    ) -> Result<(String, smoke::Usage)> {
        use smoke::{Credential, SinglePostTransport};
        if cancelled.load(Ordering::Acquire) {
            return Err("CANCELLED");
        }
        if sha(&self.body) != self.request_sha {
            return Err("INTEGRITY");
        }
        let key = Credential::from_optional(Some("KOUHAI_OFFLINE_STUB".into())).map_err(|e| e.0)?;
        let reply = transport
            .post(&self.body, &key, self.limit.timeout_seconds)
            .map_err(|e| e.0)?;
        if cancelled.load(Ordering::Acquire) {
            return Err("CANCELLED");
        }
        decode_stub(reply, self.estimate, self.limit.output_cap, self.intent)
    }
}
pub const REAL_REACTIVE: u64 = 0;
pub const REAL_PROACTIVE: u64 = 0;
pub fn inspect(c: &mut Compiled, now: i64) {
    match prepare(c) {
        Ok(p) => {
            c.trace["offline"] = json!({"binding":p.binding,"denied":p.blocked(now).unwrap_or("DISABLED"),"body_bytes":p.body.len(),"estimate":p.estimate,"timeout":p.limit.timeout_seconds,"transport":"ABSENT"});
        }
        Err(e) => c.trace["offline"] = json!({"denied":e,"transport":"ABSENT"}),
    }
}
// Frozen parse_response requires its own sealed first-turn preparation. Enforce the same
// response invariants against THIS body's limits, with no partial text or tool results.

fn decode_stub(
    reply: smoke::HttpReply,
    estimate: u64,
    output: u64,
    intent: Intent,
) -> Result<(String, smoke::Usage)> {
    if reply.status != 200 {
        return Err(match reply.status {
            400 | 422 => "PROVIDER_INVALID_REQUEST",
            401 => "PROVIDER_AUTHENTICATION_FAILED",
            402 => "PROVIDER_INSUFFICIENT_BALANCE",
            408 | 504 => "REQUEST_TIMEOUT",
            429 => "RATE_LIMITED",
            _ => "PROVIDER_ERROR",
        });
    }
    if reply.body.len() > 2_000_000 {
        return Err(INVALID);
    }
    let v: Value = serde_json::from_slice(&reply.body).map_err(|_| INVALID)?;
    let c = &v["choices"][0];
    let m = &c["message"];
    let text = m["content"].as_str().ok_or(INVALID)?;
    if v["object"] != "chat.completion"
        || v["model"] != smoke::MODEL
        || v["choices"].as_array().is_none_or(|x| x.len() != 1)
        || c["index"] != 0
        || c["finish_reason"] != "stop"
        || m["role"] != "assistant"
        || !valid_text(text)
        || text.contains("KOUHAI_OFFLINE_STUB")
        || !m["tool_calls"].is_null()
        || !m["function_call"].is_null()
        || !m["server_tool_calls"].is_null()
        || v["usage"].get("server_tool_use").is_some()
    {
        return Err(INVALID);
    }
    let u: smoke::Usage = serde_json::from_value(v["usage"].clone()).map_err(|_| INVALID)?;
    if u.prompt_tokens.checked_add(u.completion_tokens) != Some(u.total_tokens)
        || u.prompt_tokens > estimate
        || u.completion_tokens > output
        || u.completion_tokens_details
            .as_ref()
            .and_then(|x| x.reasoning_tokens)
            .is_some_and(|n| n > u.completion_tokens)
        || match (u.prompt_cache_hit_tokens, u.prompt_cache_miss_tokens) {
            (None, None) => false,
            (Some(a), Some(b)) => a.checked_add(b) != Some(u.prompt_tokens),
            _ => true,
        }
    {
        return Err("PROVIDER_USAGE_MISMATCH");
    }
    if intent == Intent::Proactive {
        initiative::parse(text)?;
    }
    Ok((text.into(), u))
}

#[cfg(test)]
#[path = "gateway_tests.rs"]
mod tests;
