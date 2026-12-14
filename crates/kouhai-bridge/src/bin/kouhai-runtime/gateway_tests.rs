use super::*;
use smoke::{ChatMessage, HttpReply, MockTransport};
fn fixture(intent: Intent) -> Compiled {
    let mut messages = vec![ChatMessage {
        role: "system".into(),
        content: format!("fixture {intent:?}"),
    }];
    if intent == Intent::Reactive {
        messages.push(ChatMessage {
            role: "user".into(),
            content: "fixture only".into(),
        })
    }
    Compiled {
        intent,
        digest: digest(&messages),
        messages,
        trace: json!({"sources":[]}),
        id: uuid(),
        seq: 4,
        estimate: 900,
        domain: "DRY_RUN",
        provider: "TEST",
    }
}
fn run(i: Intent, t: &mut MockTransport) -> Result<(String, smoke::Usage)> {
    prepare(&fixture(i))?.stub(t, &AtomicBool::new(false))
}
fn response(s: &str) -> Value {
    json!({"object":"chat.completion","model":smoke::MODEL,"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":s}}],"usage":{"prompt_tokens":25,"completion_tokens":2,"total_tokens":27}})
}
fn mock(v: Value) -> MockTransport {
    MockTransport::with_reply(Ok(HttpReply {
        status: 200,
        body: serde_json::to_vec(&v).unwrap(),
    }))
}
#[test]
fn preview_binds_exact_wire_and_intent() {
    for i in [Intent::Reactive, Intent::Proactive] {
        let c = fixture(i);
        let mut p = prepare(&c).unwrap();
        let r: ChatRequest = serde_json::from_slice(&p.body).unwrap();
        assert_eq!(p.binding["scope"], json!(i));
        assert_eq!(r.messages, c.messages);
        assert_eq!(r.model, smoke::MODEL);
        assert_eq!(p.binding["endpoint"], smoke::ENDPOINT);
        assert!(!r.stream);
        assert_eq!(r.thinking.r#type, "disabled");
        assert_eq!(p.request_sha, sha(&p.body));
        assert_eq!(p.binding["context_sha256"], digest(&r.messages));
        assert_ne!(p.request_sha, c.digest);
        assert_eq!(p.limit.timeout_seconds, 60);
        assert!(!p.binding.to_string().contains("fixture only"));
        assert_eq!(p.live_body(None, 0), Err("AUTHORIZATION_MISSING"));
        p.body.push(b' ');
        assert_eq!(p.live_body(None, 0), Err("INTEGRITY"));
    }
}
#[test]
fn no_legacy_or_cross_intent_grant_or_test_export() {
    let p = prepare(&fixture(Intent::Reactive)).unwrap();
    let old = json!({"schema":smoke::SCHEMA,"model":smoke::MODEL,"requests":1});
    for (binding, intent, expires, error) in [
        (&old, p.intent, 900, "AUTHORIZATION_MISMATCH"),
        (&p.binding, Intent::Proactive, 900, "AUTHORIZATION_MISMATCH"),
        (&p.binding, p.intent, 0, "AUTHORIZATION_MISMATCH"),
        (&p.binding, p.intent, 999, "AUTHORIZATION_MISMATCH"),
        (&p.binding, p.intent, 900, "TEST_DATA_FORBIDDEN"),
    ] {
        assert_eq!(
            p.live_body(
                Some(Scope {
                    binding,
                    intent,
                    expires,
                    reviewed: true
                }),
                0
            ),
            Err(error)
        );
    }
}
#[test]
fn independent_zero_limits_and_no_transport() {
    for i in [Intent::Reactive, Intent::Proactive] {
        let mut p = prepare(&fixture(i)).unwrap();
        // Negative gate fixture contains no production data, real authorization or credential.
        p.binding["mode"] = json!("REAL");
        p.binding["source"] = json!("LIVE");
        let reached = std::cell::Cell::new(0);
        let result = p
            .live_body(
                Some(Scope {
                    binding: &p.binding,
                    intent: i,
                    expires: 100,
                    reviewed: true,
                }),
                0,
            )
            .map(|_| reached.set(1));
        assert_eq!(result, Err("BUDGET_EXHAUSTED"));
        assert_eq!(reached.get(), 0);
    }
}
#[test]
fn wrong_context_digest_and_role_marker_rejected() {
    let mut c = fixture(Intent::Reactive);
    c.messages[0].content.push_str("<think>");
    assert_eq!(prepare(&c).err(), Some("INTEGRITY"));
    c.digest = digest(&c.messages);
    assert_eq!(prepare(&c).err(), Some("UNSAFE_PROVIDER_ROLE_MARKER"));
}
#[test]
fn stub_usage_and_contract_separation() {
    let mut t = MockTransport::success();
    let (text, usage) = run(Intent::Reactive, &mut t).unwrap();
    assert!(text.starts_with("MOCK ONLY"));
    assert_eq!(usage.total_tokens, 20);
    assert_eq!(t.calls, 1);
    assert!(run(Intent::Proactive, &mut MockTransport::success()).is_err());
    let mut t = mock(response(r#"{"decision":"SILENT"}"#));
    assert_eq!(run(Intent::Proactive, &mut t).unwrap().1.prompt_tokens, 25);
}
#[test]
fn stub_no_retry_cancellation_and_timeout() {
    let mut t = MockTransport::success();
    let cancel = AtomicBool::new(true);
    assert_eq!(
        prepare(&fixture(Intent::Reactive))
            .unwrap()
            .stub(&mut t, &cancel)
            .err(),
        Some("CANCELLED")
    );
    assert_eq!(t.calls, 0);
    let mut t = MockTransport::with_reply(Err(kouhai_bridge::Error("REQUEST_TIMEOUT")));
    assert_eq!(run(Intent::Reactive, &mut t).err(), Some("REQUEST_TIMEOUT"));
    assert_eq!(t.calls, 1);
    assert!(run(Intent::Reactive, &mut t).is_err());
    assert_eq!(t.calls, 1);
}
#[test]
fn redacted_http_errors_and_malformed_body() {
    for (status, code) in [
        (400, "PROVIDER_INVALID_REQUEST"),
        (401, "PROVIDER_AUTHENTICATION_FAILED"),
        (402, "PROVIDER_INSUFFICIENT_BALANCE"),
        (429, "RATE_LIMITED"),
        (504, "REQUEST_TIMEOUT"),
        (500, "PROVIDER_ERROR"),
        (200, INVALID),
    ] {
        let mut t = MockTransport::with_reply(Ok(HttpReply {
            status,
            body: b"do not echo fixture".to_vec(),
        }));
        assert_eq!(run(Intent::Reactive, &mut t).err(), Some(code));
        assert_eq!(t.calls, 1);
    }
}
#[test]
fn invalid_usage_partial_tool_call_and_bad_model_rejected() {
    for pointer in [
        "/model",
        "/choices/0/index",
        "/choices/0/message/role",
        "/choices/0/finish_reason",
        "/choices/0/message/content",
        "/usage/total_tokens",
    ] {
        let mut v = response("fixture");
        *v.pointer_mut(pointer).unwrap() = json!("");
        assert!(run(Intent::Reactive, &mut mock(v)).is_err())
    }
    let mut v = response("fixture");
    v["choices"][0]["message"]["tool_calls"] = json!([{}]);
    assert!(run(Intent::Reactive, &mut mock(v)).is_err());
    let mut v = response("fixture");
    v["usage"]["total_tokens"] = json!(99);
    assert_eq!(
        run(Intent::Reactive, &mut mock(v)).err(),
        Some("PROVIDER_USAGE_MISMATCH")
    );
    assert!(run(Intent::Reactive, &mut mock(response("KOUHAI_OFFLINE_STUB"))).is_err())
}
