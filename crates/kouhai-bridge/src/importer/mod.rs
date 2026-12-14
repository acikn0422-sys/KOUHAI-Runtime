//! BRIDGE-001-B1–B3: bounded, offline, read-only import front end.
//! Payloads and locators are private data. No database or publication API is used.
use crate::canonical::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

mod number;
pub mod source;

/// Unit is selected by a trusted caller for the entire input, never guessed by magnitude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampUnit {
    Seconds,
    Milliseconds,
}

/// Canonical importer resource bounds. Legacy exchange input keeps its separate 2 MiB cap.
/// Serialized limits are validated on read so persisted plans cannot request unbounded work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "ImportLimitsWire")]
pub struct ImportLimits {
    pub max_bytes: usize,
    pub max_conversations: usize,
    pub max_nodes: usize,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportLimitsWire {
    max_bytes: usize,
    max_conversations: usize,
    max_nodes: usize,
}
impl TryFrom<ImportLimitsWire> for ImportLimits {
    type Error = Failure;
    fn try_from(value: ImportLimitsWire) -> Result<Self, Self::Error> {
        let limits = Self {
            max_bytes: value.max_bytes,
            max_conversations: value.max_conversations,
            max_nodes: value.max_nodes,
        };
        limits.validate()?;
        Ok(limits)
    }
}
impl ImportLimits {
    pub const DEFAULT: Self = Self {
        max_bytes: 16 * 1024 * 1024,
        max_conversations: 512,
        max_nodes: 4096,
    };
    pub const HARD_MAX: Self = Self {
        max_bytes: 64 * 1024 * 1024,
        max_conversations: 4096,
        max_nodes: 65536,
    };
    pub fn validate(&self) -> Result<(), Failure> {
        if self.max_bytes == 0
            || self.max_bytes > Self::HARD_MAX.max_bytes
            || self.max_conversations == 0
            || self.max_conversations > Self::HARD_MAX.max_conversations
            || self.max_nodes == 0
            || self.max_nodes > Self::HARD_MAX.max_nodes
        {
            return Err(Failure::new("invalid_import_limits"));
        }
        Ok(())
    }
}
impl Default for ImportLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone)]
pub struct AdapterOptions {
    pub namespace: String,
    pub batch_label: String,
    pub input_path_hint: Field<String>,
    pub provenance: Provenance,
    pub fidelity: Fidelity,
    pub time_unit: TimestampUnit,
}

/// Only fixed codes and byte offsets are printable. The caller retains rejected bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub byte_offset: Option<usize>,
}
impl Failure {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            byte_offset: None,
        }
    }
    fn at(code: &'static str, offset: usize) -> Self {
        Self {
            code,
            byte_offset: Some(offset),
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code)
    }
}
impl std::error::Error for Failure {}

/// Typed projection reuses Canonical structs; identities and paths are unresolved until
/// subsequent stages. Private ownership prevents mutation between stages. No Debug body dump.
#[derive(Clone, PartialEq, Eq)]
pub struct Adapted {
    pub(super) canonical: Canonical,
    pub(super) value: Value,
    pub(super) ranges: BTreeMap<String, [usize; 2]>,
    pub(super) time_unit: TimestampUnit,
    pub(super) limits: ImportLimits,
}
impl Adapted {
    pub fn limits(&self) -> ImportLimits {
        self.limits
    }
    pub fn timestamp_unit(&self) -> TimestampUnit {
        self.time_unit
    }
    pub fn source(&self) -> &Source {
        &self.canonical.source
    }
    pub fn events(&self) -> &[Event] {
        &self.canonical.events
    }
    pub fn issues(&self) -> &[Issue] {
        &self.canonical.issues
    }
}

/// Reuses the existing bounded, no-symlink regular-file reader. Hints and attachment
/// references in the payload are never opened. The pure adapter is `source::parse`.
pub fn read_source(path: &Path, options: &AdapterOptions) -> Result<Adapted, Failure> {
    read_source_with_limits(path, options, ImportLimits::default())
}
pub fn read_source_with_limits(
    path: &Path,
    options: &AdapterOptions,
    limits: ImportLimits,
) -> Result<Adapted, Failure> {
    limits.validate()?;
    let bytes =
        crate::read_input_with_limit(path, limits.max_bytes).map_err(|e| Failure::new(e.0))?;
    source::parse_with_limits(&bytes, options, limits)
}

pub mod graph;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Unusual,
    Recoverable,
    Unreliable,
}
/// Private diagnostic: callers must omit locators in public reports.
#[derive(Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub raw: Locator,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Graphed {
    pub(super) adapted: Adapted,
    pub(super) graphs: Vec<graph::GraphInfo>,
    pub(super) diagnostics: Vec<Diagnostic>,
}
impl Graphed {
    pub fn canonical(&self) -> &Canonical {
        &self.adapted.canonical
    }
    pub fn graphs(&self) -> &[graph::GraphInfo] {
        &self.graphs
    }
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
}

pub mod identity;
pub mod reconcile;

/// Internal sidecar, not a replacement Canonical wire schema. Indices resolve all source
/// identities, locators, graph edges, role/content and exact versions in `canonical`.
#[derive(Clone, PartialEq, Eq)]
pub struct MessageRecord {
    pub event_index: usize,
    pub node_index: usize,
    pub canonical_id: Identity,
    pub content_sha256: String,
    pub version_sha256: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Normalized {
    pub(super) time_unit: TimestampUnit,
    pub(super) limits: ImportLimits,
    pub(super) canonical: Canonical,
    pub(super) graphs: Vec<graph::GraphInfo>,
    pub(super) records: Vec<MessageRecord>,
    pub(super) diagnostics: Vec<Diagnostic>,
}
impl Normalized {
    pub fn limits(&self) -> ImportLimits {
        self.limits
    }
    pub fn timestamp_unit(&self) -> TimestampUnit {
        self.time_unit
    }
    pub fn canonical(&self) -> &Canonical {
        &self.canonical
    }
    pub fn graphs(&self) -> &[graph::GraphInfo] {
        &self.graphs
    }
    pub fn records(&self) -> &[MessageRecord] {
        &self.records
    }
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
    /// Counts only; suitable for diagnostics without exposing text, IDs, paths or locators.
    pub fn summary(&self) -> Summary {
        let mut diagnostic_counts = BTreeMap::new();
        for d in &self.diagnostics {
            *diagnostic_counts.entry(d.code.to_owned()).or_default() += 1;
        }
        Summary {
            conversations: self
                .canonical
                .events
                .iter()
                .filter(|e| e.kind == EventKind::ConversationSnapshot)
                .count(),
            nodes: self.canonical.events.iter().map(|e| e.nodes.len()).sum(),
            messages: self.records.len(),
            unresolved_identities: self
                .records
                .iter()
                .filter(|r| r.canonical_id == Identity::Unresolved)
                .count(),
            diagnostic_counts,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Summary {
    pub conversations: usize,
    pub nodes: usize,
    pub messages: usize,
    pub unresolved_identities: usize,
    pub diagnostic_counts: BTreeMap<String, usize>,
}
pub fn normalize(bytes: &[u8], options: &AdapterOptions) -> Result<Normalized, Failure> {
    normalize_with_limits(bytes, options, ImportLimits::default())
}
pub fn normalize_with_limits(
    bytes: &[u8],
    options: &AdapterOptions,
    limits: ImportLimits,
) -> Result<Normalized, Failure> {
    identity::canonicalize(graph::build(source::parse_with_limits(
        bytes, options, limits,
    )?))
}
pub fn import_file(path: &Path, options: &AdapterOptions) -> Result<Normalized, Failure> {
    import_file_with_limits(path, options, ImportLimits::default())
}
pub fn import_file_with_limits(
    path: &Path,
    options: &AdapterOptions,
    limits: ImportLimits,
) -> Result<Normalized, Failure> {
    identity::canonicalize(graph::build(read_source_with_limits(
        path, options, limits,
    )?))
}

pub mod report;
pub mod validation;
