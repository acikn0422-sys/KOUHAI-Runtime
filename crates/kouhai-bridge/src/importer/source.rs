//! Read-only fixture dialect adapter. Projection follows the frozen 001-A oracle;
//! the oracle remains independent. This module performs no graph repair or persistence.
use super::{Adapted, AdapterOptions, Failure, ImportLimits, TimestampUnit};
use crate::canonical::*;
use crate::sha256;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_BYTES: usize = ImportLimits::DEFAULT.max_bytes;
struct Document<'a> {
    bytes: &'a [u8],
    value: Value,
    ranges: BTreeMap<String, [usize; 2]>,
    issues: Vec<Issue>,
    time_unit: TimestampUnit,
}
fn escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
fn child(p: &str, key: &str) -> String {
    format!("{p}/{}", escape(key))
}
fn skip(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
        *i += 1;
    }
}
fn string_end(bytes: &[u8], i: &mut usize) {
    *i += 1;
    while bytes[*i] != b'"' {
        if bytes[*i] == b'\\' {
            *i += 1;
        }
        *i += 1;
    }
    *i += 1;
}
// Input has already passed serde's syntax and recursion bounds. This second walk records
// exact byte slices and rejects duplicate keys before any projection is exposed.
fn index(
    bytes: &[u8],
    i: &mut usize,
    p: &str,
    out: &mut BTreeMap<String, [usize; 2]>,
) -> Result<(), Failure> {
    skip(bytes, i);
    let start = *i;
    match bytes[*i] {
        b'{' => {
            *i += 1;
            skip(bytes, i);
            let mut keys = BTreeSet::new();
            while bytes[*i] != b'}' {
                let k = *i;
                string_end(bytes, i);
                let key: String = serde_json::from_slice(&bytes[k..*i]).expect("validated string");
                if !keys.insert(key.clone()) {
                    return Err(Failure::at("duplicate_json_key", k));
                }
                skip(bytes, i);
                *i += 1;
                index(bytes, i, &child(p, &key), out)?;
                skip(bytes, i);
                if bytes[*i] == b',' {
                    *i += 1;
                    skip(bytes, i);
                }
            }
            *i += 1;
        }
        b'[' => {
            *i += 1;
            skip(bytes, i);
            let mut n = 0;
            while bytes[*i] != b']' {
                index(bytes, i, &child(p, &n.to_string()), out)?;
                n += 1;
                skip(bytes, i);
                if bytes[*i] == b',' {
                    *i += 1;
                    skip(bytes, i);
                }
            }
            *i += 1;
        }
        b'"' => string_end(bytes, i),
        _ => {
            while *i < bytes.len() && !b",]} \n\r\t".contains(&bytes[*i]) {
                *i += 1;
            }
        }
    }
    out.insert(p.to_owned(), [start, *i]);
    Ok(())
}
impl<'a> Document<'a> {
    fn loc(&self, p: &str) -> Locator {
        // Missing fields point to their closest present container, never an invented range.
        let mut q = p;
        while !self.ranges.contains_key(q) {
            q = q.rsplit_once('/').map_or("", |(a, _)| a);
        }
        Locator::Json {
            pointer: q.to_owned(),
            byte_range: self.ranges[q],
        }
    }
    fn issue(&mut self, code: IssueCode, p: &str) {
        self.issues.push(Issue {
            code,
            raw: self.loc(p),
        });
    }
    fn field<T: DeserializeOwned>(&mut self, p: &str) -> Field<T> {
        match self.value.pointer(p) {
            None => Field::Missing,
            Some(Value::Null) => Field::Null,
            Some(value) => match serde_json::from_value(value.clone()) {
                Ok(value) => Field::Value { value },
                Err(_) => {
                    self.issue(IssueCode::InvalidField, p);
                    Field::Unknown { raw: self.loc(p) }
                }
            },
        }
    }
    fn time(&mut self, p: &str) -> Timestamp {
        match self.value.pointer(p) {
            None => Timestamp::Missing,
            Some(Value::Null) => Timestamp::Null,
            Some(Value::Number(_)) => {
                let [a, b] = self.ranges[p];
                let original = std::str::from_utf8(&self.bytes[a..b]).unwrap();
                match super::number::seconds(original, self.time_unit) {
                    Some(lexeme) => Timestamp::UnixSeconds { lexeme },
                    None => {
                        self.issue(IssueCode::UnknownTimestamp, p);
                        Timestamp::Unknown { raw: self.loc(p) }
                    }
                }
            }
            Some(_) => {
                self.issue(IssueCode::UnknownTimestamp, p);
                Timestamp::Unknown { raw: self.loc(p) }
            }
        }
    }
    fn extras(&mut self, p: &str, known: &[&str]) -> Vec<Locator> {
        let mut paths: Vec<_> = match self.value.pointer(p) {
            Some(Value::Object(map)) => map
                .keys()
                .filter(|k| !known.contains(&k.as_str()))
                .map(|k| child(p, k))
                .collect(),
            None | Some(Value::Null) => vec![],
            Some(_) => vec![p.to_owned()],
        };
        paths.sort();
        paths
            .iter()
            .map(|p| {
                self.issue(IssueCode::UnknownField, p);
                self.loc(p)
            })
            .collect()
    }
    fn blocks(
        &mut self,
        p: &str,
        kind: &Field<String>,
        unhandled: &mut Vec<Locator>,
    ) -> Field<Vec<Block>> {
        if self.value.pointer(p).is_none() {
            return Field::Missing;
        }
        if self.value.pointer(p) == Some(&Value::Null) {
            return Field::Null;
        }
        if !matches!(
            kind.value().map(String::as_str),
            Some("text" | "multimodal_text")
        ) {
            self.issue(IssueCode::UnknownPayload, p);
            return Field::Unknown { raw: self.loc(p) };
        }
        let Some(parts) = self.value.pointer(p).and_then(Value::as_array).cloned() else {
            self.issue(IssueCode::InvalidField, p);
            return Field::Unknown { raw: self.loc(p) };
        };
        Field::Value {
            value: parts
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    let q = child(p, &i.to_string());
                    if let Some(text) = value.as_str() {
                        return Block::Text {
                            text: text.into(),
                            raw: self.loc(&q),
                        };
                    }
                    let k = match value.get("content_type").and_then(Value::as_str) {
                        Some("image_asset_pointer") => Some(ReferenceKind::Image),
                        Some("audio_asset_pointer") => Some(ReferenceKind::Audio),
                        Some("video_asset_pointer") => Some(ReferenceKind::Video),
                        Some("file_asset_pointer") => Some(ReferenceKind::File),
                        _ => None,
                    };
                    if let Some(reference_kind) = k {
                        unhandled.extend(self.extras(&q, &["content_type", "asset_pointer"]));
                        self.issue(IssueCode::AttachmentUnverified, &q);
                        Block::Reference {
                            reference_kind,
                            reference: self.field(&child(&q, "asset_pointer")),
                            availability: Trust::Unverified,
                            raw: self.loc(&q),
                        }
                    } else {
                        self.issue(IssueCode::UnknownPayload, &q);
                        Block::Unknown { raw: self.loc(&q) }
                    }
                })
                .collect(),
        }
    }
    /// Only the audited structured-text shapes are projected. Auxiliary values retain
    /// their exact source locations; source_analysis_msg_id is never made into a graph edge.
    fn structured_blocks(
        &mut self,
        p: &str,
        kind: &str,
        unhandled: &mut Vec<Locator>,
    ) -> Field<Vec<Block>> {
        let value = self.value.pointer(p).expect("present content object");
        let valid = match kind {
            "reasoning_recap" => value.as_object().is_some_and(|object| {
                object.len() == 2
                    && object.get("content_type").and_then(Value::as_str) == Some(kind)
                    && object.get("content").is_some_and(Value::is_string)
            }),
            "thoughts" => value.as_object().is_some_and(|object| {
                object.len() == 3
                    && object.get("content_type").and_then(Value::as_str) == Some(kind)
                    && object
                        .get("source_analysis_msg_id")
                        .is_some_and(Value::is_string)
                    && object
                        .get("thoughts")
                        .and_then(Value::as_array)
                        .is_some_and(|items| {
                            items.iter().all(|item| {
                                item.as_object().is_some_and(|thought| {
                                    thought.len() == 4
                                        && thought.get("content").is_some_and(Value::is_string)
                                        && thought.get("summary").is_some_and(Value::is_string)
                                        && thought.get("finished").is_some_and(Value::is_boolean)
                                        && thought
                                            .get("chunks")
                                            .and_then(Value::as_array)
                                            .is_some_and(|chunks| {
                                                chunks.iter().all(Value::is_string)
                                            })
                                })
                            })
                        })
            }),
            _ => false,
        };
        if !valid {
            self.issue(IssueCode::UnknownPayload, p);
            unhandled.push(self.loc(p));
            return Field::Unknown { raw: self.loc(p) };
        }
        unhandled.push(self.loc(&child(p, "content_type")));
        let paths = if kind == "reasoning_recap" {
            vec![child(p, "content")]
        } else {
            unhandled.push(self.loc(&child(p, "source_analysis_msg_id")));
            let items = value.get("thoughts").and_then(Value::as_array).unwrap();
            let mut paths = Vec::with_capacity(items.len());
            for i in 0..items.len() {
                let q = child(&child(p, "thoughts"), &i.to_string());
                paths.push(child(&q, "content"));
                for name in ["summary", "chunks", "finished"] {
                    unhandled.push(self.loc(&child(&q, name)));
                }
            }
            paths
        };
        Field::Value {
            value: paths
                .into_iter()
                .map(|q| Block::Text {
                    text: self
                        .value
                        .pointer(&q)
                        .and_then(Value::as_str)
                        .unwrap()
                        .into(),
                    raw: self.loc(&q),
                })
                .collect(),
        }
    }
    fn attachments(&mut self, p: &str) -> Field<Vec<Attachment>> {
        match self.value.pointer(p) {
            None => return Field::Missing,
            Some(Value::Null) => return Field::Null,
            _ => (),
        }
        let Some(items) = self.value.pointer(p).and_then(Value::as_array).cloned() else {
            self.issue(IssueCode::InvalidField, p);
            return Field::Unknown { raw: self.loc(p) };
        };
        Field::Value {
            value: items
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    let q = child(p, &i.to_string());
                    self.issue(IssueCode::AttachmentUnverified, &q);
                    Attachment {
                        external_id: self.field(&child(&q, "id")),
                        path_hint: self.field(&child(&q, "path")),
                        availability: Trust::Unverified,
                        raw: self.loc(&q),
                        unhandled: self.extras(&q, &["id", "path"]),
                    }
                })
                .collect(),
        }
    }
    fn message(&mut self, p: &str) -> Field<Message> {
        match self.value.pointer(p) {
            None => return Field::Missing,
            Some(Value::Null) => return Field::Null,
            Some(Value::Object(_)) => (),
            Some(_) => {
                self.issue(IssueCode::UnknownPayload, p);
                return Field::Unknown { raw: self.loc(p) };
            }
        }
        let external_id = self.field(&child(p, "id"));
        let original_role: Field<String> = self.field(&format!("{p}/author/role"));
        let role = match original_role.value().map(String::as_str) {
            Some("system") => Role::System,
            Some("developer") => Role::Developer,
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            Some("tool") => Role::Tool,
            _ => {
                self.issue(IssueCode::UnknownRole, p);
                Role::Unknown
            }
        };
        let mut unhandled = self.extras(
            p,
            &[
                "id",
                "author",
                "recipient",
                "create_time",
                "update_time",
                "content",
                "metadata",
            ],
        );
        unhandled.extend(self.extras(&format!("{p}/author"), &["role", "name"]));
        let content_fields: &[&str] = match self
            .value
            .pointer(&format!("{p}/content/content_type"))
            .and_then(Value::as_str)
        {
            Some("reasoning_recap") => &["content_type", "content"],
            Some("thoughts") => &["content_type", "source_analysis_msg_id", "thoughts"],
            _ => &["content_type", "parts"],
        };
        unhandled.extend(self.extras(&format!("{p}/content"), content_fields));
        unhandled.extend(self.extras(&format!("{p}/metadata"), &["attachments"]));
        let content_type: Field<String> = self.field(&format!("{p}/content/content_type"));
        if content_type.value().is_some_and(|kind: &String| {
            !matches!(
                kind.as_str(),
                "text" | "multimodal_text" | "reasoning_recap" | "thoughts"
            )
        }) {
            self.issue(
                IssueCode::UnknownPayload,
                &format!("{p}/content/content_type"),
            );
        }
        let content = match self.value.pointer(&format!("{p}/content")) {
            None => Field::Missing,
            Some(Value::Null) => Field::Null,
            Some(Value::Object(_)) => match content_type.value().map(String::as_str) {
                Some(kind @ ("reasoning_recap" | "thoughts")) => {
                    self.structured_blocks(&format!("{p}/content"), kind, &mut unhandled)
                }
                _ => self.blocks(&format!("{p}/content/parts"), &content_type, &mut unhandled),
            },
            Some(_) => {
                self.issue(IssueCode::UnknownPayload, &format!("{p}/content"));
                Field::Unknown {
                    raw: self.loc(&format!("{p}/content")),
                }
            }
        };
        let [a, b] = self.ranges[p];
        Field::Value {
            value: Message {
                external_id,
                identity: Identity::Unresolved,
                version_sha256: sha256(&self.bytes[a..b]),
                role,
                original_role,
                author_name: self.field(&format!("{p}/author/name")),
                recipient: self.field(&child(p, "recipient")),
                create_time: self.time(&child(p, "create_time")),
                update_time: self.time(&child(p, "update_time")),
                content_type,
                content,
                attachments: self.attachments(&format!("{p}/metadata/attachments")),
                raw: self.loc(p),
                unhandled,
            },
        }
    }
}
pub fn parse(bytes: &[u8], options: &AdapterOptions) -> Result<Adapted, Failure> {
    parse_with_limits(bytes, options, ImportLimits::default())
}
pub fn parse_with_limits(
    bytes: &[u8],
    options: &AdapterOptions,
    limits: ImportLimits,
) -> Result<Adapted, Failure> {
    limits.validate()?;
    let namespace = options.namespace.as_str();
    let batch_label = options.batch_label.as_str();
    if options.provenance == Provenance::AssistantSummary && options.fidelity != Fidelity::Summary {
        return Err(Failure::new("summary_fidelity_mismatch"));
    }
    if bytes.len() > limits.max_bytes {
        return Err(Failure::new("input_too_large"));
    }
    if namespace.is_empty()
        || namespace.len() > 128
        || !namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Failure::new("invalid_namespace"));
    }
    let s = std::str::from_utf8(bytes).map_err(|_| Failure::new("invalid_utf8"))?;
    let value: Value = serde_json::from_slice(bytes).map_err(|e| {
        let start = bytes
            .split_inclusive(|b| *b == b'\n')
            .take(e.line().saturating_sub(1))
            .map(|line| line.len())
            .sum::<usize>();
        Failure::at(
            "invalid_json_or_limit",
            (start + e.column().saturating_sub(1)).min(bytes.len()),
        )
    })?;
    // Reject oversized graphs before allocating their source-location index or projection.
    if let Value::Array(conversations) = &value {
        let nodes = conversations.iter().fold(0usize, |total, conversation| {
            total.saturating_add(
                conversation
                    .get("mapping")
                    .and_then(Value::as_object)
                    .map_or(0, |mapping| mapping.len()),
            )
        });
        if conversations.len() > limits.max_conversations || nodes > limits.max_nodes {
            return Err(Failure::new("structure_limit"));
        }
    }
    let mut ranges = BTreeMap::new();
    index(bytes, &mut 0, "", &mut ranges)?;
    let mut d = Document {
        bytes,
        value,
        ranges,
        issues: vec![],
        time_unit: options.time_unit,
    };
    let source = Source {
        namespace: namespace.into(),
        batch_label: batch_label.into(),
        input_path_hint: options.input_path_hint.clone(),
        format: Format::ChatgptMappingJson,
        provenance: options.provenance.clone(),
        fidelity: options.fidelity.clone(),
        coverage: if options.provenance == Provenance::Synthetic {
            Coverage::Synthetic
        } else {
            Coverage::Partial
        },
        authenticity: Trust::Unverified,
        raw_utf8: s.into(),
        sha256: sha256(bytes),
        byte_length: bytes.len(),
    };
    if source.fidelity == Fidelity::Summary {
        d.issue(IssueCode::SummaryNotTranscript, "");
    }
    let paths: Vec<_> = match &d.value {
        Value::Array(v) => (0..v.len()).map(|i| format!("/{i}")).collect(),
        _ => {
            d.issue(IssueCode::UnsupportedDocument, "");
            let raw = d.loc("");
            return Ok(Adapted {
                canonical: opaque(source, raw, d.issues),
                value: d.value,
                ranges: d.ranges,
                time_unit: options.time_unit,
                limits,
            });
        }
    };
    let mut events = vec![];
    for p in paths {
        if d.value
            .pointer(&p)
            .and_then(Value::as_object)
            .is_some_and(|entry| entry.is_empty())
        {
            d.issue(IssueCode::UnsupportedDocument, &p);
            events.push(opaque_event(&source, d.loc(&p)));
            continue;
        }
        let external_id = d.field(&child(&p, "id"));
        let mut unhandled = d.extras(
            &p,
            &[
                "id",
                "title",
                "create_time",
                "update_time",
                "current_node",
                "mapping",
            ],
        );
        let mut keys: Vec<String> = match d
            .value
            .pointer(&format!("{p}/mapping"))
            .and_then(Value::as_object)
        {
            Some(m) => m.keys().cloned().collect(),
            None => {
                d.issue(IssueCode::UnsupportedMapping, &p);
                unhandled.push(d.loc(&format!("{p}/mapping")));
                vec![]
            }
        };
        keys.sort();
        let mut nodes = vec![];
        for key in keys {
            let q = child(&format!("{p}/mapping"), &key);
            let embedded_id: Field<String> = d.field(&child(&q, "id"));
            if embedded_id.value().is_some_and(|id| id != &key) {
                d.issue(IssueCode::NodeIdMismatch, &q);
            }
            nodes.push(Node {
                mapping_key: key.clone(),
                embedded_id,
                identity: Identity::Unresolved,
                parent: d.field(&child(&q, "parent")),
                children: d.field(&child(&q, "children")),
                message: d.message(&child(&q, "message")),
                raw: d.loc(&q),
                unhandled: d.extras(&q, &["id", "parent", "children", "message"]),
            });
        }
        let current_node = d.field(&child(&p, "current_node"));
        let active_path = ActivePath {
            status: PathStatus::Unresolved,
            node_keys: vec![],
        };
        let raw = d.loc(&p);
        events.push(Event {
            kind: EventKind::ConversationSnapshot,
            occurrence_key: sha256(
                &serde_json::to_vec(&(
                    "kouhai.canonical.occurrence.v1",
                    namespace,
                    &source.sha256,
                    &raw,
                    "conversation_snapshot",
                ))
                .unwrap(),
            ),
            external_id,
            identity: Identity::Unresolved,
            title: d.field(&child(&p, "title")),
            create_time: d.time(&child(&p, "create_time")),
            update_time: d.time(&child(&p, "update_time")),
            current_node,
            nodes,
            active_path,
            raw,
            unhandled,
        });
    }
    Ok(Adapted {
        canonical: Canonical {
            schema_version: Version::for_source_bytes(source.byte_length),
            source,
            events,
            issues: d.issues,
        },
        value: d.value,
        ranges: d.ranges,
        time_unit: options.time_unit,
        limits,
    })
}
fn opaque(source: Source, raw: Locator, issues: Vec<Issue>) -> Canonical {
    let event = opaque_event(&source, raw);
    Canonical {
        schema_version: Version::for_source_bytes(source.byte_length),
        source,
        events: vec![event],
        issues,
    }
}
fn opaque_event(source: &Source, raw: Locator) -> Event {
    Event {
        kind: EventKind::OpaqueDocument,
        occurrence_key: sha256(
            &serde_json::to_vec(&(
                "kouhai.canonical.occurrence.v1",
                &source.namespace,
                &source.sha256,
                &raw,
                "opaque_document",
            ))
            .unwrap(),
        ),
        external_id: Field::Missing,
        identity: Identity::Unresolved,
        title: Field::Missing,
        create_time: Timestamp::Missing,
        update_time: Timestamp::Missing,
        current_node: Field::Missing,
        nodes: vec![],
        active_path: ActivePath {
            status: PathStatus::Unresolved,
            node_keys: vec![],
        },
        raw: raw.clone(),
        unhandled: vec![raw],
    }
}
