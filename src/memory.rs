//! Self-organizing document memory (SoMem-style).
//!
//! Source = the event log (immutable). Topic documents are Markdown made of
//! paragraphs with stable ids, provenance anchors and links. The agent proposes
//! edits; `validate()` is deterministic and accepts or rejects the whole batch.

use crate::kernel::ProcessInfo;
use crate::store::Store;
use crate::util::new_id;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub const CORE_MAX_CHARS: usize = 2000;
pub const PARAGRAPH_MAX_CHARS: usize = 4000;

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
    pub expected_version: Option<i64>,
    pub delete: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WriteRequest {
    pub ops: Vec<WriteOp>,
    pub core: Option<String>,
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
    })
}

const PARA_COLS: &str = "id, doc_path, heading, text, sources, links, derived, version";

pub fn get(store: &Store, id: &str) -> Result<Option<Paragraph>> {
    store.read(|c| {
        c.query_row(&format!("SELECT {PARA_COLS} FROM paragraphs WHERE id=?1"), [id], row_to_para).optional()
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
            PARA_COLS.split(", ").map(|c| format!("p.{c}")).collect::<Vec<_>>().join(", ")
        ))?;
        let rows = st.query_map(params![q, limit as i64], row_to_para)?;
        rows.collect()
    })
}

pub fn format_paragraphs(ps: &[Paragraph]) -> String {
    if ps.is_empty() {
        return "(no matching paragraphs)".into();
    }
    ps.iter()
        .map(|p| {
            format!(
                "- [{} v{} {}{}] {}{}",
                p.id,
                p.version,
                p.doc_path,
                if p.derived { " derived" } else { "" },
                p.heading.as_ref().map(|h| format!("**{h}** ")).unwrap_or_default(),
                p.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn valid_doc_path(p: &str) -> bool {
    p.ends_with(".md")
        && !p.contains("..")
        && !p.starts_with('/')
        && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_/.".contains(c))
}

/// Validate a proposed batch and resolve it into deterministic projection ops.
/// Returns Err(list of problems) if anything is invalid; nothing is applied then.
pub fn validate(store: &Store, proc: &ProcessInfo, req: &WriteRequest) -> Result<Vec<Value>, Vec<String>> {
    let mut errs = Vec::new();
    let mut ops = Vec::new();
    let mut new_ids: HashSet<String> = HashSet::new();
    // Pre-assign ids so a batch can link its own new paragraphs.
    let ids: Vec<String> =
        req.ops.iter().map(|o| o.id.clone().unwrap_or_else(|| new_id("p"))).collect();
    for (o, id) in req.ops.iter().zip(&ids) {
        if o.id.is_none() {
            new_ids.insert(id.clone());
        }
    }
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
            ops.push(json!({"op": "delete", "id": id}));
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
        let sources = if o.sources.is_empty() { existing.as_ref().map(|e| e.sources.clone()).unwrap_or_default() } else { o.sources.clone() };
        let links = if o.links.is_empty() { existing.as_ref().map(|e| e.links.clone()).unwrap_or_default() } else { o.links.clone() };
        for s in &sources {
            match store.event_exists(s) {
                Ok(true) => {}
                _ => errs.push(format!("{ctx}: source '{s}' is not an existing event id")),
            }
        }
        for l in &links {
            let ok = new_ids.contains(l) || matches!(get(store, l), Ok(Some(_)));
            if !ok {
                errs.push(format!("{ctx}: link '{l}' does not resolve to a paragraph"));
            }
        }
        if !o.derived && sources.is_empty() {
            errs.push(format!("{ctx}: factual paragraphs need at least one source event id"));
        }
        if o.derived && sources.is_empty() && links.is_empty() {
            errs.push(format!("{ctx}: derived paragraphs need sources or links"));
        }
        let version = existing.as_ref().map(|e| e.version + 1).unwrap_or(1);
        ops.push(json!({"op": "upsert", "paragraph": {
            "id": id, "doc_path": doc, "heading": o.heading.clone().or_else(|| existing.as_ref().and_then(|e| e.heading.clone())),
            "text": text, "sources": sources, "links": links, "derived": o.derived, "version": version
        }}));
    }
    if let Some(c) = &req.core {
        if !proc.may_write("core") {
            errs.push("core: no memory_write capability for core".into());
        } else if c.len() > CORE_MAX_CHARS {
            errs.push(format!("core: at most {CORE_MAX_CHARS} chars"));
        } else {
            ops.push(json!({"op": "core", "text": c}));
        }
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

/// Render the projection to human-readable Markdown under `<home>/memory/`.
/// Files are derived output: deleting them and re-rendering is lossless.
pub fn render(store: &Store) -> Result<()> {
    let root = store.home.join("memory");
    let all: Vec<Paragraph> = store.read(|c| {
        let mut st = c.prepare(&format!("SELECT {PARA_COLS} FROM paragraphs ORDER BY doc_path, id"))?;
        let rows = st.query_map([], row_to_para)?;
        rows.collect()
    })?;
    let mut docs: BTreeMap<String, Vec<Paragraph>> = BTreeMap::new();
    for p in all {
        docs.entry(p.doc_path.clone()).or_default().push(p);
    }
    // Remove stale rendered docs.
    remove_md(&root);
    for (path, paras) in docs {
        let file = root.join(&path);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut out = format!("<!-- generated by acos from the event log; edits here are not read back yet -->\n# {}\n\n", path.trim_end_matches(".md"));
        let mut last_heading: Option<String> = None;
        for p in paras {
            if p.heading.is_some() && p.heading != last_heading {
                out.push_str(&format!("## {}\n\n", p.heading.clone().unwrap()));
                last_heading = p.heading.clone();
            }
            out.push_str(&format!(
                "<!-- p:{} v{} src:{} links:{}{} -->\n{}\n\n",
                p.id,
                p.version,
                p.sources.join(","),
                p.links.join(","),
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
