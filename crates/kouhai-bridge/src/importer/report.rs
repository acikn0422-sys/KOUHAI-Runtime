//! Versioned, body-free attempt report. Hashes and offsets still deserve private handling.
use super::validation::Validation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const REPORT_VERSION: &str = "kouhai.bridge.import-report.v2";
pub const IMPORTER_VERSION: &str = "kouhai.bridge.importer.b7.v2";
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub top_level_entries_seen: Option<usize>,
    pub quarantined_entries: Option<usize>,
    pub conversations_seen: Option<usize>,
    pub nodes_seen: Option<usize>,
    pub messages_seen: Option<usize>,
    pub canonical_records_produced: Option<usize>,
    pub new_records: Option<usize>,
    pub unchanged_records: Option<usize>,
    pub conflicts: Option<usize>,
    pub invalid_records: Option<usize>,
    pub quarantined_records: Option<usize>,
    pub committed_records: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transaction {
    pub staging_status: String,
    pub commit_status: String,
    pub recovery_status: String,
    pub files_planned: Option<usize>,
    pub files_published: usize,
    pub database_transaction_result: String,
    pub persistent_changes: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Integrity {
    pub source_sha256: Option<String>,
    pub manifest_sha256: Option<String>,
    pub output_digests: BTreeMap<String, String>,
    pub identity_schema_compatible: Option<bool>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportReport {
    pub schema_version: String,
    pub importer_version: String,
    pub canonical_schema_version: String,
    pub attempt_id: String,
    pub batch_id: Option<String>,
    pub source_format: String,
    pub execution_mode: String,
    pub execution_scope: String,
    pub source_provenance: Option<crate::canonical::Provenance>,
    pub import_config: super::super::archive::canonical_import::ImportConfig,
    pub entry_quarantine: Vec<super::validation::QuarantinedEntry>,
    pub started_at_unix_ms: u128,
    pub ended_at_unix_ms: u128,
    pub final_status: String,
    pub previously_committed_batch: bool,
    pub recovery_batches: Vec<String>,
    pub counts: Counts,
    pub validation: Validation,
    pub transaction: Transaction,
    pub integrity: Integrity,
}
pub fn now() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
impl ImportReport {
    pub fn new(mode: &str) -> Self {
        Self {
            schema_version: REPORT_VERSION.into(),
            importer_version: IMPORTER_VERSION.into(),
            canonical_schema_version: "kouhai.canonical.v1".into(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            batch_id: None,
            source_format: "chatgpt_mapping_json".into(),
            execution_mode: mode.into(),
            execution_scope: "read_only".into(),
            source_provenance: None,
            import_config: Default::default(),
            entry_quarantine: vec![],
            started_at_unix_ms: now(),
            ended_at_unix_ms: now(),
            final_status: "running".into(),
            previously_committed_batch: false,
            recovery_batches: vec![],
            counts: Counts::default(),
            validation: Validation::default(),
            transaction: Transaction {
                staging_status: "not_requested".into(),
                commit_status: "not_requested".into(),
                recovery_status: "not_required".into(),
                files_planned: None,
                files_published: 0,
                database_transaction_result: "not_started".into(),
                persistent_changes: false,
            },
            integrity: Integrity {
                source_sha256: None,
                manifest_sha256: None,
                output_digests: BTreeMap::new(),
                identity_schema_compatible: None,
            },
        }
    }
    pub fn finish(&mut self, status: &str) {
        self.final_status = status.into();
        self.ended_at_unix_ms = now();
    }
    pub fn summary(&self) -> String {
        format!("KOUHAI Import Report\nMode: {}\nStatus: {}\nConversations: {:?}\nMessages: {:?}\nNew: {:?}\nUnchanged: {:?}\nConflicts: {:?}\nValidation: {}\nCommit: {}\nRecovery: {}\nPersistent changes: {}\n",self.execution_mode,self.final_status,self.counts.conversations_seen,self.counts.messages_seen,self.counts.new_records,self.counts.unchanged_records,self.counts.conflicts,if self.validation.passed(){"PASS"}else{"REJECT"},self.transaction.commit_status,self.transaction.recovery_status,self.transaction.persistent_changes)
    }
}
