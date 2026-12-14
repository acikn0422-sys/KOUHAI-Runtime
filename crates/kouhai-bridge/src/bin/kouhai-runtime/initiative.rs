//! Opportunity state belongs to SQLite. Only the disposable computation lives in memory.
use super::*;
use context::{Compiled, Intent, Pending, Request};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use store::Sql;
const GREETING: &str = "[PROACTIVE TEST] 要聊一会儿吗？";
#[derive(serde::Deserialize, Debug, PartialEq)]
#[serde(tag = "decision", rename_all = "UPPERCASE", deny_unknown_fields)]
pub enum Decision {
    Send { text: String },
    Defer { reconsider_at: String },
    Silent {},
}
pub fn parse(text: &str) -> Result<Decision> {
    if text.len() > 8192 {
        return Err("INVALID_DECISION");
    }
    // Serde's internally tagged enums also accept arrays in some forms. Require a strict object.
    serde_json::from_str::<wire::Strict>(text).map_err(|_| "INVALID_DECISION")?;
    let v: Decision = serde_json::from_str(text).map_err(|_| "INVALID_DECISION")?;
    match &v {
        Decision::Send { text }
            if !valid_text(text)
                || text.len() > 2048
                || text.chars().any(|x| x.is_control() && x != '\n') =>
        {
            Err("INVALID_DECISION")
        }
        Decision::Defer { reconsider_at } if clock::parse(reconsider_at).is_err() => {
            Err("INVALID_DEFER")
        }
        _ => Ok(v),
    }
}
fn writer(db: &Db) -> Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate).sql()
}
pub fn install(db: &Db) -> Result<()> {
    let tx = writer(db)?;
    tx.execute_batch(include_str!("initiative.sql")).sql()?;
    // At most once. A crash cannot convert a spent reservation back into available budget.
    tx.execute_batch("UPDATE decision_attempt SET outcome='INTERRUPTED',reason='RESTART',final_policy='CANCEL' WHERE outcome IN ('ASSEMBLING','DECIDING');
 UPDATE opportunity SET state='INTERRUPTED',reason='RESTART' WHERE state IN ('ASSEMBLING','DECIDING');").sql()?;
    tx.commit().sql()
}
#[derive(Clone)]
struct Work {
    id: String,
    request: String,
    kind: String,
    created: i64,
    expires: i64,
    eligible: i64,
    evidence: Option<String>,
    seq: i64,
    revision: i64,
    attempt: i64,
    zone: String,
}
enum Flight {
    Assembling(Work, Pending),
    Deciding(Work, Compiled, Instant),
}
pub struct Engine {
    fake: Option<i64>,
    wake: Instant,
    flight: Option<Flight>,
}
fn interval(p: &Value) -> Result<i64> {
    uint(&p["opportunity_interval_minutes"])?
        .checked_mul(60)
        .filter(|v| *v > 0)
        .ok_or(INVALID)
}
fn enabled(p: &Value) -> bool {
    p["proactive_enabled"] == true && p["paused"] == false
}
fn active(db: &Db) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM operations WHERE state IN ('ACCEPTED','GENERATING'))",
        [],
        |r| r.get(0),
    )
    .sql()
}
fn used(db: &Db, at: i64, zone: &str, calls: bool) -> Result<i64> {
    let day = clock::day(at, zone)?;
    let mut q = db
        .prepare(if calls {
            "SELECT reserved_at FROM decision_attempt WHERE reserved_at>=?"
        } else {
            "SELECT delivery_at FROM opportunity WHERE delivery_at>=?"
        })
        .sql()?;
    let mut rows = q.query([at - 172800]).sql()?;
    let mut n = 0;
    while let Some(row) = rows.next().sql()? {
        let t = row.get(0).sql()?;
        if t > at {
            return Err("CLOCK_ROLLBACK");
        }
        if day == clock::day(t, zone)? {
            n += 1
        }
    }
    Ok(n)
}
fn gate(db: &Db, w: &Work, at: i64, final_check: bool) -> Result<i64> {
    let p = store::prefs(db)?;
    if p["proactive_enabled"] != true {
        return Err("DISABLED");
    }
    if p["paused"] != false {
        return Err("PAUSED");
    }
    if w.expires <= at {
        return Err("EXPIRED");
    }
    let high: i64 = db
        .query_row("SELECT high FROM scheduler", [], |r| r.get(0))
        .sql()?;
    if at < high || at < w.eligible {
        return Err("CLOCK_ROLLBACK");
    }
    if clock::zone(&p)? != w.zone {
        return Err("TIMEZONE_CHANGED");
    }
    if p[match w.kind.as_str() {
        "SPONTANEOUS" => "allow_spontaneous_trigger",
        "CONTEXTUAL" => "allow_contextual_trigger",
        _ => return Err(INVALID),
    }] != true
    {
        return Err("TRIGGER_DISABLED");
    }
    if clock::quiet(at, &w.zone, &p)? {
        return Err("QUIET_HOURS");
    }
    if uint(&p["revision"])? != w.revision {
        return Err("PREFERENCES_CHANGED");
    }
    if store::last(db)? != w.seq {
        return Err("STALE");
    }
    if active(db)? {
        return Err("REACTIVE_BUSY");
    }
    let last: Option<i64> = db
        .query_row("SELECT max(delivery_at) FROM opportunity", [], |r| r.get(0))
        .sql()?;
    let cooldown = uint(&p["cooldown_hours"])?.saturating_mul(3600);
    if last.is_some_and(|t| at - t < cooldown) {
        return Err("COOLDOWN");
    }
    if used(db, at, &w.zone, false)? >= uint(&p["max_proactive_messages_per_day"])? {
        return Err("DAILY_LIMIT");
    }
    let remaining = uint(&p["max_proactive_model_calls_per_day"])? - used(db, at, &w.zone, true)?;
    if final_check {
        let bound:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM opportunity o JOIN decision_attempt a ON a.opportunity_id=o.id AND a.attempt=o.attempt WHERE o.id=? AND o.state='DECIDING' AND o.message_id IS NULL AND a.request_id=? AND a.snapshot=? AND a.revision=? AND a.reserved_at IS NOT NULL AND a.provider='TEST' AND a.domain='DRY_RUN' AND a.outcome='DECIDING')",params![w.id,w.request,w.seq,w.revision],|r|r.get(0)).sql()?;
        if !bound || remaining < 0 {
            return Err("PERMISSION_DENIED");
        }
    } else if remaining <= 0 {
        return Err("BUDGET_EXHAUSTED");
    }
    Ok(remaining)
}
fn enqueue(
    db: &Db,
    at: i64,
    expires: i64,
    key: &str,
    source: &str,
    evidence: Option<String>,
) -> Result<()> {
    let size:i64=db.query_row("SELECT count(*) FROM opportunity WHERE state IN ('READY','DEFER','ASSEMBLING','DECIDING')",[],|r|r.get(0)).sql()?;
    if size >= 16 {
        return Err("QUEUE_FULL");
    }
    let kind = if evidence.is_some() {
        "CONTEXTUAL"
    } else {
        "SPONTANEOUS"
    };
    db.execute("INSERT INTO opportunity(id,trigger_key,trigger,source,session_id,created,eligible,expires,evidence,snapshot,revision,attempt,state,reason) VALUES(?,?,?,?,'main',?,?,?,?,?,?,0,'READY','CREATED') ON CONFLICT(trigger_key) DO NOTHING",params![uuid(),key,kind,source,at,at,expires,evidence,store::last(db)?,uint(&store::prefs(db)?["revision"])?]).sql()?;
    Ok(())
}
pub(super) fn schedule(db: &Db, at: i64) -> Result<()> {
    let p = store::prefs(db)?;
    let (next, high, period, seen): (Option<i64>, i64, i64, i64) = db
        .query_row(
            "SELECT next_at,high,period,last_seq FROM scheduler",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .sql()?;
    let step = interval(&p)?;
    if !enabled(&p) {
        if next.is_some() {
            db.execute("UPDATE scheduler SET next_at=NULL", []).sql()?;
        }
        db.execute(
            "UPDATE opportunity SET state='CANCELLED',reason=? WHERE state IN ('DEFER','READY')",
            [if p["proactive_enabled"] == true {
                "PAUSED"
            } else {
                "DISABLED"
            }],
        )
        .sql()?;
        return Ok(());
    }
    if at < high {
        return Ok(());
    }
    db.execute("UPDATE opportunity SET state='EXPIRED',reason='EXPIRED' WHERE expires<=? AND state IN ('READY','DEFER')",[at]).sql()?;
    if next.is_none() || period != step {
        db.execute(
            "UPDATE scheduler SET next_at=?,period=?,last_seq=?,high=?",
            params![at + step, step, store::last(db)?, at],
        )
        .sql()?;
        return Ok(());
    }
    if next.unwrap() > at {
        return Ok(());
    }
    // One new slot after resume, no backlog. Local slot key suppresses repeated DST hours.
    let slot = clock::local(at, &clock::zone(&p)?)?.format("%Y-%m-%dT%H:%M");
    let seq = store::last(db)?;
    let evidence: Option<String> = if p["allow_contextual_trigger"] == true && seq > seen {
        db.query_row(
            "SELECT id FROM messages WHERE seq=? AND origin='REACTIVE' AND provider='TEST'",
            [seq],
            |r| r.get(0),
        )
        .optional()
        .sql()?
    } else {
        None
    };
    let key = if let Some(id) = &evidence {
        format!("turn:{id}")
    } else {
        format!("slot:{slot}")
    };
    match enqueue(db, at, at + step, &key, "SCHEDULER", evidence) {
        Ok(()) | Err("QUEUE_FULL") => (),
        Err(e) => return Err(e),
    }
    db.execute(
        "UPDATE scheduler SET next_at=?,last_seq=?,high=?,checks=checks+1",
        params![at + step, seq, at],
    )
    .sql()?;
    Ok(())
}
fn finish(
    db: &Db,
    w: &Work,
    state: &str,
    reason: &str,
    decision: Option<&str>,
    policy: &str,
) -> Result<()> {
    if db.execute("UPDATE opportunity SET state=?,reason=? WHERE id=? AND attempt=? AND state IN ('ASSEMBLING','DECIDING')",params![state,reason,w.id,w.attempt]).sql()?!=1{return Err(STORE)}
    if db.execute("UPDATE decision_attempt SET decision=?,reason=?,outcome=?,final_policy=? WHERE request_id=? AND outcome IN ('ASSEMBLING','DECIDING')",params![decision,reason,state,policy,w.request]).sql()?!=1{return Err(STORE)}
    Ok(())
}
fn claim(db: &Db, at: i64, cfg: &Config) -> Result<Option<Flight>> {
    let tx = writer(db)?;
    schedule(&tx, at)?;
    let p = store::prefs(&tx)?;
    let zone = clock::zone(&p)?;
    let result=tx.query_row("SELECT id,trigger,created,expires,evidence,attempt,eligible,snapshot,revision FROM opportunity WHERE state IN ('READY','DEFER') AND eligible<=? AND attempt<2 ORDER BY eligible,id LIMIT 1",[at],|r|Ok(Work{id:r.get(0)?,request:uuid(),kind:r.get(1)?,created:r.get(2)?,expires:r.get(3)?,evidence:r.get(4)?,attempt:r.get::<_,i64>(5)?+1,eligible:r.get(6)?,seq:r.get(7)?,revision:r.get(8)?,zone})).optional().sql()?;
    let Some(mut w) = result else {
        tx.commit().sql()?;
        return Ok(None);
    };
    if w.attempt > 1 {
        w.seq = store::last(&tx)?;
        w.revision = uint(&p["revision"])?;
    }
    let eligible = gate(&tx, &w, at, false);
    if eligible == Err(STORE) {
        return Err(STORE);
    }
    tx.execute(
        "UPDATE opportunity SET state='ASSEMBLING',attempt=?,snapshot=?,revision=? WHERE id=?",
        params![w.attempt, w.seq, w.revision, w.id],
    )
    .sql()?;
    tx.execute("INSERT INTO decision_attempt(opportunity_id,attempt,request_id,at,zone,snapshot,revision,gate,provider,domain,outcome) VALUES(?,?,?,?,?,?,?,?,'TEST','DRY_RUN','ASSEMBLING')",params![w.id,w.attempt,w.request,at,w.zone,w.seq,w.revision,eligible.err().unwrap_or("ALLOW")]).sql()?;
    let job = match eligible {
        Err(reason) => {
            finish(&tx, &w, "DENIED", reason, None, "SKIPPED")?;
            None
        }
        Ok(_) => {
            let trigger = json!({"id":w.id,"trigger":w.kind,"created_at":clock::utc(w.created),"expires_at":clock::utc(w.expires),"eligible_at":clock::utc(w.eligible),"attempt":w.attempt,"evidence_id":w.evidence,"event_status":"OPPORTUNITY_ONLY"});
            let r = Request {
                id: w.request.clone(),
                seq: w.seq,
                at,
                zone: w.zone.clone(),
                intent: Intent::Proactive,
                trigger,
                history: cfg.history,
                budget: if cfg.fault == "context" { 1 } else { 8192 },
            };
            match Pending::start(&tx, r) {
                Ok(p) => Some(Flight::Assembling(w, p)),
                Err(e) => {
                    finish(&tx, &w, "CONTEXT_FAILED", e, None, "SKIPPED")?;
                    None
                }
            }
        }
    };
    tx.commit().sql()?;
    Ok(job)
}
fn reserve(db: &Db, w: &Work, at: i64, c: &Compiled) -> Result<bool> {
    let tx = writer(db)?;
    if c.id != w.request
        || c.seq != w.seq
        || c.intent != Intent::Proactive
        || c.provider != "TEST"
        || c.domain != "DRY_RUN"
        || context::digest(&c.messages) != c.digest
    {
        return Err("CONTEXT_BINDING");
    }
    c.record(&tx)?;
    tx.execute(
        "UPDATE decision_attempt SET context_sha256=?,request_sha256=? WHERE request_id=?",
        params![
            c.digest,
            c.trace["offline"]["binding"]["request_sha256"].as_str(),
            w.request
        ],
    )
    .sql()?;
    let n = match gate(&tx, w, at, false) {
        Ok(n) => n,
        Err(STORE) => return Err(STORE),
        Err(reason) => {
            finish(&tx, w, "DENIED", reason, None, "PRE_CALL_DENY")?;
            tx.commit().sql()?;
            return Ok(false);
        }
    };
    if tx.execute("UPDATE opportunity SET state='DECIDING' WHERE id=? AND state='ASSEMBLING' AND attempt=?",params![w.id,w.attempt]).sql()?!=1{return Err(STORE)}
    if tx.execute("UPDATE decision_attempt SET reserved_at=?,budget_before=?,budget_after=?,outcome='DECIDING' WHERE request_id=? AND outcome='ASSEMBLING' AND reserved_at IS NULL",params![at,n,n-1,w.request]).sql()?!=1{return Err(STORE)}
    tx.execute("UPDATE scheduler SET high=max(high,?)", [at])
        .sql()?;
    tx.commit().sql()?;
    Ok(true)
}
fn test_decision(name: &str, w: &Work, c: &Compiled, at: i64) -> Result<String> {
    if c.id != w.request
        || c.intent != Intent::Proactive
        || c.domain != "DRY_RUN"
        || c.provider != "TEST"
        || name == "stale"
        || c.seq != w.seq
    {
        return Err("STALE");
    }
    Ok(match name {
        "send" => json!({"decision":"SEND","text":GREETING}),
        "defer" => json!({"decision":"DEFER","reconsider_at":clock::utc(at+60)}),
        "silent" => json!({"decision":"SILENT"}),
        "invalid" => return Ok("send?".into()),
        "cancel" => return Err("CANCELLED"),
        "timeout" => return Err("REQUEST_TIMEOUT"),
        _ => return Err("PROVIDER_FAILED"),
    }
    .to_string())
}
fn terminal(db: &Db, w: &Work, state: &str, code: &str) -> Result<()> {
    let tx = writer(db)?;
    finish(&tx, w, state, code, None, "SKIPPED")?;
    tx.commit().sql()
}
fn decide(db: &Db, w: &Work, raw: Result<String>, fault: &str) -> Result<Option<Vec<u8>>> {
    let value = match raw.and_then(|t| parse(&t)) {
        Ok(v) => v,
        Err(e) => {
            terminal(
                db,
                w,
                match e {
                    "CANCELLED" | "STALE" => "CANCELLED",
                    "INVALID_DECISION" | "INVALID_DEFER" => "INVALID",
                    _ => "PROVIDER_FAILED",
                },
                e,
            )?;
            return Ok(None);
        }
    };
    let tx = writer(db)?;
    // Sample again after acquiring the write lock, before the irreversible boundary.
    let at = clock::now();
    let mut publish = None;
    let label = match &value {
        Decision::Send { .. } => "SEND",
        Decision::Defer { .. } => "DEFER",
        Decision::Silent {} => "SILENT",
    };
    if let Err(reason) = gate(&tx, w, at, true) {
        if reason == STORE {
            return Err(STORE);
        }
        finish(&tx, w, "CANCELLED", reason, Some(label), "DENY")?;
    } else {
        match value {
            Decision::Silent {} => finish(
                &tx,
                w,
                "SILENT",
                "NO_RELEVANT_OPPORTUNITY",
                Some(label),
                "NO_DELIVERY",
            )?,
            Decision::Defer { reconsider_at } => {
                let due = clock::parse(&reconsider_at)?;
                if due <= at || due >= w.expires {
                    finish(&tx, w, "INVALID", "INVALID_DEFER", Some(label), "DENY")?;
                } else if w.attempt >= 2 {
                    finish(&tx, w, "COMPLETE", "DEFER_LIMIT", Some(label), "BOUNDED")?;
                } else {
                    finish(&tx, w, "DEFER", "TIMING", Some(label), "RECHECK")?;
                    tx.execute(
                        "UPDATE opportunity SET eligible=? WHERE id=?",
                        params![due, w.id],
                    )
                    .sql()?;
                }
            }
            Decision::Send { text } => {
                // TEST permits a closed set of non-factual content. No free-form factual SEND is authorized.
                if text != GREETING {
                    finish(&tx, w, "INVALID", "UNSUPPORTED_CLAIM", Some(label), "DENY")?;
                } else {
                    let id = uuid();
                    publish = Some(store::append(
                        &tx,
                        "PROACTIVE",
                        &id,
                        &w.id,
                        &text,
                        &clock::utc(at),
                    )?);
                    finish(
                        &tx,
                        w,
                        "COMMITTED",
                        if w.evidence.is_some() {
                            "CONTEXTUAL_FOLLOW_UP"
                        } else {
                            "SPONTANEOUS_GREETING"
                        },
                        Some(label),
                        "ALLOW",
                    )?;
                    let notification = match fault {
                        "notify-denied" => "STUB_DENIED",
                        "notify-unknown" => "STUB_UNKNOWN",
                        "notify-failed" => "STUB_FAILED",
                        _ => "SKIPPED",
                    };
                    tx.execute("UPDATE opportunity SET delivery_at=?,message_id=?,notification=? WHERE id=?",params![at,id,notification,w.id]).sql()?;
                    tx.execute("UPDATE scheduler SET high=max(high,?)", [at])
                        .sql()?;
                    if fault == "rollback" {
                        tx.execute(
                            "INSERT INTO events SELECT * FROM events WHERE message_id=?",
                            [id],
                        )
                        .sql()?;
                    }
                }
            }
        }
    }
    tx.commit().sql()?;
    if publish.is_some() && fault == "crash" {
        std::process::exit(87)
    }
    Ok(publish)
}
impl Engine {
    pub fn new(db: &Db, c: &Config) -> Result<Self> {
        let e = Self {
            fake: c.clock,
            wake: Instant::now(),
            flight: None,
        };
        let tx = writer(db)?;
        schedule(&tx, e.now())?;
        tx.commit().sql()?;
        Ok(e)
    }
    pub fn now(&self) -> i64 {
        self.fake.unwrap_or_else(clock::now)
    }
    pub fn status(&self, db: &Db) -> Result<Value> {
        let p = store::prefs(db)?;
        let (checks,calls,deliveries):(i64,i64,i64)=db.query_row("SELECT checks,(SELECT count(reserved_at) FROM decision_attempt),(SELECT count(delivery_at) FROM opportunity) FROM scheduler",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).sql()?;
        Ok(
            json!({"state":if p["proactive_enabled"]!=true{"DISABLED"}else if p["paused"]==true{"PAUSED"}else{"DRY_RUN"},"checks":checks,"test_decisions":calls,"deliveries":deliveries,"real_attempts":0,"real_budget":0,"clock":clock::utc(self.now())}),
        )
    }
    pub fn changed(&mut self) {
        self.wake = Instant::now();
    }
    pub fn control(&mut self, db: &Db, command: &str) -> Result<()> {
        if self.fake.is_none() {
            return Err(INVALID);
        }
        if let Some(s) = command.strip_prefix("tick=") {
            self.fake = Some(clock::parse(s)?);
            clock::set_controlled(self.fake);
        } else if let Some(s) = command.strip_prefix("event=") {
            let id = id(&Value::from(s))?;
            let tx = writer(db)?;
            let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM messages WHERE id=? AND origin='REACTIVE' AND provider='TEST')",[&id],|r|r.get(0)).sql()?;
            if !valid {
                return Err(INVALID);
            }
            let at = self.now();
            enqueue(
                &tx,
                at,
                at + interval(&store::prefs(&tx)?)?,
                &format!("turn:{id}"),
                "MANUAL_FIXTURE",
                Some(id),
            )?;
            tx.commit().sql()?;
        } else if command == "cancel" {
            if let Some(Flight::Assembling(w, _) | Flight::Deciding(w, _, _)) = self.flight.take() {
                terminal(db, &w, "CANCELLED", "CANCELLED")?;
            }
        } else {
            return Err(INVALID);
        }
        self.wake = Instant::now();
        Ok(())
    }
    pub fn poll(&mut self, db: &Db, cfg: &Config) -> Result<Option<Vec<u8>>> {
        let at = self.now();
        match self.flight.take() {
            None => {
                if Instant::now() >= self.wake {
                    self.wake = Instant::now()
                        + Duration::from_secs(if self.fake.is_some() { 1 } else { 10 });
                    match claim(db, at, cfg) {
                        Ok(f) => self.flight = f,
                        Err(STORE) => eprintln!("DRY_RUN SCHEDULER STORE_UNAVAILABLE"),
                        Err(e) => return Err(e),
                    }
                }
            }
            Some(Flight::Assembling(w, p)) => match p.poll() {
                Ok(None) => self.flight = Some(Flight::Assembling(w, p)),
                Err(code) => terminal(db, &w, "CONTEXT_FAILED", code)?,
                Ok(Some(mut c)) => {
                    gateway::inspect(&mut c, at);
                    if reserve(db, &w, at, &c)? {
                        self.flight = Some(Flight::Deciding(
                            w,
                            c,
                            Instant::now() + Duration::from_millis(cfg.decision_delay),
                        ))
                    }
                }
            },
            Some(Flight::Deciding(w, c, due)) => {
                if Instant::now() < due {
                    self.flight = Some(Flight::Deciding(w, c, due));
                } else {
                    let result = test_decision(&cfg.decision, &w, &c, at);
                    return match decide(db, &w, result, &cfg.fault) {
                        Err(STORE) => {
                            terminal(db, &w, "STORE_FAILED", STORE)?;
                            Ok(None)
                        }
                        other => other,
                    };
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "initiative_tests.rs"]
mod tests;
