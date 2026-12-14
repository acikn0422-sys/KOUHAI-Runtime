//! B4 all-or-nothing gate. Reprojection uses the frozen A wire and B1–B3 algorithms.
use super::{normalize_with_limits, AdapterOptions, Normalized};
use crate::canonical::{EventKind, Field, Identity, Locator, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Fatal,
    Error,
    Warning,
    Info,
}
/// Numeric offsets, not arbitrary JSON keys or private input paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceReference {
    pub source_sha256: Option<String>,
    pub byte_range: Option<[usize; 2]>,
    pub event_index: Option<usize>,
    pub node_index: Option<usize>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub source_reference: SourceReference,
    pub canonical_identity: Option<String>,
    pub conversation_identity: Option<String>,
    pub explanation: String,
    pub context: BTreeMap<String, usize>,
}
impl Diagnostic {
    pub fn new(code: &str, severity: Severity, source_sha: &str) -> Self {
        Self {
            code: code.into(),
            severity,
            source_reference: SourceReference {
                source_sha256: (!source_sha.is_empty()).then(|| source_sha.to_owned()),
                byte_range: None,
                event_index: None,
                node_index: None,
            },
            canonical_identity: None,
            conversation_identity: None,
            explanation: format!(
                "{}: {}",
                code.replace('_', " "),
                match severity {
                    Severity::Fatal => "Batch cannot be interpreted safely.",
                    Severity::Error =>
                        "Batch rejected; original evidence must be retained for review.",
                    Severity::Warning => {
                        "Incomplete information preserved in the exact source and canonical snapshot."
                    }
                    Severity::Info => "Verified observation; no conflict detected.",
                }
            ),
            context: BTreeMap::new(),
        }
    }
    pub fn at(mut self, raw: &Locator, event: Option<usize>, node: Option<usize>) -> Self {
        self.source_reference.byte_range = Some(match raw {
            Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => *byte_range,
        });
        self.source_reference.event_index = event;
        self.source_reference.node_index = node;
        self
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Validation {
    pub fatal_count: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostic_codes: BTreeMap<String, usize>,
    pub diagnostics: Vec<Diagnostic>,
}
impl Validation {
    pub fn push(&mut self, d: Diagnostic) {
        match d.severity {
            Severity::Fatal => self.fatal_count += 1,
            Severity::Error => self.error_count += 1,
            Severity::Warning => self.warning_count += 1,
            Severity::Info => {}
        }
        *self.diagnostic_codes.entry(d.code.clone()).or_default() += 1;
        self.diagnostics.push(d);
    }
    pub fn passed(&self) -> bool {
        self.fatal_count == 0 && self.error_count == 0
    }
}
pub fn options(n: &Normalized) -> AdapterOptions {
    let s = &n.canonical().source;
    AdapterOptions {
        namespace: s.namespace.clone(),
        batch_label: s.batch_label.clone(),
        input_path_hint: s.input_path_hint.clone(),
        provenance: s.provenance.clone(),
        fidelity: s.fidelity.clone(),
        time_unit: n.timestamp_unit(),
    }
}
/// Exact empty objects are the only independently quarantinable entries. Their raw
/// event remains in the canonical snapshot; no synthetic identity or node is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantinedEntry {
    pub event_index: usize,
    pub source_sha256: String,
    pub raw: Locator,
    pub entry_sha256: String,
    pub reason: String,
}
pub fn empty_entries(n: &Normalized) -> Vec<QuarantinedEntry> {
    n.canonical()
        .events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let Locator::Json {
                pointer,
                byte_range: [a, b],
            } = &e.raw
            else {
                return None;
            };
            if e.kind != EventKind::OpaqueDocument
                || !e.nodes.is_empty()
                || e.identity != Identity::Unresolved
                || pointer != &format!("/{i}")
            {
                return None;
            }
            let raw = n.canonical().source.raw_utf8.as_bytes().get(*a..*b)?;
            let value: serde_json::Value = serde_json::from_slice(raw).ok()?;
            if !value.as_object().is_some_and(|o| o.is_empty()) {
                return None;
            }
            Some(QuarantinedEntry {
                event_index: i,
                source_sha256: n.canonical().source.sha256.clone(),
                raw: e.raw.clone(),
                entry_sha256: crate::sha256(raw),
                reason: "empty_conversation_entry".into(),
            })
        })
        .collect()
}
pub fn validate(n: &Normalized) -> Validation {
    validate_with_policy(n, false)
}
pub fn validate_with_policy(n: &Normalized, quarantine_empty_entries: bool) -> Validation {
    let mut v = Validation::default();
    let c = n.canonical();
    let sha = &c.source.sha256;
    if c.source.byte_length > c.schema_version.max_source_bytes() {
        v.push(Diagnostic::new(
            "canonical_source_capacity_mismatch",
            Severity::Fatal,
            sha,
        ));
    }
    // Exact equality also verifies all locators, source metadata, closed schema projection,
    // graph sidecars, identities, content/raw digests, unsupported data and record coverage.
    match normalize_with_limits(c.source.raw_utf8.as_bytes(), &options(n), n.limits()) {
        Ok(expected) => {
            if expected.canonical().source != c.source {
                v.push(Diagnostic::new(
                    "source_integrity_mismatch",
                    Severity::Fatal,
                    sha,
                ));
            }
            if expected.canonical() != c || expected.graphs() != n.graphs() {
                v.push(Diagnostic::new(
                    "canonical_projection_mismatch",
                    Severity::Error,
                    sha,
                ));
            }
            if expected.records() != n.records() {
                v.push(Diagnostic::new(
                    "record_digest_or_identity_mismatch",
                    Severity::Error,
                    sha,
                ));
            }
            if expected.diagnostics() != n.diagnostics() {
                v.push(Diagnostic::new(
                    "diagnostic_projection_mismatch",
                    Severity::Error,
                    sha,
                ));
            }
        }
        Err(f) => v.push(Diagnostic::new(f.code, Severity::Fatal, sha)),
    }
    let empty = empty_entries(n);
    let mut identities = BTreeSet::new();
    for (ei, e) in c.events.iter().enumerate() {
        if empty.iter().any(|q| q.event_index == ei) {
            v.push(
                Diagnostic::new(
                    if quarantine_empty_entries {
                        "empty_entry_quarantined"
                    } else {
                        "empty_entry_requires_quarantine"
                    },
                    if quarantine_empty_entries {
                        Severity::Warning
                    } else {
                        Severity::Error
                    },
                    sha,
                )
                .at(&e.raw, Some(ei), None),
            );
            continue;
        }
        if e.kind != EventKind::ConversationSnapshot {
            v.push(
                Diagnostic::new("unsupported_document", Severity::Error, sha).at(
                    &e.raw,
                    Some(ei),
                    None,
                ),
            );
        }
        if !matches!(e.identity, Identity::Resolved { .. }) {
            v.push(
                Diagnostic::new("invalid_conversation_identity", Severity::Error, sha).at(
                    &e.raw,
                    Some(ei),
                    None,
                ),
            );
        }
        for (ni, node) in e.nodes.iter().enumerate() {
            if !matches!(node.identity, Identity::Resolved { .. }) {
                v.push(
                    Diagnostic::new("invalid_node_identity", Severity::Error, sha).at(
                        &node.raw,
                        Some(ei),
                        Some(ni),
                    ),
                );
            }
            match &node.message {
                Field::Value { value: m } => {
                    let invalid = match &m.identity {
                        Identity::Unresolved => true,
                        Identity::Resolved { key } => !identities.insert(key.clone()),
                    };
                    if invalid {
                        v.push(
                            Diagnostic::new(
                                "invalid_or_duplicate_message_identity",
                                Severity::Error,
                                sha,
                            )
                            .at(&m.raw, Some(ei), Some(ni)),
                        );
                    }
                    if matches!(m.create_time, Timestamp::Missing | Timestamp::Null) {
                        v.push(
                            Diagnostic::new("optional_timestamp_missing", Severity::Warning, sha)
                                .at(&m.raw, Some(ei), Some(ni)),
                        );
                    }
                }
                Field::Null => {}
                _ => v.push(
                    Diagnostic::new("uninterpretable_message", Severity::Error, sha).at(
                        &node.raw,
                        Some(ei),
                        Some(ni),
                    ),
                ),
            }
        }
    }
    for d in n.diagnostics() {
        // A verified exact empty entry has the dedicated strict/quarantine outcome
        // above. Suppress only its duplicate opaque-document diagnostic.
        if d.code == "unsupported_document" && empty.iter().any(|q| q.raw == d.raw) {
            continue;
        }
        let severity = match d.severity {
            super::Severity::Unreliable => Severity::Error,
            super::Severity::Recoverable => Severity::Warning,
            super::Severity::Unusual => Severity::Info,
        };
        v.push(Diagnostic::new(d.code, severity, sha).at(&d.raw, None, None));
    }
    for issue in &c.issues {
        if issue.code == crate::canonical::IssueCode::UnsupportedDocument
            && empty.iter().any(|q| q.raw == issue.raw)
        {
            continue;
        }
        let code = serde_json::to_value(&issue.code)
            .expect("wire code")
            .as_str()
            .expect("wire code string")
            .to_owned();
        let severity = match issue.code {
            crate::canonical::IssueCode::DanglingParent
            | crate::canonical::IssueCode::DanglingChild
            | crate::canonical::IssueCode::EdgeMismatch
            | crate::canonical::IssueCode::Cycle
            | crate::canonical::IssueCode::InvalidCurrentNode
            | crate::canonical::IssueCode::UnsupportedMapping
            | crate::canonical::IssueCode::UnresolvedIdentity
            | crate::canonical::IssueCode::DuplicateIdentity => Severity::Error,
            _ => Severity::Warning,
        };
        v.push(
            Diagnostic::new(&format!("canonical_{code}"), severity, sha).at(&issue.raw, None, None),
        );
    }
    for d in &mut v.diagnostics {
        let Some(range) = d.source_reference.byte_range else {
            continue;
        };
        let contains = |raw: &Locator| {
            let bounds = match raw {
                Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => byte_range,
            };
            bounds[0] <= range[0] && range[1] <= bounds[1]
        };
        for (ei, e) in c
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| contains(&e.raw))
        {
            d.source_reference.event_index = Some(ei);
            if let Identity::Resolved { key } = &e.identity {
                d.conversation_identity = Some(key.clone());
                d.canonical_identity = Some(key.clone());
            }
            for (ni, n) in e.nodes.iter().enumerate().filter(|(_, n)| contains(&n.raw)) {
                d.source_reference.node_index = Some(ni);
                let id = n
                    .message
                    .value()
                    .map(|m| &m.identity)
                    .unwrap_or(&n.identity);
                if let Identity::Resolved { key } = id {
                    d.canonical_identity = Some(key.clone());
                }
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical::{Fidelity, Provenance};
    fn sample() -> Normalized {
        super::super::normalize(
            include_bytes!("../../../../examples/bridge001a/inputs/ordinary.json"),
            &AdapterOptions {
                namespace: "test".into(),
                batch_label: "test".into(),
                input_path_hint: Field::Missing,
                provenance: Provenance::Synthetic,
                fidelity: Fidelity::VerbatimRecord,
                time_unit: super::super::TimestampUnit::Seconds,
            },
        )
        .unwrap()
    }
    #[test]
    fn valid_and_structured_diagnostics() {
        let n = sample();
        let v = validate(&n);
        assert!(v.passed());
        assert!(serde_json::to_value(v).unwrap()["diagnostics"].is_array());
    }
    #[test]
    fn oversized_source_cannot_claim_the_frozen_v1_schema() {
        let mut bytes = vec![b' '; 2 * 1024 * 1024];
        bytes.extend_from_slice(include_bytes!(
            "../../../../examples/bridge001a/inputs/ordinary.json"
        ));
        let mut n = super::super::normalize(&bytes, &options(&sample())).unwrap();
        assert_eq!(
            n.canonical.schema_version,
            crate::canonical::Version::KouhaiCanonicalV2
        );
        n.canonical.schema_version = crate::canonical::Version::KouhaiCanonicalV1;
        let result = validate(&n);
        assert!(result
            .diagnostic_codes
            .contains_key("canonical_source_capacity_mismatch"));
        assert!(!result.passed());
    }
    #[test]
    fn invalid_id_digest_and_missing_provenance_rejected() {
        let n = sample();
        let mut missing = serde_json::to_value(n.canonical()).unwrap();
        missing["source"]
            .as_object_mut()
            .unwrap()
            .remove("provenance");
        assert!(serde_json::from_value::<crate::canonical::Canonical>(missing).is_err());
        let mut incompatible = serde_json::to_value(n.canonical()).unwrap();
        incompatible["schema_version"] = serde_json::json!("future");
        assert!(serde_json::from_value::<crate::canonical::Canonical>(incompatible).is_err());
        let mut a = n.clone();
        a.records[0].canonical_id = Identity::Resolved {
            key: "invalid".into(),
        };
        assert!(!validate(&a).passed());
        let mut a = n.clone();
        a.records[0].content_sha256 = "0".repeat(64);
        assert!(!validate(&a).passed());
        let mut a = n.clone();
        a.canonical.source.namespace.clear();
        assert!(!validate(&a).passed());
        let mut a = n.clone();
        a.canonical.events[0].nodes[0].raw = Locator::Bytes { byte_range: [0, 0] };
        assert!(!validate(&a).passed());
        let mut a = n;
        a.canonical.source.raw_utf8.push(' ');
        assert!(!validate(&a).passed());
    }
}
