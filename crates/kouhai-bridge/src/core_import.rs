//! Verified Archive to the existing Core: immutable evidence, never semantic facts.
use crate::archive::canonical_import::{verify_copied_batch, VerifiedArchive, VerifiedBatch};
use crate::canonical::{Block, Field, Identity, Locator};
use crate::core_storage::{fault, map_core, CoreRoot};
use crate::importer::{validation::Severity, TimestampUnit};
use crate::{sha256, Error, Result};
use kouhai_core::evidence::{EvidenceBatch, EvidenceJournal, EvidenceRecord};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const VERSION: &str = "kouhai.core.archive-plan.v1";
const LIMIT: usize = 256 * 1024 * 1024;
const EXTENSIONS: [&str; 4] = ["canonical.json", "manifest.json", "md", "raw"];

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoreImportReport {
    pub status: String,
    pub batches: u64,
    pub committed_batches: u64,
    pub no_op_batches: u64,
    pub conversations: u64,
    pub source_nodes: u64,
    pub structural_nodes: u64,
    pub canonical_records: u64,
    pub message_observations: u64,
    pub new_records: u64,
    pub unchanged_records: u64,
    pub conflicts: u64,
    pub quarantined_entries: u64,
    pub indexable_records: u64,
    pub non_indexable_records: u64,
    pub external_reference_only_records: u64,
    pub restoration: BTreeMap<String, u64>,
    pub warnings_by_code: BTreeMap<String, u64>,
    pub warnings_by_category: BTreeMap<String, u64>,
    pub sqlite_records: u64,
    pub sqlite_observations: u64,
    pub fts5_records: u64,
    pub semantic_memories: u64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: String,
    batch_id: String,
    source_sha: String,
    source_manifest_sha: String,
    artifacts: BTreeMap<String, String>,
    projection_sha: String,
    counts: CoreImportReport,
}
fn serialized<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error("core_serialization_failed"))
}
fn identity(value: &Identity) -> Result<String> {
    match value {
        Identity::Resolved { key } => Ok(key.clone()),
        _ => Err(Error("core_unresolved_identity")),
    }
}
fn category(code: &str) -> &'static str {
    if code.contains("attachment") {
        "external_asset_reference"
    } else if code.contains("unsupported") || code.contains("unknown_payload") {
        "unsupported_content"
    } else if code.contains("empty_entry")
        || code.contains("parent")
        || code.contains("child")
        || code.contains("graph")
        || code.contains("node")
        || code.contains("cycle")
    {
        "graph_structural"
    } else if code.contains("missing_field")
        || code.contains("null_field")
        || code.contains("timestamp")
    {
        "missing_optional_metadata"
    } else {
        "other"
    }
}
fn records(batch: &VerifiedBatch) -> Result<Vec<EvidenceRecord>> {
    let c = batch.normalized.canonical();
    let graphs: Vec<String> = c.events.iter().map(|event| {
        serialized(&json!({
            "kind":event.kind,"occurrence_key":event.occurrence_key,"external_id":event.external_id,
            "identity":event.identity,"title":event.title,"create_time":event.create_time,"update_time":event.update_time,
            "current_node":event.current_node,"active_path":event.active_path,"raw":event.raw,"unhandled":event.unhandled
        }))
    }).collect::<Result<_>>()?;
    let mut out = Vec::new();
    for record in batch.normalized.records() {
        let event = &c.events[record.event_index];
        let node = &event.nodes[record.node_index];
        let message = node
            .message
            .value()
            .ok_or(Error("core_invalid_message_projection"))?;
        let text_parts: Vec<&str> = message
            .content
            .value()
            .into_iter()
            .flatten()
            .filter_map(|b| match b {
                Block::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let joined = text_parts.join("\n");
        if joined.contains('\0') {
            return Err(Error("core_unindexable_nul_text"));
        }
        let text = (!joined.trim().is_empty()).then_some(joined);
        let has_references = message
            .content
            .value()
            .is_some_and(|v| v.iter().any(|b| matches!(b, Block::Reference { .. })))
            || message.attachments.value().is_some_and(|v| !v.is_empty());
        let unsupported = message.content_type.value().is_some_and(|kind| {
            !matches!(
                kind.as_str(),
                "text" | "multimodal_text" | "thoughts" | "reasoning_recap"
            )
        }) || matches!(message.content, Field::Unknown { .. })
            || message
                .content
                .value()
                .is_some_and(|v| v.iter().any(|b| matches!(b, Block::Unknown { .. })));
        let restoration = if unsupported {
            "unsupported"
        } else if has_references && text.is_some() {
            "partial"
        } else if has_references || message.content.value().is_none() {
            "metadata_reference_only"
        } else if text.is_some() {
            "text_preserved"
        } else {
            "fully_preserved"
        };
        let range = match message.raw {
            Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => byte_range,
        };
        let provenance = json!({
            "namespace":c.source.namespace,"source_sha":c.source.sha256,
            "provenance":c.source.provenance,"fidelity":c.source.fidelity,
            "coverage":c.source.coverage,"authenticity":c.source.authenticity,
            "locator":message.raw,
            "time_unit":match batch.normalized.timestamp_unit() { TimestampUnit::Seconds=>"seconds",TimestampUnit::Milliseconds=>"milliseconds" }
        });
        out.push(EvidenceRecord {
            canonical_id: identity(&record.canonical_id)?,
            content_sha: record.content_sha256.clone(),
            version_sha: record.version_sha256.clone(),
            conversation_id: identity(&event.identity)?,
            source_conversation_id: event
                .external_id
                .value()
                .ok_or(Error("core_invalid_conversation_identity"))?
                .clone(),
            source_node_id: node.mapping_key.clone(),
            source_message_id: message.external_id.value().cloned(),
            event_index: record.event_index as u64,
            node_index: record.node_index as u64,
            source_start: range[0] as u64,
            source_end: range[1] as u64,
            role: serialized(&message.role)?.trim_matches('"').into(),
            content_type: serialized(&message.content_type)?,
            index_status: if text.is_some() { "indexed" } else { "no_text" }.into(),
            text,
            canonical_json: serialized(node)?,
            provenance_json: serialized(&provenance)?,
            graph_json: graphs[record.event_index].clone(),
            restoration_status: restoration.into(),
        });
    }
    Ok(out)
}
fn projection_sha(records: &[EvidenceRecord]) -> Result<String> {
    let rows: Vec<_> = records.iter().map(|r| json!({
        "canonical_id":r.canonical_id,"content_sha":r.content_sha,"version_sha":r.version_sha,"conversation_id":r.conversation_id,
        "source_conversation_id":r.source_conversation_id,"source_node_id":r.source_node_id,"source_message_id":r.source_message_id,
        "event_index":r.event_index,"node_index":r.node_index,"source_start":r.source_start,"source_end":r.source_end,
        "role":r.role,"content_type":r.content_type,"text":r.text,"canonical_json":r.canonical_json,"provenance_json":r.provenance_json,
        "graph_json":r.graph_json,"restoration_status":r.restoration_status,"index_status":r.index_status
    })).collect();
    Ok(sha256(serialized(&rows)?.as_bytes()))
}
fn make_plan(batch: &VerifiedBatch, records: &[EvidenceRecord]) -> Result<Plan> {
    let summary = batch.normalized.summary();
    let mut counts = CoreImportReport {
        batches: 1,
        conversations: summary.conversations as u64,
        source_nodes: summary.nodes as u64,
        structural_nodes: (summary.nodes - summary.messages) as u64,
        canonical_records: records.len() as u64,
        message_observations: records.len() as u64,
        quarantined_entries: batch.quarantined_entries as u64,
        ..Default::default()
    };
    for (r, source_record) in records.iter().zip(batch.normalized.records()) {
        if r.text.is_some() {
            counts.indexable_records += 1;
        } else {
            counts.non_indexable_records += 1;
        }
        *counts
            .restoration
            .entry(r.restoration_status.clone())
            .or_default() += 1;
        let message = batch.normalized.canonical().events[source_record.event_index].nodes
            [source_record.node_index]
            .message
            .value()
            .ok_or(Error("core_invalid_message_projection"))?;
        let actual_references = message
            .content
            .value()
            .is_some_and(|v| v.iter().any(|b| matches!(b, Block::Reference { .. })))
            || message.attachments.value().is_some_and(|v| !v.is_empty());
        if actual_references && r.text.is_none() {
            counts.external_reference_only_records += 1;
        }
    }
    for d in &batch.validation.diagnostics {
        if d.severity == Severity::Warning {
            *counts.warnings_by_code.entry(d.code.clone()).or_default() += 1;
            *counts
                .warnings_by_category
                .entry(category(&d.code).into())
                .or_default() += 1;
        }
    }
    Ok(Plan {
        version: VERSION.into(),
        batch_id: batch.batch_id.clone(),
        source_sha: batch.normalized.canonical().source.sha256.clone(),
        source_manifest_sha: sha256(&batch.artifacts["manifest.json"]),
        artifacts: batch
            .artifacts
            .iter()
            .map(|(k, v)| (k.clone(), sha256(v)))
            .collect(),
        projection_sha: projection_sha(records)?,
        counts,
    })
}
fn descriptor(plan: &Plan) -> EvidenceBatch {
    EvidenceBatch {
        batch_id: plan.batch_id.clone(),
        source_sha: plan.source_sha.clone(),
        manifest_sha: plan.source_manifest_sha.clone(),
        archive_relpath: format!("archive/{}", plan.batch_id),
    }
}
fn parse_plan(journal: &EvidenceJournal) -> Result<Plan> {
    if sha256(journal.plan_json.as_bytes()) != journal.plan_sha {
        return Err(Error("core_invalid_journal_digest"));
    }
    let plan: Plan =
        serde_json::from_str(&journal.plan_json).map_err(|_| Error("core_invalid_journal"))?;
    if plan.version != VERSION
        || plan.batch_id.len() != 64
        || !plan
            .batch_id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || descriptor(&plan) != journal.batch
        || serialized(&plan)? != journal.plan_json
        || plan
            .artifacts
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            != EXTENSIONS
    {
        return Err(Error("core_incompatible_journal"));
    }
    Ok(plan)
}
fn read_artifacts(core: &CoreRoot, plan: &Plan, staged: bool) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    for ext in EXTENSIONS {
        let name = format!("{}.{}", plan.batch_id, ext);
        let temp = format!("{name}.tmp");
        let final_exists = core.archive.exists(&name)?;
        let temp_exists = core.archive.exists(&temp)?;
        if final_exists && temp_exists {
            return Err(Error("core_ambiguous_archive_publication"));
        }
        let chosen = if final_exists {
            name
        } else if staged && temp_exists {
            temp
        } else {
            return Err(Error("core_archive_file_missing"));
        };
        let bytes = core.archive.read(&chosen, LIMIT)?;
        if sha256(&bytes) != plan.artifacts[ext] {
            return Err(Error("core_archive_digest_mismatch"));
        }
        out.insert(ext.into(), bytes);
    }
    let name = format!("{}.json", plan.batch_id);
    let temp = format!("{name}.tmp");
    let final_exists = core.manifests.exists(&name)?;
    let temp_exists = core.manifests.exists(&temp)?;
    if final_exists && temp_exists {
        return Err(Error("core_ambiguous_manifest_publication"));
    }
    let chosen = if final_exists {
        name
    } else if staged && temp_exists {
        temp
    } else {
        return Err(Error("core_manifest_missing"));
    };
    if core.manifests.read(&chosen, LIMIT)? != serialized(plan)?.as_bytes() {
        return Err(Error("core_manifest_digest_mismatch"));
    }
    Ok(out)
}
fn verify_plan(core: &CoreRoot, plan: &Plan, staged: bool) -> Result<Vec<EvidenceRecord>> {
    let batch = verify_copied_batch(&plan.batch_id, read_artifacts(core, plan, staged)?)?;
    let records = records(&batch)?;
    if make_plan(&batch, &records)? != *plan {
        return Err(Error("core_projection_digest_mismatch"));
    }
    Ok(records)
}
/// Retrieval verifies committed publication and exact artifact digests without importing.
pub(crate) fn retrieval_batch(
    core: &CoreRoot,
    batch_id: &str,
) -> Result<(crate::canonical::Canonical, usize)> {
    let journal = map_core(core.store.evidence_batch(batch_id))?.ok_or(Error("missing_source"))?;
    if journal.state != "committed" || !journal.finalized {
        return Err(Error("core_recovery_required"));
    }
    let plan = parse_plan(&journal)?;
    let artifacts = read_artifacts(core, &plan, false)?;
    let bytes = &artifacts["canonical.json"];
    let canonical: crate::canonical::Canonical =
        serde_json::from_slice(bytes).map_err(|_| Error("corrupted_archive"))?;
    if canonical.source.sha256 != plan.source_sha
        || sha256(canonical.source.raw_utf8.as_bytes()) != plan.source_sha
        || canonical.source.raw_utf8.as_bytes() != artifacts["raw"]
        || canonical.source.byte_length != canonical.source.raw_utf8.len()
    {
        return Err(Error("corrupted_archive"));
    }
    Ok((canonical, bytes.len()))
}
fn add_counts(total: &mut CoreImportReport, counts: &CoreImportReport) {
    total.batches += counts.batches;
    total.conversations += counts.conversations;
    total.source_nodes += counts.source_nodes;
    total.structural_nodes += counts.structural_nodes;
    total.canonical_records += counts.canonical_records;
    total.message_observations += counts.message_observations;
    total.quarantined_entries += counts.quarantined_entries;
    total.indexable_records += counts.indexable_records;
    total.non_indexable_records += counts.non_indexable_records;
    total.external_reference_only_records += counts.external_reference_only_records;
    for (k, v) in &counts.restoration {
        *total.restoration.entry(k.clone()).or_default() += v;
    }
    for (k, v) in &counts.warnings_by_code {
        *total.warnings_by_code.entry(k.clone()).or_default() += v;
    }
    for (k, v) in &counts.warnings_by_category {
        *total.warnings_by_category.entry(k.clone()).or_default() += v;
    }
}
fn db_counts(core: &CoreRoot, report: &mut CoreImportReport) -> Result<()> {
    let check = map_core(core.store.verify())?;
    report.sqlite_records = check.evidence_records;
    report.sqlite_observations = check.evidence_observations;
    report.fts5_records = check.evidence_indexed;
    report.semantic_memories = check.memories;
    Ok(())
}
fn pending(core: &CoreRoot) -> Result<bool> {
    Ok(map_core(core.store.evidence_batches())?.iter().any(|b| {
        b.state == "staging" || b.state == "prepared" || (b.state == "committed" && !b.finalized)
    }))
}
fn finish(core: &mut CoreRoot, plan: &Plan, recovery: bool) -> Result<()> {
    let journal = map_core(core.store.evidence_batch(&plan.batch_id))?
        .ok_or(Error("core_missing_journal"))?;
    if journal.state == "committed" {
        let records = verify_plan(core, plan, false)?;
        map_core(
            core.store
                .verify_evidence_projection(&plan.batch_id, &records),
        )?;
    } else {
        if journal.state != "prepared" {
            return Err(Error("core_invalid_commit_state"));
        }
        let records = verify_plan(core, plan, true)?;
        for (i, ext) in EXTENSIONS.iter().enumerate() {
            let name = format!("{}.{}", plan.batch_id, ext);
            if !core.archive.exists(&name)? {
                core.archive.promote(&format!("{name}.tmp"), &name)?;
            }
            if i == 0 {
                fault("after_first_publish");
            }
        }
        let name = format!("{}.json", plan.batch_id);
        if !core.manifests.exists(&name)? {
            core.manifests.promote(&format!("{name}.tmp"), &name)?;
        }
        fault("after_manifest_publish");
        verify_plan(core, plan, false)?;
        map_core(core.store.commit_evidence(&plan.batch_id, &records))?;
        core.root.sync()?;
        fault("after_sqlite_commit");
    }
    if recovery {
        fault("recovery_finalization");
    }
    fault("before_finalization");
    map_core(core.store.finalize_evidence(&plan.batch_id))?;
    if recovery {
        map_core(
            core.store
                .record_evidence_attempt(&plan.batch_id, "recovered"),
        )?;
    }
    core.root.sync()
}

/// All source batches and identities are preflighted before the first Core mutation.
/// Commit authorization is explicit; dry runs hold only read-only connections.
pub fn import(source: &Path, target: &Path, commit: bool) -> Result<CoreImportReport> {
    let source = VerifiedArchive::open(source)?;
    let mut core = CoreRoot::open(target, commit)?;
    if pending(&core)? {
        return Err(Error("core_recovery_required"));
    }
    verify_open(&core)?;
    let mut report = CoreImportReport::default();
    let mut plans = BTreeMap::new();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut conflict_batches = BTreeSet::new();
    let mut conversations = BTreeSet::new();
    source.visit(|batch| {
        let records = records(&batch)?;
        let plan = make_plan(&batch, &records)?;
        if plan
            .counts
            .restoration
            .get("unsupported")
            .copied()
            .unwrap_or(0)
            > 0
            || plan
                .counts
                .warnings_by_category
                .get("unsupported_content")
                .copied()
                .unwrap_or(0)
                > 0
        {
            return Err(Error("core_unsupported_content_requires_review"));
        }
        add_counts(&mut report, &plan.counts);
        for r in &records {
            conversations.insert(r.conversation_id.clone());
            let existing = match seen.get(&r.canonical_id) {
                Some(v) => Some(v.clone()),
                None => map_core(core.store.evidence_record_digest(&r.canonical_id))?,
            };
            match existing {
                None => report.new_records += 1,
                Some(v) if v == r.content_sha => report.unchanged_records += 1,
                Some(_) => {
                    report.conflicts += 1;
                    conflict_batches.insert(plan.batch_id.clone());
                }
            }
            seen.entry(r.canonical_id.clone())
                .or_insert_with(|| r.content_sha.clone());
        }
        if let Some(old) = map_core(core.store.evidence_batch(&plan.batch_id))? {
            if old.state != "aborted" && parse_plan(&old)? != plan {
                return Err(Error("core_batch_plan_conflict"));
            }
            if old.state == "committed" {
                report.no_op_batches += 1;
            }
        }
        plans.insert(plan.batch_id.clone(), plan);
        Ok(())
    })?;
    report.canonical_records = seen.len() as u64;
    report.conversations = conversations.len() as u64;
    if report.conflicts > 0 {
        if commit {
            for batch in &conflict_batches {
                map_core(core.store.record_evidence_attempt(batch, "conflict"))?;
            }
        }
        return Err(Error("core_identity_conflict"));
    }
    if !commit {
        report.status = "dry_run".into();
        db_counts(&core, &mut report)?;
        return Ok(report);
    }
    source.visit(|batch| {
        let plan = plans
            .get(&batch.batch_id)
            .ok_or(Error("core_source_changed"))?;
        if make_plan(&batch, &records(&batch)?)? != *plan {
            return Err(Error("core_source_changed"));
        }
        if let Some(old) = map_core(core.store.evidence_batch(&plan.batch_id))? {
            if old.state == "committed" {
                map_core(core.store.record_evidence_attempt(&plan.batch_id, "no_op"))?;
                return Ok(());
            }
        }
        let bytes = serialized(plan)?;
        map_core(
            core.store
                .stage_evidence(&descriptor(plan), &bytes, &sha256(bytes.as_bytes())),
        )?;
        fault("staging_start");
        for ext in EXTENSIONS {
            core.archive.write_new(
                &format!("{}.{}.tmp", plan.batch_id, ext),
                &batch.artifacts[ext],
            )?;
        }
        core.manifests
            .write_new(&format!("{}.json.tmp", plan.batch_id), bytes.as_bytes())?;
        fault("staging_files");
        verify_plan(&core, plan, true)?;
        map_core(core.store.prepare_evidence(&plan.batch_id))?;
        fault("prepared");
        finish(&mut core, plan, false)?;
        report.committed_batches += 1;
        Ok(())
    })?;
    report.status = if report.committed_batches == 0 {
        "no_op"
    } else {
        "committed"
    }
    .into();
    db_counts(&core, &mut report)?;
    Ok(report)
}

pub(crate) fn verify_open(core: &CoreRoot) -> Result<CoreImportReport> {
    if pending(core)? {
        return Err(Error("core_recovery_required"));
    }
    let mut report = CoreImportReport {
        status: "verified".into(),
        ..Default::default()
    };
    let mut allowed_archive = BTreeSet::new();
    let mut allowed_manifests = BTreeSet::new();
    let mut identities = BTreeSet::new();
    let mut conversations = BTreeSet::new();
    for journal in map_core(core.store.evidence_batches())? {
        let plan = parse_plan(&journal)?;
        if journal.state == "aborted" {
            continue;
        }
        if journal.state != "committed" || !journal.finalized {
            return Err(Error("core_recovery_required"));
        }
        let records = verify_plan(core, &plan, false)?;
        map_core(
            core.store
                .verify_evidence_projection(&plan.batch_id, &records),
        )?;
        for r in &records {
            identities.insert(r.canonical_id.clone());
            conversations.insert(r.conversation_id.clone());
        }
        add_counts(&mut report, &plan.counts);
        for ext in EXTENSIONS {
            allowed_archive.insert(format!("{}.{}", plan.batch_id, ext));
        }
        allowed_manifests.insert(format!("{}.json", plan.batch_id));
    }
    if core.archive.names()?.into_iter().collect::<BTreeSet<_>>() != allowed_archive
        || core.manifests.names()?.into_iter().collect::<BTreeSet<_>>() != allowed_manifests
        || !core.journal.names()?.is_empty()
    {
        return Err(Error("core_unowned_evidence_file"));
    }
    report.canonical_records = identities.len() as u64;
    report.conversations = conversations.len() as u64;
    db_counts(core, &mut report)?;
    if report.sqlite_records != report.canonical_records
        || report.sqlite_observations != report.message_observations
    {
        return Err(Error("core_record_accounting_mismatch"));
    }
    Ok(report)
}
pub fn verify(target: &Path) -> Result<CoreImportReport> {
    verify_open(&CoreRoot::open(target, false)?)
}

pub fn recover(target: &Path) -> Result<CoreImportReport> {
    let mut core = CoreRoot::open(target, true)?;
    // An unchanged recovery attempt must remain a no-op. A non-hot rollback
    // journal may survive opening SQLite, so explicitly let SQLite retire it.
    if core.root.exists("memory.sqlite-journal")? {
        map_core(core.store.recover_transaction_state())?;
    }
    for journal in map_core(core.store.evidence_batches())? {
        let plan = parse_plan(&journal)?;
        match journal.state.as_str() {
            "staging" => {
                for ext in EXTENSIONS {
                    let name = format!("{}.{}", plan.batch_id, ext);
                    if core.archive.exists(&name)? {
                        return Err(Error("core_unexpected_published_file"));
                    }
                    core.archive.remove(&format!("{name}.tmp"))?;
                }
                let name = format!("{}.json", plan.batch_id);
                if core.manifests.exists(&name)? {
                    return Err(Error("core_unexpected_published_manifest"));
                }
                core.manifests.remove(&format!("{name}.tmp"))?;
                fault("recovery_abort");
                map_core(core.store.abort_evidence(&plan.batch_id))?;
            }
            "prepared" => finish(&mut core, &plan, true)?,
            "committed" if !journal.finalized => finish(&mut core, &plan, true)?,
            "committed" | "aborted" => {}
            _ => return Err(Error("core_invalid_journal_state")),
        }
    }
    let mut report = verify_open(&core)?;
    report.status = "recovered".into();
    Ok(report)
}
pub fn rebuild_index(target: &Path) -> Result<CoreImportReport> {
    let mut core = CoreRoot::open(target, true)?;
    if pending(&core)? {
        return Err(Error("core_recovery_required"));
    }
    // Validate authoritative archive/mapping before changing the derived index.
    for journal in map_core(core.store.evidence_batches())? {
        if journal.state == "committed" {
            let plan = parse_plan(&journal)?;
            let records = verify_plan(&core, &plan, false)?;
            map_core(
                core.store
                    .verify_evidence_projection(&plan.batch_id, &records),
            )?;
        }
    }
    map_core(core.store.rebuild_evidence_index())?;
    let mut report = verify_open(&core)?;
    report.status = "index_rebuilt".into();
    Ok(report)
}
