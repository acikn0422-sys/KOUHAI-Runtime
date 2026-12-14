//! Local synthetic review only. Receipts are explicit trusted-operator assertions, not proof of human identity.
use super::{fault, fingerprint, hash, id, json, sql, Archive, Deny, Tombstone, LEDGER_LIMIT};
use crate::{sha256, Block, Error, Result, Role};
use kouhai_core::{
    Candidate, Evidence, MemoryId, SearchScope, Sensitivity as CoreSensitivity, SourceRef, Store,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{SystemTime, UNIX_EPOCH},
};
const REVIEW_SQL: &str = include_str!("review_schema.sql");
const MAX_CANDIDATES: i64 = 1024;
fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error("invalid_system_clock"))
        .and_then(|v| i64::try_from(v.as_secs()).map_err(|_| Error("invalid_system_clock")))
}
fn core<T>(v: kouhai_core::Result<T>) -> Result<T> {
    v.map_err(|_| Error("synthetic_memory_core_failed"))
}
fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.contains('\0')
}
fn candidate_id(s: &str) -> bool {
    s.strip_prefix("cand_")
        .is_some_and(|v| uuid::Uuid::parse_str(v).is_ok())
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Reality,
    Persona,
    Interaction,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    Public,
    Personal,
    Private,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BaseEvidence {
    Observed,
    Inferred,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceSelection {
    pub raw_sha: String,
    pub message_pointer: String,
    pub version_id: String,
    pub text_block: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub exact_quote: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateProposal {
    pub schema: String,
    pub example_only: bool,
    pub claim: String,
    pub domain: Domain,
    pub subject: String,
    pub predicate: String,
    pub scope: String,
    pub value: String,
    pub evidence: BaseEvidence,
    pub sensitivity: Sensitivity,
    #[serde(deserialize_with = "crate::nullable")]
    pub valid_until: Option<i64>,
    pub source: SourceSelection,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub schema: String,
    pub example_only: bool,
    pub actor: String,
    pub candidate_id: String,
    pub expected_revision: i64,
    pub review_token: String,
    pub bundle_sha: String,
    pub exact_claim: String,
    pub decision: String,
    pub revoke_conflicting_ids: Vec<String>,
    pub grant_store: bool,
    pub grant_local_recall: bool,
    pub grant_model_load: bool,
    pub grant_export: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedCandidate {
    pub candidate_id: String,
    pub expected_revision: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecallRequest {
    pub schema: String,
    pub example_only: bool,
    pub query: String,
    pub selected: Vec<SelectedCandidate>,
    pub limit: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct CandidateSummary {
    pub candidate_id: String,
    pub revision: i64,
    pub state: String,
    pub consent: String,
    pub context_mode: String,
    pub claim_sha: String,
    pub slot_sha: String,
    pub raw_sha: String,
    pub domain: Domain,
    pub sensitivity: Sensitivity,
    pub confirmation_id: Option<String>,
    pub synthetic_only: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct SourceReview {
    pub source_id: String,
    pub raw_sha: String,
    pub message_pointer: String,
    pub message_id: String,
    pub version_id: String,
    pub role: Role,
    pub timestamp: crate::TimeReport,
    pub container: &'static str,
    pub json_byte_range: [usize; 2],
    pub coverage: &'static str,
    pub upstream_authenticated: bool,
    pub text_block: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub quote_sha: String,
    pub exact_quote: String,
    pub context_before: String,
    pub context_before_truncated: bool,
    pub context_after_truncated: bool,
    pub full_text_sha: String,
    pub text_bytes: usize,
    pub context_after: String,
    pub issues: Vec<&'static str>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ReviewedClaim {
    pub summary: CandidateSummary,
    pub proposal: CandidateProposal,
    pub source: SourceReview,
}
#[derive(Debug, Clone, Serialize)]
pub struct ReviewBundle {
    pub selected: ReviewedClaim,
    pub peers: Vec<ReviewedClaim>,
    pub conflicting_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ReviewTicket {
    pub schema: &'static str,
    pub example_only: bool,
    pub review_token: String,
    pub bundle_sha: String,
    pub expires_at: i64,
    pub bundle: ReviewBundle,
}
#[derive(Debug, Clone, Serialize)]
pub struct RecallHit {
    pub candidate_id: String,
    pub revision: i64,
    pub claim: String,
    pub domain: Domain,
    pub sensitivity: Sensitivity,
    pub source_id: String,
    pub locator: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct RecallResult {
    pub schema: &'static str,
    pub synthetic_only: bool,
    pub model_load_granted: bool,
    pub export_granted: bool,
    pub hits: Vec<RecallHit>,
}
#[derive(Clone)]
struct Row {
    id: String,
    pkey: String,
    slot: String,
    p: CandidateProposal,
    state: String,
    revision: i64,
    consent: String,
    mode: String,
    confirmation: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    schema: String,
    candidate_id: String,
    base_revision: i64,
    bundle_sha: String,
    resolved_candidate_ids: Vec<String>,
    claim_sha: String,
    scope_sha: String,
    raw_sha: String,
    version_id: String,
    quote_sha: String,
    actor: String,
    example_only: bool,
    grant_store: bool,
    grant_local_recall: bool,
    grant_model_load: bool,
    grant_export: bool,
    confirmed_at: i64,
}
fn scope_sha(p: &CandidateProposal) -> String {
    fingerprint(&(
        &p.domain,
        &p.subject,
        &p.predicate,
        &p.scope,
        &p.value,
        &p.sensitivity,
        p.valid_until,
    ))
}
fn slot(p: &CandidateProposal) -> String {
    fingerprint(&(&p.domain, &p.subject, &p.predicate, &p.scope))
}
fn summary(c: &Row) -> CandidateSummary {
    CandidateSummary {
        candidate_id: c.id.clone(),
        revision: c.revision,
        state: c.state.clone(),
        consent: c.consent.clone(),
        context_mode: c.mode.clone(),
        claim_sha: sha256(c.p.claim.as_bytes()),
        slot_sha: c.slot.clone(),
        raw_sha: c.p.source.raw_sha.clone(),
        domain: c.p.domain.clone(),
        sensitivity: c.p.sensitivity.clone(),
        confirmation_id: c.confirmation.clone(),
        synthetic_only: true,
    }
}
fn event(conn: &Connection, cid: &str, op: &str, revision: i64) -> Result<()> {
    sql(conn.execute(
        "INSERT INTO review_events(id,candidate_id,operation,revision) VALUES(?1,?2,?3,?4)",
        params![id("rev_evt"), cid, op, revision],
    ))?;
    Ok(())
}
fn load(conn: &Connection, cid: &str) -> Result<Row> {
    let data=sql(conn.query_row("SELECT id,pkey,slot_sha,proposal,state,revision,consent,context_mode,confirmation_id FROM review_candidates WHERE id=?1",[cid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,Option<String>>(8)?))).optional())?.ok_or(Error("candidate_not_found"))?;
    let p: CandidateProposal =
        serde_json::from_str(&data.3).map_err(|_| Error("invalid_candidate_record"))?;
    validate_proposal(&p)?;
    if fingerprint(&p) != data.1 || slot(&p) != data.2 {
        return Err(Error("candidate_integrity_failed"));
    }
    Ok(Row {
        id: data.0,
        pkey: data.1,
        slot: data.2,
        p,
        state: data.4,
        revision: data.5,
        consent: data.6,
        mode: data.7,
        confirmation: data.8,
    })
}
fn peers(conn: &Connection, c: &Row) -> Result<Vec<Row>> {
    let mut s=sql(conn.prepare("SELECT id FROM review_candidates WHERE slot_sha=?1 AND id!=?2 AND state!='revoked' ORDER BY id"))?;
    let ids: Vec<String> = sql(sql(s.query_map(params![c.slot, c.id], |r| r.get(0)))?.collect())?;
    if ids.len() > 15 {
        return Err(Error("candidate_slot_limit"));
    }
    ids.iter().map(|id| load(conn, id)).collect()
}
fn validate_proposal(p: &CandidateProposal) -> Result<()> {
    if p.schema != "kouhai.bridge.candidate.v1" || !p.example_only {
        return Err(Error("candidate_synthetic_only"));
    }
    if !text(&p.claim, 2048)
        || !text(&p.value, 2048)
        || ![&p.subject, &p.predicate, &p.scope]
            .into_iter()
            .all(|s| slug(s))
        || !hash(&p.source.raw_sha)
        || !p.source.message_pointer.starts_with("/conversations/")
        || !p.source.version_id.starts_with("ver_")
        || !text(&p.source.exact_quote, 4096)
        || p.source.end_byte <= p.source.start_byte
        || p.valid_until.is_some_and(|t| t <= 0)
    {
        return Err(Error("invalid_candidate_proposal"));
    }
    Ok(())
}
pub(super) fn migrate(conn: &mut Connection, version: i64) -> Result<()> {
    if version == 1 {
        let tx = sql(conn.transaction())?;
        sql(tx.execute_batch(REVIEW_SQL))?;
        sql(tx.execute(
            "INSERT INTO metadata VALUES('review_schema_sha',?1)",
            [sha256(REVIEW_SQL.as_bytes())],
        ))?;
        sql(tx.execute_batch("PRAGMA user_version=2;"))?;
        fault("review_before_migration_commit");
        sql(tx.commit())?;
    }
    let stored: String = sql(conn.query_row(
        "SELECT value FROM metadata WHERE key='review_schema_sha'",
        [],
        |r| r.get(0),
    ))?;
    if stored != sha256(REVIEW_SQL.as_bytes()) {
        return Err(Error("review_schema_checksum_mismatch"));
    }
    Ok(())
}
pub(super) fn apply_denials(conn: &Connection, d: &Deny) -> Result<()> {
    let tx = sql(conn.unchecked_transaction())?;
    for (column, keys) in [("id", &d.candidate_ids), ("pkey", &d.proposal_keys)] {
        let query = if column == "id" {
            "SELECT id,revision FROM review_candidates WHERE id=?1 AND state!='revoked'"
        } else {
            "SELECT id,revision FROM review_candidates WHERE pkey=?1 AND state!='revoked'"
        };
        for key in keys {
            let row: Option<(String, i64)> = sql(tx
                .query_row(query, [key], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional())?;
            if let Some((cid, rev)) = row {
                sql(tx.execute("UPDATE review_candidates SET state='revoked',consent='withdrawn',context_mode='never',revision=revision+1 WHERE id=?1",[&cid]))?;
                event(&tx, &cid, "revoked", rev + 1)?;
            }
        }
    }
    sql(tx.commit())?;
    let count: i64 =
        sql(conn.query_row("SELECT count(*) FROM review_candidates", [], |r| r.get(0)))?;
    if count > MAX_CANDIDATES {
        return Err(Error("candidate_capacity_exceeded"));
    }
    Ok(())
}

impl Archive {
    fn source_review(&self, p: &CandidateProposal) -> Result<SourceReview> {
        let s = self
            .snapshots()?
            .into_iter()
            .find(|s| s.raw_sha == p.source.raw_sha && s.state == "committed")
            .ok_or(Error("candidate_source_unavailable"))?;
        let bytes = self.raw(&s)?.ok_or(Error("candidate_source_unavailable"))?;
        let (parsed, report) = super::synthetic(&bytes)?;
        let row = report
            .messages
            .iter()
            .find(|m| m.locator.json_pointer == p.source.message_pointer)
            .ok_or(Error("candidate_message_unavailable"))?;
        let json_value =
            serde_json::to_value(&parsed.envelope).map_err(|_| Error("serialization_failed"))?;
        let m: crate::Message = serde_json::from_value(
            json_value
                .pointer(&p.source.message_pointer)
                .ok_or(Error("candidate_message_unavailable"))?
                .clone(),
        )
        .map_err(|_| Error("candidate_message_unavailable"))?;
        if !matches!(m.role, Role::User | Role::Assistant)
            || (p.domain == Domain::Reality && m.role != Role::User)
        {
            return Err(Error("candidate_source_role_not_allowed"));
        }
        if m.content
            .iter()
            .any(|b| matches!(b,Block::Text{text} if text.contains("::chatgpt-content-reference")))
        {
            return Err(Error("candidate_unresolved_reference"));
        }
        let Some(Block::Text { text }) = m.content.get(p.source.text_block) else {
            return Err(Error("candidate_source_not_text"));
        };
        let quote = text
            .get(p.source.start_byte..p.source.end_byte)
            .ok_or(Error("candidate_invalid_utf8_range"))?;
        if quote != p.source.exact_quote {
            return Err(Error("candidate_quote_mismatch"));
        }
        let (mid, version): (String, String) = sql(self.conn.query_row(
            "SELECT message_id,version_id FROM message_refs WHERE raw_sha=?1 AND pointer=?2",
            params![p.source.raw_sha, p.source.message_pointer],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ))?;
        if version != p.source.version_id {
            return Err(Error("candidate_source_version_mismatch"));
        }
        let before = text[..p.source.start_byte]
            .chars()
            .rev()
            .take(120)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let after = text[p.source.end_byte..].chars().take(120).collect();
        Ok(SourceReview {
            source_id: s.source_id,
            raw_sha: s.raw_sha,
            message_pointer: p.source.message_pointer.clone(),
            message_id: mid,
            version_id: version,
            role: m.role,
            timestamp: row.timestamp.clone(),
            container: row.locator.container,
            json_byte_range: row.locator.json_byte_range,
            coverage: "synthetic",
            upstream_authenticated: false,
            text_block: p.source.text_block,
            start_byte: p.source.start_byte,
            end_byte: p.source.end_byte,
            quote_sha: sha256(quote.as_bytes()),
            exact_quote: quote.into(),
            context_before: before,
            context_before_truncated: text[..p.source.start_byte].chars().count() > 120,
            context_after_truncated: text[p.source.end_byte..].chars().count() > 120,
            full_text_sha: sha256(text.as_bytes()),
            text_bytes: text.len(),
            context_after: after,
            issues: row.issues.clone(),
        })
    }
    fn bundle(&self, c: &Row) -> Result<ReviewBundle> {
        let rows = peers(&self.conn, c)?;
        let conflicting_ids = rows
            .iter()
            .filter(|p| p.p.value != c.p.value)
            .map(|p| p.id.clone())
            .collect();
        let selected = ReviewedClaim {
            summary: summary(c),
            proposal: c.p.clone(),
            source: self.source_review(&c.p)?,
        };
        let peers = rows
            .iter()
            .map(|p| {
                Ok(ReviewedClaim {
                    summary: summary(p),
                    proposal: p.p.clone(),
                    source: self.source_review(&p.p)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ReviewBundle {
            selected,
            peers,
            conflicting_ids,
        })
    }
    pub fn propose_candidate(&mut self, p: CandidateProposal) -> Result<CandidateSummary> {
        validate_proposal(&p)?;
        self.recover()?;
        self.source_review(&p)?;
        let key = fingerprint(&p);
        let slot = slot(&p);
        let deny = self.deny()?.0;
        if deny.proposal_keys.contains(&key) {
            return Err(Error("candidate_revoked"));
        }
        if let Some(cid) = sql(self
            .conn
            .query_row(
                "SELECT id FROM review_candidates WHERE pkey=?1",
                [&key],
                |r| r.get::<_, String>(0),
            )
            .optional())?
        {
            return Ok(summary(&load(&self.conn, &cid)?));
        }
        let count: i64 =
            sql(self
                .conn
                .query_row("SELECT count(*) FROM review_candidates", [], |r| r.get(0)))?;
        let size: i64 = sql(self.conn.query_row(
            "SELECT count(*) FROM review_candidates WHERE slot_sha=?1 AND state!='revoked'",
            [&slot],
            |r| r.get(0),
        ))?;
        if count >= MAX_CANDIDATES || size >= 16 {
            return Err(Error("candidate_capacity_exceeded"));
        }
        let cid = id("cand");
        let tx = sql(self.conn.transaction())?;
        sql(tx.execute("INSERT INTO review_candidates(id,pkey,slot_sha,proposal,raw_sha,pointer,state,revision) VALUES(?1,?2,?3,?4,?5,?6,'candidate',1)",params![cid,key,slot,String::from_utf8(json(&p)?).map_err(|_|Error("serialization_failed"))?,p.source.raw_sha,p.source.message_pointer]))?;
        event(&tx, &cid, "proposed", 1)?;
        let new = load(&tx, &cid)?;
        let group = peers(&tx, &new)?;
        if group.iter().any(|r| r.p.value != p.value) {
            let ids: Vec<_> = group
                .iter()
                .map(|r| r.id.clone())
                .chain(std::iter::once(cid.clone()))
                .collect();
            for target in ids {
                let r = load(&tx, &target)?;
                if r.state != "disputed" {
                    sql(tx.execute("UPDATE review_candidates SET state='disputed',consent='pending',context_mode='never',revision=revision+1 WHERE id=?1",[&target]))?;
                    event(&tx, &target, "disputed", r.revision + 1)?;
                }
            }
        }
        fault("review_before_propose_commit");
        sql(tx.commit())?;
        Ok(summary(&load(&self.conn, &cid)?))
    }
    pub fn list_candidates(&mut self) -> Result<Vec<CandidateSummary>> {
        self.recover()?;
        let mut st = sql(self
            .conn
            .prepare("SELECT id FROM review_candidates ORDER BY id"))?;
        let ids: Vec<String> = sql(sql(st.query_map([], |r| r.get(0)))?.collect())?;
        ids.iter()
            .map(|id| Ok(summary(&load(&self.conn, id)?)))
            .collect()
    }
    pub fn review_candidate(&mut self, cid: &str) -> Result<ReviewTicket> {
        self.recover()?;
        let c = load(&self.conn, cid)?;
        if !matches!(c.state.as_str(), "candidate" | "disputed") {
            return Err(Error("candidate_not_pending"));
        }
        let bundle = self.bundle(&c)?;
        let digest = fingerprint(&bundle);
        let token = id("review");
        let expires_at = now()? + 900;
        let tx = sql(self.conn.transaction())?;
        sql(tx.execute("DELETE FROM review_sessions WHERE candidate_id=?1", [cid]))?;
        sql(tx.execute("INSERT INTO review_sessions(token,candidate_id,revision,bundle_sha,expires_at) VALUES(?1,?2,?3,?4,?5)",params![token,cid,c.revision,digest,expires_at]))?;
        sql(tx.commit())?;
        Ok(ReviewTicket {
            schema: "kouhai.bridge.review.v1",
            example_only: true,
            review_token: token,
            bundle_sha: digest,
            expires_at,
            bundle,
        })
    }
    fn persist_review_denials(&self, rows: &[Row]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut t = Tombstone {
            schema: "kouhai.bridge.tombstone.v1".into(),
            store_id: self.store_id.clone(),
            ..Default::default()
        };
        for row in rows {
            t.candidate_ids.insert(row.id.clone());
            t.proposal_keys.insert(row.pkey.clone());
        }
        let bytes = json(&t)?;
        if bytes.len() > LEDGER_LIMIT {
            return Err(Error("tombstone_too_large"));
        }
        let h = sha256(&bytes);
        let name = format!("{h}.json");
        let temp = format!("{h}.tmp");
        if !self.tombstones.exists(&name)? {
            self.tombstones.write_new(&temp, &bytes)?;
            self.tombstones.promote(&temp, &name)?;
        }
        Ok(())
    }
    pub fn confirm_candidate(&mut self, request: Confirmation) -> Result<CandidateSummary> {
        if request.schema != "kouhai.bridge.confirmation.v1"
            || !request.example_only
            || request.actor != "synthetic_operator"
            || request.decision != "confirm_for_local_synthetic_memory"
            || !request.grant_store
            || !request.grant_local_recall
            || request.grant_model_load
            || request.grant_export
        {
            return Err(Error("explicit_confirmation_required"));
        }
        self.recover()?;
        let c = load(&self.conn, &request.candidate_id)?;
        if c.revision != request.expected_revision {
            return Err(Error("candidate_revision_conflict"));
        }
        if !matches!(c.state.as_str(), "candidate" | "disputed") {
            return Err(Error("candidate_not_pending"));
        }
        if c.p
            .valid_until
            .is_some_and(|t| now().is_ok_and(|now| t <= now))
        {
            return Err(Error("candidate_expired"));
        }
        if c.p.claim != request.exact_claim {
            return Err(Error("confirmation_claim_mismatch"));
        }
        let (revision,digest,expires,consumed):(i64,String,i64,i64)=sql(self.conn.query_row("SELECT revision,bundle_sha,expires_at,consumed FROM review_sessions WHERE token=?1 AND candidate_id=?2",params![request.review_token,c.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional())?.ok_or(Error("review_required"))?;
        if revision != c.revision
            || digest != request.bundle_sha
            || expires <= now()?
            || consumed != 0
        {
            return Err(Error("review_stale_or_consumed"));
        }
        let bundle = self.bundle(&c)?;
        if fingerprint(&bundle) != digest {
            return Err(Error("review_stale_or_consumed"));
        }
        let requested: BTreeSet<_> = request.revoke_conflicting_ids.iter().cloned().collect();
        let expected: BTreeSet<_> = bundle.conflicting_ids.iter().cloned().collect();
        if requested.len() != request.revoke_conflicting_ids.len() || requested != expected {
            return Err(Error("explicit_conflict_resolution_required"));
        }
        let losers: Vec<_> = expected
            .iter()
            .map(|id| load(&self.conn, id))
            .collect::<Result<_>>()?;
        self.persist_review_denials(&losers)?;
        fault("review_after_denial");
        let deny = self.deny()?.0;
        apply_denials(&self.conn, &deny)?;
        let decision = Decision {
            schema: "kouhai.bridge.local-decision.v1".into(),
            candidate_id: c.id.clone(),
            base_revision: c.revision,
            bundle_sha: digest,
            resolved_candidate_ids: expected.iter().cloned().collect(),
            claim_sha: sha256(c.p.claim.as_bytes()),
            scope_sha: scope_sha(&c.p),
            raw_sha: c.p.source.raw_sha.clone(),
            version_id: c.p.source.version_id.clone(),
            quote_sha: bundle.selected.source.quote_sha,
            actor: request.actor,
            example_only: true,
            grant_store: true,
            grant_local_recall: true,
            grant_model_load: false,
            grant_export: false,
            confirmed_at: now()?,
        };
        let decision_json =
            String::from_utf8(json(&decision)?).map_err(|_| Error("serialization_failed"))?;
        let confirmation = id("confirm");
        let tx = sql(self.conn.transaction())?;
        sql(tx.execute(
            "INSERT INTO review_confirmations VALUES(?1,?2,?3,?4)",
            params![
                confirmation,
                c.id,
                decision_json,
                sha256(decision_json.as_bytes())
            ],
        ))?;
        let changed=sql(tx.execute("UPDATE review_candidates SET state='active',consent='granted',context_mode='explicit',confirmation_id=?1,revision=revision+1 WHERE id=?2 AND revision=?3 AND state IN ('candidate','disputed')",params![confirmation,c.id,c.revision]))?;
        if changed != 1 {
            return Err(Error("candidate_revision_conflict"));
        }
        sql(tx.execute(
            "UPDATE review_sessions SET consumed=1 WHERE token=?1",
            [&request.review_token],
        ))?;
        event(&tx, &c.id, "confirmed", c.revision + 1)?;
        fault("review_before_confirm_commit");
        sql(tx.commit())?;
        fault("review_after_confirm_commit");
        Ok(summary(&load(&self.conn, &c.id)?))
    }
    pub fn revoke_candidate(&mut self, cid: &str, revision: i64) -> Result<CandidateSummary> {
        self.recover()?;
        let c = load(&self.conn, cid)?;
        if c.revision != revision {
            return Err(Error("candidate_revision_conflict"));
        }
        self.persist_review_denials(std::slice::from_ref(&c))?;
        fault("review_after_revoke_denial");
        self.recover()?;
        Ok(summary(&load(&self.conn, cid)?))
    }
    fn decision(&self, c: &Row, source: &SourceReview, deny: &Deny) -> Result<Vec<u8>> {
        let confirmation = c
            .confirmation
            .as_ref()
            .ok_or(Error("confirmation_missing"))?;
        let (stored, digest): (String, String) = sql(self.conn.query_row(
            "SELECT decision_json,sha256 FROM review_confirmations WHERE id=?1 AND candidate_id=?2",
            params![confirmation, c.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ))?;
        let d: Decision =
            serde_json::from_str(&stored).map_err(|_| Error("invalid_confirmation_record"))?;
        if sha256(stored.as_bytes()) != digest
            || d.schema != "kouhai.bridge.local-decision.v1"
            || d.candidate_id != c.id
            || d.base_revision != c.revision - 1
            || d.claim_sha != sha256(c.p.claim.as_bytes())
            || d.scope_sha != scope_sha(&c.p)
            || d.raw_sha != c.p.source.raw_sha
            || d.version_id != c.p.source.version_id
            || d.quote_sha != source.quote_sha
            || d.actor != "synthetic_operator"
            || !d.example_only
            || !d.grant_store
            || !d.grant_local_recall
            || d.grant_model_load
            || d.grant_export
            || d.resolved_candidate_ids
                .iter()
                .any(|id| !deny.candidate_ids.contains(id))
        {
            return Err(Error("confirmation_integrity_failed"));
        }
        Ok(stored.into_bytes())
    }
    pub fn recall_candidates(&mut self, request: RecallRequest) -> Result<RecallResult> {
        if request.schema != "kouhai.bridge.local-recall.v1"
            || !request.example_only
            || request.selected.len() > 100
            || request.limit == 0
            || request.limit > 100
            || request.query.trim().is_empty()
            || request.query.contains('\0')
            || request.query.chars().count() > 256
        {
            return Err(Error("invalid_local_recall_request"));
        }
        self.recover()?;
        let deny = self.deny()?.0;
        let mut store = core(Store::in_memory())?;
        let mut allowed = Vec::<MemoryId>::new();
        let mut mapping = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let current_time = now()?;
        for selection in request.selected {
            if !seen.insert(selection.candidate_id.clone()) {
                return Err(Error("duplicate_candidate_selection"));
            }
            let c = load(&self.conn, &selection.candidate_id)?;
            if c.revision != selection.expected_revision {
                return Err(Error("candidate_revision_conflict"));
            }
            if c.state != "active" || c.consent != "granted" || c.mode != "explicit" {
                continue;
            }
            if c.p.valid_until.is_some_and(|t| t <= current_time) {
                continue;
            }
            if peers(&self.conn, &c)?
                .iter()
                .any(|p| p.p.value != c.p.value)
            {
                return Err(Error("candidate_conflict_unresolved"));
            }
            let source = self.source_review(&c.p)?;
            let decision = self.decision(&c, &source, &deny)?;
            let raw = self
                .objects
                .read(&format!("{}.raw", source.raw_sha), crate::MAX_BYTES)?;
            let source_id = core(store.register_source(
                &format!("bridge://source/{}", source.source_id),
                &raw,
                kouhai_core::Coverage::Synthetic,
            ))?;
            let locator = format!(
                "{}:{}-{}#{};block:{};utf8:{}-{}",
                source.container,
                source.json_byte_range[0],
                source.json_byte_range[1],
                source.message_pointer,
                source.text_block,
                source.start_byte,
                source.end_byte
            );
            let source_ref = SourceRef {
                id: source_id,
                locator: locator.clone(),
            };
            let ephemeral = core(store.propose(Candidate {
                claim: &c.p.claim,
                source: &source_ref,
                evidence: match c.p.evidence {
                    BaseEvidence::Observed => Evidence::Observed,
                    BaseEvidence::Inferred => Evidence::Inferred,
                },
                sensitivity: match c.p.sensitivity {
                    Sensitivity::Public => CoreSensitivity::Public,
                    Sensitivity::Personal => CoreSensitivity::Personal,
                    Sensitivity::Private => CoreSensitivity::Private,
                },
                valid_until: c.p.valid_until,
            }))?;
            let confirmation_source = core(store.register_source(
                &format!(
                        "bridge://confirmation/{}",
                        c.confirmation
                            .as_ref()
                            .ok_or(Error("confirmation_missing"))?
                    ),
                &decision,
                kouhai_core::Coverage::Synthetic,
            ))?;
            core(store.approve(
                &ephemeral,
                1,
                &c.p.claim,
                &SourceRef {
                    id: confirmation_source,
                    locator: "explicit-local-synthetic-decision".into(),
                },
                false,
            ))?;
            mapping.insert(
                ephemeral.as_str().to_string(),
                RecallHit {
                    candidate_id: c.id,
                    revision: c.revision,
                    claim: c.p.claim,
                    domain: c.p.domain,
                    sensitivity: c.p.sensitivity,
                    source_id: source.source_id,
                    locator,
                },
            );
            allowed.push(ephemeral);
        }
        let hits = core(store.search(
            &request.query,
            SearchScope::Explicit(&allowed),
            current_time,
            request.limit,
        ))?
        .into_iter()
        .map(|h| {
            mapping
                .remove(h.id.as_str())
                .ok_or(Error("projection_mapping_failed"))
        })
        .collect::<Result<Vec<_>>>()?;
        Ok(RecallResult {
            schema: "kouhai.bridge.local-recall-result.v1",
            synthetic_only: true,
            model_load_granted: false,
            export_granted: false,
            hits,
        })
    }
}
pub(super) fn valid_candidate_id(s: &str) -> bool {
    candidate_id(s)
}

#[path = "context.rs"]
pub(super) mod context;
pub use context::{
    ContextApproval, ContextBudget, ContextCheck, ContextConfirmation, ContextGrantSummary,
    ContextRequest, ContextTicket,
};
