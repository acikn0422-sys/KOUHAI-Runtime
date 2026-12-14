//! In-memory baseline only. Conflict never replaces the first observed version.
use super::Normalized;
use crate::canonical::Identity;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    New,
    Unchanged,
    Conflict,
    InvalidIdentity,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Decision {
    /// Index into Normalized.records; no text, source IDs, paths or locators in this result.
    pub record_index: usize,
    pub status: Status,
    /// Exact raw version differs, even if semantic content is unchanged.
    pub raw_version_changed: bool,
}
#[derive(Default)]
pub struct Reconciler {
    seen: BTreeMap<String, (String, String)>,
}
impl Reconciler {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn reconcile(&mut self, normalized: &Normalized) -> Vec<Decision> {
        normalized
            .records
            .iter()
            .enumerate()
            .map(|(record_index, r)| {
                let mut raw_version_changed = false;
                let status = match &r.canonical_id {
                    Identity::Unresolved => Status::InvalidIdentity,
                    Identity::Resolved { key } => match self.seen.get(key) {
                        None => {
                            self.seen.insert(
                                key.clone(),
                                (r.content_sha256.clone(), r.version_sha256.clone()),
                            );
                            Status::New
                        }
                        Some((content, raw)) => {
                            raw_version_changed = raw != &r.version_sha256;
                            if content == &r.content_sha256 {
                                Status::Unchanged
                            } else {
                                Status::Conflict
                            }
                        }
                    },
                };
                Decision {
                    record_index,
                    status,
                    raw_version_changed,
                }
            })
            .collect()
    }
    pub fn identity_count(&self) -> usize {
        self.seen.len()
    }
}
