//! Frozen v1. Requests contain objects and scalars only. Check key uniqueness
//! during deserialization, before serde_json can collapse equivalent spellings.
use super::*;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};
use std::fmt;

pub const FRAME: usize = 1 << 20;
pub const MAX: i64 = 9007199254740991;
pub const INVALID: &str = "INVALID_REQUEST";
pub const STORE: &str = "STORE_UNAVAILABLE";
pub type Result<T> = std::result::Result<T, &'static str>;
pub fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
pub fn time() -> String {
    if let Some(t) = clock::controlled() {
        return clock::utc(t);
    }
    chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
pub fn valid_text(s: &str) -> bool {
    s.len() <= 65536 && !s.trim().is_empty()
}
pub fn object(v: &Value, keys: &[&str]) -> Result<()> {
    let m = v.as_object().ok_or(INVALID)?;
    if m.len() != keys.len() || !keys.iter().all(|k| m.contains_key(*k)) {
        return Err(INVALID);
    }
    Ok(())
}
pub fn id(v: &Value) -> Result<String> {
    let s = v.as_str().ok_or(INVALID)?;
    let parsed = uuid::Uuid::parse_str(s).map_err(|_| INVALID)?.to_string();
    if !parsed.eq_ignore_ascii_case(s) {
        return Err(INVALID);
    }
    Ok(parsed)
}
pub fn uint(v: &Value) -> Result<i64> {
    v.as_i64().filter(|x| (0..=MAX).contains(x)).ok_or(INVALID)
}
pub fn limit(b: &Value) -> Result<i64> {
    uint(&b["limit"]).and_then(|x| {
        if (1..=100).contains(&x) {
            Ok(x)
        } else {
            Err(INVALID)
        }
    })
}

pub(crate) struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Strict;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("v1 object, string, bool or uint")
            }
            fn visit_bool<E: Error>(self, x: bool) -> std::result::Result<Strict, E> {
                Ok(Strict(x.into()))
            }
            fn visit_u64<E: Error>(self, x: u64) -> std::result::Result<Strict, E> {
                if x > MAX as u64 {
                    return Err(E::custom("range"));
                }
                Ok(Strict(x.into()))
            }
            fn visit_str<E: Error>(self, x: &str) -> std::result::Result<Strict, E> {
                Ok(Strict(x.into()))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Strict, A::Error> {
                let mut obj = serde_json::Map::new();
                while let Some((k, v)) = map.next_entry::<String, Strict>()? {
                    if obj.len() >= 16 || obj.insert(k, v.0).is_some() {
                        return Err(A::Error::custom("invalid keys"));
                    }
                }
                Ok(Strict(Value::Object(obj)))
            }
        }
        d.deserialize_any(V)
    }
}
pub fn decode(line: &[u8]) -> Result<Value> {
    let Strict(v) = serde_json::from_slice(line).map_err(|_| INVALID)?;
    object(&v, &["v", "id", "kind", "type", "mode", "body"])?;
    id(&v["id"])?;
    if v["type"].as_str().is_none_or(|s| s.len() > 64) {
        return Err(INVALID);
    }
    Ok(v)
}
pub fn validate(v: &Value, ready: bool) -> Result<()> {
    if v["v"] != 1 {
        return Err("UNSUPPORTED_VERSION");
    }
    if v["mode"] != "DRY_RUN" {
        return Err("PERMISSION_DENIED");
    }
    if v["kind"] != "request" || !ready && v["type"] != "status.get" {
        return Err(INVALID);
    }
    let b = &v["body"];
    if b.get("session_id").is_some() && b["session_id"] != "main" {
        return Err(INVALID);
    }
    match v["type"].as_str().ok_or(INVALID)? {
        "status.get" | "session.get" | "preferences.get" | "notification.request" => object(b, &[]),
        "history.sync" if b.get("through_seq").is_some() => {
            object(b, &["session_id", "after_seq", "through_seq", "limit"])
        }
        "history.sync" => object(b, &["session_id", "after_seq", "limit"]),
        "history.page" => object(b, &["session_id", "before_seq", "limit"]),
        "send" => object(b, &["session_id", "text"]),
        "operation.get" => object(b, &["operation_id"]),
        "delivery.ack" => object(b, &["message_id", "channel"]),
        "preferences.set" => object(b, &["expected_revision", "patch"]),
        "audit.page" => object(b, &["after_audit_seq", "limit"]),
        _ => Err(INVALID),
    }
}
pub fn frame(kind: &str, t: &str, id: &str, body: Value) -> Vec<u8> {
    let mut data = json!({"v":1,"mode":"DRY_RUN","kind":kind,"type":t,"id":id,"body":body})
        .to_string()
        .into_bytes();
    data.push(b'\n');
    data
}
pub fn error(t: &str, id: &str, code: &str) -> Vec<u8> {
    frame(
        "error",
        t,
        id,
        json!({"code":code,"retryable":matches!(code,"STORE_UNAVAILABLE"|"STALE_REVISION")}),
    )
}
pub fn defaults() -> Value {
    json!({"revision":0,"proactive_enabled":false,"opportunity_interval_minutes":60,"cooldown_hours":4,
 "max_proactive_messages_per_day":2,"quiet_hours":{"start":"23:00","end":"08:00"},"timezone":"system_local",
 "allow_contextual_trigger":true,"allow_spontaneous_trigger":true,"paused":false,"max_proactive_model_calls_per_day":0})
}
pub fn update(mut p: Value, b: &Value) -> Result<Value> {
    let rev = uint(&b["expected_revision"])?;
    if rev == MAX {
        return Err(INVALID);
    }
    if p["revision"] != rev {
        return Err("STALE_REVISION");
    }
    for (k, v) in b["patch"].as_object().ok_or(INVALID)? {
        if k == "revision" || p.get(k).is_none() {
            return Err(INVALID);
        }
        if p[k].is_boolean() && !v.is_boolean() {
            return Err(INVALID);
        }
        if p[k].is_number() {
            uint(v)?;
        }
        p[k] = v.clone();
    }
    let q = &p["quiet_hours"];
    object(q, &["start", "end"])?;
    for k in ["start", "end"] {
        let s = q[k].as_str().ok_or(INVALID)?;
        if s.len() != 5
            || !s.is_ascii()
            || !s.as_bytes()[..2]
                .iter()
                .chain(&s.as_bytes()[3..])
                .all(u8::is_ascii_digit)
            || &s[2..3] != ":"
            || &s[..2] > "23"
            || &s[3..] > "59"
        {
            return Err(INVALID);
        }
    }
    let tz = p["timezone"].as_str().ok_or(INVALID)?;
    if tz != "system_local"
        && (tz.len() > 128
            || !tz.split('/').all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|x| x.is_ascii_alphanumeric() || b"+_-".contains(&x))
            })
            || !std::path::Path::new("/usr/share/zoneinfo")
                .join(tz)
                .is_file())
    {
        return Err(INVALID);
    }
    if p["opportunity_interval_minutes"] == 0
        || uint(&p["opportunity_interval_minutes"])? > 4_000_000_000
        || clock::local(clock::now(), &clock::zone(&p)?).is_err()
    {
        return Err(INVALID);
    }
    p["revision"] = (rev + 1).into();
    Ok(p)
}
