//! Background cognition (M7): undoable memory batches, deterministic
//! deduplication, and scheduling of the LLM consolidator as a low-priority
//! process. Everything that changes memory goes through `memory::validate`
//! and lands as one `memory.committed` batch that can be undone.

use crate::kernel::{self, Budget, CapSpec, ProcSpec};
use crate::memory::{self, WriteRequest};
use crate::store::{NewEvent, Store};
use anyhow::{anyhow, Result};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const CONSOLIDATION_TAG: &str = "System task: consolidate memory.";

/// Undo a committed memory batch. Fails if anything it touched changed since.
pub fn undo(store: &Store, batch_id: &str) -> Result<String> {
    let ops = memory::inverse_ops(store, batch_id)?;
    if ops.is_empty() {
        return Err(anyhow!("batch {batch_id} has nothing to undo"));
    }
    let ev = memory::commit_event(None, ops, &format!("undo:{batch_id}"));
    let new_batch = ev.payload["batch_id"].as_str().unwrap_or("").to_string();
    store.commit_one(ev)?;
    memory::render(store)?;
    Ok(new_batch)
}

/// Committed batches, newest first: (batch_id, origin, number of ops, seq).
pub fn batches(store: &Store, limit: usize) -> Result<Vec<(String, String, usize, i64)>> {
    let mut out: Vec<_> = store
        .events(None, Some("memory.committed"))?
        .into_iter()
        .map(|e| {
            (
                e.payload["batch_id"].as_str().unwrap_or("-").to_string(),
                e.payload["origin"].as_str().unwrap_or("-").to_string(),
                e.payload["ops"].as_array().map_or(0, Vec::len),
                e.seq,
            )
        })
        .collect();
    out.reverse();
    out.truncate(limit);
    Ok(out)
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Merge paragraphs whose text is identical after normalization. The oldest
/// paragraph survives with the union of sources and links; links elsewhere are
/// redirected to it; duplicates are deleted (their Source evidence remains in
/// the log). Returns the committed batch id, if anything was merged.
pub fn dedupe(store: &Store) -> Result<Option<String>> {
    let all = memory::all(store)?;
    let mut groups: BTreeMap<String, Vec<memory::Paragraph>> = BTreeMap::new();
    for p in &all {
        groups.entry(format!("{}\0{}", p.derived, normalize(&p.text))).or_default().push(p.clone());
    }
    let mut req = WriteRequest::default();
    let mut redirect: BTreeMap<String, String> = BTreeMap::new();
    for (_, mut g) in groups {
        if g.len() < 2 {
            continue;
        }
        g.sort_by(|a, b| a.id.cmp(&b.id)); // ids are time-ordered: keep the oldest
        let keep = g[0].clone();
        let mut sources: BTreeSet<String> = keep.sources.iter().cloned().collect();
        let mut links: BTreeSet<String> = keep.links.iter().cloned().collect();
        for d in &g[1..] {
            sources.extend(d.sources.iter().cloned());
            links.extend(d.links.iter().cloned());
            redirect.insert(d.id.clone(), keep.id.clone());
        }
        let dup_ids: BTreeSet<&String> = g[1..].iter().map(|d| &d.id).collect();
        links.retain(|l| !dup_ids.contains(l) && l != &keep.id);
        req.ops.push(serde_json::from_value(json!({
            "id": keep.id, "sources": sources, "links": links, "derived": keep.derived,
            "expected_version": keep.version
        }))?);
        for d in &g[1..] {
            req.ops.push(serde_json::from_value(json!({"id": d.id, "delete": true, "expected_version": d.version}))?);
        }
    }
    if redirect.is_empty() {
        return Ok(None);
    }
    // Redirect links held by surviving paragraphs.
    let touched: BTreeSet<String> = req.ops.iter().filter_map(|o| o.id.clone()).collect();
    for p in &all {
        if touched.contains(&p.id) || !p.links.iter().any(|l| redirect.contains_key(l)) {
            continue;
        }
        let mut links: Vec<String> = Vec::new();
        for l in &p.links {
            let t = redirect.get(l).unwrap_or(l).clone();
            if t != p.id && !links.contains(&t) {
                links.push(t);
            }
        }
        req.ops.push(serde_json::from_value(json!({
            "id": p.id, "links": links, "derived": p.derived, "expected_version": p.version
        }))?);
    }
    let system = kernel::system_identity(&store.home);
    let ops = memory::validate(store, &system, &req).map_err(|e| anyhow!("dedupe rejected: {}", e.join("; ")))?;
    let ev = memory::commit_event(None, ops, "bg:dedupe");
    let batch = ev.payload["batch_id"].as_str().unwrap_or("").to_string();
    store.commit_one(ev)?;
    memory::render(store)?;
    Ok(Some(batch))
}

fn consolidated_seq(store: &Store) -> Result<i64> {
    Ok(store
        .read(|c| c.query_row("SELECT value FROM kv WHERE key='consolidated_seq'", [], |r| r.get::<_, String>(0)).optional())?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0))
}

/// Paragraphs touched by user-driven (non-background) batches since the last
/// consolidation. Background edits are excluded so consolidation cannot
/// trigger itself forever.
pub fn pending_changes(store: &Store) -> Result<(Vec<String>, i64)> {
    let since = consolidated_seq(store)?;
    let mut ids = BTreeSet::new();
    let mut upto = since;
    for e in store.events(None, Some("memory.committed"))? {
        upto = upto.max(e.seq);
        if e.seq <= since {
            continue;
        }
        let origin = e.payload["origin"].as_str().unwrap_or("");
        if origin.starts_with("background:") || origin.starts_with("bg:") || origin.starts_with("undo:") {
            continue;
        }
        for op in e.payload["ops"].as_array().cloned().unwrap_or_default() {
            if op["op"] == "upsert" {
                ids.insert(op["paragraph"]["id"].as_str().unwrap_or("").to_string());
            }
        }
    }
    let existing: Vec<String> = ids.into_iter().filter(|id| matches!(memory::get(store, id), Ok(Some(_)))).collect();
    Ok((existing, upto))
}

fn consolidator_active(store: &Store) -> Result<bool> {
    Ok(kernel::list_processes(store, None)?.iter().any(|p| {
        p.background
            && p.objective.starts_with(CONSOLIDATION_TAG)
            && matches!(p.state.as_str(), "ready" | "running" | "waiting" | "created")
    }))
}

pub struct ConsolidationConfig {
    pub model: String,
    pub min_changes: usize,
    pub max_paragraphs: usize,
}

/// Schedule the LLM consolidator if enough has changed. It runs as a
/// background process with read + validated-write memory capabilities only:
/// no shell, no spawning, no messaging, no core memory, a small budget.
pub fn schedule_consolidation(store: &Store, cfg: &ConsolidationConfig) -> Result<Option<String>> {
    if consolidator_active(store)? {
        return Ok(None);
    }
    let (changed, upto) = pending_changes(store)?;
    if changed.is_empty() || changed.len() < cfg.min_changes {
        return Ok(None);
    }
    let mut listing = String::new();
    for id in changed.iter().take(cfg.max_paragraphs) {
        if let Some(p) = memory::get(store, id)? {
            listing.push_str(&memory::format_paragraph(&p, None));
            listing.push('\n');
        }
    }
    let objective = format!(
        "{CONSOLIDATION_TAG} These paragraphs changed since the last consolidation:\n{listing}\n\
         Improve the organization of memory without inventing facts:\n\
         - merge paragraphs that state the same thing (update one with the union of sources, delete the others);\n\
         - move paragraphs to better topic documents when misplaced;\n\
         - add relations the texts state explicitly (causal with evidence, part_of, contradicts);\n\
         - set `when` where a text states the date of the fact;\n\
         - when a topic has several related paragraphs, add a short derived summary that links them.\n\
         Use memory_search to see related paragraphs first. Factual paragraphs must keep their sources. \
         If nothing needs changing, finish without writing. Finish with a one-line summary of what you changed."
    );
    let pid = kernel::submit(
        store,
        ProcSpec {
            objective,
            model: cfg.model.clone(),
            workspace: store.home.clone(),
            caps: vec![
                CapSpec::new("memory_search", "*"),
                CapSpec::new("memory_write", "topics/"),
                CapSpec::new("memory_write", "graph"),
            ],
            budget: Budget { llm_calls: 12, tool_calls: 30, tokens: 150_000, children: 0 },
            parent: None,
            background: true,
            policy: None,
        },
    )?;
    store.commit_one(NewEvent::new(
        Some(&pid),
        "bg.consolidation_scheduled",
        json!({"upto_seq": upto, "paragraphs": changed.len(), "process_id": pid}),
    ))?;
    Ok(Some(pid))
}

/// One maintenance pass: dedupe, then maybe schedule consolidation.
pub fn tick(store: &Store, cfg: &ConsolidationConfig) -> Result<Value> {
    let deduped = dedupe(store)?;
    let consolidator = schedule_consolidation(store, cfg)?;
    Ok(json!({"dedupe_batch": deduped, "consolidator": consolidator}))
}
