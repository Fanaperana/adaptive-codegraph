//! # Graph Store
//!
//! Holds per-file facts plus the resolved symbol graph (petgraph) with side
//! indexes for O(1) lookup by ID, file, and name. Persistence via bincode.

use crate::extract::LangProfile;
use crate::model::{Binding, Edge, FileFacts, Import, RawRef, Span, Symbol, SymbolId};
use crate::resolve::{self, Package, ResolveStats, Unlinked};
use ahash::{AHashMap, AHashSet};
use petgraph::stable_graph::{NodeIndex, StableDiGraph};
use petgraph::visit::{EdgeRef, IntoEdgeReferences};
use petgraph::Direction;
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufWriter, Write};
use std::path::Path;

/// Bump when the on-disk format changes; older indexes must be rebuilt.
pub const FORMAT_VERSION: u32 = 6;

const GRAPH_FILE: &str = "graph.bin";
const DETAILS_FILE: &str = "refs.bin";
/// Files per section: sections are decoded in parallel.
const FILES_PER_SECTION: usize = 64;
const EDGES_PER_SECTION: usize = 16_384;

/// Data carried by a graph edge.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EdgeData {
    pub kind: String,
    /// 1 = guess, 2 = inferred, 3 = certain. See `model::confidence`.
    pub confidence: u8,
    /// 0-based line of the first occurrence.
    pub line: u32,
    /// Number of occurrences.
    pub count: u32,
}

/// Everything in `graph.bin` that is not a symbol or an edge.
#[derive(Serialize, Deserialize)]
struct Head {
    profiles: HashMap<String, LangProfile>,
    packages: Vec<Package>,
    stats: ResolveStats,
    unlinked: Vec<Unlinked>,
}

/// One file in `graph.bin`: enough to answer queries.
#[derive(Serialize, Deserialize)]
struct FileSymbols<'a> {
    file: Cow<'a, str>,
    lang: Cow<'a, str>,
    mtime: u128,
    size: u64,
    symbols: Cow<'a, [Symbol]>,
}

/// [`FileSymbols`] without copying a string: the same bytes, borrowed.
#[derive(Deserialize)]
struct FileView<'a> {
    file: &'a str,
    lang: &'a str,
    mtime: u128,
    size: u64,
    #[serde(borrow)]
    symbols: Vec<SymbolView<'a>>,
}

/// [`Symbol`] as stored, borrowed. Field order must match.
#[derive(Deserialize)]
struct SymbolView<'a> {
    id: SymbolId,
    lang: &'a str,
    kind: &'a str,
    name: &'a str,
    fqname: &'a str,
    file: &'a str,
    span: Span,
    signature: Option<&'a str>,
    doc: Option<&'a str>,
    container: Option<&'a str>,
    type_hint: Option<&'a str>,
    parent: Option<SymbolId>,
}

impl SymbolView<'_> {
    fn to_symbol(&self) -> Symbol {
        let owned = |s: Option<&str>| s.map(str::to_string);
        Symbol {
            id: self.id,
            lang: self.lang.into(),
            kind: self.kind.into(),
            name: self.name.into(),
            fqname: self.fqname.into(),
            file: self.file.into(),
            span: self.span.clone(),
            signature: owned(self.signature),
            doc: owned(self.doc),
            container: owned(self.container),
            type_hint: owned(self.type_hint),
            parent: self.parent,
        }
    }
}

/// Which symbols [`Store::load_slice`] keeps.
#[derive(Default)]
pub struct Slice {
    pub names: AHashSet<String>,
    pub ids: AHashSet<SymbolId>,
    /// Ends of file paths, such as `src/store.rs`: the whole file is kept.
    pub paths: Vec<String>,
}

impl Slice {
    fn has_file(&self, file: &str) -> bool {
        self.paths.iter().any(|p| ends_with_path(file, p))
    }
}

/// Whether `file` is `path`, or ends with it at a folder boundary.
pub fn ends_with_path(file: &str, path: &str) -> bool {
    file.strip_suffix(path).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
}

/// One file in `refs.bin`: raw facts that only re-resolution needs.
#[derive(Serialize, Deserialize)]
struct FileDetails<'a> {
    file: Cow<'a, str>,
    refs: Cow<'a, [RawRef]>,
    imports: Cow<'a, [Import]>,
    bindings: Cow<'a, [Binding]>,
}

/// The in-memory graph with side indexes.
#[derive(Default)]
pub struct Store {
    pub graph: StableDiGraph<Symbol, EdgeData>,
    pub by_id: AHashMap<SymbolId, NodeIndex>,
    pub by_file: AHashMap<String, Vec<SymbolId>>,
    pub by_name_ci: AHashMap<String, Vec<SymbolId>>,
    /// Raw per-file facts, keyed by workspace-relative path. After
    /// [`Store::load`] they hold only file stamps, until
    /// [`Store::load_details`] reads the rest.
    pub facts: BTreeMap<String, FileFacts>,
    pub profiles: HashMap<String, LangProfile>,
    /// Package / crate roots (for cross-package imports).
    pub packages: Vec<Package>,
    pub stats: ResolveStats,
    /// Calls the resolver could not link (possible callers).
    pub unlinked: Vec<Unlinked>,
    /// Set while the raw facts are still on disk: the stamp that `refs.bin`
    /// must carry to belong to this graph.
    details_on_disk: Option<u64>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a store from per-file facts, resolving all references.
    pub fn from_facts(facts: BTreeMap<String, FileFacts>, profiles: HashMap<String, LangProfile>) -> Self {
        Self::from_facts_with_packages(facts, profiles, Vec::new())
    }

    /// Like [`Store::from_facts`], with declared package roots.
    pub fn from_facts_with_packages(
        facts: BTreeMap<String, FileFacts>,
        profiles: HashMap<String, LangProfile>,
        packages: Vec<Package>,
    ) -> Self {
        let mut s = Self {
            facts,
            profiles,
            packages,
            ..Default::default()
        };
        s.rebuild();
        s
    }

    /// Rebuild the graph from `facts` (re-runs resolution).
    pub fn rebuild(&mut self) {
        self.graph = StableDiGraph::new();
        self.by_id.clear();
        self.by_file.clear();
        self.by_name_ci.clear();
        let syms: Vec<Symbol> = self.facts.values().flat_map(|f| f.symbols.iter().cloned()).collect();
        for s in syms {
            self.insert_symbol(s);
        }
        let (edges, stats, unlinked) = resolve::resolve(&self.facts, &self.profiles, &self.packages);
        for e in edges {
            self.add_edge_raw(e);
        }
        self.stats = stats;
        self.unlinked = unlinked;
    }

    /// Insert a symbol into the graph. Returns the node index. Inserting an
    /// ID that already exists returns the existing node.
    pub fn insert_symbol(&mut self, sym: Symbol) -> NodeIndex {
        if let Some(&nx) = self.by_id.get(&sym.id) {
            return nx;
        }
        let id = sym.id;
        let file = sym.file.clone();
        let name_lower = sym.name.to_lowercase();

        let nx = self.graph.add_node(sym);
        self.by_id.insert(id, nx);
        self.by_file.entry(file).or_default().push(id);
        self.by_name_ci.entry(name_lower).or_default().push(id);
        nx
    }

    fn add_edge_raw(&mut self, edge: Edge) -> bool {
        let (Some(&a), Some(&b)) = (self.by_id.get(&edge.from), self.by_id.get(&edge.to)) else {
            return false;
        };
        self.graph.add_edge(
            a,
            b,
            EdgeData {
                kind: edge.kind,
                confidence: edge.confidence,
                line: edge.line,
                count: edge.count,
            },
        );
        true
    }

    /// Insert an edge, merging with an existing edge of the same kind between
    /// the same symbols. Both endpoints must already exist.
    pub fn insert_edge(&mut self, edge: Edge) -> bool {
        let (Some(&a), Some(&b)) = (self.by_id.get(&edge.from), self.by_id.get(&edge.to)) else {
            return false;
        };
        let existing = self
            .graph
            .edges_connecting(a, b)
            .find(|e| e.weight().kind == edge.kind)
            .map(|e| e.id());
        if let Some(eid) = existing {
            let w = &mut self.graph[eid];
            w.confidence = w.confidence.max(edge.confidence);
            w.line = w.line.min(edge.line);
            w.count += edge.count;
            return true;
        }
        self.add_edge_raw(edge)
    }

    /// Look up a symbol by ID.
    pub fn get(&self, id: &SymbolId) -> Option<&Symbol> {
        self.by_id.get(id).map(|&nx| &self.graph[nx])
    }

    /// Find symbols whose name contains `needle` (case-insensitive).
    pub fn find_by_name(&self, needle: &str) -> Vec<&Symbol> {
        let needle_lower = needle.to_lowercase();
        let mut results = Vec::new();
        for (name, ids) in &self.by_name_ci {
            if name.contains(&needle_lower) {
                for id in ids {
                    if let Some(sym) = self.get(id) {
                        results.push(sym);
                    }
                }
            }
        }
        // Exact matches first, then shorter names, then stable order.
        results.sort_by(|a, b| {
            let ea = a.name.eq_ignore_ascii_case(needle);
            let eb = b.name.eq_ignore_ascii_case(needle);
            eb.cmp(&ea).then(a.name.len().cmp(&b.name.len())).then(a.fqname.cmp(&b.fqname))
        });
        results
    }

    /// Find symbols whose name matches `needle` exactly (case-insensitive).
    pub fn find_by_name_exact(&self, needle: &str) -> Vec<&Symbol> {
        let needle_lower = needle.to_lowercase();
        if let Some(ids) = self.by_name_ci.get(&needle_lower) {
            ids.iter().filter_map(|id| self.get(id)).collect()
        } else {
            Vec::new()
        }
    }

    /// Find symbols by name, filtered by kind and/or language.
    pub fn find_filtered(&self, needle: &str, kind: Option<&str>, lang: Option<&str>) -> Vec<&Symbol> {
        self.find_by_name(needle)
            .into_iter()
            .filter(|s| kind.is_none_or(|k| s.kind == k))
            .filter(|s| lang.is_none_or(|l| s.lang == l))
            .collect()
    }

    /// All incoming edges of a symbol.
    pub fn edges_in(&self, id: &SymbolId) -> Vec<(&Symbol, &EdgeData)> {
        let Some(&nx) = self.by_id.get(id) else {
            return Vec::new();
        };
        self.graph
            .edges_directed(nx, Direction::Incoming)
            .map(|e| (&self.graph[e.source()], e.weight()))
            .collect()
    }

    /// All outgoing edges of a symbol.
    pub fn edges_out(&self, id: &SymbolId) -> Vec<(&Symbol, &EdgeData)> {
        let Some(&nx) = self.by_id.get(id) else {
            return Vec::new();
        };
        self.graph
            .edges_directed(nx, Direction::Outgoing)
            .map(|e| (&self.graph[e.target()], e.weight()))
            .collect()
    }

    /// Symbols that call the given symbol.
    pub fn callers(&self, id: &SymbolId) -> Vec<(&Symbol, &EdgeData)> {
        let mut v: Vec<_> = self.edges_in(id).into_iter().filter(|(_, e)| e.kind == "calls").collect();
        v.sort_by(|a, b| (&a.0.file, a.1.line).cmp(&(&b.0.file, b.1.line)));
        v
    }

    /// Symbols called by the given symbol.
    pub fn callees(&self, id: &SymbolId) -> Vec<(&Symbol, &EdgeData)> {
        let mut v: Vec<_> = self.edges_out(id).into_iter().filter(|(_, e)| e.kind == "calls").collect();
        v.sort_by_key(|(_, e)| e.line);
        v
    }

    /// Direct children (members) of a symbol.
    pub fn children(&self, id: &SymbolId) -> Vec<&Symbol> {
        let Some(sym) = self.get(id) else { return Vec::new() };
        let mut v: Vec<&Symbol> = self
            .by_file
            .get(&sym.file)
            .map(|ids| ids.iter().filter_map(|i| self.get(i)).filter(|s| s.parent == Some(*id)).collect())
            .unwrap_or_default();
        v.sort_by_key(|s| s.span.start_byte);
        v
    }

    /// Every edge in the graph.
    pub fn all_edges(&self) -> Vec<Edge> {
        self.graph
            .edge_references()
            .map(|e| Edge {
                from: self.graph[e.source()].id,
                to: self.graph[e.target()].id,
                kind: e.weight().kind.clone(),
                confidence: e.weight().confidence,
                line: e.weight().line,
                count: e.weight().count,
            })
            .collect()
    }

    /// Remove all symbols from a given file. Returns the number removed.
    pub fn remove_file(&mut self, file: &str) -> usize {
        self.facts.remove(file);
        let mut removed = 0;
        if let Some(ids) = self.by_file.remove(file) {
            for id in &ids {
                if let Some(nx) = self.by_id.remove(id) {
                    let name = self.graph[nx].name.to_lowercase();
                    self.graph.remove_node(nx);
                    removed += 1;
                    if let Some(v) = self.by_name_ci.get_mut(&name) {
                        v.retain(|x| x != id);
                    }
                }
            }
        }
        removed
    }

    pub fn symbol_count(&self) -> usize {
        self.graph.node_count()
    }

    /// Total number of edges.
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    pub fn file_count(&self) -> usize {
        self.facts.len()
    }

    /// Save to `dir` as two files: `graph.bin`, read by every command, and
    /// `refs.bin`, read only when files changed.
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(self.details_on_disk.is_none(), "cannot save a store without its raw facts");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ (u64::from(std::process::id()) << 48);
        let facts: Vec<&FileFacts> = self.facts.values().collect();

        let details = sections(&facts, FILES_PER_SECTION, |f| FileDetails {
            file: Cow::Borrowed(&f.file),
            refs: Cow::Borrowed(&f.refs),
            imports: Cow::Borrowed(&f.imports),
            bindings: Cow::Borrowed(&f.bindings),
        })?;
        // The graph goes last: a crash in between leaves the old graph with
        // details that do not match, which `load_details` detects.
        write_sections(&dir.join(DETAILS_FILE), stamp, &[details])?;

        let head = bincode::serialize(&Head {
            profiles: self.profiles.clone(),
            packages: self.packages.clone(),
            stats: self.stats.clone(),
            unlinked: self.unlinked.clone(),
        })?;
        let files = sections(&facts, FILES_PER_SECTION, |f| FileSymbols {
            file: Cow::Borrowed(&f.file),
            lang: Cow::Borrowed(&f.lang),
            mtime: f.mtime,
            size: f.size,
            symbols: Cow::Borrowed(&f.symbols),
        })?;
        let edges = sections(&self.all_edges(), EDGES_PER_SECTION, |e| e.clone())?;
        write_sections(&dir.join(GRAPH_FILE), stamp, &[vec![head], files, edges])
    }

    /// Load the graph from `dir`, without the raw facts.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let data = std::fs::read(dir.join(GRAPH_FILE))?;
        let (stamp, groups) = read_sections(&data)?;
        let [head, files, edges] = groups.as_slice() else {
            anyhow::bail!("{GRAPH_FILE} is damaged");
        };
        let head: Head = bincode::deserialize(head.first().copied().unwrap_or(&[]))?;
        let (files, edges) = rayon::join(|| decode::<FileSymbols>(files), || decode::<Edge>(edges));
        let (files, edges) = (files?, edges?);

        let count = files.iter().flatten().map(|f| f.symbols.len()).sum();
        let mut store = Self {
            graph: StableDiGraph::with_capacity(count, edges.iter().map(Vec::len).sum()),
            by_id: AHashMap::with_capacity(count),
            by_name_ci: AHashMap::with_capacity(count),
            profiles: head.profiles,
            packages: head.packages,
            stats: head.stats,
            unlinked: head.unlinked,
            details_on_disk: Some(stamp),
            ..Default::default()
        };
        for f in files.into_iter().flatten() {
            // The graph owns the symbols; `load_details` copies them back.
            for s in f.symbols.into_owned() {
                store.insert_symbol(s);
            }
            store
                .facts
                .insert(f.file.to_string(), stamp_only(&f.file, &f.lang, f.mtime, f.size));
        }
        for e in edges.into_iter().flatten() {
            store.add_edge_raw(e);
        }
        Ok(store)
    }

    /// Load only the symbols in `slice`, every edge that touches them and the
    /// symbols at the other end. `facts` still lists every file. Several
    /// times faster than [`Store::load`] on a large index.
    pub fn load_slice(dir: &Path, slice: &Slice) -> anyhow::Result<Self> {
        let data = std::fs::read(dir.join(GRAPH_FILE))?;
        let (stamp, groups) = read_sections(&data)?;
        let [_, files, edges] = groups.as_slice() else {
            anyhow::bail!("{GRAPH_FILE} is damaged");
        };
        let files: Vec<Vec<FileView>> = files
            .par_iter()
            .map(|s| Ok(bincode::deserialize(s)?))
            .collect::<anyhow::Result<_>>()?;
        let files: Vec<&FileView> = files.iter().flatten().collect();
        let pick = |keep: &(dyn Fn(&FileView, &SymbolView) -> bool + Sync)| -> Vec<Symbol> {
            files
                .par_iter()
                .flat_map_iter(|f| f.symbols.iter().filter(|s| keep(f, s)).map(SymbolView::to_symbol))
                .collect()
        };

        let kept = pick(&|f, s| slice.names.contains(s.name) || slice.ids.contains(&s.id) || slice.has_file(f.file));
        let ids: AHashSet<SymbolId> = kept.iter().map(|s| s.id).collect();
        let edges: Vec<Edge> = edges
            .par_iter()
            .map(|s| {
                let mut e: Vec<Edge> = bincode::deserialize(s)?;
                e.retain(|e| ids.contains(&e.from) || ids.contains(&e.to));
                Ok(e)
            })
            .collect::<anyhow::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        let ends: AHashSet<SymbolId> = edges.iter().flat_map(|e| [e.from, e.to]).filter(|id| !ids.contains(id)).collect();

        let mut store = Self {
            details_on_disk: Some(stamp),
            ..Default::default()
        };
        for s in kept.into_iter().chain(pick(&|_, s| ends.contains(&s.id))) {
            store.insert_symbol(s);
        }
        for e in edges {
            store.add_edge_raw(e);
        }
        store.facts = files
            .iter()
            .map(|f| (f.file.to_string(), stamp_only(f.file, f.lang, f.mtime, f.size)))
            .collect();
        Ok(store)
    }

    /// Read the raw facts that [`Store::load`] left on disk. Fails when
    /// another process has saved a newer index since then.
    pub fn load_details(&mut self, dir: &Path) -> anyhow::Result<()> {
        let Some(want) = self.details_on_disk else {
            return Ok(());
        };
        let data = std::fs::read(dir.join(DETAILS_FILE))?;
        let (stamp, groups) = read_sections(&data)?;
        anyhow::ensure!(stamp == want, "{DETAILS_FILE} belongs to another index");
        let details = decode::<FileDetails>(groups.first().map_or(&[], Vec::as_slice))?;
        for d in details.into_iter().flatten() {
            let Some(f) = self.facts.get_mut(d.file.as_ref()) else {
                anyhow::bail!("{DETAILS_FILE} is damaged");
            };
            f.refs = d.refs.into_owned();
            f.imports = d.imports.into_owned();
            f.bindings = d.bindings.into_owned();
        }
        for (file, ids) in &self.by_file {
            if let Some(f) = self.facts.get_mut(file) {
                f.symbols = ids
                    .iter()
                    .filter_map(|id| self.by_id.get(id).map(|&nx| self.graph[nx].clone()))
                    .collect();
            }
        }
        self.details_on_disk = None;
        Ok(())
    }
}

// ── File format ─────────────────────────────────────────────────────────
//
// version: u32, stamp: u64, then groups of sections. A group is a section
// count (u64) followed by sections, each a byte length (u64) and bincode.
// All integers are little-endian.

/// Facts of a file whose raw facts are still on disk.
fn stamp_only(file: &str, lang: &str, mtime: u128, size: u64) -> FileFacts {
    FileFacts {
        file: file.into(),
        lang: lang.into(),
        mtime,
        size,
        ..Default::default()
    }
}

fn sections<T: Sync, S: Serialize>(items: &[T], per_section: usize, f: impl Fn(&T) -> S + Sync) -> anyhow::Result<Vec<Vec<u8>>> {
    items
        .par_chunks(per_section)
        .map(|c| Ok(bincode::serialize(&c.iter().map(&f).collect::<Vec<S>>())?))
        .collect()
}

fn write_sections(path: &Path, stamp: u64, groups: &[Vec<Vec<u8>>]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut w = BufWriter::new(std::fs::File::create(&tmp)?);
    w.write_all(&FORMAT_VERSION.to_le_bytes())?;
    w.write_all(&stamp.to_le_bytes())?;
    for g in groups {
        w.write_all(&(g.len() as u64).to_le_bytes())?;
        for s in g {
            w.write_all(&(s.len() as u64).to_le_bytes())?;
            w.write_all(s)?;
        }
    }
    w.into_inner().map_err(|e| e.into_error())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The stamp and the raw sections of each group.
fn read_sections(data: &[u8]) -> anyhow::Result<(u64, Vec<Vec<&[u8]>>)> {
    let damaged = || anyhow::anyhow!("index file is damaged");
    let version = data.first_chunk::<4>().map_or(0, |b| u32::from_le_bytes(*b));
    anyhow::ensure!(
        version == FORMAT_VERSION,
        "index format v{version} is outdated (need v{FORMAT_VERSION}); rebuild with `adaptive-codegraph index`"
    );
    let mut rest = &data[4..];
    let number = |rest: &mut &[u8]| -> anyhow::Result<u64> {
        let (head, tail) = rest.split_first_chunk::<8>().ok_or_else(damaged)?;
        *rest = tail;
        Ok(u64::from_le_bytes(*head))
    };
    let stamp = number(&mut rest)?;
    let mut groups = Vec::new();
    while !rest.is_empty() {
        let mut group = Vec::new();
        for _ in 0..number(&mut rest)? {
            let len = usize::try_from(number(&mut rest)?)?;
            let (section, tail) = rest.split_at_checked(len).ok_or_else(damaged)?;
            group.push(section);
            rest = tail;
        }
        groups.push(group);
    }
    Ok((stamp, groups))
}

fn decode<T: DeserializeOwned + Send>(sections: &[&[u8]]) -> anyhow::Result<Vec<Vec<T>>> {
    sections.par_iter().map(|s| Ok(bincode::deserialize(s)?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Edge, Span, Symbol};

    fn make_sym(lang: &str, kind: &str, name: &str, file: &str) -> Symbol {
        Symbol::new(lang, kind, name, format!("{}::{}", file, name), file, Span::default())
    }

    #[test]
    fn insert_and_get() {
        let mut store = Store::new();
        let sym = make_sym("rust", "function", "main", "src/main.rs");
        let id = sym.id;
        store.insert_symbol(sym);
        assert_eq!(store.symbol_count(), 1);
        let got = store.get(&id).unwrap();
        assert_eq!(got.name, "main");
    }

    #[test]
    fn duplicate_ids_are_inserted_once() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("rust", "function", "main", "src/main.rs"));
        store.insert_symbol(make_sym("rust", "function", "main", "src/main.rs"));
        assert_eq!(store.symbol_count(), 1);
    }

    #[test]
    fn find_by_name_case_insensitive() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("rust", "function", "MyFunc", "lib.rs"));
        let results = store.find_by_name("myfunc");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "MyFunc");
    }

    #[test]
    fn find_by_name_exact() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("python", "function", "process", "a.py"));
        store.insert_symbol(make_sym("python", "function", "process_data", "b.py"));
        let exact = store.find_by_name_exact("process");
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].name, "process");
    }

    #[test]
    fn find_filtered_by_kind_and_lang() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("rust", "function", "run", "lib.rs"));
        store.insert_symbol(make_sym("rust", "struct", "Config", "lib.rs"));
        store.insert_symbol(make_sym("python", "function", "run", "main.py"));

        let fns = store.find_filtered("run", Some("function"), None);
        assert_eq!(fns.len(), 2);

        let rust_fns = store.find_filtered("run", Some("function"), Some("rust"));
        assert_eq!(rust_fns.len(), 1);
        assert_eq!(rust_fns[0].lang, "rust");
    }

    #[test]
    fn insert_and_query_edges() {
        let mut store = Store::new();
        let a = make_sym("rust", "function", "caller", "lib.rs");
        let b = make_sym("rust", "function", "callee", "lib.rs");
        let a_id = a.id;
        let b_id = b.id;
        store.insert_symbol(a);
        store.insert_symbol(b);

        assert!(store.insert_edge(Edge::new(a_id, b_id, "calls")));
        assert!(store.insert_edge(Edge::new(a_id, b_id, "calls")));
        assert_eq!(store.edge_count(), 1, "same edge is merged");

        let callees = store.callees(&a_id);
        assert_eq!(callees.len(), 1);
        assert_eq!(callees[0].0.name, "callee");
        assert_eq!(callees[0].1.kind, "calls");
        assert_eq!(callees[0].1.count, 2);

        let callers = store.callers(&b_id);
        assert_eq!(callers.len(), 1);
        assert_eq!(callers[0].0.name, "caller");
    }

    #[test]
    fn insert_edge_missing_endpoint_returns_false() {
        let mut store = Store::new();
        let a = make_sym("rust", "function", "a", "lib.rs");
        let a_id = a.id;
        store.insert_symbol(a);
        let fake_id = SymbolId::new("rust", "function", "nonexistent", "x.rs");
        assert!(!store.insert_edge(Edge::new(a_id, fake_id, "calls")));
    }

    #[test]
    fn remove_file() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("rust", "function", "a", "lib.rs"));
        store.insert_symbol(make_sym("rust", "function", "b", "lib.rs"));
        store.insert_symbol(make_sym("rust", "function", "c", "main.rs"));
        assert_eq!(store.symbol_count(), 3);

        let removed = store.remove_file("lib.rs");
        assert_eq!(removed, 2);
        assert_eq!(store.symbol_count(), 1);
        assert!(store.find_by_name("a").is_empty());
        assert_eq!(store.find_by_name("c").len(), 1);
    }

    fn facts_store() -> (Store, SymbolId, SymbolId) {
        let a = make_sym("rust", "function", "alpha", "lib.rs");
        let b = make_sym("rust", "function", "beta", "lib.rs");
        let (a_id, b_id) = (a.id, b.id);
        let mut facts = BTreeMap::new();
        facts.insert(
            "lib.rs".to_string(),
            FileFacts {
                file: "lib.rs".into(),
                lang: "rust".into(),
                symbols: vec![a, b],
                ..Default::default()
            },
        );
        let mut store = Store::from_facts(facts, HashMap::new());
        store.insert_edge(Edge::new(a_id, b_id, "calls"));
        (store, a_id, b_id)
    }

    #[test]
    fn rejects_old_format() {
        assert!(read_sections(&[1, 0, 0, 0, 9, 9]).is_err());
    }

    #[test]
    fn truncated_file_is_an_error() {
        let (store, _, _) = facts_store();
        let dir = tempfile::tempdir().unwrap();
        store.save(dir.path()).unwrap();
        let path = dir.path().join(GRAPH_FILE);
        let data = std::fs::read(&path).unwrap();
        for len in [0, 3, 11, 20, data.len() / 2, data.len() - 1] {
            std::fs::write(&path, &data[..len]).unwrap();
            assert!(Store::load(dir.path()).is_err(), "{len} bytes");
        }
    }

    #[test]
    fn save_load_file() {
        let (store, a_id, _) = facts_store();
        let dir = tempfile::tempdir().unwrap();
        store.save(dir.path()).unwrap();

        let mut loaded = Store::load(dir.path()).unwrap();
        assert_eq!(loaded.symbol_count(), 2);
        assert_eq!(loaded.edge_count(), 1);
        assert_eq!(loaded.file_count(), 1);
        assert_eq!(loaded.get(&a_id).unwrap().name, "alpha");
        assert_eq!(loaded.find_by_name("alpha").len(), 1);
        assert!(loaded.save(dir.path()).is_err(), "raw facts are not loaded yet");

        loaded.load_details(dir.path()).unwrap();
        let names = |s: &Store| s.facts["lib.rs"].symbols.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&loaded), names(&store));
        loaded.save(dir.path()).unwrap();
    }

    #[test]
    fn a_slice_keeps_whole_symbols_and_their_neighbours() {
        let (mut store, a_id, b_id) = facts_store();
        let mut far = make_sym("rust", "function", "far", "src/far.rs");
        far.doc = Some("Docs é".into());
        far.parent = Some(b_id);
        let facts = FileFacts {
            file: far.file.clone(),
            symbols: vec![far.clone()],
            ..Default::default()
        };
        store.facts.insert(far.file.clone(), facts);
        store.insert_symbol(far.clone());
        let dir = tempfile::tempdir().unwrap();
        store.save(dir.path()).unwrap();

        let by_name = Slice {
            names: ["alpha".to_string()].into(),
            ..Default::default()
        };
        let part = Store::load_slice(dir.path(), &by_name).unwrap();
        assert_eq!((part.symbol_count(), part.edge_count(), part.facts.len()), (2, 1, 2));
        assert!(part.get(&a_id).is_some() && part.get(&b_id).is_some());

        let by_path = Slice {
            paths: vec!["far.rs".into()],
            ..Default::default()
        };
        let part = Store::load_slice(dir.path(), &by_path).unwrap();
        assert_eq!(part.symbol_count(), 1);
        assert_eq!(format!("{:?}", part.get(&far.id).unwrap()), format!("{far:?}"));
    }

    #[test]
    fn details_of_a_newer_index_are_refused() {
        let (store, _, _) = facts_store();
        let dir = tempfile::tempdir().unwrap();
        store.save(dir.path()).unwrap();
        let mut old = Store::load(dir.path()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.save(dir.path()).unwrap();
        assert!(old.load_details(dir.path()).is_err());
    }

    #[test]
    fn by_file_index() {
        let mut store = Store::new();
        store.insert_symbol(make_sym("c", "function", "init", "core.c"));
        store.insert_symbol(make_sym("c", "function", "run", "core.c"));
        store.insert_symbol(make_sym("c", "function", "main", "main.c"));

        let core_ids = store.by_file.get("core.c").unwrap();
        assert_eq!(core_ids.len(), 2);
    }
}
