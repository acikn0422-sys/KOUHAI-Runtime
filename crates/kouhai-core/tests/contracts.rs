use kouhai_core::*;
fn source(s: &Store, uri: &str) -> SourceRef {
    SourceRef {
        id: s
            .register_source(uri, b"synthetic fixture", Coverage::Synthetic)
            .unwrap(),
        locator: "message:fixture-1".into(),
    }
}
fn candidate(s: &mut Store, text: &str, sensitivity: Sensitivity, expiry: Option<i64>) -> MemoryId {
    let src = source(s, "fixture://source");
    s.propose(Candidate {
        claim: text,
        source: &src,
        evidence: Evidence::Observed,
        sensitivity,
        valid_until: expiry,
    })
    .unwrap()
}
fn approve(s: &mut Store, id: &MemoryId, text: &str, default: bool) {
    let approval = source(s, "fixture://exact-confirmation");
    s.approve(id, 1, text, &approval, default).unwrap();
}
#[test]
fn stable_ids_and_hashes() {
    let id = MemoryId::new();
    assert_eq!(MemoryId::parse(id.as_str()).unwrap(), id);
    assert!(MemoryId::parse("src_invalid").is_err());
    assert!(MemoryId::parse("mem_00000000-0000-0000-0000-000000000000").is_err());
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
#[test]
fn source_idempotency_and_no_coverage_promotion() {
    let s = Store::in_memory().unwrap();
    let a = s
        .register_source("fixture://a", b"a", Coverage::Partial)
        .unwrap();
    assert_eq!(
        a,
        s.register_source("fixture://a", b"a", Coverage::Partial)
            .unwrap()
    );
    assert_ne!(
        a,
        s.register_source("fixture://a", b"b", Coverage::Partial)
            .unwrap()
    );
    assert!(s
        .register_source("fixture://a", b"a", Coverage::Complete)
        .is_err());
}
#[test]
fn candidate_cannot_leak_and_exact_confirmation_required() {
    let mut s = Store::in_memory().unwrap();
    let id = candidate(&mut s, "星港图书馆", Sensitivity::Public, None);
    assert!(s
        .search("图书馆", SearchScope::Default, 0, 10)
        .unwrap()
        .is_empty());
    let approval = source(&s, "fixture://approval");
    assert!(s.approve(&id, 1, "another claim", &approval, true).is_err());
    assert_eq!(s.revision(&id).unwrap(), Some(1));
    approve(&mut s, &id, "星港图书馆", true);
    assert!(s.approve(&id, 1, "星港图书馆", &approval, true).is_err());
    assert_eq!(
        s.search("图书馆", SearchScope::Default, 0, 10)
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn cjk_short_long_literal_case_and_rebuild() {
    let mut s = Store::in_memory().unwrap();
    let text = "星港图书馆 日本語カタカナ Rust 100% _ OR \"abc\"";
    let id = candidate(&mut s, text, Sensitivity::Public, None);
    approve(&mut s, &id, text, true);
    for q in [
        "星",
        "图书",
        "图书馆",
        "日本語",
        "カタカナ",
        "Rust",
        "100%",
        "_",
        "OR",
        "\"abc\"",
    ] {
        assert_eq!(
            s.search(q, SearchScope::Default, 0, 10).unwrap().len(),
            1,
            "{q}"
        );
    }
    for q in ["rust", "missing OR 星港", "nothing*", "%not"] {
        assert!(s.search(q, SearchScope::Default, 0, 10).unwrap().is_empty());
    }
    assert!(s.search("", SearchScope::Default, 0, 10).is_err());
    assert!(s.search("\0", SearchScope::Default, 0, 10).is_err());
    s.rebuild_index().unwrap();
    assert_eq!(
        s.search("图书馆", SearchScope::Default, 0, 10)
            .unwrap()
            .len(),
        1
    );
}
#[test]
fn privacy_expiry_and_revocation() {
    let mut s = Store::in_memory().unwrap();
    let id = candidate(&mut s, "私密测试内容", Sensitivity::Private, Some(100));
    let approval = source(&s, "fixture://approval");
    assert!(s.approve(&id, 1, "私密测试内容", &approval, true).is_err());
    approve(&mut s, &id, "私密测试内容", false);
    assert!(s
        .search("测试", SearchScope::Default, 0, 10)
        .unwrap()
        .is_empty());
    assert!(s
        .search("测试", SearchScope::Explicit(&[]), 0, 10)
        .unwrap()
        .is_empty());
    let ids = [id.clone()];
    assert_eq!(
        s.search("测试", SearchScope::Explicit(&ids), 99, 10)
            .unwrap()
            .len(),
        1
    );
    assert!(s
        .search("测试", SearchScope::Explicit(&ids), 100, 10)
        .unwrap()
        .is_empty());
    s.revoke(&id, 2).unwrap();
    s.rebuild_index().unwrap();
    assert!(s
        .search("测试内容", SearchScope::Explicit(&ids), 0, 10)
        .unwrap()
        .is_empty());
    assert!(s.purge_claim(&id, 2).is_err());
    s.purge_claim(&id, 3).unwrap();
    assert_eq!(s.revision(&id).unwrap(), None);
}
#[test]
fn correction_and_failed_transaction_rollback() {
    let mut s = Store::in_memory().unwrap();
    let old = candidate(&mut s, "旧的测试偏好", Sensitivity::Public, None);
    approve(&mut s, &old, "旧的测试偏好", true);
    let new = candidate(&mut s, "新的测试偏好", Sensitivity::Public, None);
    approve(&mut s, &new, "新的测试偏好", true);
    assert!(s.supersede(&old, 99, &new).is_err());
    assert_eq!(s.revision(&new).unwrap(), Some(2));
    s.supersede(&old, 2, &new).unwrap();
    assert!(s
        .search("旧的测试", SearchScope::Default, 0, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        s.search("新的测试", SearchScope::Default, 0, 10)
            .unwrap()
            .len(),
        1
    );
    s.purge_claim(&old, 3).unwrap();
}
#[test]
fn missing_source_rolls_back() {
    let mut s = Store::in_memory().unwrap();
    let src = SourceRef {
        id: SourceId::new(),
        locator: "missing".into(),
    };
    assert!(s
        .propose(Candidate {
            claim: "test",
            source: &src,
            evidence: Evidence::Inferred,
            sensitivity: Sensitivity::Public,
            valid_until: None
        })
        .is_err());
}
#[test]
fn migration_reopen_future_and_tamper_rejected() {
    let path = std::env::temp_dir().join(format!("kouhai-{}.sqlite", MemoryId::new().as_str()));
    let mut s = Store::open(&path).unwrap();
    let id = candidate(&mut s, "持久化测试", Sensitivity::Public, None);
    approve(&mut s, &id, "持久化测试", true);
    drop(s);
    let s = Store::open(&path).unwrap();
    assert_eq!(s.revision(&id).unwrap(), Some(2));
    drop(s);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("UPDATE schema_migrations SET sha256='tampered'")
        .unwrap();
    drop(conn);
    assert!(Store::open(&path).is_err());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA user_version=99").unwrap();
    drop(conn);
    assert!(Store::open(&path).is_err());
    std::fs::remove_file(path).unwrap();
}
#[test]
fn unrelated_database_refused() {
    let path = std::env::temp_dir().join(format!("kouhai-{}.sqlite", MemoryId::new().as_str()));
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch("CREATE TABLE unrelated(id INTEGER)")
        .unwrap();
    drop(c);
    assert!(Store::open(&path).is_err());
    std::fs::remove_file(path).unwrap();
}
