//! Local C2 evaluation; stdout is body-free. Labels are independently source-derived.
use kouhai_bridge::{evidence::*, retrieval::*, sha256};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    time::Instant,
};
#[derive(Deserialize)]
struct Input {
    records: Vec<Record>,
    conversations: Vec<Conversation>,
    queries: Vec<Query>,
    naming: Naming,
}
#[derive(Deserialize)]
struct Record {
    id: String,
    conversation_id: String,
    batch_id: String,
    node_key: String,
    node_sha256: String,
    source_sha256: String,
    version_sha256: String,
    role: String,
    indexed: bool,
    has_reference: bool,
}
#[derive(Deserialize)]
struct Conversation {
    id: String,
    batch_id: String,
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    key: String,
    parent: Option<String>,
    children: Vec<String>,
    id: Option<String>,
}
#[derive(Deserialize)]
struct Query {
    case_id: String,
    query: String,
    mode: QueryMode,
    expected: Vec<String>,
    verified: bool,
}
#[derive(Deserialize)]
struct Naming {
    origin_id: String,
    context_ids: Vec<String>,
    direct_children: Vec<String>,
}
fn ensure(v: bool, code: &'static str) -> Result<(), &'static str> {
    if v {
        Ok(())
    } else {
        Err(code)
    }
}
fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
fn timing(v: &[f64]) -> Value {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return json!({"samples":0});
    }
    json!({"samples":v.len(),"p50_ms":v[((v.len()-1)as f64*0.5).ceil()as usize],"p95_ms":v[((v.len()-1)as f64*0.95).ceil()as usize]})
}
fn ids<'a>(v: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    v.map(str::to_owned).collect()
}
fn metric(got: &BTreeSet<String>, gold: &BTreeSet<String>) -> Value {
    let relevant = got.intersection(gold).count();
    json!({"relevant":relevant,"returned":got.len(),"gold":gold.len(),"precision":if got.is_empty(){None}else{Some(relevant as f64/got.len()as f64)},"recall":if gold.is_empty(){None}else{Some(relevant as f64/gold.len()as f64)}})
}
fn expand_gold(c: &Conversation, id: &str, o: &ReconstructionOptions) -> BTreeSet<String> {
    let by: BTreeMap<_, _> = c.nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let Some(origin) = c.nodes.iter().find(|n| n.id.as_deref() == Some(id)) else {
        return BTreeSet::new();
    };
    let mut selected = BTreeSet::from([origin.key.clone()]);
    let mut current = origin;
    for depth in 1..=o.ancestors {
        if depth > o.max_depth || selected.len() >= o.max_nodes {
            break;
        }
        let Some(parent) = current.parent.as_deref().and_then(|p| by.get(p)) else {
            break;
        };
        if !selected.insert(parent.key.clone()) {
            break;
        }
        current = parent;
    }
    let mut queue: VecDeque<_> = origin.children.iter().map(|c| (c.as_str(), 1)).collect();
    let mut count = 0;
    while let Some((key, depth)) = queue.pop_front() {
        if count >= o.descendants || depth > o.max_depth || selected.len() >= o.max_nodes {
            break;
        }
        if !selected.insert(key.into()) {
            continue;
        }
        if let Some(n) = by.get(key) {
            count += 1;
            for child in &n.children {
                queue.push_back((child, depth + 1));
            }
        }
    }
    c.nodes
        .iter()
        .filter(|n| selected.contains(&n.key))
        .filter_map(|n| n.id.clone())
        .collect()
}
// Budget-matched C1 + graph baseline: original C1 rank, identical whole-span bounds,
// no C2 ranking or diversity. Separate from the unbounded top-five baseline.
fn bounded_baseline(mut spans: Vec<EvidenceSpan>, o: &EvidenceOptions) -> BTreeSet<String> {
    spans.sort_by_key(|s| {
        (
            s.anchors
                .iter()
                .map(|a| a.original_rank)
                .min()
                .unwrap_or(usize::MAX),
            s.span_id.clone(),
        )
    });
    let mut observations = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut chars = 0;
    let mut selected = 0;
    let mut conversations = BTreeMap::<String, usize>::new();
    for s in spans {
        let new = s
            .messages
            .iter()
            .filter(|m| !observations.contains(&m.evidence_id))
            .collect::<Vec<_>>();
        let cost = new.iter().map(|m| m.character_count).sum::<usize>();
        if new.is_empty()
            || selected >= o.selection.max_spans
            || observations.len() + new.len() > o.selection.max_messages
            || chars + cost > o.selection.max_characters
            || conversations.get(&s.conversation_id).copied().unwrap_or(0)
                >= o.selection.max_per_conversation
        {
            continue;
        }
        chars += cost;
        selected += 1;
        *conversations.entry(s.conversation_id).or_default() += 1;
        for m in new {
            observations.insert(m.evidence_id.clone());
            ids.insert(m.canonical_id.clone());
        }
    }
    ids
}
fn run() -> Result<Value, &'static str> {
    let args = std::env::args().collect::<Vec<_>>();
    ensure(
        (3..=4).contains(&args.len()),
        "explicit_core_and_private_labels_required",
    )?;
    let input: Input =
        serde_json::from_slice(&std::fs::read(&args[2]).map_err(|_| "labels_unavailable")?)
            .map_err(|_| "invalid_labels")?;
    let labels: BTreeMap<_, _> = input.records.iter().map(|r| (r.id.as_str(), r)).collect();
    let graphs: BTreeMap<_, _> = input
        .conversations
        .iter()
        .map(|c| ((c.id.as_str(), c.batch_id.as_str()), c))
        .collect();
    let start = Instant::now();
    let reader = HistoryReader::open(Path::new(&args[1])).map_err(|e| e.0)?;
    let open_ms = ms(start);
    let p = EvidenceProcessor::new(&reader);
    let o = match args.get(3).map(String::as_str).unwrap_or("r1") {
        "c2" => EvidenceOptions::original_c2(),
        "r1" => EvidenceOptions::r1(),
        "r1-f1" => EvidenceOptions::r1_f1(),
        "default" => EvidenceOptions::default(),
        _ => return Err("invalid_runtime_policy"),
    };
    let mut times = BTreeMap::<&str, Vec<f64>>::new();
    let mut rows = vec![];
    let mut records_checked = 0;
    let mut edges_checked = 0;
    let mut forks_checked = 0;
    let mut repeat_count = 0;
    for case in &input.queries {
        ensure(case.verified, "unverified_labels_in_accuracy")?;
        let mut q = EvidenceQuery::new(&case.query);
        q.retrieval.mode = case.mode;
        q.retrieval.limit = 40;
        let start = Instant::now();
        let hits = reader.search(q.retrieval.clone()).map_err(|e| e.0)?;
        times.entry("c1_search").or_default().push(ms(start));
        let candidates = hits
            .hits
            .iter()
            .enumerate()
            .map(|(i, h)| Candidate::from_hit(h, i + 1))
            .collect::<Vec<_>>();
        let start = Instant::now();
        let reconstructed = p
            .reconstruct(&candidates, o.reconstruction.clone())
            .map_err(|e| e.0)?;
        times.entry("reconstruction").or_default().push(ms(start));
        let bounded_b = bounded_baseline(reconstructed.spans.clone(), &o);
        let start = Instant::now();
        let ranked = p
            .rank(&q, reconstructed.spans, &o.ranking)
            .map_err(|e| e.0)?;
        times
            .entry("ranking_with_source_replay")
            .or_default()
            .push(ms(start));
        let start = Instant::now();
        let _selection = p.select(&q, ranked.clone(), &o).map_err(|e| e.0)?;
        times
            .entry("selection_with_validation")
            .or_default()
            .push(ms(start));
        let start = Instant::now();
        let bundle = p.build_evidence_bundle(&q, &o).map_err(|e| e.0)?;
        times
            .entry("end_to_end_bundle")
            .or_default()
            .push(ms(start));
        let start = Instant::now();
        let mut materialized = BTreeMap::new();
        for selected in &bundle.selected_evidence {
            for record in p.resolve_span_messages(&selected.span).map_err(|e| e.0)? {
                materialized.insert(record.evidence_id.clone(), record);
            }
        }
        ensure(
            materialized.into_values().collect::<Vec<_>>() == bundle.records,
            "bundle_materialization_mismatch",
        )?;
        let _wire_bytes = serde_json::to_vec(&bundle).map_err(|_| "serialization")?;
        times
            .entry("bundle_record_resolution_plus_serialization")
            .or_default()
            .push(ms(start));
        for _ in 0..2 {
            let repeat = p.build_evidence_bundle(&q, &o).map_err(|e| e.0)?;
            ensure(repeat == bundle, "nondeterministic_bundle")?;
            repeat_count += 1;
        }
        ensure(
            bundle.budget.character_count <= o.selection.max_characters
                && bundle.records.len() <= o.selection.max_messages
                && bundle.selected_evidence.len() <= o.selection.max_spans,
            "budget_exceeded",
        )?;
        for record in &bundle.records {
            let m = &record.message;
            let gold = labels
                .get(m.canonical_id.as_str())
                .ok_or("invented_message")?;
            let value = serde_json::to_value(&m.record).map_err(|_| "serialization")?;
            ensure(
                m.record.mapping_key == gold.node_key,
                "source_node_key_changed",
            )?;
            ensure(
                sha256(&serde_json::to_vec(&value).map_err(|_| "serialization")?)
                    == gold.node_sha256,
                "source_node_changed",
            )?;
            ensure(
                m.sources.iter().any(|s| {
                    s.source_sha256 == gold.source_sha256
                        && s.version_sha256 == gold.version_sha256
                        && s.archive.batch_id == gold.batch_id
                }),
                "provenance_mismatch",
            )?;
            ensure(
                serde_json::to_value(&m.record.message.value().ok_or("no_message")?.role)
                    .map_err(|_| "serialization")?
                    == gold.role,
                "attribution_mismatch",
            )?;
            records_checked += 1;
        }
        for r in &bundle.selected_evidence {
            let g = graphs
                .get(&(
                    r.span.conversation_id.as_str(),
                    r.span.archive.batch_id.as_str(),
                ))
                .ok_or("invented_conversation")?;
            for e in &r.span.relationship_edges {
                ensure(
                    g.nodes.iter().any(|n| {
                        n.key == e.child && n.parent.as_deref() == Some(e.parent.as_str())
                    }),
                    "invented_edge",
                )?;
                edges_checked += 1;
            }
            for b in &r.span.branch_metadata {
                ensure(
                    g.nodes
                        .iter()
                        .any(|n| n.key == b.shared_ancestor && n.children == b.child_branches),
                    "branch_changed",
                )?;
                ensure(
                    b.exclusivity == "unknown" && b.regeneration_or_edit == "unknown",
                    "unproven_branch_semantics",
                )?;
                forks_checked += 1;
            }
        }
        let gold: BTreeSet<_> = case.expected.iter().cloned().collect();
        let mut context_gold = BTreeSet::new();
        for id in &gold {
            let r = labels[id.as_str()];
            let c = graphs[&(r.conversation_id.as_str(), r.batch_id.as_str())];
            context_gold.extend(expand_gold(c, id, &o.reconstruction));
        }
        let a = ids(hits.hits.iter().take(5).map(|h| h.canonical_id.as_str()));
        let start = Instant::now();
        let mut b = BTreeSet::new();
        for h in hits.hits.iter().take(5) {
            let ctx = reader
                .expand_context(
                    &h.canonical_id,
                    ContextOptions {
                        ancestors: o.reconstruction.ancestors,
                        descendants: o.reconstruction.descendants,
                        max_depth: o.reconstruction.max_depth,
                        max_nodes: o.reconstruction.max_nodes,
                        ..Default::default()
                    },
                )
                .map_err(|e| e.0)?;
            b.extend(
                ctx.nodes
                    .iter()
                    .filter_map(|n| n.message.as_ref().map(|m| m.canonical_id.clone())),
            );
        }
        times
            .entry("baseline_b_top5_expansion")
            .or_default()
            .push(ms(start));
        let c = ids(bundle
            .records
            .iter()
            .map(|r| r.message.canonical_id.as_str()));
        let ca = ids(bundle
            .selected_evidence
            .iter()
            .flat_map(|r| r.span.anchors.iter())
            .take(5)
            .map(|a| a.canonical_id.as_str()));
        let trace = if matches!(case.case_id.as_str(), "Q18" | "Q24") {
            let (traced, trace) = p
                .build_evidence_bundle_with_trace(
                    &q,
                    &o,
                    TraceOptions {
                        relevant_ids: context_gold.clone(),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.0)?;
            ensure(traced == bundle, "trace_changed_bundle")?;
            Some(trace)
        } else {
            None
        };
        rows.push(json!({"trace":trace,"budget_matched_b_ids":bounded_b,"c_ids":c,"case_id":case.case_id,"query_digest":sha256(case.query.as_bytes()),"verified_label_scope":"exact_lexical_anchors_and_source_graph_neighborhood_not_semantic_answers","candidates":hits.hits.len(),"selected_spans":bundle.selected_evidence.len(),"excluded_spans":bundle.exclusions.len(),"a_anchor_at_5":metric(&a,&gold),"c_selected_anchor_at_5":metric(&ca,&gold),"a_context":metric(&a,&context_gold),"b_context":metric(&b,&context_gold),"budget_matched_b_context":metric(&bounded_b,&context_gold),"context_recall_regression_vs_budget_matched_b":c.intersection(&context_gold).count()<bounded_b.intersection(&context_gold).count(),"c_context":metric(&c,&context_gold),"confirmation":bundle.confirmation,"budget_chars":bundle.budget.character_count,"b_messages":b.len(),"c_messages":c.len(),"context_recall_regression_vs_b":c.intersection(&context_gold).count()<b.intersection(&context_gold).count(),"selected_anchor_recall_regression_vs_a":ca.intersection(&gold).count()<a.intersection(&gold).count(),"exclusion_codes":bundle.exclusions.iter().map(|e|&e.reason).collect::<BTreeSet<_>>()}));
    }
    let mut q = EvidenceQuery::new("朝倉小春为什么叫这个名字？");
    q.intent = QueryIntent::HistoricalOrigin;
    q.retrieval.text = "朝倉 小春".into();
    q.retrieval.mode = QueryMode::LiteralPhrase;
    q.retrieval.limit = 40;
    let naming = p.build_evidence_bundle(&q, &o).map_err(|e| e.0)?;
    p.validate_bundle(&naming).map_err(|e| e.0)?;
    let nids = ids(naming
        .records
        .iter()
        .map(|r| r.message.canonical_id.as_str()));
    let expected: BTreeSet<_> = input.naming.context_ids.iter().cloned().collect();
    ensure(expected.is_subset(&nids), "naming_context_missing")?;
    ensure(
        naming.selected_evidence.first().is_some_and(|r| {
            r.span
                .anchors
                .iter()
                .any(|a| a.canonical_id == input.naming.origin_id)
        }),
        "origin_not_first",
    )?;
    ensure(
        input
            .naming
            .direct_children
            .iter()
            .all(|id| nids.contains(id)),
        "naming_branch_lost",
    )?;
    let proposal = naming
        .records
        .iter()
        .find(|r| r.message.canonical_id == input.naming.origin_id)
        .ok_or("naming_origin_missing")?;
    let naming_result = json!({"status":"PASS_source_context_and_origin_selection","origin_id":input.naming.origin_id,"conversation_id":proposal.message.conversation_id,"context_ids":input.naming.context_ids,"direct_child_ids":input.naming.direct_children,"source":proposal.message.sources,"ranking_reasons":naming.selected_evidence[0].reason_codes,"machine_confirmation":"conservative_unverified_unless_verbatim_grammar; bounded_manual_source_review_separate","natural_language_query_rewritten":false,"explicit_retrieval_phrase":"朝倉 小春"});
    let mut milestones = vec![];
    for term in ["BRIDGE-001-B7", "BRIDGE-001-B8", "BRIDGE-001-B9"] {
        let mut q = EvidenceQuery::new("KOUHAI Runtime 的历史导入进展到了哪一步？");
        q.intent = QueryIntent::CurrentState;
        q.retrieval.text = term.into();
        q.retrieval.mode = QueryMode::LiteralPhrase;
        let b = p.build_evidence_bundle(&q, &o).map_err(|e| e.0)?;
        milestones.push(json!({"term":term,"candidates":b.budget.candidate_count,"records":b.records.len(),"state_claim_generated":false}));
    }
    let partial = input
        .records
        .iter()
        .find(|r| r.has_reference && !r.indexed)
        .ok_or("partial_case_absent")?;
    let span = p
        .reconstruct(&[Candidate::exact(&partial.id)], o.reconstruction.clone())
        .map_err(|e| e.0)?;
    let ranked = p
        .rank(
            &EvidenceQuery::new("reference-only evidence"),
            span.spans,
            &o.ranking,
        )
        .map_err(|e| e.0)?;
    let raw = p.resolve_span_messages(&ranked[0].span).map_err(|e| e.0)?;
    let m = raw
        .iter()
        .find(|r| r.message.canonical_id == partial.id)
        .ok_or("partial_missing")?;
    ensure(
        message_text(&m.message).is_empty(),
        "fabricated_reference_text",
    )?;
    Ok(
        json!({"schema":"kouhai.c2.evaluation.v1","options":o,"snapshot_digest":reader.snapshot_digest(),"corpus_records":input.records.len(),"corpus_conversations":input.conversations.len(),"query_count":rows.len(),"queries":rows,"checks":{"source_records":records_checked,"attributions":records_checked,"edges":edges_checked,"fork_boundaries":forks_checked,"deterministic_repeats":repeat_count,"budget_compliant_queries":input.queries.len()},"naming":naming_result,"project_milestones":milestones,"partial":{"id":partial.id,"source":m.message.sources,"preservation_status":m.message.preservation_status,"uncertainty":ranked[0].uncertainty,"fabricated_text":false},"timings":times.iter().map(|(k,v)|(k.to_string(),timing(v))).collect::<BTreeMap<_,_>>(),"reader_open_ms":open_ms,"performance_environment":"release; same pinned reader; Archive cache initially empty; OS cache not flushed; stage replay costs included; no model calls"}),
    )
}
fn main() {
    match run() {
        Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap()),
        Err(code) => {
            eprintln!("{}", json!({"error":code}));
            std::process::exit(1);
        }
    }
}
