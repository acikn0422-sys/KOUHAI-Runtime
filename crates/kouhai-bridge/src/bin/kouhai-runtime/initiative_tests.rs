use super::*;
#[test]
fn strict_decision_v1_only() {
    for raw in [
        "SEND",
        "{}",
        r#"{"decision":"send","text":"hi"}"#,
        r#"{"decision":"SEND","text":""}"#,
        r#"{"decision":"SEND","text":" "}"#,
        r#"{"decision":"SEND","text":7}"#,
        r#"{"decision":"SEND","text":"hi","authorized":true}"#,
        r#"{"decision":"SEND","text":"ok","evidence_refs":["foreign"]}"#,
        r#"{"decision":"SILENT","text":"oops"}"#,
        r#"{"decision":"SEND","decision":"SILENT"}"#,
        r#"{"decision":"DEFER","reconsider_at":"never"}"#,
        r#"{"decision":"DEFER","reconsider_at":"2026-12-15T00:00:00+08:00"}"#,
        r#"{"decision":"SEND","text":"hi","reconsider_at":"2026-12-15T00:00:00Z"}"#,
    ] {
        assert!(parse(raw).is_err(), "{raw}");
    }
    assert!(parse(&json!({"decision":"SEND","text":"a".repeat(2049)}).to_string()).is_err());
    assert_eq!(parse(r#"{"decision":"SILENT"}"#), Ok(Decision::Silent {}));
    assert!(parse(r#"{"decision":"DEFER","reconsider_at":"2026-12-15T00:00:00Z"}"#).is_ok());
}
#[test]
fn local_quiet_boundaries_and_date() {
    let p = defaults();
    let z = "Asia/Singapore";
    for (s, expect) in [
        ("2026-12-14T14:59:00Z", false),
        ("2026-12-14T15:00:00Z", true),
        ("2026-12-14T23:59:00Z", true),
        ("2026-12-15T00:00:00Z", false),
    ] {
        assert_eq!(clock::quiet(clock::parse(s).unwrap(), z, &p), Ok(expect));
    }
    let t = clock::parse("2026-12-14T16:00:00Z").unwrap();
    assert_ne!(clock::day(t - 1, z), clock::day(t, z));
    let mut p = defaults();
    p["quiet_hours"]["end"] = json!("23:00");
    assert!(clock::quiet(t, z, &p).unwrap());
    let local = clock::zone(&p).unwrap();
    assert!(clock::local(t, &local).is_ok());
}
fn db() -> Db {
    let d = Db::open_in_memory().unwrap();
    d.execute_batch(include_str!("schema.sql")).unwrap();
    let mut p = defaults();
    p["proactive_enabled"] = json!(true);
    p["timezone"] = json!("America/New_York");
    p["max_proactive_model_calls_per_day"] = json!(1);
    d.execute(
        "INSERT INTO session VALUES('main',?,?)",
        [time(), p.to_string()],
    )
    .unwrap();
    install(&d).unwrap();
    d
}
#[test]
fn dst_repeated_hour_one_slot() {
    let d = db();
    let t = clock::parse("2026-11-01T05:30:00Z").unwrap();
    for at in [t - 3600, t, t + 3600] {
        schedule(&d, at).unwrap()
    }
    assert_eq!(
        d.query_row("select count(*) from opportunity", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    )
}
#[test]
fn bounded_queue_duplicate_and_expiry() {
    let d = db();
    let now = clock::now();
    for i in 0..16 {
        enqueue(&d, now, now + 10, &i.to_string(), "TEST", None).unwrap();
    }
    assert_eq!(
        enqueue(&d, now, now + 10, "overflow", "TEST", None),
        Err("QUEUE_FULL")
    );
    schedule(&d, now + 10).unwrap();
    assert_eq!(
        d.query_row(
            "select count(*) from opportunity where state='EXPIRED'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        16
    );
    enqueue(&d, now + 10, now + 20, "0", "TEST", None).unwrap();
    assert_eq!(
        d.query_row("select count(*) from opportunity", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        16
    )
}
#[test]
fn active_user_owns_the_session() {
    let d = db();
    let id = uuid();
    store::accept(&d, &id, "busy").unwrap();
    let at = clock::parse("2026-12-14T16:00:00Z").unwrap();
    let w = Work {
        id: uuid(),
        request: uuid(),
        kind: "SPONTANEOUS".into(),
        created: at,
        expires: at + 60,
        eligible: at,
        evidence: None,
        seq: 1,
        revision: 0,
        attempt: 1,
        zone: "America/New_York".into(),
    };
    assert_eq!(gate(&d, &w, at, false), Err("REACTIVE_BUSY"));
    store::interrupt(&d).unwrap();
    assert_eq!(gate(&d, &w, at, false), Ok(1));
    assert_eq!(gate(&d, &w, at + 60, false), Err("EXPIRED"));
}
