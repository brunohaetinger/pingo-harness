//! Self-organizing document memory (SoMem-style).
//!
//! Source = the event log (immutable). Topic documents are Markdown made of
//! paragraphs with stable ids, provenance anchors, links, optional fact dates
//! and `[[Entity]]` mentions. The agent proposes edits (paragraphs, core memory
//! and typed relations); `validate()` is deterministic and accepts or rejects
//! the whole batch. Every resolved op carries a `before` image so a committed
//! batch can be undone exactly.

use crate::kernel::ProcessInfo;
use crate::store::{NewEvent, Store};
use crate::util::{entity_id, new_id};
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub const CORE_MAX_CHARS: usize = 2000;
pub const PARAGRAPH_MAX_CHARS: usize = 4000;
/// Relation kinds an agent may assert. Mentions, links and derivations are
/// extracted deterministically and cannot be asserted directly.
pub const RELATION_KINDS: &[&str] = &["causal", "semantic", "part_of", "contradicts", "related"];

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WriteOp {
    pub id: Option<String>,
    pub doc: Option<String>,
    pub heading: Option<String>,
    pub text: Option<String>,
    pub sources: Vec<String>,
    pub links: Vec<String>,
    pub derived: bool,
    /// Date the fact refers to (YYYY, YYYY-MM or YYYY-MM-DD), not the write time.
    pub when: Option<String>,
    pub expected_version: Option<i64>,
    pub delete: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RelationOp {
    /// Existing relation id, to delete it.
    pub id: Option<String>,
    pub from: String,
    pub to: String,
    pub kind: String,
    /// Paragraph ids that justify the relation (required for causal/contradicts).
    pub evidence: Vec<String>,
    pub confidence: Option<f64>,
    pub delete: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WriteRequest {
    pub ops: Vec<WriteOp>,
    pub core: Option<String>,
    pub relations: Vec<RelationOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paragraph {
    pub id: String,
    pub doc_path: String,
    pub heading: Option<String>,
    pub text: String,
    pub sources: Vec<String>,
    pub links: Vec<String>,
    pub derived: bool,
    pub version: i64,
    #[serde(default)]
    pub valid_at: Option<String>,
}

fn row_to_para(r: &rusqlite::Row) -> rusqlite::Result<Paragraph> {
    let sources: String = r.get(4)?;
    let links: String = r.get(5)?;
    Ok(Paragraph {
        id: r.get(0)?,
        doc_path: r.get(1)?,
        heading: r.get(2)?,
        text: r.get(3)?,
        sources: serde_json::from_str(&sources).unwrap_or_default(),
        links: serde_json::from_str(&links).unwrap_or_default(),
        derived: r.get(6)?,
        version: r.get(7)?,
        valid_at: r.get(8)?,
    })
}

pub(crate) const PARA_COLS: &str = "id, doc_path, heading, text, sources, links, derived, version, valid_at";

pub(crate) fn para_select(prefix: &str) -> String {
    PARA_COLS.split(", ").map(|c| format!("{prefix}{c}")).collect::<Vec<_>>().join(", ")
}

pub(crate) fn row_to_paragraph(r: &rusqlite::Row) -> rusqlite::Result<Paragraph> {
    row_to_para(r)
}

pub fn get(store: &Store, id: &str) -> Result<Option<Paragraph>> {
    store.read(|c| {
        c.query_row(&format!("SELECT {PARA_COLS} FROM paragraphs WHERE id=?1"), [id], row_to_para).optional()
    })
}

pub fn all(store: &Store) -> Result<Vec<Paragraph>> {
    store.read(|c| {
        let mut st = c.prepare(&format!("SELECT {PARA_COLS} FROM paragraphs ORDER BY doc_path, id"))?;
        let rows = st.query_map([], row_to_para)?;
        rows.collect()
    })
}

pub fn core(store: &Store) -> Result<String> {
    Ok(store
        .read(|c| c.query_row("SELECT value FROM kv WHERE key='core'", [], |r| r.get(0)).optional())?
        .unwrap_or_default())
}

/// Monotonic memory revision: the guard for reusing memory_search decisions.
pub fn mem_rev(store: &Store) -> Result<i64> {
    Ok(store
        .read(|c| c.query_row("SELECT value FROM kv WHERE key='mem_rev'", [], |r| r.get::<_, String>(0)).optional())?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0))
}

pub fn recent(store: &Store, k: usize) -> Result<Vec<Paragraph>> {
    store.read(|c| {
        let mut st =
            c.prepare(&format!("SELECT {PARA_COLS} FROM paragraphs ORDER BY updated_at DESC, id DESC LIMIT ?1"))?;
        let rows = st.query_map([k as i64], row_to_para)?;
        rows.collect()
    })
}

/// BM25 full-text search. The query is reduced to quoted alphanumeric terms
/// joined with OR, so arbitrary model input cannot break FTS syntax.
pub fn search(store: &Store, query: &str, limit: usize) -> Result<Vec<Paragraph>> {
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(|t| format!("\"{}\"", t.to_lowercase()))
        .collect();
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let q = terms.join(" OR ");
    store.read(|c| {
        let mut st = c.prepare(&format!(
            "SELECT {} FROM paragraphs_fts f JOIN paragraphs p ON p.id = f.id
             WHERE paragraphs_fts MATCH ?1 ORDER BY bm25(paragraphs_fts) LIMIT ?2",
            para_select("p.")
        ))?;
        let rows = st.query_map(params![q, limit as i64], row_to_para)?;
        rows.collect()
    })
}

pub fn format_paragraph(p: &Paragraph, note: Option<&str>) -> String {
    format!(
        "- [{} v{} {}{}{}{}] {}{}",
        p.id,
        p.version,
        p.doc_path,
        if p.derived { " derived" } else { "" },
        p.valid_at.as_ref().map(|w| format!(" @{w}")).unwrap_or_default(),
        note.map(|n| format!(" {n}")).unwrap_or_default(),
        p.heading.as_ref().map(|h| format!("**{h}** ")).unwrap_or_default(),
        p.text
    )
}

pub fn format_paragraphs(ps: &[Paragraph]) -> String {
    if ps.is_empty() {
        return "(no matching paragraphs)".into();
    }
    ps.iter().map(|p| format_paragraph(p, None)).collect::<Vec<_>>().join("\n")
}

/// Models often cite ids as they were displayed ("[receipt evt_…]"); keep the id.
fn normalize_source(s: &str) -> String {
    let t = s.trim().trim_matches(|c| c == '[' || c == ']').trim();
    t.rsplit(' ').next().unwrap_or(t).to_string()
}

fn valid_doc_path(p: &str) -> bool {
    p.ends_with(".md")
        && !p.contains("..")
        && !p.starts_with('/')
        && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_/.".contains(c))
}

fn valid_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let num = |x: &str, n: usize| x.len() == n && x.chars().all(|c| c.is_ascii_digit());
    match parts.as_slice() {
        [y] => num(y, 4),
        [y, m] => num(y, 4) && num(m, 2) && (1..=12).contains(&m.parse::<u32>().unwrap_or(0)),
        [y, m, d] => {
            num(y, 4)
                && num(m, 2)
                && num(d, 2)
                && (1..=12).contains(&m.parse::<u32>().unwrap_or(0))
                && (1..=31).contains(&d.parse::<u32>().unwrap_or(0))
        }
        _ => false,
    }
}

/// `[[...]]` spans in a paragraph: `p_` ids are links, anything else an entity mention.
pub fn wiki_refs(text: &str) -> (Vec<String>, Vec<String>) {
    let mut links = Vec::new();
    let mut mentions = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("[[") {
        let after = &rest[i + 2..];
        let Some(j) = after.find("]]") else { break };
        let inner = after[..j].trim();
        if !inner.is_empty() && inner.len() <= 80 {
            if inner.starts_with("p_") && !inner.contains(' ') {
                links.push(inner.to_string());
            } else {
                mentions.push(inner.to_string());
            }
        }
        rest = &after[j + 2..];
    }
    (links, mentions)
}

fn entity_exists(store: &Store, id: &str) -> bool {
    store
        .read(|c| c.query_row("SELECT 1 FROM kg_entities WHERE id=?1", [id], |_| Ok(())).optional())
        .map(|o| o.is_some())
        .unwrap_or(false)
}

fn relation_before(store: &Store, id: &str) -> Option<Value> {
    store
        .read(|c| {
            c.query_row(
                "SELECT id, kind, src, dst, evidence, confidence, origin FROM kg_edges WHERE id=?1",
                [id],
                |r| {
                    let ev: String = r.get(4)?;
                    Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                              "src": r.get::<_, String>(2)?, "dst": r.get::<_, String>(3)?,
                              "evidence": serde_json::from_str::<Value>(&ev).unwrap_or(json!([])),
                              "confidence": r.get::<_, f64>(5)?, "origin": r.get::<_, String>(6)?}))
                },
            )
            .optional()
        })
        .ok()
        .flatten()
}

/// Validate a proposed batch and resolve it into deterministic projection ops.
/// Returns Err(list of problems) if anything is invalid; nothing is applied then.
pub fn validate(store: &Store, proc: &ProcessInfo, req: &WriteRequest) -> Result<Vec<Value>, Vec<String>> {
    let mut errs = Vec::new();
    let mut ops = Vec::new();
    let mut new_ids: HashSet<String> = HashSet::new();
    let mut batch_entities: HashSet<String> = HashSet::new();
    // Pre-assign ids so a batch can link its own new paragraphs.
    let ids: Vec<String> = req.ops.iter().map(|o| o.id.clone().unwrap_or_else(|| new_id("p"))).collect();
    for (o, id) in req.ops.iter().zip(&ids) {
        if o.id.is_none() {
            new_ids.insert(id.clone());
        }
    }
    let mut deleted: HashSet<String> = HashSet::new();
    for (i, (o, id)) in req.ops.iter().zip(&ids).enumerate() {
        let ctx = format!("op {i}");
        let existing = match get(store, id) {
            Ok(e) => e,
            Err(e) => {
                errs.push(format!("{ctx}: {e}"));
                continue;
            }
        };
        if o.id.is_some() && existing.is_none() {
            errs.push(format!("{ctx}: paragraph {id} does not exist"));
            continue;
        }
        if let (Some(ev), Some(ex)) = (o.expected_version, &existing) {
            if ev != ex.version {
                errs.push(format!("{ctx}: version conflict on {id} (expected {ev}, current {})", ex.version));
                continue;
            }
        }
        if o.delete {
            let Some(ex) = &existing else {
                errs.push(format!("{ctx}: cannot delete a paragraph that does not exist"));
                continue;
            };
            if !proc.may_write(&ex.doc_path) {
                errs.push(format!("{ctx}: no memory_write capability for {}", ex.doc_path));
                continue;
            }
            deleted.insert(id.clone());
            ops.push(json!({"op": "delete", "id": id, "before": ex}));
            continue;
        }
        let doc = o.doc.clone().or_else(|| existing.as_ref().map(|e| e.doc_path.clone())).unwrap_or_default();
        let text = o.text.clone().or_else(|| existing.as_ref().map(|e| e.text.clone())).unwrap_or_default();
        if !valid_doc_path(&doc) {
            errs.push(format!("{ctx}: invalid doc path '{doc}' (use e.g. topics/subject.md)"));
            continue;
        }
        if !proc.may_write(&doc) {
            errs.push(format!("{ctx}: no memory_write capability for '{doc}'"));
            continue;
        }
        if text.trim().is_empty() || text.len() > PARAGRAPH_MAX_CHARS {
            errs.push(format!("{ctx}: text must be non-empty and at most {PARAGRAPH_MAX_CHARS} chars"));
            continue;
        }
        let when = o.when.clone().or_else(|| existing.as_ref().and_then(|e| e.valid_at.clone()));
        if let Some(w) = &when {
            if !valid_date(w) {
                errs.push(format!("{ctx}: 'when' must be YYYY, YYYY-MM or YYYY-MM-DD, got '{w}'"));
            }
        }
        let cited: Vec<String> = o.sources.iter().map(|x| normalize_source(x)).collect();
        let sources = if cited.is_empty() { existing.as_ref().map(|e| e.sources.clone()).unwrap_or_default() } else { cited };
        let mut links = if o.links.is_empty() { existing.as_ref().map(|e| e.links.clone()).unwrap_or_default() } else { o.links.clone() };
        let (inline_links, mentions) = wiki_refs(&text);
        for l in inline_links {
            if !links.contains(&l) {
                links.push(l);
            }
        }
        batch_entities.extend(mentions.iter().map(|m| entity_id(m)));
        for s in &sources {
            match store.event_exists(s) {
                Ok(true) => {}
                _ => errs.push(format!("{ctx}: source '{s}' is not an existing event id")),
            }
        }
        for l in &links {
            let ok = l != id && (new_ids.contains(l) || matches!(get(store, l), Ok(Some(_))));
            if !ok {
                errs.push(format!("{ctx}: link '{l}' does not resolve to another paragraph"));
            }
        }
        if !o.derived && sources.is_empty() {
            errs.push(format!("{ctx}: factual paragraphs need at least one source event id"));
        }
        if o.derived && sources.is_empty() && links.is_empty() {
            errs.push(format!("{ctx}: derived paragraphs need sources or links"));
        }
        let version = existing.as_ref().map(|e| e.version + 1).unwrap_or(1);
        ops.push(json!({"op": "upsert", "before": existing, "paragraph": {
            "id": id, "doc_path": doc, "heading": o.heading.clone().or_else(|| existing.as_ref().and_then(|e| e.heading.clone())),
            "text": text, "sources": sources, "links": links, "derived": o.derived, "version": version,
            "valid_at": when
        }}));
    }
    if let Some(c) = &req.core {
        if !proc.may_write("core") {
            errs.push("core: no memory_write capability for core".into());
        } else if c.len() > CORE_MAX_CHARS {
            errs.push(format!("core: at most {CORE_MAX_CHARS} chars"));
        } else {
            ops.push(json!({"op": "core", "text": c, "before": core(store).unwrap_or_default()}));
        }
    }
    let resolves = |x: &str| -> bool {
        if deleted.contains(x) {
            return false;
        }
        if x.starts_with("ent_") {
            batch_entities.contains(x) || entity_exists(store, x)
        } else {
            new_ids.contains(x) || matches!(get(store, x), Ok(Some(_)))
        }
    };
    for (i, r) in req.relations.iter().enumerate() {
        let ctx = format!("relation {i}");
        if !proc.may_write("graph") {
            errs.push(format!("{ctx}: no memory_write capability for graph"));
            continue;
        }
        if r.delete {
            match r.id.as_deref().and_then(|id| relation_before(store, id)) {
                Some(before) if before["origin"].as_str().unwrap_or("").starts_with("llm") => {
                    ops.push(json!({"op": "unrelate", "id": r.id, "before": before}))
                }
                Some(_) => errs.push(format!("{ctx}: deterministic relations follow the text; edit the paragraph instead")),
                None => errs.push(format!("{ctx}: relation {:?} does not exist", r.id)),
            }
            continue;
        }
        if !RELATION_KINDS.contains(&r.kind.as_str()) {
            errs.push(format!("{ctx}: kind must be one of {RELATION_KINDS:?}"));
            continue;
        }
        if r.from == r.to {
            errs.push(format!("{ctx}: a relation needs two different endpoints"));
        }
        for end in [&r.from, &r.to] {
            if !resolves(end) {
                errs.push(format!("{ctx}: endpoint '{end}' is not a paragraph id or a known entity id (ent_...)"));
            }
        }
        if matches!(r.kind.as_str(), "causal" | "contradicts") && r.evidence.is_empty() {
            errs.push(format!("{ctx}: {} relations need evidence paragraph ids", r.kind));
        }
        for e in &r.evidence {
            if e.starts_with("ent_") || !resolves(e) {
                errs.push(format!("{ctx}: evidence '{e}' is not a paragraph id"));
            }
        }
        let conf = r.confidence.unwrap_or(0.7);
        if !(0.0..=1.0).contains(&conf) {
            errs.push(format!("{ctx}: confidence must be within 0..1"));
        }
        ops.push(json!({"op": "relate", "edge": {
            "id": new_id("rel"), "kind": r.kind, "src": r.from, "dst": r.to, "evidence": r.evidence,
            "confidence": conf, "origin": format!("llm:{}", proc.model)}}));
    }
    if ops.is_empty() && errs.is_empty() {
        errs.push("empty batch".into());
    }
    if errs.is_empty() {
        Ok(ops)
    } else {
        Err(errs)
    }
}

/// Wrap validated ops into the event that commits them as one undoable batch.
pub fn commit_event(process_id: Option<&str>, ops: Vec<Value>, origin: &str) -> NewEvent {
    NewEvent::new(process_id, "memory.committed", json!({"batch_id": new_id("batch"), "origin": origin, "ops": ops}))
}

/// Inverse ops for a committed batch, from the `before` images it recorded.
pub fn inverse_ops(store: &Store, batch_id: &str) -> Result<Vec<Value>> {
    let ev = store
        .events(None, Some("memory.committed"))?
        .into_iter()
        .find(|e| e.payload["batch_id"] == batch_id)
        .ok_or_else(|| anyhow::anyhow!("no memory batch {batch_id}"))?;
    // Refuse if anything the batch touched has changed since: undo must never
    // silently discard later edits.
    let mut conflicts = Vec::new();
    for op in ev.payload["ops"].as_array().cloned().unwrap_or_default() {
        match op["op"].as_str().unwrap_or("") {
            "upsert" => {
                let id = op["paragraph"]["id"].as_str().unwrap_or("");
                let cur = get(store, id)?.map(|p| p.version);
                if cur != op["paragraph"]["version"].as_i64() {
                    conflicts.push(format!("paragraph {id} changed after this batch"));
                }
            }
            "delete" => {
                let id = op["id"].as_str().unwrap_or("");
                if get(store, id)?.is_some() {
                    conflicts.push(format!("paragraph {id} was recreated after this batch"));
                }
            }
            "core" if core(store)? != op["text"].as_str().unwrap_or("") => {
                conflicts.push("core memory changed after this batch".into())
            }
            _ => {}
        }
    }
    if !conflicts.is_empty() {
        anyhow::bail!("cannot undo {batch_id}: {}", conflicts.join("; "));
    }
    let mut inv = Vec::new();
    for op in ev.payload["ops"].as_array().cloned().unwrap_or_default().into_iter().rev() {
        match op["op"].as_str().unwrap_or("") {
            "upsert" => {
                let id = op["paragraph"]["id"].as_str().unwrap_or("").to_string();
                let current = get(store, &id)?;
                match (&op["before"], current) {
                    (Value::Null, Some(_)) => inv.push(json!({"op": "delete", "id": id, "before": op["paragraph"]})),
                    (Value::Null, None) => {}
                    (before, cur) => {
                        let mut p = before.clone();
                        p["version"] = json!(cur.map(|c| c.version).unwrap_or(0) + 1);
                        inv.push(json!({"op": "upsert", "paragraph": p, "before": op["paragraph"]}));
                    }
                }
            }
            "delete" => {
                let mut p = op["before"].clone();
                p["version"] = json!(p["version"].as_i64().unwrap_or(0) + 1);
                inv.push(json!({"op": "upsert", "paragraph": p, "before": Value::Null}));
            }
            "core" => inv.push(json!({"op": "core", "text": op["before"].as_str().unwrap_or(""), "before": op["text"]})),
            "relate" => inv.push(json!({"op": "unrelate", "id": op["edge"]["id"], "before": op["edge"]})),
            "unrelate" => inv.push(json!({"op": "relate", "edge": op["before"]})),
            _ => {}
        }
    }
    Ok(inv)
}

/// Render the projection to human-readable Markdown under `<home>/memory/`.
/// Files are derived output: deleting them and re-rendering is lossless.
pub fn render(store: &Store) -> Result<()> {
    let root = store.home.join("memory");
    let mut docs: BTreeMap<String, Vec<Paragraph>> = BTreeMap::new();
    for p in all(store)? {
        docs.entry(p.doc_path.clone()).or_default().push(p);
    }
    // Remove stale rendered docs.
    remove_md(&root);
    for (path, paras) in docs {
        let file = root.join(&path);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut out = format!(
            "<!-- generated by acos from the event log; edits here are not read back yet -->\n# {}\n\n",
            path.trim_end_matches(".md")
        );
        let mut last_heading: Option<String> = None;
        for p in paras {
            if p.heading.is_some() && p.heading != last_heading {
                out.push_str(&format!("## {}\n\n", p.heading.clone().unwrap()));
                last_heading = p.heading.clone();
            }
            out.push_str(&format!(
                "<!-- p:{} v{} src:{} links:{}{}{} -->\n{}\n\n",
                p.id,
                p.version,
                p.sources.join(","),
                p.links.join(","),
                p.valid_at.as_ref().map(|w| format!(" when:{w}")).unwrap_or_default(),
                if p.derived { " derived" } else { "" },
                p.text
            ));
        }
        std::fs::write(file, out)?;
    }
    std::fs::write(root.join("core.md"), core(store)?)?;
    Ok(())
}

fn remove_md(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            remove_md(&p);
        } else if p.extension().is_some_and(|x| x == "md") {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn normalizes_displayed_ids() {
        for s in ["evt_1", "[receipt evt_1]", "receipt evt_1", " task evt_1 "] {
            assert_eq!(super::normalize_source(s), "evt_1");
        }
    }

    #[test]
    fn parses_wiki_refs_and_dates() {
        let (l, m) = super::wiki_refs("See [[p_01ab]] and [[Atlas Project]], [[ Rust ]] and [[unclosed");
        assert_eq!(l, vec!["p_01ab"]);
        assert_eq!(m, vec!["Atlas Project", "Rust"]);
        for ok in ["2026", "2026-12", "2026-12-09"] {
            assert!(super::valid_date(ok), "{ok}");
        }
        for bad in ["26", "2026-13", "2026-1-2", "yesterday", "2026-12-32"] {
            assert!(!super::valid_date(bad), "{bad}");
        }
    }
}
