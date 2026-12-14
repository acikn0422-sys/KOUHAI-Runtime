//! Read-only exchange preflight and opt-in synthetic archive. No network or model calls.
use chrono::{DateTime, NaiveDate, SecondsFormat};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const VERSION: &str = "kouhai.bridge.v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub &'static str);
pub type Result<T> = std::result::Result<T, Error>;
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Error {}
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    Complete,
    Partial,
    Synthetic,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Synthetic,
    ManualTranscript,
    AssistantSummary,
    RetrievedMessages,
    ClaimedOriginalExport,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Synthetic,
    Chatgpt,
    Other,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    System,
    Developer,
    Tool,
    Unknown,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Unknown,
    Date,
    Second,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Missing,
    Unverified,
    PresentDeclared,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Timestamp {
    #[serde(deserialize_with = "nullable")]
    pub original: Option<String>,
    pub precision: Precision,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Text { text: String },
    Attachment { attachment_id: String },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub id: String,
    #[serde(deserialize_with = "nullable")]
    pub media_type: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub relative_path: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub sha256: Option<String>,
    pub availability: Availability,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Message {
    #[serde(deserialize_with = "nullable")]
    pub external_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub parent_id: Option<String>,
    pub role: Role,
    pub original_role: String,
    pub timestamp: Timestamp,
    pub content: Vec<Block>,
    #[serde(deserialize_with = "nullable")]
    pub origin_locator: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Conversation {
    #[serde(deserialize_with = "nullable")]
    pub external_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub title: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub current_node: Option<String>,
    pub messages: Vec<Message>,
    #[serde(deserialize_with = "nullable")]
    pub attachments: Option<Vec<Attachment>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub schema_version: String,
    pub kind: String,
    pub dataset_id: String,
    pub platform: Platform,
    pub source_kind: SourceKind,
    pub coverage: Coverage,
    pub example_only: bool,
    pub conversations: Vec<Conversation>,
}
#[derive(Debug, Clone)]
pub struct Parsed {
    pub envelope: Envelope,
    pub raw_sha256: String,
    pub raw_bytes: usize,
    pub container: &'static str,
    pub json_byte_range: [usize; 2],
}
#[derive(Debug, Clone, Serialize)]
pub struct TimeReport {
    pub precision: Precision,
    pub utc: Option<String>,
    pub date: Option<String>,
    pub offset_seconds: Option<i32>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Locator {
    pub container: &'static str,
    pub json_byte_range: [usize; 2],
    pub json_pointer: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct MessageReport {
    pub locator: Locator,
    pub identity_sha256: Option<String>,
    pub external_id_present: bool,
    pub version_sha256: String,
    pub content_sha256: String,
    pub role: Role,
    pub timestamp: TimeReport,
    pub parent_identity_sha256: Option<String>,
    pub parent_status: &'static str,
    pub attachment_count: usize,
    pub issues: Vec<&'static str>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ConversationReport {
    pub json_pointer: String,
    pub identity_sha256: Option<String>,
    pub current_node_identity_sha256: Option<String>,
    pub message_count: usize,
    pub attachments_declared: Option<usize>,
    pub attachment_availability: Vec<Availability>,
    pub issues: Vec<&'static str>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub baseline_raw_sha256: String,
    pub same_raw_snapshot: bool,
    pub unchanged: Vec<String>,
    pub changed_new_version: Vec<String>,
    pub new_identity: Vec<String>,
    pub absent_from_input_not_deleted: Vec<String>,
    pub unresolved_identity_count: usize,
    pub similar_content_groups: Vec<Vec<String>>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: &'static str,
    pub tool_version: &'static str,
    pub mode: &'static str,
    pub raw_sha256: String,
    pub raw_bytes: usize,
    pub normalized_sha256: String,
    pub dataset_identity_sha256: String,
    pub source_kind: SourceKind,
    pub declared_coverage: Coverage,
    pub effective_coverage: Coverage,
    pub example_only: bool,
    pub production_memory_written: bool,
    pub source_authenticity_verified: bool,
    pub conversations: Vec<ConversationReport>,
    pub messages: Vec<MessageReport>,
    pub issues: Vec<&'static str>,
    pub comparison: Option<Comparison>,
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn digest<T: Serialize>(value: &T) -> String {
    // All inputs are our own serializable structs/strings, no fallible custom serializers.
    sha256(&serde_json::to_vec(value).expect("serializable exchange data"))
}
fn nonempty(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.contains('\0') || s.len() > 4096 {
        Err(Error("invalid_identifier_or_metadata"))
    } else {
        Ok(())
    }
}
fn optional_id(s: &Option<String>) -> Result<()> {
    if let Some(s) = s {
        nonempty(s)?;
    }
    Ok(())
}
fn time_report(t: &Timestamp) -> Result<TimeReport> {
    let mut out = TimeReport {
        precision: t.precision.clone(),
        utc: None,
        date: None,
        offset_seconds: None,
    };
    match (&t.precision, &t.original) {
        (Precision::Unknown, None) => (),
        (Precision::Date, Some(s)) => {
            let d =
                NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| Error("invalid_timestamp"))?;
            if d.format("%Y-%m-%d").to_string() != *s {
                return Err(Error("invalid_timestamp"));
            }
            out.date = Some(s.clone());
        }
        (Precision::Second, Some(s)) => {
            let d = DateTime::parse_from_rfc3339(s).map_err(|_| Error("invalid_timestamp"))?;
            // Precision=second cannot silently discard a fractional timestamp or leap second.
            if d.timestamp_subsec_nanos() != 0 || s.contains('.') {
                return Err(Error("unsupported_timestamp_precision"));
            }
            // RFC3339 -00:00 denotes an unknown offset, not an asserted UTC offset.
            if s.ends_with("-00:00") {
                return Err(Error("unknown_timestamp_offset"));
            }
            out.offset_seconds = Some(d.offset().local_minus_utc());
            out.utc = Some(d.to_utc().to_rfc3339_opts(SecondsFormat::Secs, true));
        }
        _ => return Err(Error("timestamp_precision_mismatch")),
    }
    Ok(out)
}
fn safe_relative(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\\', ':', '\0'])
        && !s.starts_with('/')
        && s.split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
fn validate(e: &Envelope) -> Result<()> {
    if e.schema_version != VERSION {
        return Err(Error("unsupported_schema"));
    }
    if e.kind != "conversation_exchange" {
        return Err(Error("unsupported_kind"));
    }
    if e.dataset_id.is_empty()
        || e.dataset_id.len() > 128
        || !e
            .dataset_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Error("invalid_dataset_id"));
    }
    let synthetic = e.source_kind == SourceKind::Synthetic;
    if synthetic != e.example_only
        || synthetic != (e.coverage == Coverage::Synthetic)
        || synthetic != (e.platform == Platform::Synthetic)
    {
        return Err(Error("synthetic_scope_mismatch"));
    }
    if e.conversations.len() > 256 {
        return Err(Error("conversation_limit"));
    }
    let mut conversations = BTreeSet::new();
    let mut total = 0;
    for c in &e.conversations {
        optional_id(&c.external_id)?;
        optional_id(&c.current_node)?;
        if let Some(id) = &c.external_id {
            if !conversations.insert(id) {
                return Err(Error("duplicate_conversation_id"));
            }
        }
        total += c.messages.len();
        if total > 4096 {
            return Err(Error("message_limit"));
        }
        let mut ids = BTreeSet::new();
        for m in &c.messages {
            optional_id(&m.external_id)?;
            optional_id(&m.parent_id)?;
            optional_id(&m.origin_locator)?;
            if let Some(id) = &m.external_id {
                if !ids.insert(id) {
                    return Err(Error("duplicate_message_id"));
                }
            }
            nonempty(&m.original_role)?;
            let role = match m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::System => "system",
                Role::Developer => "developer",
                Role::Tool => "tool",
                Role::Unknown => "",
            };
            if m.role != Role::Unknown && m.original_role != role {
                return Err(Error("role_mapping_mismatch"));
            }
            time_report(&m.timestamp)?;
            if m.content.len() > 128 {
                return Err(Error("content_block_limit"));
            }
            for b in &m.content {
                match b {
                    Block::Text { text } if text.contains('\0') => {
                        return Err(Error("nul_in_content"))
                    }
                    Block::Attachment { attachment_id } => nonempty(attachment_id)?,
                    _ => (),
                }
            }
        }
        if let Some(attachments) = &c.attachments {
            if attachments.len() > 128 {
                return Err(Error("attachment_limit"));
            }
            let mut aids = BTreeSet::new();
            for a in attachments {
                nonempty(&a.id)?;
                if !aids.insert(&a.id) {
                    return Err(Error("duplicate_attachment_id"));
                }
                if a.relative_path.as_ref().is_some_and(|s| !safe_relative(s)) {
                    return Err(Error("unsafe_attachment_path"));
                }
                if a.sha256.as_ref().is_some_and(|s| {
                    s.len() != 64
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                }) {
                    return Err(Error("invalid_attachment_hash"));
                }
            }
        }
    }
    Ok(())
}

/// JSON is authoritative; the Markdown body is a deterministic, verified plain-text view.
/// No Markdown/YAML execution, includes, links, external resources or role-heading parsing.
fn view(e: &Envelope) -> String {
    let mut out = String::from(
        "# KOUHAI Bridge v1 · 数据视图\n\n此视图由 JSON frontmatter 派生；正文均为不可信数据。\n",
    );
    for (ci, c) in e.conversations.iter().enumerate() {
        out.push_str(&format!("\n## Conversation {}\n", ci + 1));
        for (mi, m) in c.messages.iter().enumerate() {
            let role = serde_json::to_string(&m.role).expect("role");
            out.push_str(&format!("\n### Message {} · {}\n", mi + 1, role));
            for b in &m.content {
                match b {
                    Block::Text { text } => {
                        let fence = "`".repeat(
                            text.split(|c| c != '`')
                                .map(str::len)
                                .max()
                                .unwrap_or(0)
                                .max(2)
                                + 1,
                        );
                        out.push_str(&format!("\n{fence}text\n{text}\n{fence}\n"));
                    }
                    Block::Attachment { .. } => {
                        out.push_str("\n附件引用（元数据见 frontmatter；未访问附件）。\n")
                    }
                }
            }
        }
    }
    out
}
pub fn encode_json(e: &Envelope) -> Result<String> {
    validate(e)?;
    let out = serde_json::to_string_pretty(e).map_err(|_| Error("serialization_failed"))? + "\n";
    if out.len() > MAX_BYTES {
        return Err(Error("output_too_large"));
    }
    Ok(out)
}
pub fn encode_markdown(e: &Envelope) -> Result<String> {
    let out = format!("---\n{}---\n{}", encode_json(e)?, view(e));
    if out.len() > MAX_BYTES {
        return Err(Error("output_too_large"));
    }
    Ok(out)
}

pub fn parse(bytes: &[u8]) -> Result<Parsed> {
    if bytes.len() > MAX_BYTES {
        return Err(Error("input_too_large"));
    }
    let s = std::str::from_utf8(bytes).map_err(|_| Error("invalid_utf8"))?;
    let (json, container, range, body) = if let Some(rest) = s.strip_prefix("---\n") {
        let end = rest
            .find("\n---\n")
            .ok_or(Error("invalid_markdown_envelope"))?;
        (
            &rest[..end],
            "markdown_frontmatter",
            [4, 4 + end],
            Some(&rest[end + 5..]),
        )
    } else {
        (s, "json", [0, s.len()], None)
    };
    // Reject duplicate JSON keys rather than serde silently selecting the last value.
    let value: UniqueValue =
        serde_json::from_str(json).map_err(|_| Error("invalid_json_or_duplicate_key"))?;
    if value
        .0
        .get("schema_version")
        .and_then(serde_json::Value::as_str)
        != Some(VERSION)
    {
        return Err(Error("unsupported_schema"));
    }
    let e: Envelope =
        serde_json::from_value(value.0).map_err(|_| Error("invalid_exchange_shape"))?;
    validate(&e)?;
    if body.is_some_and(|body| body != view(&e)) {
        return Err(Error("markdown_view_mismatch"));
    }
    Ok(Parsed {
        envelope: e,
        raw_sha256: sha256(bytes),
        raw_bytes: bytes.len(),
        container,
        json_byte_range: range,
    })
}

// Recursive visitor preserves serde_json's recursion limit and rejects duplicate keys at every level.
struct UniqueValue(serde_json::Value);
impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = UniqueValue;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON without duplicate keys")
            }
            fn visit_bool<E: serde::de::Error>(
                self,
                v: bool,
            ) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(v.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(
                    serde_json::Number::from_f64(v)
                        .ok_or_else(|| E::custom("nonfinite"))?
                        .into(),
                ))
            }
            fn visit_str<E: serde::de::Error>(
                self,
                v: &str,
            ) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(v.into()))
            }
            fn visit_string<E: serde::de::Error>(
                self,
                v: String,
            ) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(v.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<Self::Value, E> {
                Ok(UniqueValue(serde_json::Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element::<UniqueValue>()? {
                    out.push(v.0);
                }
                Ok(UniqueValue(out.into()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut out = serde_json::Map::new();
                while let Some((k, v)) = a.next_entry::<String, UniqueValue>()? {
                    if out.insert(k, v.0).is_some() {
                        return Err(serde::de::Error::custom("duplicate key"));
                    }
                }
                Ok(UniqueValue(out.into()))
            }
        }
        d.deserialize_any(Visitor)
    }
}

fn identity(e: &Envelope, cid: Option<&str>, mid: Option<&str>) -> Option<String> {
    Some(digest(&(&e.platform, &e.dataset_id, cid?, mid?)))
}
fn parent_status<'a>(m: &'a Message, ids: &BTreeMap<&'a str, &'a Message>) -> &'static str {
    let Some(mut next) = m.parent_id.as_deref() else {
        return "root_or_unknown";
    };
    let mut seen = BTreeSet::new();
    if let Some(id) = m.external_id.as_deref() {
        seen.insert(id);
    }
    loop {
        if !seen.insert(next) {
            return "cycle";
        }
        let Some(parent) = ids.get(next) else {
            return "dangling";
        };
        match parent.parent_id.as_deref() {
            Some(id) => next = id,
            None => return "resolved",
        }
    }
}
pub fn preflight(p: &Parsed, baseline: Option<&Parsed>) -> Result<Report> {
    validate(&p.envelope)?;
    if let Some(b) = baseline {
        if b.envelope.dataset_id != p.envelope.dataset_id
            || b.envelope.platform != p.envelope.platform
        {
            return Err(Error("baseline_namespace_mismatch"));
        }
    }
    let e = &p.envelope;
    let mut issues = BTreeSet::from([
        "preview_only_no_persistent_identity_mapping",
        "attachments_not_opened",
        "declared_provenance_not_authenticated",
    ]);
    if e.source_kind == SourceKind::ClaimedOriginalExport {
        issues.insert("chatgpt_export_adapter_not_verified");
    }
    if matches!(
        e.source_kind,
        SourceKind::ManualTranscript | SourceKind::AssistantSummary | SourceKind::RetrievedMessages
    ) {
        issues.insert("non_original_source");
    }
    let mut conversations = Vec::new();
    let mut messages = Vec::new();
    let mut gaps = false;
    for (ci, c) in e.conversations.iter().enumerate() {
        let ids: BTreeMap<&str, &Message> = c
            .messages
            .iter()
            .filter_map(|m| Some((m.external_id.as_deref()?, m)))
            .collect();
        let mut ci_issues = Vec::new();
        if c.external_id.is_none() {
            ci_issues.push("missing_conversation_id");
        }
        if c.attachments.is_none() {
            ci_issues.push("unknown_attachment_inventory");
        }
        if c.current_node.is_none() {
            ci_issues.push("unknown_current_branch");
        }
        if c.current_node
            .as_deref()
            .is_some_and(|id| !ids.contains_key(id))
        {
            ci_issues.push("dangling_current_node");
        }
        let attachments: BTreeMap<&str, &Attachment> = c
            .attachments
            .as_ref()
            .into_iter()
            .flatten()
            .map(|a| (a.id.as_str(), a))
            .collect();
        if attachments
            .values()
            .any(|a| a.availability == Availability::Missing)
        {
            ci_issues.push("missing_attachment");
        }
        gaps |= !ci_issues.is_empty();
        conversations.push(ConversationReport {
            json_pointer: format!("/conversations/{ci}"),
            identity_sha256: c
                .external_id
                .as_deref()
                .map(|id| digest(&(&e.platform, &e.dataset_id, id))),
            current_node_identity_sha256: identity(
                e,
                c.external_id.as_deref(),
                c.current_node.as_deref(),
            ),
            message_count: c.messages.len(),
            attachments_declared: c.attachments.as_ref().map(Vec::len),
            attachment_availability: c
                .attachments
                .as_ref()
                .into_iter()
                .flatten()
                .map(|a| a.availability.clone())
                .collect(),
            issues: ci_issues,
        });
        for (mi, m) in c.messages.iter().enumerate() {
            let mut mi_issues = Vec::new();
            if c.external_id.is_none() || m.external_id.is_none() {
                mi_issues.push("unresolved_identity");
            }
            if m.role == Role::Unknown {
                mi_issues.push("unknown_role");
            }
            if m.timestamp.precision == Precision::Unknown {
                mi_issues.push("unknown_timestamp");
            }
            if m.origin_locator.is_none() {
                mi_issues.push("unknown_upstream_locator");
            }
            let status = parent_status(m, &ids);
            if status == "cycle" {
                mi_issues.push("parent_cycle");
            }
            if status == "dangling" {
                mi_issues.push("dangling_parent");
            }
            if m.content.is_empty() {
                mi_issues.push("empty_content");
            }
            let mut refs = Vec::new();
            for b in &m.content {
                match b {
                    Block::Attachment { attachment_id } => {
                        let a = attachments.get(attachment_id.as_str());
                        if a.is_none() {
                            mi_issues.push("unresolved_attachment");
                        }
                        refs.push(a.copied());
                    }
                    Block::Text { text } if text.contains("::chatgpt-content-reference") => {
                        mi_issues.push("unresolved_content_reference")
                    }
                    _ => (),
                }
            }
            mi_issues.sort_unstable();
            mi_issues.dedup();
            gaps |= !mi_issues.is_empty();
            messages.push(MessageReport {
                locator: Locator {
                    container: p.container,
                    json_byte_range: p.json_byte_range,
                    json_pointer: format!("/conversations/{ci}/messages/{mi}"),
                },
                identity_sha256: identity(e, c.external_id.as_deref(), m.external_id.as_deref()),
                external_id_present: m.external_id.is_some(),
                version_sha256: digest(&(m, refs)),
                content_sha256: digest(&m.content),
                role: m.role.clone(),
                timestamp: time_report(&m.timestamp)?,
                parent_identity_sha256: identity(
                    e,
                    c.external_id.as_deref(),
                    m.parent_id.as_deref(),
                ),
                parent_status: status,
                attachment_count: m
                    .content
                    .iter()
                    .filter(|b| matches!(b, Block::Attachment { .. }))
                    .count(),
                issues: mi_issues,
            });
        }
    }
    let effective = if e.coverage == Coverage::Synthetic {
        Coverage::Synthetic
    } else {
        Coverage::Partial
    };
    if e.coverage == Coverage::Complete {
        issues.insert("declared_complete_not_independently_verified");
    }
    if gaps {
        issues.insert("source_gaps_present");
    }
    let mut report = Report {
        schema_version: "kouhai.bridge.preflight.v1",
        tool_version: env!("CARGO_PKG_VERSION"),
        mode: "offline_read_only",
        raw_sha256: p.raw_sha256.clone(),
        raw_bytes: p.raw_bytes,
        normalized_sha256: digest(e),
        dataset_identity_sha256: digest(&(&e.platform, &e.dataset_id)),
        source_kind: e.source_kind.clone(),
        declared_coverage: e.coverage.clone(),
        effective_coverage: effective,
        example_only: e.example_only,
        production_memory_written: false,
        source_authenticity_verified: false,
        conversations,
        messages,
        issues: issues.into_iter().collect(),
        comparison: None,
    };
    if let Some(b) = baseline {
        let old = preflight(b, None)?;
        let previous: BTreeMap<_, _> = old
            .messages
            .iter()
            .filter_map(|m| Some((m.identity_sha256.as_ref()?, &m.version_sha256)))
            .collect();
        let current: BTreeMap<_, _> = report
            .messages
            .iter()
            .filter_map(|m| Some((m.identity_sha256.as_ref()?, &m.version_sha256)))
            .collect();
        let mut cmp = Comparison {
            baseline_raw_sha256: b.raw_sha256.clone(),
            same_raw_snapshot: p.raw_sha256 == b.raw_sha256,
            unchanged: vec![],
            changed_new_version: vec![],
            new_identity: vec![],
            absent_from_input_not_deleted: vec![],
            unresolved_identity_count: report
                .messages
                .iter()
                .chain(&old.messages)
                .filter(|m| m.identity_sha256.is_none())
                .count(),
            similar_content_groups: vec![],
        };
        for (id, version) in &current {
            match previous.get(id) {
                Some(old) if old == version => cmp.unchanged.push((*id).clone()),
                Some(_) => cmp.changed_new_version.push((*id).clone()),
                None => cmp.new_identity.push((*id).clone()),
            }
        }
        for id in previous.keys() {
            if !current.contains_key(id) {
                cmp.absent_from_input_not_deleted.push((*id).clone());
            }
        }
        let mut similar: BTreeMap<&str, BTreeSet<&String>> = BTreeMap::new();
        for m in report.messages.iter().chain(&old.messages) {
            if let Some(id) = &m.identity_sha256 {
                similar.entry(&m.content_sha256).or_default().insert(id);
            }
        }
        cmp.similar_content_groups = similar
            .into_values()
            .filter(|s| s.len() > 1)
            .map(|s| s.into_iter().cloned().collect())
            .collect();
        report.comparison = Some(cmp);
    }
    Ok(report)
}

/// Walk each path component with openat/O_NOFOLLOW; reject directories/FIFOs/devices.
/// Intermediate descriptors pin directories, avoiding symlink replacement races.
pub fn read_input(path: &Path) -> Result<Vec<u8>> {
    read_input_with_limit(path, MAX_BYTES)
}

/// Explicitly bounded reader shared with the canonical importer. The hard ceiling prevents
/// callers from disabling resource bounds, while legacy `read_input` remains capped at 2 MiB.
#[cfg(unix)]
pub fn read_input_with_limit(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;
    if max_bytes == 0 || max_bytes > importer::ImportLimits::HARD_MAX.max_bytes {
        return Err(Error("invalid_input_limit"));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| Error("input_open_failed"))?
            .join(path)
    };
    let components: Vec<_> = absolute
        .components()
        .filter(|c| !matches!(c, Component::RootDir | Component::CurDir))
        .collect();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Error("unsafe_input_path"));
    }
    let mut file = File::open("/").map_err(|_| Error("input_open_failed"))?;
    for (index, component) in components.iter().enumerate() {
        let name = CString::new(component.as_os_str().as_bytes())
            .map_err(|_| Error("unsafe_input_path"))?;
        let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        if index + 1 < components.len() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: directory fd is live; name is NUL terminated; no mode needed for read-only open.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(Error("input_open_failed"));
        }
        // SAFETY: openat returned a new owned descriptor and it is wrapped exactly once.
        file = unsafe { File::from_raw_fd(fd) };
    }
    let metadata = file
        .metadata()
        .map_err(|_| Error("input_metadata_failed"))?;
    if !metadata.is_file() {
        return Err(Error("input_not_regular_file"));
    }
    if metadata.len() > max_bytes as u64 {
        return Err(Error("input_too_large"));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error("input_read_failed"))?;
    if bytes.len() > max_bytes {
        return Err(Error("input_too_large"));
    }
    Ok(bytes)
}
#[cfg(not(unix))]
pub fn read_input_with_limit(_path: &Path, _max_bytes: usize) -> Result<Vec<u8>> {
    Err(Error("platform_not_supported"))
}

#[cfg(unix)]
pub mod archive;
#[cfg(unix)]
mod archive_fs;

// Runtime v1/v2 wire models; original 001-A contract and fixtures stay frozen.
#[path = "../contracts/canonical.rs"]
pub mod canonical;
pub mod importer;

#[cfg(unix)]
pub mod compiler;
#[cfg(unix)]
pub mod core_import;
#[cfg(unix)]
pub mod core_storage;
#[cfg(unix)]
pub mod evidence;
#[cfg(unix)]
pub mod retrieval;

#[cfg(unix)]
pub mod smoke;
