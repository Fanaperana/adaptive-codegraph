//! Every call the resolver linked or gave up on, as JSON, so an external
//! ground truth can score it.

use adaptive_codegraph_core::{model::SymbolId, service::Workspace};
use anyhow::Result;
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;

pub fn dump(repo: &Path) -> Result<()> {
    let mut ws = Workspace::open(&repo.canonicalize()?)?;
    ws.refresh(true)?;
    let store = ws.store();
    let mut at: HashMap<SymbolId, usize> = HashMap::new();
    let mut symbols = Vec::new();
    for s in store.graph.node_weights() {
        at.insert(s.id, symbols.len());
        symbols.push(json!([s.file, s.kind, s.name, s.span.start_line, s.span.end_line, s.container]));
    }
    let calls: Vec<_> = store
        .graph
        .edge_references()
        .filter(|e| matches!(e.weight().kind.as_str(), "calls" | "callback" | "renders"))
        .map(|e| {
            json!([
                at[&store.graph[e.source()].id],
                at[&store.graph[e.target()].id],
                e.weight().confidence
            ])
        })
        .collect();
    let unlinked: Vec<_> = store
        .unlinked
        .iter()
        .filter_map(|u| Some(json!([at.get(&u.from)?, u.name, u.line, u.ambiguous])))
        .collect();
    println!("{}", json!({ "symbols": symbols, "calls": calls, "unlinked": unlinked }));
    Ok(())
}
