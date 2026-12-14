//! Synthetic dialect oracle ONLY. No filesystem, database, network, ZIP, or production entry point.
use super::canonical::*;
use kouhai_bridge::sha256;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_NODES: usize = 4096;

/// Errors deliberately contain no source-derived text; the caller still owns its input bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

struct Document<'a> {
    bytes: &'a [u8],
    value: Value,
    ranges: BTreeMap<String, [usize; 2]>,
    issues: Vec<Issue>,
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
                    return Err(Failure("duplicate_json_key"));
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
                Timestamp::UnixSeconds {
                    lexeme: std::str::from_utf8(&self.bytes[a..b]).unwrap().into(),
                }
            }
            Some(_) => {
                self.issue(IssueCode::UnknownTimestamp, p);
                Timestamp::Unknown { raw: self.loc(p) }
            }
        }
    }
    fn extras(&mut self, p: &str, known: &[&str]) -> Vec<Locator> {
        let paths: Vec<_> = match self.value.pointer(p) {
            Some(Value::Object(map)) => map
                .keys()
                .filter(|k| !known.contains(&k.as_str()))
                .map(|k| child(p, k))
                .collect(),
            None | Some(Value::Null) => vec![],
            Some(_) => vec![p.to_owned()],
        };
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
    fn message(&mut self, p: &str, namespace: &str, cid: &Field<String>) -> Field<Message> {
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
        let identity = identity(namespace, "message", cid, Some(&external_id));
        if identity == Identity::Unresolved {
            self.issue(IssueCode::UnresolvedIdentity, p);
        }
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
        unhandled.extend(self.extras(&format!("{p}/content"), &["content_type", "parts"]));
        unhandled.extend(self.extras(&format!("{p}/metadata"), &["attachments"]));
        let content_type = self.field(&format!("{p}/content/content_type"));
        if content_type
            .value()
            .is_some_and(|kind: &String| !matches!(kind.as_str(), "text" | "multimodal_text"))
        {
            self.issue(
                IssueCode::UnknownPayload,
                &format!("{p}/content/content_type"),
            );
        }
        let content = self.blocks(&format!("{p}/content/parts"), &content_type, &mut unhandled);
        let [a, b] = self.ranges[p];
        Field::Value {
            value: Message {
                external_id,
                identity,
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
fn valid_id(f: &Field<String>) -> Option<&str> {
    f.value()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}
fn identity(
    namespace: &str,
    kind: &str,
    cid: &Field<String>,
    local: Option<&Field<String>>,
) -> Identity {
    let Some(cid) = valid_id(cid) else {
        return Identity::Unresolved;
    };
    let local = match local {
        None => None,
        Some(f) => match valid_id(f) {
            Some(s) => Some(s),
            None => return Identity::Unresolved,
        },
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
fn graph(d: &mut Document<'_>, p: &str, nodes: &[Node], current: &Field<String>) -> ActivePath {
    let by_key: BTreeMap<_, _> = nodes.iter().map(|n| (n.mapping_key.as_str(), n)).collect();
    let mut invalid = false;
    let mut roots = 0;
    for n in nodes {
        let q = child(&format!("{p}/mapping"), &n.mapping_key);
        match &n.parent {
            Field::Null => roots += 1,
            Field::Value { value } => match by_key.get(value.as_str()) {
                None => {
                    invalid = true;
                    d.issue(IssueCode::DanglingParent, &q);
                }
                Some(parent) => {
                    if !parent
                        .children
                        .value()
                        .is_some_and(|c| c.contains(&n.mapping_key))
                    {
                        invalid = true;
                        d.issue(IssueCode::EdgeMismatch, &q);
                    }
                }
            },
            _ => {
                invalid = true;
                d.issue(IssueCode::MissingField, &q);
            }
        }
        match n.children.value() {
            Some(children) => {
                let mut seen = BTreeSet::new();
                for c in children {
                    if !seen.insert(c) {
                        invalid = true;
                        d.issue(IssueCode::EdgeMismatch, &q);
                    }
                    match by_key.get(c.as_str()) {
                        None => {
                            invalid = true;
                            d.issue(IssueCode::DanglingChild, &q);
                        }
                        Some(child) if child.parent.value() != Some(&n.mapping_key) => {
                            invalid = true;
                            d.issue(IssueCode::EdgeMismatch, &q);
                        }
                        _ => (),
                    }
                }
            }
            None => {
                invalid = true;
                d.issue(IssueCode::MissingField, &q);
            }
        }
        let mut seen = BTreeSet::new();
        let mut next = Some(n.mapping_key.as_str());
        while let Some(key) = next {
            if !seen.insert(key) {
                invalid = true;
                d.issue(IssueCode::Cycle, &q);
                break;
            }
            next = by_key
                .get(key)
                .and_then(|n| n.parent.value())
                .map(String::as_str);
        }
    }
    if roots != 1 {
        invalid = true;
        d.issue(IssueCode::InvalidRootCount, p);
    }
    if nodes.is_empty() {
        invalid = true;
        d.issue(IssueCode::EmptyMapping, p);
    }
    let current = current.value().filter(|s| by_key.contains_key(s.as_str()));
    if current.is_none() {
        invalid = true;
        d.issue(IssueCode::InvalidCurrentNode, p);
    }
    if invalid {
        d.issue(IssueCode::PathUnresolved, p);
        return ActivePath {
            status: PathStatus::Unresolved,
            node_keys: vec![],
        };
    }
    let mut path = vec![];
    let mut next = current.map(String::as_str);
    while let Some(key) = next {
        path.push(key.to_owned());
        next = by_key[key].parent.value().map(String::as_str);
    }
    path.reverse();
    ActivePath {
        status: PathStatus::Resolved,
        node_keys: path,
    }
}

pub fn parse_json(
    bytes: &[u8],
    namespace: &str,
    batch_label: &str,
    input_path: &str,
) -> Result<Canonical, Failure> {
    if bytes.len() > MAX_BYTES {
        return Err(Failure("input_too_large"));
    }
    if namespace.is_empty()
        || namespace.len() > 128
        || !namespace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Failure("invalid_namespace"));
    }
    let s = std::str::from_utf8(bytes).map_err(|_| Failure("invalid_utf8"))?;
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| Failure("invalid_json_or_limit"))?;
    let mut ranges = BTreeMap::new();
    index(bytes, &mut 0, "", &mut ranges)?;
    let mut d = Document {
        bytes,
        value,
        ranges,
        issues: vec![],
    };
    let source = Source {
        namespace: namespace.into(),
        batch_label: batch_label.into(),
        input_path_hint: Field::Value {
            value: input_path.into(),
        },
        format: Format::ChatgptMappingJson,
        provenance: Provenance::Synthetic,
        fidelity: Fidelity::VerbatimRecord,
        coverage: Coverage::Synthetic,
        authenticity: Trust::Unverified,
        raw_utf8: s.into(),
        sha256: sha256(bytes),
        byte_length: bytes.len(),
    };
    let paths: Vec<_> = match &d.value {
        Value::Array(v) => (0..v.len()).map(|i| format!("/{i}")).collect(),
        _ => {
            d.issue(IssueCode::UnsupportedDocument, "");
            let raw = d.loc("");
            return Ok(opaque(source, raw, d.issues));
        }
    };
    let total: usize = paths
        .iter()
        .filter_map(|p| {
            d.value
                .pointer(&format!("{p}/mapping"))?
                .as_object()
                .map(|m| m.len())
        })
        .sum();
    if total > MAX_NODES || paths.len() > 512 {
        return Err(Failure("structure_limit"));
    }
    let mut events = vec![];
    for p in paths {
        let external_id = d.field(&child(&p, "id"));
        let identity = identity(namespace, "conversation", &external_id, None);
        if identity == Identity::Unresolved {
            d.issue(IssueCode::UnresolvedIdentity, &p);
        }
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
        let keys: Vec<String> = match d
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
                identity: identity_for_node(namespace, &external_id, key),
                parent: d.field(&child(&q, "parent")),
                children: d.field(&child(&q, "children")),
                message: d.message(&child(&q, "message"), namespace, &external_id),
                raw: d.loc(&q),
                unhandled: d.extras(&q, &["id", "parent", "children", "message"]),
            });
        }
        // Duplicate message IDs are ambiguous evidence, never a last-write-wins merge.
        let mut counts = BTreeMap::new();
        for n in &nodes {
            if let Some(m) = n.message.value() {
                if let Some(id) = valid_id(&m.external_id) {
                    *counts.entry(id.to_owned()).or_insert(0) += 1;
                }
            }
        }
        for n in &mut nodes {
            if let Field::Value { value: m } = &mut n.message {
                if valid_id(&m.external_id).is_some_and(|id| counts[id] > 1) {
                    m.identity = Identity::Unresolved;
                    d.issues.push(Issue {
                        code: IssueCode::DuplicateIdentity,
                        raw: m.raw.clone(),
                    });
                }
            }
        }
        let current_node = d.field(&child(&p, "current_node"));
        let active_path = graph(&mut d, &p, &nodes, &current_node);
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
            identity,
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
    let mut counts = BTreeMap::new();
    for e in &events {
        if let Some(id) = valid_id(&e.external_id) {
            *counts.entry(id.to_owned()).or_insert(0) += 1;
        }
    }
    for e in &mut events {
        if valid_id(&e.external_id).is_some_and(|id| counts[id] > 1) {
            e.identity = Identity::Unresolved;
            for n in &mut e.nodes {
                n.identity = Identity::Unresolved;
                if let Field::Value { value: m } = &mut n.message {
                    m.identity = Identity::Unresolved;
                }
            }
            d.issues.push(Issue {
                code: IssueCode::DuplicateIdentity,
                raw: e.raw.clone(),
            });
        }
    }
    Ok(Canonical {
        schema_version: Version::KouhaiCanonicalV1,
        source,
        events,
        issues: d.issues,
    })
}
fn identity_for_node(namespace: &str, cid: &Field<String>, key: String) -> Identity {
    identity(namespace, "node", cid, Some(&Field::Value { value: key }))
}

/// Reserved Markdown source: preserve bytes as an opaque document. Never infer roles from headings.
pub fn markdown(bytes: &[u8], fidelity: Fidelity) -> Result<Canonical, Failure> {
    if bytes.len() > MAX_BYTES {
        return Err(Failure("input_too_large"));
    }
    let s = std::str::from_utf8(bytes).map_err(|_| Failure("invalid_utf8"))?;
    let raw = Locator::Bytes {
        byte_range: [0, bytes.len()],
    };
    let source = Source {
        namespace: "fixture-account".into(),
        batch_label: "fixture-batch".into(),
        input_path_hint: Field::Missing,
        format: Format::Markdown,
        provenance: Provenance::Synthetic,
        fidelity: fidelity.clone(),
        coverage: Coverage::Synthetic,
        authenticity: Trust::Unverified,
        raw_utf8: s.into(),
        sha256: sha256(bytes),
        byte_length: bytes.len(),
    };
    let mut issues = vec![Issue {
        code: IssueCode::UnsupportedDocument,
        raw: raw.clone(),
    }];
    if fidelity == Fidelity::Summary {
        issues.push(Issue {
            code: IssueCode::SummaryNotTranscript,
            raw: raw.clone(),
        });
    }
    Ok(opaque(source, raw, issues))
}
fn opaque(source: Source, raw: Locator, issues: Vec<Issue>) -> Canonical {
    let event = Event {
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
    };
    Canonical {
        schema_version: Version::KouhaiCanonicalV1,
        source,
        events: vec![event],
        issues,
    }
}
