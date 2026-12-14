//! Explicit local evaluation against independently prepared source ground truth.
//! Inputs may be private; stdout contains counts, hashes, identities and timings only.
use kouhai_bridge::{retrieval::*, sha256};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};
#[derive(Deserialize)]
struct Input {
    records: Vec<Record>,
    queries: Vec<Query>,
}
#[derive(Deserialize)]
struct Record {
    id: String,
    conversation_id: String,
    batch_id: String,
    event_index: usize,
    node_key: String,
    node_sha256: String,
    source_sha256: String,
    version_sha256: String,
    indexed: bool,
    parent: Option<String>,
    children: Vec<String>,
    roots: Vec<String>,
}
#[derive(Deserialize)]
struct Query {
    case_id: String,
    query: String,
    expected: Vec<String>,
    verified: bool,
    #[serde(default)]
    mode: QueryMode,
}
fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut a = v.to_vec();
    a.sort_by(f64::total_cmp);
    a[((a.len() - 1) as f64 * p).ceil() as usize]
}
fn timing(v: &[f64]) -> serde_json::Value {
    json!({"samples":v.len(),"p50_ms":percentile(v,0.5),"p95_ms":percentile(v,0.95)})
}
fn ensure(v: bool, code: &'static str) -> Result<(), &'static str> {
    if v {
        Ok(())
    } else {
        Err(code)
    }
}
fn run() -> Result<serde_json::Value, &'static str> {
    let args = std::env::args().collect::<Vec<_>>();
    ensure(args.len() == 3, "explicit_target_and_ground_truth_required")?;
    let input: Input =
        serde_json::from_slice(&std::fs::read(&args[2]).map_err(|_| "input_unavailable")?)
            .map_err(|_| "invalid_input")?;
    let mut cold_search = vec![];
    for query in input
        .queries
        .iter()
        .filter(|q| q.query.chars().count() >= 3)
        .take(5)
    {
        let cold = HistoryReader::open(Path::new(&args[1])).map_err(|e| e.0)?;
        let start = Instant::now();
        cold.search(RetrievalQuery::new(&query.query))
            .map_err(|e| e.0)?;
        cold_search.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let open = Instant::now();
    let r = HistoryReader::open(Path::new(&args[1])).map_err(|e| e.0)?;
    let open_ms = open.elapsed().as_secs_f64() * 1000.0;
    let mut exact = vec![];
    let mut indexed = 0;
    let mut sources = 0;
    let mut conversations: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for expected in &input.records {
        let start = Instant::now();
        let m = r
            .get_message(&expected.id)
            .map_err(|e| e.0)?
            .ok_or("exact_not_found")?;
        exact.push(start.elapsed().as_secs_f64() * 1000.0);
        ensure(
            m.canonical_id == expected.id && m.conversation_id == expected.conversation_id,
            "identity_mismatch",
        )?;
        let value = serde_json::to_value(&m.record).map_err(|_| "serialization_failed")?;
        ensure(
            sha256(&serde_json::to_vec(&value).map_err(|_| "serialization_failed")?)
                == expected.node_sha256,
            "node_digest_mismatch",
        )?;
        ensure(
            (m.index_status == "indexed") == expected.indexed,
            "index_status_mismatch",
        )?;
        indexed += usize::from(expected.indexed);
        ensure(
            m.sources.iter().any(|s| {
                s.source_sha256 == expected.source_sha256
                    && s.version_sha256 == expected.version_sha256
                    && s.archive.batch_id == expected.batch_id
                    && s.archive.event_index == expected.event_index
                    && s.resolution == "verified_local_source"
            }),
            "source_resolution_mismatch",
        )?;
        sources += 1;
        conversations
            .entry(expected.conversation_id.clone())
            .or_default()
            .push(expected);
    }
    let mut graph_nodes = 0;
    let mut graph_contexts = 0;
    let mut graph_times = vec![];
    for (cid, records) in &conversations {
        let c = r
            .get_conversation(cid)
            .map_err(|e| e.0)?
            .ok_or("conversation_not_found")?;
        for expected in records {
            let s = c
                .snapshots
                .iter()
                .find(|s| {
                    s.archive.batch_id == expected.batch_id
                        && s.archive.event_index == expected.event_index
                })
                .ok_or("snapshot_not_found")?;
            let node = s
                .graph
                .nodes
                .iter()
                .find(|n| n.node_key == expected.node_key)
                .ok_or("graph_node_missing")?;
            ensure(
                node.canonical_id.as_deref() == Some(&expected.id)
                    && node.parent.value() == expected.parent.as_ref()
                    && node.children == expected.children
                    && s.graph.roots == expected.roots,
                "graph_relationship_mismatch",
            )?;
            graph_nodes += 1;
        }
        for expected in records
            .iter()
            .enumerate()
            .filter(|(i, e)| *i == 0 || e.children.len() > 1)
            .map(|(_, e)| *e)
        {
            let start = Instant::now();
            let c = r
                .expand_context(
                    &expected.id,
                    ContextOptions {
                        ancestors: 1,
                        descendants: 100,
                        max_depth: 1,
                        max_nodes: 201,
                        batch_id: Some(expected.batch_id.clone()),
                        branch: None,
                    },
                )
                .map_err(|e| e.0)?;
            graph_times.push(start.elapsed().as_secs_f64() * 1000.0);
            let mut nodes = BTreeSet::from([expected.node_key.clone()]);
            if let Some(p) = &expected.parent {
                nodes.insert(p.clone());
            }
            nodes.extend(expected.children.iter().take(100).cloned());
            ensure(
                c.nodes
                    .iter()
                    .map(|n| n.node.node_key.clone())
                    .collect::<BTreeSet<_>>()
                    == nodes,
                "context_relationship_mismatch",
            )?;
            ensure(
                c.nodes.iter().filter_map(|n| n.message.as_ref()).all(|m| {
                    m.sources
                        .iter()
                        .all(|s| s.archive.batch_id == expected.batch_id)
                }),
                "context_snapshot_mismatch",
            )?;
            graph_contexts += 1;
        }
    }
    let mut cases = vec![];
    let mut search_times = vec![];
    let mut total5 = 0.0;
    let mut total10 = 0.0;
    let mut denominator = 0;
    let mut empty = 0;
    let mut repeats = 0;
    for q in &input.queries {
        if !q.verified {
            continue;
        }
        let start = Instant::now();
        let response = r
            .search({
                let mut query = RetrievalQuery::new(&q.query);
                query.mode = q.mode;
                query
            })
            .map_err(|e| e.0)?;
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        for _ in 0..3 {
            let start = Instant::now();
            let repeat = r
                .search({
                    let mut query = RetrievalQuery::new(&q.query);
                    query.mode = q.mode;
                    query
                })
                .map_err(|e| e.0)?;
            search_times.push(start.elapsed().as_secs_f64() * 1000.0);
            ensure(repeat == response, "nondeterministic_search")?;
            repeats += 1;
        }
        let truth = q.expected.iter().collect::<BTreeSet<_>>();
        let correct5 = response
            .hits
            .iter()
            .take(5)
            .filter(|h| truth.contains(&h.canonical_id))
            .count();
        let correct10 = response
            .hits
            .iter()
            .take(10)
            .filter(|h| truth.contains(&h.canonical_id))
            .count();
        ensure(
            response
                .hits
                .iter()
                .all(|h| truth.contains(&h.canonical_id)),
            "search_false_positive",
        )?;
        let (recall5, recall10) = if truth.is_empty() {
            ensure(response.hits.is_empty(), "false_nonempty")?;
            empty += 1;
            (None, None)
        } else {
            denominator += 1;
            let a = correct5 as f64 / truth.len() as f64;
            let b = correct10 as f64 / truth.len() as f64;
            total5 += a;
            total10 += b;
            (Some(a), Some(b))
        };
        cases.push(json!({"case_id":q.case_id,"mode":q.mode,"query_digest":sha256(q.query.as_bytes()),"expected_count":truth.len(),"result_count":response.result_count,"returned_ids":response.hits.iter().map(|h|&h.canonical_id).collect::<Vec<_>>(),"recall_at_5":recall5,"recall_at_10":recall10,"hit_at_5":correct5>0,"hit_at_10":correct10>0,"first_query_ms":first_ms,"diagnostics":response.diagnostics}));
    }
    ensure(
        r.get_message(&"0".repeat(64)).map_err(|e| e.0)?.is_none(),
        "missing_id_not_none",
    )?;
    Ok(
        json!({"status":"PASS","snapshot_digest":r.snapshot_digest(),"canonical_records":input.records.len(),"indexed":indexed,"nonindexable":input.records.len()-indexed,"exact_success":input.records.len(),"source_success":sources,"conversation_count":conversations.len(),"graph_nodes_verified":graph_nodes,"contexts_verified":graph_contexts,"verified_nonempty_queries":denominator,"verified_empty_queries":empty,"deterministic_repeats":repeats,"macro_recall_at_5":total5/denominator as f64,"macro_recall_at_10":total10/denominator as f64,"cold_archive_cache_search_latency":timing(&cold_search),"cold_definition":"new HistoryReader cache; OS filesystem cache not flushed", "open_ms":open_ms,"first_exact_cache_miss_ms":exact.first(),"exact_latency":timing(&exact),"graph_latency":timing(&graph_times),"warm_search_latency":timing(&search_times),"cases":cases,"privacy":"no bodies or query plaintext in this report"}),
    )
}
fn main() {
    match run() {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(code) => {
            eprintln!("{}", json!({"error":code}));
            std::process::exit(1)
        }
    }
}
