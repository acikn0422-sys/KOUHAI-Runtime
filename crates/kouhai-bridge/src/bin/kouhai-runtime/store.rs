//! One writer. A committed message is always joined to its journal entry on replay.
use super::*;
use rusqlite::{params, Connection as Db, OpenFlags, OptionalExtension, Row};
pub(super) trait Sql<T> {
    fn sql(self) -> Result<T>;
}
impl<T> Sql<T> for rusqlite::Result<T> {
    fn sql(self) -> Result<T> {
        self.map_err(|_| STORE)
    }
}
fn s(r: &Row, i: usize) -> rusqlite::Result<String> {
    r.get(i)
}
fn n(r: &Row, i: usize) -> rusqlite::Result<i64> {
    r.get(i)
}

pub fn open(path: &std::path::Path) -> Result<Db> {
    let db = Db::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .sql()?;
    db.busy_timeout(Duration::from_millis(150)).sql()?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA synchronous=FULL;").sql()?;
    let version = db.query_row("PRAGMA user_version", [], |r| n(r, 0)).sql()?;
    let app = db
        .query_row("PRAGMA application_id", [], |r| n(r, 0))
        .sql()?;
    match (app, version) {
        (0, 0)
            if db
                .query_row("SELECT count(*) FROM sqlite_master", [], |r| n(r, 0))
                .sql()?
                == 0 =>
        {
            let tx = db.unchecked_transaction().sql()?;
            tx.execute_batch(include_str!("schema.sql")).sql()?;
            tx.execute(
                "INSERT INTO session VALUES('main',?,?)",
                params![time(), defaults().to_string()],
            )
            .sql()?;
            tx.commit().sql()?;
        }
        (1263022676, 1) => {}
        _ => return Err("UNSUPPORTED_SCHEMA"),
    }
    if db.query_row("PRAGMA journal_mode", [], |r| s(r, 0)).sql()? != "delete" {
        return Err("UNSUPPORTED_JOURNAL");
    }
    let consistent = db.query_row(
        "SELECT (SELECT count(*) FROM messages)=(SELECT count(*) FROM events WHERE kind='COMMIT')
         AND (SELECT count(*) FROM messages)=(SELECT coalesce(max(seq),0) FROM messages)
         AND NOT EXISTS(
            SELECT 1 FROM messages m LEFT JOIN events e
            ON e.message_id=m.id AND e.kind='COMMIT' AND e.cause=m.cause
            WHERE e.id IS NULL)",
        [], |r| r.get::<_, bool>(0)
    ).sql()?;
    if !consistent {
        return Err("JOURNAL_MISMATCH");
    }
    session(&db)?;
    prefs(&db)?;
    interrupt(&db)?;
    initiative::install(&db)?;
    Ok(db)
}
pub fn interrupt(db: &Db) -> Result<()> {
    let mut stmt = db
        .prepare("SELECT id,reply_id FROM operations WHERE state IN ('ACCEPTED','GENERATING')")
        .sql()?;
    let unfinished = stmt
        .query_map([], |r| Ok((s(r, 0)?, s(r, 1)?)))
        .sql()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .sql()?;
    for (op, reply) in unfinished {
        fail(db, &op, &reply, "TEST_INTERRUPTED")?;
    }
    Ok(())
}
pub fn last(db: &Db) -> Result<i64> {
    db.query_row("SELECT coalesce(max(seq),0) FROM messages", [], |r| n(r, 0))
        .sql()
}
pub fn session(db: &Db) -> Result<Value> {
    let at = db
        .query_row("SELECT created FROM session WHERE id='main'", [], |r| {
            s(r, 0)
        })
        .sql()?;
    Ok(json!({"created_at":at,"session_id":"main","last_seq":last(db)?}))
}
pub fn prefs(db: &Db) -> Result<Value> {
    let p = db
        .query_row("SELECT prefs FROM session WHERE id='main'", [], |r| s(r, 0))
        .sql()?;
    serde_json::from_str(&p).map_err(|_| STORE)
}
pub fn set_prefs(db: &Db, b: &Value) -> Result<Value> {
    let tx = db.unchecked_transaction().sql()?;
    let p = update(prefs(&tx)?, b)?;
    tx.execute("UPDATE session SET prefs=?", [p.to_string()])
        .sql()?;
    initiative::schedule(&tx, clock::now())?;
    tx.commit().sql()?;
    Ok(p)
}
fn journal(db: &Db, kind: &str, cause: &str, msg: &str, reason: &str, at: &str) -> Result<String> {
    let event = uuid();
    db.execute(
        "INSERT INTO events(id,at,kind,cause,message_id,reason) VALUES(?,?,?,?,?,?)",
        params![event, at, kind, cause, msg, reason],
    )
    .sql()?;
    Ok(event)
}
fn message(seq: i64, id: &str, cause: &str, origin: &str, text: &str, at: &str) -> Value {
    json!({"message_id":id,"session_id":"main","seq":seq,"created_at":at,"origin":origin,"text":text,"mode":"DRY_RUN","cause_id":cause})
}
// Sole submission boundary. Nothing leaves the writer until the caller commits.
pub(super) fn append(
    tx: &rusqlite::Transaction,
    origin: &str,
    id: &str,
    cause: &str,
    text: &str,
    at: &str,
) -> Result<Vec<u8>> {
    if !valid_text(text) {
        return Err(INVALID);
    }
    let seq = last(tx)? + 1;
    tx.execute("INSERT INTO messages(seq,id,session_id,origin,cause,created,content) VALUES(?,?,'main',?,?,?,?)",params![seq,id,origin,cause,at,text]).sql()?;
    let eid = journal(tx, "COMMIT", cause, id, "TEST", at)?;
    Ok(frame(
        "event",
        "message.committed",
        &eid,
        json!({"message":message(seq,id,cause,origin,text,at)}),
    ))
}
pub fn fixture(db: &Db) -> Result<Vec<u8>> {
    let tx = db.unchecked_transaction().sql()?;
    let e = append(
        &tx,
        "PROACTIVE",
        &uuid(),
        &uuid(),
        "[PROACTIVE TEST] 这是一条独立投递测试消息。",
        &time(),
    )?;
    tx.commit().sql()?;
    Ok(e)
}
pub fn operation(db: &Db, id: &str) -> Result<Value> {
    db.query_row("SELECT user_id,reply_id,state,code FROM operations WHERE id=?",[id],|r|{
    let mut v=json!({"operation_id":id,"user_message_id":s(r,0)?,"reply_id":s(r,1)?,"state":s(r,2)?});
    if let Some(code)=r.get::<_,Option<String>>(3)? {v["code"]=code.into();}
    Ok(v)
 }).optional().sql()?.ok_or("NOT_FOUND")
}
pub fn accept(db: &Db, id: &str, text: &str) -> Result<(Value, Option<Vec<u8>>)> {
    if !valid_text(text) {
        return Err(INVALID);
    }
    let tx = db.unchecked_transaction().sql()?;
    if let Some(prior) = tx
        .query_row(
            "SELECT content FROM messages WHERE origin='USER' AND cause=?",
            [id],
            |r| s(r, 0),
        )
        .optional()
        .sql()?
    {
        if prior != text {
            return Err("ID_CONFLICT");
        }
        return Ok((operation(&tx, id)?, None));
    }
    if tx
        .query_row(
            "SELECT count(*) FROM operations WHERE state IN ('ACCEPTED','GENERATING')",
            [],
            |r| n(r, 0),
        )
        .sql()?
        >= 64
    {
        return Err(STORE);
    }
    let (user, reply) = (uuid(), uuid());
    let e = append(&tx, "USER", &user, id, text, &time())?;
    tx.execute(
        "INSERT INTO operations VALUES(?,?,?,'ACCEPTED',NULL)",
        params![id, user, reply],
    )
    .sql()?;
    let op = operation(&tx, id)?;
    tx.commit().sql()?;
    Ok((op, Some(e)))
}
pub fn generating(db: &Db, id: &str) -> Result<()> {
    if db
        .execute(
            "UPDATE operations SET state='GENERATING' WHERE id=? AND state='ACCEPTED'",
            [id],
        )
        .sql()?
        != 1
    {
        return Err(STORE);
    }
    Ok(())
}
pub fn complete(db: &Db, id: &str, reply: &str, text: &str) -> Result<Vec<u8>> {
    let tx = db.unchecked_transaction().sql()?;
    if tx.execute("UPDATE operations SET state='COMMITTED' WHERE id=? AND reply_id=? AND state='GENERATING'",[id,reply]).sql()?!=1{return Err(STORE)}
    let e = append(&tx, "REACTIVE", reply, id, text, &time())?;
    tx.commit().sql()?;
    Ok(e)
}
pub fn fail(db: &Db, id: &str, reply: &str, code: &str) -> Result<Vec<u8>> {
    let tx = db.unchecked_transaction().sql()?;
    if tx.execute("UPDATE operations SET state='FAILED',code=? WHERE id=? AND reply_id=? AND state IN ('ACCEPTED','GENERATING')",[code,id,reply]).sql()?!=1{return Err(STORE)}
    let eid = journal(&tx, "ERROR", id, reply, code, &time())?;
    tx.commit().sql()?;
    Ok(frame(
        "event",
        "message.failed",
        &eid,
        json!({"operation_id":id,"message_id":reply,"code":code,"outcome":"FAILED"}),
    ))
}
pub fn ack(db: &Db, b: &Value) -> Result<(Value, Option<Vec<u8>>)> {
    if b["channel"] != "DESKTOP" {
        return Err(INVALID);
    }
    let id = id(&b["message_id"])?;
    let tx = db.unchecked_transaction().sql()?;
    let cause = tx
        .query_row("SELECT cause FROM messages WHERE id=?", [&id], |r| s(r, 0))
        .optional()
        .sql()?
        .ok_or("NOT_FOUND")?;
    let at = time();
    let fresh = tx
        .execute(
            "INSERT OR IGNORE INTO delivery VALUES(?,'DESKTOP',?)",
            [&id, &at],
        )
        .sql()?
        == 1;
    let at = tx
        .query_row("SELECT updated FROM delivery WHERE id=?", [&id], |r| {
            s(r, 0)
        })
        .sql()?;
    let body = json!({"message_id":id,"updated_at":at,"channel":"DESKTOP","state":"ACKED"});
    let e = if fresh {
        Some(frame(
            "event",
            "delivery.status",
            &journal(&tx, "DELIVERY", &cause, &id, "DESKTOP_ACK", &at)?,
            body.clone(),
        ))
    } else {
        None
    };
    tx.commit().sql()?;
    Ok((body, e))
}
pub fn history(db: &Db, b: &Value, sync: bool) -> Result<Value> {
    let last = last(db)?;
    let (lo, hi) = if sync {
        let h = b.get("through_seq").map(uint).transpose()?.unwrap_or(last);
        if h > last {
            return Err(INVALID);
        }
        (uint(&b["after_seq"])?, h)
    } else {
        (0, (uint(&b["before_seq"])? - 1).min(last))
    };
    if hi < lo {
        return Err(INVALID);
    }
    let order = if sync { "ASC" } else { "DESC" };
    let mut stmt = db
        .prepare(&format!(
            "SELECT m.seq,m.id,m.cause,m.origin,m.content,m.created FROM messages m JOIN events e
 ON e.message_id=m.id AND e.kind='COMMIT' WHERE seq>? AND seq<=? ORDER BY seq {order} LIMIT ?"
        ))
        .sql()?;
    let mut rows = stmt.query(params![lo, hi, limit(b)?]).sql()?;
    let mut out = vec![];
    let mut cursor = if sync { lo } else { hi + 1 };
    let mut bytes = 512;
    while let Some(r) = rows.next().sql()? {
        let seq = n(r, 0).sql()?;
        if seq != cursor + if sync { 1 } else { -1 } {
            return Err(STORE);
        }
        let m = message(
            seq,
            &s(r, 1).sql()?,
            &s(r, 2).sql()?,
            &s(r, 3).sql()?,
            &s(r, 4).sql()?,
            &s(r, 5).sql()?,
        );
        bytes += m.to_string().len() + 1;
        if bytes > FRAME {
            break;
        }
        out.push(m);
        cursor = seq;
    }
    if out.is_empty() && lo < hi {
        return Err(STORE);
    }
    if sync {
        Ok(json!({"messages":out,"through_seq":hi,"next_after_seq":cursor,"more":cursor<hi}))
    } else {
        out.reverse();
        Ok(json!({"messages":out,"more":cursor>1}))
    }
}
pub fn audit(db: &Db, b: &Value) -> Result<Value> {
    let after = uint(&b["after_audit_seq"])?;
    let count = limit(b)?;
    let mut q=db.prepare("SELECT event_seq,at,kind,cause,message_id,reason FROM events WHERE event_seq>? ORDER BY event_seq LIMIT ?").sql()?;
    let mut rows=q.query_map(params![after,count+1],|r|{
    let kind=s(r,2)?;
    Ok(json!({"audit_seq":n(r,0)?,"at":s(r,1)?,"kind":kind,"cause_id":s(r,3)?,"message_id":s(r,4)?,"mode":"DRY_RUN",
    "outcome":match kind.as_str(){"ERROR"=>"FAILED","DELIVERY"=>"ACKED",_=>"COMMITTED"},"reason_code":s(r,5)?}))
 }).sql()?.collect::<rusqlite::Result<Vec<_>>>().sql()?;
    let more = rows.len() > count as usize;
    rows.truncate(count as usize);
    let next = rows
        .last()
        .map(|x| x["audit_seq"].clone())
        .unwrap_or(after.into());
    Ok(json!({"records":rows,"next_after_audit_seq":next,"more":more}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Db {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute(
            "INSERT INTO session VALUES('main',?,?)",
            params![time(), defaults().to_string()],
        )
        .unwrap();
        db
    }
    #[test]
    fn same_and_backward_clock() {
        let mut db = db();
        let tx = db.transaction().unwrap();
        for t in [
            "2026-12-13T00:00:00Z",
            "2026-12-13T00:00:00Z",
            "2025-01-01T00:00:00Z",
        ] {
            append(&tx, "PROACTIVE", &uuid(), &uuid(), "[TEST]", t).unwrap();
        }
        tx.commit().unwrap();
        let result = history(&db, &json!({"limit":3,"after_seq":0}), true).unwrap();
        assert_eq!(result["messages"][2]["seq"], 3);
        assert_eq!(
            result["messages"][0]["created_at"],
            result["messages"][1]["created_at"]
        );
    }
    #[test]
    fn rollback_outbox_rejection() {
        let db = db();
        db.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
        let key = uuid();
        assert_eq!(accept(&db, &key, "test"), Err(STORE));
        assert_eq!(operation(&db, &key), Err("NOT_FOUND"));
        assert_eq!(last(&db).unwrap(), 0);
    }
    #[test]
    fn rollback_operation_rejection() {
        let db = db();
        db.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON operations BEGIN SELECT RAISE(ABORT,'fixture'); END").unwrap();
        assert_eq!(accept(&db, &uuid(), "test"), Err(STORE));
        assert_eq!(last(&db).unwrap(), 0);
        assert_eq!(
            audit(&db, &json!({"after_audit_seq":0,"limit":1})).unwrap()["records"],
            json!([])
        );
    }
    #[test]
    fn idempotency_exact_bytes() {
        let db = db();
        let key = uuid();
        let op = accept(&db, &key, "é").unwrap().0;
        assert_eq!(accept(&db, &key, "é"), Ok((op, None)));
        assert_eq!(accept(&db, &key, "e\u{301}"), Err("ID_CONFLICT"));
    }
    #[test]
    fn interrupted_without_fabricated_reply() {
        let db = db();
        let key = uuid();
        accept(&db, &key, "test").unwrap();
        generating(&db, &key).unwrap();
        interrupt(&db).unwrap();
        interrupt(&db).unwrap();
        assert_eq!(operation(&db, &key).unwrap()["code"], "TEST_INTERRUPTED");
        assert_eq!(last(&db).unwrap(), 1);
    }
    #[test]
    fn stable_delivery_no_cursor_advance() {
        let db = db();
        let (op, _) = accept(&db, &uuid(), "test").unwrap();
        let body = json!({"message_id":op["user_message_id"],"channel":"DESKTOP"});
        let (a, e) = ack(&db, &body).unwrap();
        assert!(e.is_some());
        assert_eq!(ack(&db, &body), Ok((a, None)));
        assert_eq!(last(&db).unwrap(), 1);
    }
    #[test]
    fn sync_shortens_for_escaped_text() {
        let db = db();
        for _ in 0..5 {
            accept(&db, &uuid(), &("\u{1}".repeat(65535) + "x")).unwrap();
        }
        let b = history(&db, &json!({"after_seq":0,"limit":100}), true).unwrap();
        assert_eq!(b["next_after_seq"], 2);
        assert_eq!(b["more"], true);
        assert!(frame("ok", "history.sync", &uuid(), b).len() <= FRAME);
    }
    #[test]
    fn invalid_prefs_fail_atomically() {
        let db = db();
        for patch in [
            json!({"quiet_hours":{"start":"24:00","end":"00:00"}}),
            json!({"timezone":"../etc"}),
            json!({"revision":1}),
            json!({"paused":1}),
            json!({"cooldown_hours":-1}),
        ] {
            assert_eq!(
                set_prefs(&db, &json!({"expected_revision":0,"patch":patch})),
                Err(INVALID)
            );
        }
        assert_eq!(prefs(&db).unwrap(), defaults());
    }
    #[test]
    fn duplicate_keys_even_if_escaped() {
        assert!(serde_json::from_str::<Strict>(r#"{"body":{"v":1,"\u0076":1}}"#).is_err());
    }
    #[test]
    fn invalid_integer_and_text() {
        for token in ["-1", "1.0", "9007199254740992", "null", "[]"] {
            assert!(serde_json::from_str::<Strict>(token).is_err());
        }
        assert!(!valid_text(" \n　"));
        assert!(!valid_text(&"🎵".repeat(16385)));
    }
}
