//! Frozen 001-A identity, independent exact raw version, and content digest v1.
use super::{Diagnostic, Failure, Graphed, MessageRecord, Normalized, Severity};
use crate::canonical::*;
use crate::sha256;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const CONTENT_DIGEST_VERSION: &str = "kouhai.canonical.content.v1";

fn valid_id(f: &Field<String>) -> Option<&str> {
    f.value()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}
#[derive(Clone, Copy)]
pub enum EntityKind {
    Conversation,
    Node,
    Message,
}
pub fn stable_identity(
    namespace: &str,
    kind: EntityKind,
    cid: &Field<String>,
    local: Option<&Field<String>>,
) -> Identity {
    if namespace.is_empty()
        || namespace.len() > 128
        || !namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Identity::Unresolved;
    }
    let Some(cid) = valid_id(cid) else {
        return Identity::Unresolved;
    };
    let (kind, local) = match kind {
        EntityKind::Conversation => ("conversation", None),
        EntityKind::Node | EntityKind::Message => {
            let Some(id) = local.and_then(valid_id) else {
                return Identity::Unresolved;
            };
            (
                if matches!(kind, EntityKind::Node) {
                    "node"
                } else {
                    "message"
                },
                Some(id),
            )
        }
    };
    Identity::Resolved {
        key: sha256(
            &serde_json::to_vec(&(
                "kouhai.canonical.identity.v1",
                namespace,
                "chatgpt",
                kind,
                cid,
                local,
            ))
            .unwrap(),
        ),
    }
}
fn resolve(c: &mut Canonical) {
    let ns = &c.source.namespace;
    let mut counts = BTreeMap::new();
    for e in &c.events {
        if let Some(id) = valid_id(&e.external_id) {
            *counts.entry(id.to_owned()).or_insert(0usize) += 1;
        }
    }
    for e in &mut c.events {
        if e.kind != EventKind::ConversationSnapshot {
            continue;
        }
        let duplicate = valid_id(&e.external_id).is_some_and(|id| counts[id] > 1);
        e.identity = if duplicate {
            Identity::Unresolved
        } else {
            stable_identity(ns, EntityKind::Conversation, &e.external_id, None)
        };
        if duplicate || e.identity == Identity::Unresolved {
            c.issues.push(Issue {
                code: if duplicate {
                    IssueCode::DuplicateIdentity
                } else {
                    IssueCode::UnresolvedIdentity
                },
                raw: e.raw.clone(),
            });
        }
        let mut mids = BTreeMap::new();
        for n in &e.nodes {
            if let Some(id) = n.message.value().and_then(|m| valid_id(&m.external_id)) {
                *mids.entry(id.to_owned()).or_insert(0usize) += 1;
            }
        }
        for n in &mut e.nodes {
            n.identity = if duplicate {
                Identity::Unresolved
            } else {
                stable_identity(
                    ns,
                    EntityKind::Node,
                    &e.external_id,
                    Some(&Field::Value {
                        value: n.mapping_key.clone(),
                    }),
                )
            };
            if n.identity == Identity::Unresolved {
                c.issues.push(Issue {
                    code: IssueCode::UnresolvedIdentity,
                    raw: n.raw.clone(),
                });
            }
            if let Field::Value { value: m } = &mut n.message {
                let dup = duplicate || valid_id(&m.external_id).is_some_and(|id| mids[id] > 1);
                m.identity = if dup {
                    Identity::Unresolved
                } else {
                    stable_identity(
                        ns,
                        EntityKind::Message,
                        &e.external_id,
                        Some(&m.external_id),
                    )
                };
                if dup || m.identity == Identity::Unresolved {
                    c.issues.push(Issue {
                        code: if dup {
                            IssueCode::DuplicateIdentity
                        } else {
                            IssueCode::UnresolvedIdentity
                        },
                        raw: m.raw.clone(),
                    });
                }
            }
        }
    }
}
fn child(p: &str, k: &str) -> String {
    format!("{p}/{}", k.replace('~', "~0").replace('/', "~1"))
}

/// Typed canonical JSON tree. Numbers use exact coefficient/exponent from source bytes,
/// not serde's rounded f64. Object keys sort; arrays, strings and Unicode remain exact.
fn semantic(
    value: &Value,
    p: &str,
    raw: &str,
    ranges: &BTreeMap<String, [usize; 2]>,
) -> Result<Value, Failure> {
    Ok(match value {
        Value::Null => json!(["null"]),
        Value::Bool(v) => json!(["bool", v]),
        Value::String(v) => json!(["string", v]),
        Value::Number(_) => {
            let [a, b] = ranges[p];
            match super::number::decimal(&raw[a..b]) {
                Some((digits, exp)) => json!(["number", digits, exp.to_string()]),
                // Serde can accept underflow with arbitrarily long exponents. Preserve
                // that unsupported numeric lexeme, never round to zero or drop metadata.
                None => json!(["unsupported_number_lexeme", &raw[a..b]]),
            }
        }
        Value::Array(v) => json!([
            "array",
            v.iter()
                .enumerate()
                .map(|(i, v)| semantic(v, &child(p, &i.to_string()), raw, ranges))
                .collect::<Result<Vec<_>, _>>()?
        ]),
        Value::Object(v) => {
            let sorted: BTreeMap<_, _> = v.iter().collect();
            json!([
                "object",
                sorted
                    .iter()
                    .map(|(k, v)| Ok(json!([k, semantic(v, &child(p, k), raw, ranges)?])))
                    .collect::<Result<Vec<Value>, Failure>>()?
            ])
        }
    })
}

/// Digest excludes entity ID, graph selection, locators, source/batch/path/title and
/// exact lexical spelling. Includes every message field except the explicit telemetry
/// allowlist below. Unknown metadata/content remains conservative content evidence.
/// Graph relationships are separate and must also be reviewed by B4/B5 even if unchanged.
fn content_digest(g: &Graphed, m: &Message) -> Result<String, Failure> {
    let Locator::Json { pointer, .. } = &m.raw else {
        return Err(Failure::new("invalid_message_locator"));
    };
    let mut v = g.adapted.value.pointer(pointer).unwrap().clone();
    let object = v.as_object_mut().unwrap();
    object.remove("id");
    if let Some(Value::Object(metadata)) = object.get_mut("metadata") {
        for key in ["request_id", "client_request_id"] {
            if metadata.get(key).is_some_and(Value::is_string) {
                metadata.remove(key);
            }
        }
        if metadata
            .get("export_timestamp")
            .is_some_and(Value::is_number)
        {
            metadata.remove("export_timestamp");
        }
        // Missing metadata and metadata containing only excluded telemetry are equivalent.
        if metadata.is_empty() {
            object.remove("metadata");
        }
    }
    // Normalize numeric timestamps to the explicitly configured unit. Invalid timestamp
    // payloads stay in the raw semantic tree; missing/null stay distinct.
    let mut times = vec![];
    for (key, t) in [
        ("create_time", &m.create_time),
        ("update_time", &m.update_time),
    ] {
        if let Timestamp::UnixSeconds { lexeme } = t {
            object.remove(key);
            let (digits, exp) = super::number::decimal(lexeme)
                .ok_or_else(|| Failure::new("unsupported_number_exponent"))?;
            times.push(json!([key, digits, exp.to_string()]));
        }
    }
    let tree = semantic(
        &v,
        pointer,
        &g.adapted.canonical.source.raw_utf8,
        &g.adapted.ranges,
    )?;
    Ok(sha256(
        &serde_json::to_vec(&json!([CONTENT_DIGEST_VERSION, tree, times])).unwrap(),
    ))
}
fn issue_diagnostic(i: &Issue) -> Diagnostic {
    use IssueCode::*;
    let (code, severity) = match i.code {
        UnknownField => ("unknown_field", Severity::Recoverable),
        UnknownPayload => ("unsupported_payload", Severity::Recoverable),
        MissingField => ("missing_field", Severity::Recoverable),
        NullField => ("null_field", Severity::Recoverable),
        InvalidField => ("invalid_field", Severity::Recoverable),
        UnknownRole => ("unknown_role", Severity::Recoverable),
        UnresolvedIdentity => ("unresolved_identity", Severity::Unreliable),
        DuplicateIdentity => ("duplicate_identity", Severity::Unreliable),
        NodeIdMismatch => ("node_id_mismatch", Severity::Recoverable),
        DanglingParent => ("dangling_parent", Severity::Unreliable),
        DanglingChild => ("dangling_child", Severity::Unreliable),
        EdgeMismatch => ("edge_mismatch", Severity::Unreliable),
        Cycle => ("cycle", Severity::Unreliable),
        InvalidRootCount => ("invalid_root_count", Severity::Recoverable),
        InvalidCurrentNode => ("invalid_current_node", Severity::Recoverable),
        PathUnresolved => ("path_unresolved", Severity::Recoverable),
        AttachmentUnverified => ("attachment_unverified", Severity::Unusual),
        UnknownTimestamp => ("unknown_or_out_of_range_timestamp", Severity::Recoverable),
        EmptyMapping => ("empty_mapping", Severity::Unusual),
        UnsupportedMapping => ("unsupported_mapping", Severity::Unreliable),
        UnsupportedDocument => ("unsupported_document", Severity::Unreliable),
        SummaryNotTranscript => ("summary_not_transcript", Severity::Unusual),
    };
    Diagnostic {
        code,
        severity,
        raw: i.raw.clone(),
    }
}
pub fn canonicalize(mut g: Graphed) -> Result<Normalized, Failure> {
    resolve(&mut g.adapted.canonical);
    for (pointer, &[a, b]) in &g.adapted.ranges {
        if g.adapted
            .value
            .pointer(pointer)
            .is_some_and(Value::is_number)
            && super::number::decimal(&g.adapted.canonical.source.raw_utf8[a..b]).is_none()
        {
            g.diagnostics.push(Diagnostic {
                code: "unsupported_number_normalization",
                severity: Severity::Recoverable,
                raw: Locator::Json {
                    pointer: pointer.clone(),
                    byte_range: [a, b],
                },
            });
        }
    }
    let mut records = vec![];
    // Preserve conversation array order; traverse each complete graph deterministically.
    for (event_index, e) in g.adapted.canonical.events.iter().enumerate() {
        for &node_index in &g.graphs[event_index].traversal {
            if let Some(m) = e.nodes[node_index].message.value() {
                records.push(MessageRecord {
                    event_index,
                    node_index,
                    canonical_id: m.identity.clone(),
                    content_sha256: content_digest(&g, m)?,
                    version_sha256: m.version_sha256.clone(),
                });
            }
        }
    }
    g.diagnostics
        .extend(g.adapted.canonical.issues.iter().map(issue_diagnostic));
    Ok(Normalized {
        time_unit: g.adapted.time_unit,
        limits: g.adapted.limits,
        canonical: g.adapted.canonical,
        graphs: g.graphs,
        records,
        diagnostics: g.diagnostics,
    })
}
