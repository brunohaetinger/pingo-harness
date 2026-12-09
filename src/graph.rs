//! Multi-graph retrieval (MAGMA-inspired) over the document memory.
//!
//! The graph is a projection of accepted paragraphs: deterministic edges
//! (related / derived_from / mentions) come from paragraph fields, asserted
//! edges (causal / semantic / part_of / contradicts / related) from validated
//! memory_write batches. Retrieval classifies the question, finds anchor
//! paragraphs by BM25 and entity names, then runs a bounded beam traversal
//! whose edge weights depend on the question type. Unlike MAGMA the classifier
//! is a keyword rule, not an LLM call, so retrieval costs no inference.

use crate::memory::{self, para_select, Paragraph};
use crate::store::Store;
use anyhow::Result;
use rusqlite::params;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    What,
    Why,
    When,
    Who,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.to_lowercase().as_str() {
            "what" => Some(Mode::What),
            "why" => Some(Mode::Why),
            "when" => Some(Mode::When),
            "who" | "which" | "entity" => Some(Mode::Who),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::What => "what",
            Mode::Why => "why",
            Mode::When => "when",
            Mode::Who => "who",
        }
    }
}

/// Keyword classifier (English and Portuguese).
pub fn classify(query: &str) -> Mode {
    let q = format!(" {} ", query.to_lowercase());
    let has = |words: &[&str]| words.iter().any(|w| q.contains(&format!(" {w} ")) || q.contains(&format!(" {w}?")));
    if has(&["why", "because", "reason", "cause", "caused", "motivation", "porque", "motivo", "causa"]) || q.contains("por que") {
        Mode::Why
    } else if has(&["when", "before", "after", "timeline", "history", "since", "quando", "antes", "depois", "histórico"]) {
        Mode::When
    } else if has(&["who", "which", "whom", "involve", "involves", "involved", "quem", "quais", "qual", "envolve", "envolvem"]) {
        Mode::Who
    } else {
        Mode::What
    }
}

/// Weight of following an edge of `kind` in direction `outgoing` for a mode.
/// Causal edges point cause -> effect, so "why X" follows them backwards.
fn weight(mode: Mode, kind: &str, outgoing: bool) -> f64 {
    match (mode, kind, outgoing) {
        (Mode::Why, "causal", false) => 1.0,
        (Mode::Why, "causal", true) => 0.4,
        (Mode::Why, "contradicts", _) => 0.7,
        (Mode::Why, "derived_from", _) => 0.6,
        (Mode::Why, "related", _) => 0.5,
        (Mode::Why, _, _) => 0.3,
        (Mode::Who, "mentions", _) => 1.0,
        (Mode::Who, "part_of", _) => 0.9,
        (Mode::Who, "related", _) => 0.5,
        (Mode::Who, _, _) => 0.3,
        (Mode::When, "causal", _) => 0.6,
        (Mode::When, "related", _) => 0.6,
        (Mode::When, _, _) => 0.5,
        (Mode::What, "semantic", _) => 1.0,
        (Mode::What, "related", _) => 0.8,
        (Mode::What, "derived_from", _) => 0.7,
        (Mode::What, _, _) => 0.5,
    }
}

const HOP_DECAY: f64 = 0.7;
const MAX_HOPS: usize = 2;
const BEAM: usize = 12;
const MAX_NODES: usize = 200;

#[derive(Debug, Clone)]
pub struct Hit {
    pub paragraph: Paragraph,
    pub score: f64,
    /// How it was reached, e.g. "anchor:bm25" or "causal<-p_x".
    pub via: String,
}

#[derive(Debug, Clone)]
pub struct Retrieval {
    pub mode: Mode,
    pub hits: Vec<Hit>,
    pub entities: Vec<String>,
}

impl Retrieval {
    pub fn render(&self) -> String {
        let mut out = format!("mode: {}", self.mode.name());
        if !self.entities.is_empty() {
            out.push_str(&format!(" | entities: {}", self.entities.join(", ")));
        }
        if self.hits.is_empty() {
            out.push_str("\n(no matching paragraphs)");
        }
        for h in &self.hits {
            out.push('\n');
            out.push_str(&memory::format_paragraph(&h.paragraph, Some(&format!("via {}", h.via))));
        }
        out
    }
}

struct Edge {
    kind: String,
    other: String,
    outgoing: bool,
}

fn neighbors(store: &Store, node: &str) -> Result<Vec<Edge>> {
    store.read(|c| {
        let mut st = c.prepare(
            "SELECT kind, dst, 1 FROM kg_edges WHERE src=?1 UNION ALL SELECT kind, src, 0 FROM kg_edges WHERE dst=?1",
        )?;
        let rows = st.query_map([node], |r| {
            Ok(Edge { kind: r.get(0)?, other: r.get(1)?, outgoing: r.get::<_, i64>(2)? == 1 })
        })?;
        rows.collect()
    })
}

fn paragraphs(store: &Store, ids: &[String]) -> Result<HashMap<String, Paragraph>> {
    let mut out = HashMap::new();
    for id in ids {
        if let Some(p) = memory::get(store, id)? {
            out.insert(id.clone(), p);
        }
    }
    Ok(out)
}

/// Entities whose name occurs in the query.
fn entity_anchors(store: &Store, query: &str) -> Result<Vec<(String, String)>> {
    let q = query.to_lowercase();
    let all: Vec<(String, String)> = store.read(|c| {
        let mut st = c.prepare("SELECT id, name FROM kg_entities")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    })?;
    Ok(all.into_iter().filter(|(_, name)| name.len() >= 2 && q.contains(&name.to_lowercase())).collect())
}

pub fn retrieve(store: &Store, query: &str, mode: Option<Mode>, limit: usize) -> Result<Retrieval> {
    let mode = mode.unwrap_or_else(|| classify(query));
    // best score and provenance per node (paragraph or entity)
    let mut best: HashMap<String, (f64, String)> = HashMap::new();
    for (rank, p) in memory::search(store, query, 10)?.into_iter().enumerate() {
        best.insert(p.id, (1.0 / (1.0 + rank as f64 * 0.5), "anchor:bm25".into()));
    }
    let ents = entity_anchors(store, query)?;
    for (id, name) in &ents {
        best.insert(id.clone(), (1.0, format!("entity:{name}")));
    }
    let mut frontier: Vec<String> = best.keys().cloned().collect();
    for _hop in 0..MAX_HOPS {
        frontier.sort_by(|a, b| best[b].0.partial_cmp(&best[a].0).unwrap().then(a.cmp(b)));
        frontier.truncate(BEAM);
        let mut next = Vec::new();
        for node in &frontier {
            let (score, _) = best[node].clone();
            for e in neighbors(store, node)? {
                let w = weight(mode, &e.kind, e.outgoing);
                let s = score * w * HOP_DECAY;
                let arrow = if e.outgoing { "->" } else { "<-" };
                let via = format!("{}{}{}", e.kind, arrow, node);
                let better = best.get(&e.other).is_none_or(|(old, _)| s > *old);
                if better && best.len() < MAX_NODES {
                    best.insert(e.other.clone(), (s, via));
                    next.push(e.other.clone());
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    let ids: Vec<String> = best.keys().filter(|k| k.starts_with("p_")).cloned().collect();
    let paras = paragraphs(store, &ids)?;
    let mut hits: Vec<Hit> = ids
        .into_iter()
        .filter_map(|id| {
            let (score, via) = best[&id].clone();
            paras.get(&id).map(|p| Hit { paragraph: p.clone(), score, via })
        })
        .collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap().then(a.paragraph.id.cmp(&b.paragraph.id)));
    hits.truncate(limit);
    if mode == Mode::When {
        // Chronological answer: fact date first, then the paragraph id (time-ordered).
        hits.sort_by(|a, b| {
            let ka = a.paragraph.valid_at.clone().unwrap_or_else(|| "9999".into());
            let kb = b.paragraph.valid_at.clone().unwrap_or_else(|| "9999".into());
            ka.cmp(&kb).then(a.paragraph.id.cmp(&b.paragraph.id))
        });
    }
    Ok(Retrieval { mode, hits, entities: ents.into_iter().map(|(_, n)| n).collect() })
}

/// Paragraphs that mention an entity (for inspection/CLI).
pub fn mentions_of(store: &Store, entity: &str) -> Result<Vec<Paragraph>> {
    store.read(|c| {
        let mut st = c.prepare(&format!(
            "SELECT {} FROM kg_edges e JOIN paragraphs p ON p.id = e.src
             WHERE e.kind='mentions' AND e.dst=?1 ORDER BY p.id",
            para_select("p.")
        ))?;
        let rows = st.query_map(params![entity], memory::row_to_paragraph)?;
        rows.collect()
    })
}
