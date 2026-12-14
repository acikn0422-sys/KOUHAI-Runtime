use kouhai_core::*;
fn main() -> Result<()> {
    let mut store = Store::in_memory()?;
    let source = SourceRef {
        id: store.register_source(
            "fixture://synthetic",
            b"fictional claim",
            Coverage::Synthetic,
        )?,
        locator: "message:demo-1".into(),
    };
    let id = store.propose(Candidate {
        claim: "虚构角色喜欢星港图书馆",
        source: &source,
        evidence: Evidence::Observed,
        sensitivity: Sensitivity::Public,
        valid_until: None,
    })?;
    let confirmation = SourceRef {
        id: store.register_source(
            "fixture://confirmation",
            b"synthetic exact consent",
            Coverage::Synthetic,
        )?,
        locator: "message:demo-2".into(),
    };
    store.approve(&id, 1, "虚构角色喜欢星港图书馆", &confirmation, true)?;
    for hit in store.search("图书馆", SearchScope::Default, 0, 10)? {
        println!("{}: {}", hit.id.as_str(), hit.claim);
    }
    Ok(())
}
