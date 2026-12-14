use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphNode {
    pub node_key: String,
    pub node_identity: Identity,
    pub canonical_id: Option<String>,
    pub parent: Field<String>,
    pub children: Vec<String>,
    pub source_children: Field<Vec<String>>,
    pub structural: bool,
    pub on_active_path: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GraphView {
    pub nodes: Vec<GraphNode>,
    pub roots: Vec<String>,
    pub diagnostics: Vec<RetrievalDiagnostic>,
}
impl GraphView {
    pub fn from_event(e: &Event) -> Result<Self> {
        let keys: BTreeSet<_> = e.nodes.iter().map(|n| n.mapping_key.as_str()).collect();
        if keys.len() != e.nodes.len() {
            return Err(Error("duplicate_graph_node"));
        }
        let mut children: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        let mut roots = vec![];
        let mut diagnostics = vec![];
        for n in &e.nodes {
            match &n.parent {
                Field::Value { value: p } => {
                    children.entry(p).or_default().push(n.mapping_key.clone());
                    if !keys.contains(p.as_str()) {
                        diagnostics.push(RetrievalDiagnostic::new(
                            "missing_parent",
                            Some(&n.mapping_key),
                        ));
                        diagnostics.push(RetrievalDiagnostic::new(
                            "orphan_node",
                            Some(&n.mapping_key),
                        ));
                    }
                }
                Field::Null => roots.push(n.mapping_key.clone()),
                Field::Missing => diagnostics.push(RetrievalDiagnostic::new(
                    "parent_unspecified",
                    Some(&n.mapping_key),
                )),
                Field::Unknown { .. } => diagnostics.push(RetrievalDiagnostic::new(
                    "unsupported_relation",
                    Some(&n.mapping_key),
                )),
            }
            if let Some(explicit) = n.children.value() {
                for child in explicit {
                    if !keys.contains(child.as_str()) {
                        diagnostics.push(RetrievalDiagnostic::new(
                            "unavailable_child_target",
                            Some(&n.mapping_key),
                        ));
                    } else if e
                        .nodes
                        .iter()
                        .find(|other| &other.mapping_key == child)
                        .and_then(|other| other.parent.value())
                        != Some(&n.mapping_key)
                    {
                        diagnostics.push(RetrievalDiagnostic::new(
                            "unsupported_child_relation",
                            Some(&n.mapping_key),
                        ));
                    }
                }
            }
        }
        for v in children.values_mut() {
            v.sort();
            v.dedup();
        }
        roots.sort();
        if roots.len() > 1 {
            diagnostics.push(RetrievalDiagnostic::new("multiple_roots", None));
        }
        if roots.is_empty() {
            diagnostics.push(RetrievalDiagnostic::new("no_explicit_root", None));
        }
        let mut nodes = vec![];
        for n in &e.nodes {
            nodes.push(GraphNode {
                node_key: n.mapping_key.clone(),
                node_identity: n.identity.clone(),
                canonical_id: n
                    .message
                    .value()
                    .map(|m| key(&m.identity).map(str::to_owned))
                    .transpose()?,
                parent: n.parent.clone(),
                children: children
                    .get(n.mapping_key.as_str())
                    .cloned()
                    .unwrap_or_default(),
                source_children: n.children.clone(),
                structural: n.message.value().is_none(),
                on_active_path: e.active_path.node_keys.contains(&n.mapping_key),
            });
        }
        nodes.sort_by(|a, b| a.node_key.cmp(&b.node_key));
        Ok(Self {
            nodes,
            roots,
            diagnostics,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContextOptions {
    /// Numbers of nodes (including structural nodes), not inferred conversation turns.
    pub ancestors: usize,
    pub descendants: usize,
    pub max_depth: usize,
    pub max_nodes: usize,
    /// Select a recorded snapshot explicitly. Default is the message's first committed batch.
    pub batch_id: Option<String>,
    /// Optional direct child branch of the focal node; never follows current_node implicitly.
    pub branch: Option<String>,
}
impl Default for ContextOptions {
    fn default() -> Self {
        Self {
            ancestors: 3,
            descendants: 2,
            max_depth: 16,
            max_nodes: 32,
            batch_id: None,
            branch: None,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextNode {
    pub relation: String,
    pub depth: usize,
    pub node: GraphNode,
    pub message: Option<CanonicalMessage>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationContext {
    pub schema_version: String,
    pub canonical_id: String,
    pub conversation_id: String,
    pub snapshot_digest: String,
    pub archive: ArchiveLocator,
    pub roots: Vec<String>,
    pub nodes: Vec<ContextNode>,
    pub truncated: bool,
    pub diagnostics: Vec<RetrievalDiagnostic>,
    pub trust: String,
}
// Selection is independently testable on damaged synthetic graphs, even though the importer
// correctly refuses to publish cycles and missing-parent imports.
type Selection = (Vec<(String, String, usize)>, bool, Vec<RetrievalDiagnostic>);
fn select(g: &GraphView, focal: &str, o: &ContextOptions) -> Result<Selection> {
    if o.ancestors > 100
        || o.descendants > 100
        || o.max_depth == 0
        || o.max_depth > 64
        || o.max_nodes == 0
        || o.max_nodes > 201
    {
        return Err(Error("invalid_context_bounds"));
    }
    let by_key: BTreeMap<_, _> = g.nodes.iter().map(|n| (n.node_key.as_str(), n)).collect();
    let origin = by_key.get(focal).ok_or(Error("unavailable_graph_target"))?;
    if o.branch
        .as_ref()
        .is_some_and(|b| !origin.children.contains(b))
    {
        return Err(Error("invalid_branch"));
    }
    let mut out = vec![(focal.into(), "self".into(), 0)];
    let mut seen = BTreeSet::from([focal.to_string()]);
    let mut diagnostics = vec![];
    let mut truncated = false;
    let mut current = *origin;
    for depth in 1..=o.ancestors {
        let Some(parent) = current.parent.value() else {
            break;
        };
        if depth > o.max_depth || out.len() >= o.max_nodes {
            truncated = true;
            break;
        }
        if !seen.insert(parent.clone()) {
            diagnostics.push(RetrievalDiagnostic::new("cycle_detected", Some(parent)));
            break;
        }
        let Some(node) = by_key.get(parent.as_str()) else {
            diagnostics.push(RetrievalDiagnostic::new(
                "unavailable_parent_target",
                Some(parent),
            ));
            break;
        };
        out.push((
            parent.clone(),
            if depth == 1 { "parent" } else { "ancestor" }.into(),
            depth,
        ));
        current = node;
    }
    if o.ancestors > 0
        && current.parent.value().is_some()
        && out
            .iter()
            .filter(|(_, r, _)| r == "parent" || r == "ancestor")
            .count()
            >= o.ancestors
    {
        truncated = true;
    }
    let mut queue = VecDeque::new();
    for child in &origin.children {
        if o.branch.as_ref().is_none_or(|b| b == child) {
            queue.push_back((child.clone(), 1));
        }
    }
    let mut emitted = 0;
    while let Some((id, depth)) = queue.pop_front() {
        if emitted >= o.descendants || out.len() >= o.max_nodes || depth > o.max_depth {
            truncated = true;
            break;
        }
        if !seen.insert(id.clone()) {
            diagnostics.push(RetrievalDiagnostic::new("cycle_detected", Some(&id)));
            continue;
        }
        let Some(node) = by_key.get(id.as_str()) else {
            diagnostics.push(RetrievalDiagnostic::new(
                "unavailable_child_target",
                Some(&id),
            ));
            continue;
        };
        out.push((
            id.clone(),
            if depth == 1 { "child" } else { "descendant" }.into(),
            depth,
        ));
        emitted += 1;
        for child in &node.children {
            queue.push_back((child.clone(), depth + 1));
        }
    }
    Ok((out, truncated, diagnostics))
}
pub(super) fn expand(
    reader: &HistoryReader,
    id: &str,
    o: ContextOptions,
) -> Result<ConversationContext> {
    valid_id(id)?;
    if let Some(batch) = &o.batch_id {
        valid_id(batch)?;
    }
    let loc = core_result(
        reader
            .core
            .store
            .retrieval_location(id, o.batch_id.as_deref()),
    )?
    .ok_or(Error("message_not_found"))?;
    let (c, source) = reader.resolve(&loc)?;
    let event = &c.events[loc.event_index];
    let graph = GraphView::from_event(event)?;
    let focal = &event.nodes[loc.node_index].mapping_key;
    let (selected, truncated, mut diagnostics) = select(&graph, focal, &o)?;
    diagnostics.extend(graph.diagnostics.clone());
    let mut nodes = vec![];
    for (node_key, relation, depth) in selected {
        let node = graph
            .nodes
            .iter()
            .find(|n| n.node_key == node_key)
            .unwrap()
            .clone();
        let message = match &node.canonical_id {
            Some(id) => reader.get_in_batch(id, Some(&loc.batch_id))?,
            None => None,
        };
        if node.canonical_id.is_some() && message.is_none() {
            diagnostics.push(RetrievalDiagnostic::new(
                "unavailable_message_target",
                Some(&node_key),
            ));
        }
        nodes.push(ContextNode {
            relation,
            depth,
            node,
            message,
        });
    }
    Ok(ConversationContext {
        schema_version: FORMAT.into(),
        canonical_id: id.into(),
        conversation_id: loc.conversation_id,
        snapshot_digest: reader.snapshot_digest.clone(),
        archive: source.archive,
        roots: graph.roots,
        nodes,
        truncated,
        diagnostics,
        trust: TRUST.into(),
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn graph(parents: &[(&str, Field<String>)]) -> GraphView {
        let e:Event=serde_json::from_value(serde_json::json!({"kind":"conversation_snapshot","occurrence_key":"synthetic","external_id":{"state":"missing"},"identity":{"state":"unresolved"},"title":{"state":"missing"},"create_time":{"state":"missing"},"update_time":{"state":"missing"},"current_node":{"state":"missing"},"nodes":parents.iter().map(|(k,p)|serde_json::json!({"mapping_key":k,"embedded_id":{"state":"missing"},"identity":{"state":"unresolved"},"parent":p,"children":{"state":"missing"},"message":{"state":"null"},"raw":{"kind":"bytes","byte_range":[0,0]},"unhandled":[]})).collect::<Vec<_>>(),"active_path":{"status":"unresolved","node_keys":[]},"raw":{"kind":"bytes","byte_range":[0,0]},"unhandled":[]})).unwrap();
        GraphView::from_event(&e).unwrap()
    }
    #[test]
    fn missing_multiple_unsupported_and_cycles_are_diagnosed() {
        let p = |s: &str| Field::Value { value: s.into() };
        let g = graph(&[
            ("a", p("b")),
            ("b", p("a")),
            ("orphan", p("absent")),
            ("r1", Field::Null),
            ("r2", Field::Null),
            (
                "x",
                Field::Unknown {
                    raw: crate::canonical::Locator::Bytes { byte_range: [0, 0] },
                },
            ),
        ]);
        for code in [
            "multiple_roots",
            "missing_parent",
            "orphan_node",
            "unsupported_relation",
        ] {
            assert!(g.diagnostics.iter().any(|d| d.code == code));
        }
        let (_, _, d) = select(
            &g,
            "a",
            &ContextOptions {
                ancestors: 100,
                descendants: 100,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(d.iter().any(|d| d.code == "cycle_detected"));
        let (_, _, d) = select(&g, "orphan", &ContextOptions::default()).unwrap();
        assert!(d.iter().any(|d| d.code == "unavailable_parent_target"));
    }
}
