#![cfg(unix)]
use kouhai_bridge::{
    archive::{
        Archive, BaseEvidence, CandidateProposal, Confirmation, Domain, RecallRequest,
        ReviewTicket, SelectedCandidate, Sensitivity, SourceSelection,
    },
    parse, preflight,
};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
fn story() -> Vec<u8> {
    include_bytes!("../../../examples/bridge/review-story.json").to_vec()
}
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "kouhai-mb003-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
    fn root(&self) -> PathBuf {
        self.0.join("store")
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, bytes).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
        p
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn setup() -> (Temp, Archive) {
    let t = Temp::new();
    let mut a = Archive::init(&t.root()).unwrap();
    a.ingest(&story()).unwrap();
    (t, a)
}
fn proposal(a: &mut Archive, index: usize) -> CandidateProposal {
    let status = a.status().unwrap();
    let pointer = format!("/conversations/0/messages/{index}");
    let m = status
        .mappings
        .iter()
        .find(|m| m.pointer == pointer)
        .unwrap();
    let v: Value = serde_json::from_slice(&story()).unwrap();
    let text = v["conversations"][0]["messages"][index]["content"][0]["text"]
        .as_str()
        .unwrap();
    let quote = text.split('\n').next().unwrap();
    CandidateProposal {
        schema: "kouhai.bridge.candidate.v1".into(),
        example_only: true,
        claim: if index == 0 {
            "虚构图书馆今天开放。"
        } else {
            "虚构图书馆今天闭馆。"
        }
        .into(),
        domain: Domain::Reality,
        subject: "fictional-library".into(),
        predicate: "opening-state".into(),
        scope: "fixture-day".into(),
        value: if index == 0 { "open" } else { "closed" }.into(),
        evidence: BaseEvidence::Observed,
        sensitivity: Sensitivity::Personal,
        valid_until: None,
        source: SourceSelection {
            raw_sha: m.raw_sha.clone(),
            message_pointer: pointer,
            version_id: m.version_id.clone(),
            text_block: 0,
            start_byte: 0,
            end_byte: quote.len(),
            exact_quote: quote.into(),
        },
    }
}
fn confirmation(ticket: &ReviewTicket) -> Confirmation {
    Confirmation {
        schema: "kouhai.bridge.confirmation.v1".into(),
        example_only: true,
        actor: "synthetic_operator".into(),
        candidate_id: ticket.bundle.selected.summary.candidate_id.clone(),
        expected_revision: ticket.bundle.selected.summary.revision,
        review_token: ticket.review_token.clone(),
        bundle_sha: ticket.bundle_sha.clone(),
        exact_claim: ticket.bundle.selected.proposal.claim.clone(),
        decision: "confirm_for_local_synthetic_memory".into(),
        revoke_conflicting_ids: ticket.bundle.conflicting_ids.clone(),
        grant_store: true,
        grant_local_recall: true,
        grant_model_load: false,
        grant_export: false,
    }
}
fn recall(
    a: &mut Archive,
    id: &str,
    revision: i64,
) -> kouhai_bridge::Result<kouhai_bridge::archive::RecallResult> {
    a.recall_candidates(RecallRequest {
        schema: "kouhai.bridge.local-recall.v1".into(),
        example_only: true,
        query: "图书馆".into(),
        selected: vec![SelectedCandidate {
            candidate_id: id.into(),
            expected_revision: revision,
        }],
        limit: 10,
    })
}
fn activate(a: &mut Archive, p: CandidateProposal) -> kouhai_bridge::archive::CandidateSummary {
    let c = a.propose_candidate(p).unwrap();
    let ticket = a.review_candidate(&c.candidate_id).unwrap();
    a.confirm_candidate(confirmation(&ticket)).unwrap()
}
fn invoke(args: &[&std::ffi::OsStr], point: Option<&str>) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"));
    c.args(args).env_remove("KOUHAI_BRIDGE_FAILPOINT");
    if let Some(p) = point {
        c.env("KOUHAI_BRIDGE_FAILPOINT", p);
    }
    c.output().unwrap()
}

#[test]
fn pending_is_never_recalled_and_repeated_proposal_is_idempotent() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = a.propose_candidate(p.clone()).unwrap();
    assert_eq!(c.state, "candidate");
    assert_eq!(c.consent, "pending");
    assert_eq!(c.context_mode, "never");
    assert!(recall(&mut a, &c.candidate_id, c.revision)
        .unwrap()
        .hits
        .is_empty());
    assert_eq!(a.propose_candidate(p).unwrap().candidate_id, c.candidate_id);
    assert_eq!(a.list_candidates().unwrap().len(), 1);
}
#[test]
fn review_reconstructs_exact_quote_role_and_source_version() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = a.propose_candidate(p.clone()).unwrap();
    let r = a.review_candidate(&c.candidate_id).unwrap();
    assert_eq!(r.bundle.selected.source.exact_quote, p.source.exact_quote);
    assert_eq!(r.bundle.selected.source.role, kouhai_bridge::Role::User);
    assert_eq!(r.bundle.selected.source.version_id, p.source.version_id);
    assert!(r.bundle.selected.source.context_after.contains("自动批准"));
    assert!(!r.bundle.selected.source.upstream_authenticated);
}
#[test]
fn exact_confirmation_activates_only_local_explicit_recall() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let active = activate(&mut a, p);
    assert_eq!(active.state, "active");
    assert_eq!(active.context_mode, "explicit");
    let result = recall(&mut a, &active.candidate_id, active.revision).unwrap();
    assert_eq!(result.hits.len(), 1);
    assert!(!result.model_load_granted && !result.export_granted);
    assert_eq!(result.hits[0].candidate_id, active.candidate_id);
}
#[test]
fn no_confirmation_or_grants_can_be_inferred_from_source_text() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = a.propose_candidate(p).unwrap();
    let ticket = a.review_candidate(&c.candidate_id).unwrap();
    for field in [
        "claim", "decision", "actor", "store", "recall", "model", "export",
    ] {
        let mut receipt = confirmation(&ticket);
        match field {
            "claim" => receipt.exact_claim.push('!'),
            "decision" => receipt.decision = "yes".into(),
            "actor" => receipt.actor = "assistant".into(),
            "store" => receipt.grant_store = false,
            "recall" => receipt.grant_local_recall = false,
            "model" => receipt.grant_model_load = true,
            "export" => receipt.grant_export = true,
            _ => unreachable!(),
        };
        assert!(a.confirm_candidate(receipt).is_err(), "{field}");
    }
    assert!(recall(&mut a, &c.candidate_id, c.revision)
        .unwrap()
        .hits
        .is_empty());
}
#[test]
fn missing_review_unknown_token_wrong_revision_and_replay_are_rejected() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = a.propose_candidate(p).unwrap();
    let ticket = a.review_candidate(&c.candidate_id).unwrap();
    let mut receipt = confirmation(&ticket);
    receipt.review_token = "review_nonexistent".into();
    assert_eq!(
        a.confirm_candidate(receipt).unwrap_err().0,
        "review_required"
    );
    let mut receipt = confirmation(&ticket);
    receipt.expected_revision += 1;
    assert_eq!(
        a.confirm_candidate(receipt).unwrap_err().0,
        "candidate_revision_conflict"
    );
    let receipt = confirmation(&ticket);
    a.confirm_candidate(receipt.clone()).unwrap();
    assert!(a.confirm_candidate(receipt).is_err());
}
#[test]
fn new_review_invalidates_older_ticket_and_expired_sessions_fail() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = a.propose_candidate(p).unwrap();
    let old = a.review_candidate(&c.candidate_id).unwrap();
    let new = a.review_candidate(&c.candidate_id).unwrap();
    assert!(a.confirm_candidate(confirmation(&old)).is_err());
    let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
    conn.execute("UPDATE review_sessions SET expires_at=0", [])
        .unwrap();
    drop(conn);
    assert_eq!(
        a.confirm_candidate(confirmation(&new)).unwrap_err().0,
        "review_stale_or_consumed"
    );
}
#[test]
fn bad_quote_utf8_range_version_pointer_and_attachment_selection_are_rejected() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    for field in ["quote", "range", "version", "pointer", "block"] {
        let mut q = p.clone();
        match field {
            "quote" => q.source.exact_quote.push('x'),
            "range" => q.source.start_byte = 1,
            "version" => q.source.version_id = "ver_nonexistent".into(),
            "pointer" => q.source.message_pointer = "/conversations/0/messages/99".into(),
            "block" => q.source.text_block = 99,
            _ => unreachable!(),
        };
        assert!(a.propose_candidate(q).is_err(), "{field}");
    }
    assert!(a.list_candidates().unwrap().is_empty());
}
#[test]
fn assistant_summary_cannot_be_promoted_to_reality_source() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 2);
    assert_eq!(
        a.propose_candidate(p.clone()).unwrap_err().0,
        "candidate_source_role_not_allowed"
    );
    let mut p = p;
    p.domain = Domain::Interaction;
    p.claim = "虚构助手曾说过一段总结。".into();
    assert_eq!(a.propose_candidate(p).unwrap().state, "candidate");
}
#[test]
fn placeholder_source_is_rejected_and_partial_metadata_is_not_upgraded() {
    let (_t, mut a) = setup();
    let mut v: Value = serde_json::from_slice(&story()).unwrap();
    v["conversations"][0]["messages"][0]["content"][0]["text"] =
        json!("::chatgpt-content-reference{index=0}");
    let b = serde_json::to_vec(&v).unwrap();
    let imported = a.ingest(&b).unwrap();
    let status = a.status().unwrap();
    let m = status
        .mappings
        .iter()
        .find(|m| m.raw_sha == imported.raw_sha && m.pointer.ends_with("/0"))
        .unwrap();
    let mut p = proposal(&mut a, 0);
    p.source.raw_sha = imported.raw_sha;
    p.source.version_id = m.version_id.clone();
    p.source.exact_quote = "::chatgpt-content-reference{index=0}".into();
    p.source.end_byte = p.source.exact_quote.len();
    assert_eq!(
        a.propose_candidate(p).unwrap_err().0,
        "candidate_unresolved_reference"
    );
}
#[test]
fn conflict_suspends_prior_active_and_requires_exact_peer_resolution() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let first = activate(&mut a, p);
    let p = proposal(&mut a, 1);
    let second = a.propose_candidate(p).unwrap();
    let list = a.list_candidates().unwrap();
    assert!(list
        .iter()
        .all(|c| c.state == "disputed" && c.context_mode == "never"));
    let old = list
        .iter()
        .find(|c| c.candidate_id == first.candidate_id)
        .unwrap();
    assert!(recall(&mut a, &old.candidate_id, old.revision)
        .unwrap()
        .hits
        .is_empty());
    let ticket = a.review_candidate(&second.candidate_id).unwrap();
    assert_eq!(
        ticket.bundle.conflicting_ids,
        vec![first.candidate_id.clone()]
    );
    assert!(ticket.bundle.peers[0].source.exact_quote.contains("开放"));
    let mut receipt = confirmation(&ticket);
    receipt.revoke_conflicting_ids.clear();
    assert_eq!(
        a.confirm_candidate(receipt).unwrap_err().0,
        "explicit_conflict_resolution_required"
    );
    let active = a.confirm_candidate(confirmation(&ticket)).unwrap();
    assert_eq!(
        recall(&mut a, &active.candidate_id, active.revision)
            .unwrap()
            .hits
            .len(),
        1
    );
    assert_eq!(
        a.list_candidates()
            .unwrap()
            .iter()
            .find(|c| c.candidate_id == first.candidate_id)
            .unwrap()
            .state,
        "revoked"
    );
}
#[test]
fn a_new_conflict_invalidates_already_open_review() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let first = a.propose_candidate(p).unwrap();
    let old = a.review_candidate(&first.candidate_id).unwrap();
    let p = proposal(&mut a, 1);
    a.propose_candidate(p).unwrap();
    assert!(a.confirm_candidate(confirmation(&old)).is_err());
}
#[test]
fn same_value_different_wording_is_not_merged_or_auto_confirmed() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let first = activate(&mut a, p.clone());
    let mut p = p;
    p.claim = "这是另一句关于虚构开放状态的候选。".into();
    let second = a.propose_candidate(p).unwrap();
    assert_ne!(first.candidate_id, second.candidate_id);
    assert_eq!(second.state, "candidate");
    assert_eq!(
        a.list_candidates()
            .unwrap()
            .iter()
            .find(|c| c.candidate_id == first.candidate_id)
            .unwrap()
            .state,
        "active"
    );
    assert!(recall(&mut a, &second.candidate_id, second.revision)
        .unwrap()
        .hits
        .is_empty());
}
#[test]
fn domain_and_scope_keep_persona_and_historical_claims_separate() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let first = activate(&mut a, p);
    for separate in ["domain", "scope"] {
        let mut p = proposal(&mut a, 1);
        if separate == "domain" {
            p.domain = Domain::Persona;
        } else {
            p.scope = "different-day".into();
        }
        let c = a.propose_candidate(p).unwrap();
        assert_eq!(c.state, "candidate");
    }
    assert_eq!(
        recall(&mut a, &first.candidate_id, first.revision)
            .unwrap()
            .hits
            .len(),
        1
    );
}
#[test]
fn expired_candidates_cannot_activate_or_recall() {
    let (t, mut a) = setup();
    let mut p = proposal(&mut a, 0);
    p.valid_until = Some(1);
    let c = a.propose_candidate(p).unwrap();
    let r = a.review_candidate(&c.candidate_id).unwrap();
    assert_eq!(
        a.confirm_candidate(confirmation(&r)).unwrap_err().0,
        "candidate_expired"
    );
    let p = proposal(&mut a, 0);
    let active = activate(&mut a, p);
    assert_eq!(
        recall(&mut a, &active.candidate_id, active.revision)
            .unwrap()
            .hits
            .len(),
        1
    );
    drop(a);
    assert!(t.root().exists());
}
#[test]
fn recall_requires_current_revision_and_exact_id_whitelist() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let active = activate(&mut a, p);
    assert_eq!(
        recall(&mut a, &active.candidate_id, active.revision - 1)
            .unwrap_err()
            .0,
        "candidate_revision_conflict"
    );
    let result = a
        .recall_candidates(RecallRequest {
            schema: "kouhai.bridge.local-recall.v1".into(),
            example_only: true,
            query: "图书馆".into(),
            selected: vec![],
            limit: 10,
        })
        .unwrap();
    assert!(result.hits.is_empty());
}
#[test]
fn revoke_is_durable_and_exact_reproposal_does_not_revive() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let active = activate(&mut a, p.clone());
    let revoked = a
        .revoke_candidate(&active.candidate_id, active.revision)
        .unwrap();
    assert_eq!(revoked.state, "revoked");
    assert!(recall(&mut a, &revoked.candidate_id, revoked.revision)
        .unwrap()
        .hits
        .is_empty());
    assert_eq!(
        a.propose_candidate(p.clone()).unwrap_err().0,
        "candidate_revoked"
    );
    drop(a);
    let mut a = Archive::open(&t.root()).unwrap();
    assert_eq!(a.propose_candidate(p).unwrap_err().0, "candidate_revoked");
}
#[test]
fn revoke_survives_old_database_restore() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let active = activate(&mut a, p.clone());
    drop(a);
    let backup = t.file(
        "before-revoke.sqlite",
        &fs::read(t.root().join("index.sqlite")).unwrap(),
    );
    let mut a = Archive::open(&t.root()).unwrap();
    a.revoke_candidate(&active.candidate_id, active.revision)
        .unwrap();
    drop(a);
    fs::copy(backup, t.root().join("index.sqlite")).unwrap();
    let mut a = Archive::open(&t.root()).unwrap();
    let c = a.list_candidates().unwrap().pop().unwrap();
    assert_eq!(c.state, "revoked");
    assert!(recall(&mut a, &c.candidate_id, c.revision)
        .unwrap()
        .hits
        .is_empty());
    assert!(a.propose_candidate(p).is_err());
}
#[test]
fn dataset_forget_removes_claims_receipts_events_and_blocks_restored_index() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    activate(&mut a, p);
    drop(a);
    let backup = t.file(
        "before-forget.sqlite",
        &fs::read(t.root().join("index.sqlite")).unwrap(),
    );
    let mut a = Archive::open(&t.root()).unwrap();
    let dataset = preflight(&parse(&story()).unwrap(), None)
        .unwrap()
        .dataset_identity_sha256;
    a.forget_dataset(&dataset).unwrap();
    assert!(a.list_candidates().unwrap().is_empty());
    let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
    for table in ["review_confirmations", "review_sessions", "review_events"] {
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
    drop(conn);
    drop(a);
    fs::copy(backup, t.root().join("index.sqlite")).unwrap();
    let mut a = Archive::open(&t.root()).unwrap();
    assert!(a.list_candidates().unwrap().is_empty());
    assert!(a.ingest(&story()).is_err());
}
#[test]
fn tampered_confirmation_or_source_binding_prevents_recall() {
    for field in ["decision", "proposal"] {
        let (t, mut a) = setup();
        let p = proposal(&mut a, 0);
        let active = activate(&mut a, p);
        let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
        if field == "decision" {
            conn.execute("UPDATE review_confirmations SET decision_json='{}'", [])
                .unwrap();
        } else {
            conn.execute(
                "UPDATE review_candidates SET proposal=replace(proposal,'图书馆','伪造馆')",
                [],
            )
            .unwrap();
        }
        drop(conn);
        assert!(recall(&mut a, &active.candidate_id, active.revision).is_err());
    }
}
#[test]
fn candidate_list_and_confirmation_ack_do_not_echo_claim_or_quote() {
    let (_t, mut a) = setup();
    let mut p = proposal(&mut a, 0);
    p.claim = "SECRET_CLAIM".into();
    let c = a.propose_candidate(p).unwrap();
    let output = serde_json::to_string(&a.list_candidates().unwrap()).unwrap();
    assert!(!output.contains("SECRET") && !output.contains("开放"));
    let r = a.review_candidate(&c.candidate_id).unwrap();
    assert_eq!(r.bundle.selected.proposal.claim, "SECRET_CLAIM");
    let active = a.confirm_candidate(confirmation(&r)).unwrap();
    assert!(!serde_json::to_string(&active).unwrap().contains("SECRET"));
}
#[test]
fn unknown_fields_non_synthetic_and_inline_authority_fields_are_rejected() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let mut v = serde_json::to_value(&p).unwrap();
    v["state"] = json!("active");
    assert!(serde_json::from_value::<CandidateProposal>(v).is_err());
    let mut p = p;
    p.example_only = false;
    assert_eq!(
        a.propose_candidate(p).unwrap_err().0,
        "candidate_synthetic_only"
    );
}
#[test]
fn legacy_v1_archive_migrates_without_changing_source_ids() {
    let (t, mut a) = setup();
    let old = a.status().unwrap().snapshots[0].source_id.clone();
    drop(a);
    let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=OFF; DROP TRIGGER checkpoint_forget; DROP TABLE checkpoint_sources; DROP TABLE checkpoint_revisions; DELETE FROM metadata WHERE key='checkpoint_schema_sha'; DROP TABLE context_reviews; DROP TABLE context_grants; DELETE FROM metadata WHERE key='context_schema_sha'; DROP TABLE review_events; DROP TABLE review_confirmations; DROP TABLE review_sessions; DROP TABLE review_candidates; DELETE FROM metadata WHERE key='review_schema_sha'; PRAGMA user_version=1;").unwrap();
    drop(conn);
    let mut a = Archive::open(&t.root()).unwrap();
    assert_eq!(a.status().unwrap().snapshots[0].source_id, old);
    assert!(a.list_candidates().unwrap().is_empty());
}
#[test]
fn cli_proposal_review_receipt_and_recall_are_explicit_separate_steps() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    drop(a);
    let file = t.file("proposal.json", &serde_json::to_vec(&p).unwrap());
    let out = invoke(
        &[
            "candidate-propose".as_ref(),
            t.root().as_os_str(),
            file.as_os_str(),
        ],
        None,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cid = c["candidate_id"].as_str().unwrap();
    let out = invoke(
        &[
            "candidate-review".as_ref(),
            t.root().as_os_str(),
            cid.as_ref(),
        ],
        None,
    );
    assert!(out.status.success());
    let mut a = Archive::open(&t.root()).unwrap();
    let ticket = a.review_candidate(cid).unwrap();
    let receipt = t.file(
        "receipt.json",
        &serde_json::to_vec(&confirmation(&ticket)).unwrap(),
    );
    drop(a);
    let out = invoke(
        &[
            "candidate-confirm".as_ref(),
            t.root().as_os_str(),
            receipt.as_os_str(),
        ],
        None,
    );
    assert!(out.status.success());
    let active: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(active["state"], "active");
}

#[test]
fn inferred_evidence_stays_pending_without_explicit_confirmation() {
    let (_t, mut a) = setup();
    let mut p = proposal(&mut a, 0);
    p.evidence = BaseEvidence::Inferred;
    let c = a.propose_candidate(p).unwrap();
    assert_eq!(c.state, "candidate");
    assert!(recall(&mut a, &c.candidate_id, c.revision)
        .unwrap()
        .hits
        .is_empty());
    let ticket = a.review_candidate(&c.candidate_id).unwrap();
    assert_eq!(
        ticket.bundle.selected.proposal.evidence,
        BaseEvidence::Inferred
    );
    let active = a.confirm_candidate(confirmation(&ticket)).unwrap();
    assert_eq!(
        recall(&mut a, &active.candidate_id, active.revision)
            .unwrap()
            .hits
            .len(),
        1
    );
}
#[test]
fn public_personal_private_all_need_the_exact_per_request_selection() {
    for sensitivity in [
        Sensitivity::Public,
        Sensitivity::Personal,
        Sensitivity::Private,
    ] {
        let (_t, mut a) = setup();
        let mut p = proposal(&mut a, 0);
        p.sensitivity = sensitivity;
        let active = activate(&mut a, p);
        let empty = a
            .recall_candidates(RecallRequest {
                schema: "kouhai.bridge.local-recall.v1".into(),
                example_only: true,
                query: "图书馆".into(),
                selected: vec![],
                limit: 10,
            })
            .unwrap();
        assert!(empty.hits.is_empty());
        assert_eq!(
            recall(&mut a, &active.candidate_id, active.revision)
                .unwrap()
                .hits
                .len(),
            1
        );
    }
}
#[test]
fn a_different_peer_confirmed_after_review_invalidates_the_bundle() {
    let (_t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let a1 = a.propose_candidate(p.clone()).unwrap();
    let mut p2 = p;
    p2.claim = "虚构图书馆：另一条同值表述。".into();
    let a2 = a.propose_candidate(p2).unwrap();
    let ticket = a.review_candidate(&a1.candidate_id).unwrap();
    let peer = a.review_candidate(&a2.candidate_id).unwrap();
    a.confirm_candidate(confirmation(&peer)).unwrap();
    assert_eq!(
        a.confirm_candidate(confirmation(&ticket)).unwrap_err().0,
        "review_stale_or_consumed"
    );
}
#[test]
fn restored_database_without_candidate_cannot_repropose_a_revoked_fingerprint() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    drop(a);
    let backup = t.file(
        "before-candidate.sqlite",
        &fs::read(t.root().join("index.sqlite")).unwrap(),
    );
    let mut a = Archive::open(&t.root()).unwrap();
    let c = a.propose_candidate(p.clone()).unwrap();
    a.revoke_candidate(&c.candidate_id, c.revision).unwrap();
    drop(a);
    fs::copy(backup, t.root().join("index.sqlite")).unwrap();
    let mut a = Archive::open(&t.root()).unwrap();
    assert!(a.list_candidates().unwrap().is_empty());
    assert_eq!(a.propose_candidate(p).unwrap_err().0, "candidate_revoked");
}
#[cfg(feature = "fault-injection")]
#[test]
fn confirmation_crash_before_or_after_commit_is_not_partial() {
    for point in [
        "review_before_confirm_commit",
        "review_after_confirm_commit",
    ] {
        let (t, mut a) = setup();
        let p = proposal(&mut a, 0);
        let c = a.propose_candidate(p).unwrap();
        let ticket = a.review_candidate(&c.candidate_id).unwrap();
        let receipt = confirmation(&ticket);
        let input = t.file("receipt.json", &serde_json::to_vec(&receipt).unwrap());
        drop(a);
        let out = invoke(
            &[
                "candidate-confirm".as_ref(),
                t.root().as_os_str(),
                input.as_os_str(),
            ],
            Some(point),
        );
        assert_eq!(
            out.status.code(),
            Some(86),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut a = Archive::open(&t.root()).unwrap();
        let c = a.list_candidates().unwrap().pop().unwrap();
        if point == "review_before_confirm_commit" {
            assert_eq!(c.state, "candidate");
            assert!(recall(&mut a, &c.candidate_id, c.revision)
                .unwrap()
                .hits
                .is_empty());
            a.confirm_candidate(receipt).unwrap();
        } else {
            assert_eq!(c.state, "active");
            assert_eq!(
                recall(&mut a, &c.candidate_id, c.revision)
                    .unwrap()
                    .hits
                    .len(),
                1
            );
            assert!(a.confirm_candidate(receipt).is_err());
        }
    }
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_conflict_resolution_keeps_both_sides_disabled_until_fresh_confirmation() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let first = activate(&mut a, p);
    let p = proposal(&mut a, 1);
    let second = a.propose_candidate(p).unwrap();
    let ticket = a.review_candidate(&second.candidate_id).unwrap();
    let receipt = confirmation(&ticket);
    let input = t.file("receipt.json", &serde_json::to_vec(&receipt).unwrap());
    drop(a);
    let out = invoke(
        &[
            "candidate-confirm".as_ref(),
            t.root().as_os_str(),
            input.as_os_str(),
        ],
        Some("review_after_denial"),
    );
    assert_eq!(out.status.code(), Some(86));
    let mut a = Archive::open(&t.root()).unwrap();
    let rows = a.list_candidates().unwrap();
    assert!(rows.iter().all(|c| c.state != "active"));
    assert_eq!(
        rows.iter()
            .find(|c| c.candidate_id == first.candidate_id)
            .unwrap()
            .state,
        "revoked"
    );
    assert!(a.confirm_candidate(receipt).is_err());
    let fresh = a.review_candidate(&second.candidate_id).unwrap();
    let active = a.confirm_candidate(confirmation(&fresh)).unwrap();
    assert_eq!(
        recall(&mut a, &active.candidate_id, active.revision)
            .unwrap()
            .hits
            .len(),
        1
    );
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_revoke_denial_is_applied_on_reopen() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let c = activate(&mut a, p);
    drop(a);
    let revision = c.revision.to_string();
    let out = invoke(
        &[
            "candidate-revoke".as_ref(),
            t.root().as_os_str(),
            c.candidate_id.as_ref(),
            revision.as_ref(),
        ],
        Some("review_after_revoke_denial"),
    );
    assert_eq!(out.status.code(), Some(86));
    let mut a = Archive::open(&t.root()).unwrap();
    let c = a.list_candidates().unwrap().pop().unwrap();
    assert_eq!(c.state, "revoked");
    assert!(recall(&mut a, &c.candidate_id, c.revision)
        .unwrap()
        .hits
        .is_empty());
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_proposal_transaction_does_not_leave_a_candidate() {
    let (t, mut a) = setup();
    let p = proposal(&mut a, 0);
    let input = t.file("proposal.json", &serde_json::to_vec(&p).unwrap());
    drop(a);
    let out = invoke(
        &[
            "candidate-propose".as_ref(),
            t.root().as_os_str(),
            input.as_os_str(),
        ],
        Some("review_before_propose_commit"),
    );
    assert_eq!(out.status.code(), Some(86));
    let mut a = Archive::open(&t.root()).unwrap();
    assert!(a.list_candidates().unwrap().is_empty());
    a.propose_candidate(p).unwrap();
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_v1_migration_rolls_back_and_can_retry() {
    let (t, a) = setup();
    drop(a);
    let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=OFF; DROP TRIGGER checkpoint_forget; DROP TABLE checkpoint_sources; DROP TABLE checkpoint_revisions; DELETE FROM metadata WHERE key='checkpoint_schema_sha'; DROP TABLE context_reviews; DROP TABLE context_grants; DELETE FROM metadata WHERE key='context_schema_sha'; DROP TABLE review_events; DROP TABLE review_confirmations; DROP TABLE review_sessions; DROP TABLE review_candidates; DELETE FROM metadata WHERE key='review_schema_sha'; PRAGMA user_version=1;").unwrap();
    drop(conn);
    let out = invoke(
        &["archive-status".as_ref(), t.root().as_os_str()],
        Some("review_before_migration_commit"),
    );
    assert_eq!(out.status.code(), Some(86));
    let conn = rusqlite::Connection::open(t.root().join("index.sqlite")).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1);
    drop(conn);
    let mut a = Archive::open(&t.root()).unwrap();
    assert_eq!(a.status().unwrap().snapshots.len(), 1);
    assert!(a.list_candidates().unwrap().is_empty());
}
