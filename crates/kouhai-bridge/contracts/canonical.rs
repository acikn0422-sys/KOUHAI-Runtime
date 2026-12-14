//! Versioned runtime wire models. The original A v1 contract stays frozen in canonical_v1.rs.
//! v2 changes only the bounded source capacity; identity/content algorithms are unchanged.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Locator {
    Json {
        pointer: String,
        byte_range: [usize; 2],
    },
    Bytes {
        byte_range: [usize; 2],
    },
}

/// Missing, explicit null, known value, and uninterpreted data are distinct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Field<T> {
    Missing,
    Null,
    Value { value: T },
    Unknown { raw: Locator },
}
impl<T> Field<T> {
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Value { value } => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Identity {
    Resolved { key: String },
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Timestamp {
    Missing,
    Null,
    UnixSeconds { lexeme: String },
    Unknown { raw: Locator },
}

macro_rules! wire_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    #[serde(rename = "kouhai.canonical.v1")]
    KouhaiCanonicalV1,
    #[serde(rename = "kouhai.canonical.v2")]
    KouhaiCanonicalV2,
}
wire_enum!(Format {
    ChatgptMappingJson,
    Markdown
});
wire_enum!(Provenance {
    Synthetic,
    ClaimedOriginalExport,
    ManualTranscript,
    AssistantSummary
});
wire_enum!(Fidelity {
    VerbatimRecord,
    Summary,
    Unknown
});
wire_enum!(Coverage { Synthetic, Partial });
wire_enum!(Trust { Unverified });
wire_enum!(EventKind {
    ConversationSnapshot,
    OpaqueDocument
});
wire_enum!(Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
    Unknown
});
wire_enum!(ReferenceKind {
    Image,
    Audio,
    Video,
    File
});
wire_enum!(PathStatus {
    Resolved,
    Unresolved
});
wire_enum!(IssueCode {
    UnknownField,
    UnknownPayload,
    MissingField,
    NullField,
    InvalidField,
    UnknownRole,
    UnresolvedIdentity,
    DuplicateIdentity,
    NodeIdMismatch,
    DanglingParent,
    DanglingChild,
    EdgeMismatch,
    Cycle,
    InvalidRootCount,
    InvalidCurrentNode,
    PathUnresolved,
    AttachmentUnverified,
    UnknownTimestamp,
    EmptyMapping,
    UnsupportedMapping,
    UnsupportedDocument,
    SummaryNotTranscript,
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub namespace: String,
    pub batch_label: String,
    pub input_path_hint: Field<String>,
    pub format: Format,
    pub provenance: Provenance,
    pub fidelity: Fidelity,
    pub coverage: Coverage,
    pub authenticity: Trust,
    /// Authoritative UTF-8 bytes; JSON encoding this string must round trip exactly.
    pub raw_utf8: String,
    pub sha256: String,
    pub byte_length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    pub code: IssueCode,
    pub raw: Locator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Text {
        text: String,
        raw: Locator,
    },
    Reference {
        reference_kind: ReferenceKind,
        reference: Field<String>,
        availability: Trust,
        raw: Locator,
    },
    Unknown {
        raw: Locator,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub external_id: Field<String>,
    pub path_hint: Field<String>,
    pub availability: Trust,
    pub raw: Locator,
    pub unhandled: Vec<Locator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub external_id: Field<String>,
    pub identity: Identity,
    /// Exact source message slice hash, not an entity ID or semantic text hash.
    pub version_sha256: String,
    pub role: Role,
    pub original_role: Field<String>,
    pub author_name: Field<String>,
    pub recipient: Field<String>,
    pub create_time: Timestamp,
    pub update_time: Timestamp,
    pub content_type: Field<String>,
    pub content: Field<Vec<Block>>,
    pub attachments: Field<Vec<Attachment>>,
    pub raw: Locator,
    pub unhandled: Vec<Locator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub mapping_key: String,
    pub embedded_id: Field<String>,
    pub identity: Identity,
    pub parent: Field<String>,
    pub children: Field<Vec<String>>,
    pub message: Field<Message>,
    pub raw: Locator,
    pub unhandled: Vec<Locator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivePath {
    pub status: PathStatus,
    /// Root-to-current mapping keys, including structural nodes without messages.
    pub node_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub kind: EventKind,
    /// Observation identity: namespace + exact snapshot hash + locator + kind.
    pub occurrence_key: String,
    pub external_id: Field<String>,
    pub identity: Identity,
    pub title: Field<String>,
    pub create_time: Timestamp,
    pub update_time: Timestamp,
    pub current_node: Field<String>,
    pub nodes: Vec<Node>,
    pub active_path: ActivePath,
    pub raw: Locator,
    pub unhandled: Vec<Locator>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Canonical {
    pub schema_version: Version,
    pub source: Source,
    pub events: Vec<Event>,
    /// Contains source locators, hence private. A public report must omit locators too.
    pub issues: Vec<Issue>,
}

impl Version {
    pub fn for_source_bytes(bytes: usize) -> Self {
        if bytes <= 2 * 1024 * 1024 {
            Self::KouhaiCanonicalV1
        } else {
            Self::KouhaiCanonicalV2
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::KouhaiCanonicalV1 => "kouhai.canonical.v1",
            Self::KouhaiCanonicalV2 => "kouhai.canonical.v2",
        }
    }
    pub fn max_source_bytes(&self) -> usize {
        match self {
            Self::KouhaiCanonicalV1 => 2 * 1024 * 1024,
            Self::KouhaiCanonicalV2 => 64 * 1024 * 1024,
        }
    }
}
