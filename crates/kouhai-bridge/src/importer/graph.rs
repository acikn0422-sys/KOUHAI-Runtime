//! All-branch graph analysis. Node storage is sorted by mapping key (001-A).
//! Traversal is iterative root-first DFS over sorted effective children, then sorted
//! disconnected components. Only absent children are derived from parent pointers;
//! explicit children remain authoritative claims to validate, never repair.
//! Original mapping order comes from byte offsets. Never time-sort.
use super::{Adapted, Diagnostic, Graphed, Severity};
use crate::canonical::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphStatus {
    Tree,
    Forest,
    Empty,
    Unreliable,
    Unsupported,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphInfo {
    pub status: GraphStatus,
    /// All indices refer to the matching canonical Event.nodes vector.
    pub roots: Vec<usize>,
    pub branch_points: Vec<usize>,
    pub source_order: Vec<usize>,
    pub traversal: Vec<usize>,
    pub unreachable: Vec<usize>,
    /// Nodes whose absent children were derived from parent pointers, including leaves.
    /// This analysis sidecar never changes the original canonical Field::Missing.
    pub parent_derived_children: Vec<usize>,
}
fn diagnostic(out: &mut Vec<Diagnostic>, code: &'static str, severity: Severity, raw: &Locator) {
    out.push(Diagnostic {
        code,
        severity,
        raw: raw.clone(),
    });
}
fn issue(out: &mut Vec<Issue>, code: IssueCode, raw: &Locator) {
    out.push(Issue {
        code,
        raw: raw.clone(),
    });
}
fn walk(
    start: usize,
    edges: &[BTreeSet<usize>],
    visited: &mut BTreeSet<usize>,
    order: &mut Vec<usize>,
) {
    let mut stack = vec![start];
    while let Some(i) = stack.pop() {
        if visited.insert(i) {
            order.push(i);
            stack.extend(edges[i].iter().rev().copied());
        }
    }
}
/// Three-color iterative DFS detects cycles in every component, including child-only
/// cycles. The union also detects incompatible parent and child claims without repairing them.
fn cyclic(edges: &[BTreeSet<usize>]) -> bool {
    let mut color = vec![0; edges.len()];
    for start in 0..edges.len() {
        let mut stack = vec![(start, false)];
        while let Some((i, leave)) = stack.pop() {
            if leave {
                color[i] = 2;
                continue;
            }
            if color[i] == 1 {
                return true;
            }
            if color[i] == 2 {
                continue;
            }
            color[i] = 1;
            stack.push((i, true));
            stack.extend(edges[i].iter().rev().map(|&j| (j, false)));
        }
    }
    false
}

pub fn build(mut adapted: Adapted) -> Graphed {
    let mut diagnostics = vec![];
    let mut graphs = vec![];
    for e in &mut adapted.canonical.events {
        graphs.push(analyze(e, &mut adapted.canonical.issues, &mut diagnostics));
    }
    Graphed {
        adapted,
        graphs,
        diagnostics,
    }
}

fn analyze(e: &mut Event, issues: &mut Vec<Issue>, diagnostics: &mut Vec<Diagnostic>) -> GraphInfo {
    let mut info = GraphInfo {
        status: GraphStatus::Tree,
        roots: vec![],
        branch_points: vec![],
        source_order: (0..e.nodes.len()).collect(),
        traversal: vec![],
        unreachable: vec![],
        parent_derived_children: vec![],
    };
    info.source_order.sort_by_key(|&i| match &e.nodes[i].raw {
        Locator::Json { byte_range, .. } | Locator::Bytes { byte_range } => byte_range[0],
    });
    if e.kind == EventKind::OpaqueDocument
        || issues
            .iter()
            .any(|i| i.code == IssueCode::UnsupportedMapping && i.raw == e.raw)
    {
        info.status = GraphStatus::Unsupported;
        return info;
    }
    let by_key: BTreeMap<_, _> = e
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.mapping_key.as_str(), i))
        .collect();
    let mut embedded: BTreeMap<&str, usize> = BTreeMap::new();
    for n in &e.nodes {
        if let Some(id) = n.embedded_id.value() {
            *embedded.entry(id).or_default() += 1;
        }
    }
    let mut effective = vec![BTreeSet::new(); e.nodes.len()];
    let mut union = effective.clone();
    let mut invalid = false;
    for (i, n) in e.nodes.iter().enumerate() {
        if n.embedded_id
            .value()
            .is_some_and(|id| embedded[id.as_str()] > 1)
        {
            diagnostic(
                diagnostics,
                "duplicate_source_node_id",
                Severity::Unreliable,
                &n.raw,
            );
        }
        match &n.message {
            Field::Null => diagnostic(diagnostics, "structural_node", Severity::Unusual, &n.raw),
            Field::Missing => diagnostic(
                diagnostics,
                "missing_message_payload",
                Severity::Recoverable,
                &n.raw,
            ),
            Field::Unknown { .. } => diagnostic(
                diagnostics,
                "unsupported_message_payload",
                Severity::Recoverable,
                &n.raw,
            ),
            _ => (),
        }
        match &n.parent {
            Field::Null => info.roots.push(i),
            Field::Value { value } => match by_key.get(value.as_str()) {
                None => {
                    invalid = true;
                    issue(issues, IssueCode::DanglingParent, &n.raw);
                }
                Some(&p) => {
                    union[p].insert(i);
                    match &e.nodes[p].children {
                        Field::Missing => {
                            effective[p].insert(i);
                        }
                        Field::Value { value } if value.contains(&n.mapping_key) => {}
                        _ => {
                            invalid = true;
                            issue(issues, IssueCode::EdgeMismatch, &n.raw);
                        }
                    }
                }
            },
            _ => {
                invalid = true;
                issue(issues, IssueCode::MissingField, &n.raw);
            }
        }
        match &n.children {
            Field::Missing => {
                info.parent_derived_children.push(i);
                diagnostic(
                    diagnostics,
                    "parent_derived_children",
                    Severity::Unusual,
                    &n.raw,
                );
            }
            Field::Null | Field::Unknown { .. } => {
                invalid = true;
                issue(issues, IssueCode::MissingField, &n.raw);
            }
            Field::Value { value: children } => {
                let mut seen = BTreeSet::new();
                for key in children {
                    if !seen.insert(key) {
                        invalid = true;
                        issue(issues, IssueCode::EdgeMismatch, &n.raw);
                    }
                    match by_key.get(key.as_str()) {
                        None => {
                            invalid = true;
                            issue(issues, IssueCode::DanglingChild, &n.raw);
                        }
                        Some(&c) => {
                            effective[i].insert(c);
                            union[i].insert(c);
                            if e.nodes[c].parent.value() != Some(&n.mapping_key) {
                                invalid = true;
                                issue(issues, IssueCode::EdgeMismatch, &n.raw);
                            }
                        }
                    }
                }
            }
        }
    }
    // Parent-derived children may appear later in mapping-key order, so inspect
    // branch points only after every parent and explicit children claim is read.
    info.branch_points = (0..e.nodes.len())
        .filter(|&i| effective[i].len() > 1)
        .collect();
    if cyclic(&union) {
        invalid = true;
        issue(issues, IssueCode::Cycle, &e.raw);
    }
    let mut visited = BTreeSet::new();
    for &r in &info.roots {
        walk(r, &effective, &mut visited, &mut info.traversal);
    }
    info.unreachable = (0..e.nodes.len())
        .filter(|i| !visited.contains(i))
        .collect();
    for &i in &info.unreachable {
        diagnostic(
            diagnostics,
            "unreachable_node",
            Severity::Unreliable,
            &e.nodes[i].raw,
        );
        walk(i, &effective, &mut visited, &mut info.traversal);
    }
    if !info.unreachable.is_empty() {
        invalid = true;
    }
    if e.nodes.is_empty() {
        issue(issues, IssueCode::EmptyMapping, &e.raw);
    }
    if info.roots.len() != 1 {
        issue(issues, IssueCode::InvalidRootCount, &e.raw);
    }
    info.status = if e.nodes.is_empty() {
        GraphStatus::Empty
    } else if invalid || info.roots.is_empty() {
        GraphStatus::Unreliable
    } else if info.roots.len() > 1 {
        diagnostic(diagnostics, "multiple_roots", Severity::Unusual, &e.raw);
        GraphStatus::Forest
    } else {
        GraphStatus::Tree
    };
    let current = e
        .current_node
        .value()
        .and_then(|k| by_key.get(k.as_str()))
        .copied();
    if current.is_none() {
        issue(issues, IssueCode::InvalidCurrentNode, &e.raw);
    }
    e.active_path = ActivePath {
        status: PathStatus::Unresolved,
        node_keys: vec![],
    };
    if info.status == GraphStatus::Tree && current.is_some() {
        let mut next = current;
        while let Some(i) = next {
            e.active_path.node_keys.push(e.nodes[i].mapping_key.clone());
            next = e.nodes[i]
                .parent
                .value()
                .and_then(|k| by_key.get(k.as_str()))
                .copied();
        }
        e.active_path.node_keys.reverse();
        e.active_path.status = PathStatus::Resolved;
    } else {
        issue(issues, IssueCode::PathUnresolved, &e.raw);
    }
    // Timestamps are observations, not sorting evidence. Report inversions, preserve equality.
    for n in &e.nodes {
        if let (Some(parent), Some(m)) = (
            n.parent.value().and_then(|p| by_key.get(p.as_str())),
            n.message.value(),
        ) {
            if let Some(pm) = e.nodes[*parent].message.value() {
                if let (
                    Timestamp::UnixSeconds { lexeme: a },
                    Timestamp::UnixSeconds { lexeme: b },
                ) = (&pm.create_time, &m.create_time)
                {
                    if let (Some(a), Some(b)) =
                        (super::number::decimal(a), super::number::decimal(b))
                    {
                        if super::number::compare(&a, &b).is_gt() {
                            diagnostic(
                                diagnostics,
                                "timestamp_precedes_parent",
                                Severity::Unusual,
                                &m.raw,
                            );
                        }
                    }
                }
            }
        }
    }
    info
}
