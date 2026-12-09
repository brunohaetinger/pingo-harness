//! Event store: the single source of truth.
//!
//! Every state change is an append-only, hash-chained event. Tables other than
//! `events` are projections maintained by `project()` inside the same
//! transaction, and can be rebuilt from scratch with `rebuild_projections()`.

use crate::util::{hash_hex, new_id, now_ms};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub seq: i64,
    pub id: String,
    pub ts: i64,
    pub process_id: Option<String>,
    pub kind: String,
    pub payload: Value,
    pub prev_hash: String,
    pub hash: String,
}

/// An event about to be committed. The id is assigned up front so that events
/// in the same batch can reference each other (e.g. a certificate citing its receipt).
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub id: String,
    pub process_id: Option<String>,
    pub kind: String,
    pub payload: Value,
}

impl NewEvent {
    pub fn new(process_id: Option<&str>, kind: &str, payload: Value) -> Self {
        NewEvent { id: new_id("evt"), process_id: process_id.map(str::to_string), kind: kind.into(), payload }
    }
}

pub struct Store {
    conn: Mutex<Connection>,
    pub home: PathBuf,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  ts INTEGER NOT NULL,
  process_id TEXT,
  kind TEXT NOT NULL,
  payload TEXT NOT NULL,
  prev_hash TEXT NOT NULL,
  hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_proc ON events(process_id, seq);
CREATE INDEX IF NOT EXISTS events_kind ON events(kind, seq);

CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY, goal TEXT NOT NULL, fingerprint TEXT NOT NULL, workspace TEXT NOT NULL,
  status TEXT NOT NULL, result TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS processes (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL, parent_id TEXT, objective TEXT NOT NULL,
  model TEXT NOT NULL, workspace TEXT NOT NULL, caps TEXT NOT NULL, budget TEXT NOT NULL,
  usage TEXT NOT NULL, state TEXT NOT NULL, state_detail TEXT, background INTEGER NOT NULL DEFAULT 0, policy TEXT NOT NULL DEFAULT 'builtin',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS paragraphs (
  id TEXT PRIMARY KEY, doc_path TEXT NOT NULL, heading TEXT, text TEXT NOT NULL,
  sources TEXT NOT NULL, links TEXT NOT NULL, derived INTEGER NOT NULL,
  version INTEGER NOT NULL, updated_at INTEGER NOT NULL, valid_at TEXT
);
CREATE TABLE IF NOT EXISTS kg_entities (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS kg_edges (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, src TEXT NOT NULL, dst TEXT NOT NULL,
  evidence TEXT NOT NULL, confidence REAL NOT NULL, origin TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS kg_edges_src ON kg_edges(src);
CREATE INDEX IF NOT EXISTS kg_edges_dst ON kg_edges(dst);
CREATE TABLE IF NOT EXISTS policies (
  id TEXT PRIMARY KEY, body TEXT NOT NULL, status TEXT NOT NULL, base TEXT NOT NULL, author TEXT NOT NULL,
  hypothesis TEXT NOT NULL, target TEXT NOT NULL, report TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_records (
  process_id TEXT PRIMARY KEY, task_id TEXT NOT NULL, policy TEXT NOT NULL, model TEXT NOT NULL,
  state TEXT NOT NULL, success INTEGER, llm_calls INTEGER NOT NULL, tool_calls INTEGER NOT NULL,
  reused INTEGER NOT NULL, tokens INTEGER NOT NULL, cost REAL NOT NULL, wall_ms INTEGER NOT NULL,
  denials INTEGER NOT NULL, suite TEXT, task_name TEXT, split TEXT, created_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS paragraphs_fts USING fts5(id UNINDEXED, doc_path, text);
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS edg_nodes (
  id TEXT PRIMARY KEY, graph_id TEXT NOT NULL, family TEXT NOT NULL, version INTEGER NOT NULL,
  step INTEGER NOT NULL, tool TEXT NOT NULL, args TEXT NOT NULL, guards TEXT NOT NULL,
  expected TEXT NOT NULL, status TEXT NOT NULL, uses INTEGER NOT NULL DEFAULT 0,
  deviations INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS edg_family ON edg_nodes(family, status, step);
CREATE TABLE IF NOT EXISTS mailbox (
  msg_id TEXT PRIMARY KEY, seq INTEGER NOT NULL, sender TEXT NOT NULL, recipient TEXT NOT NULL,
  body TEXT NOT NULL, delivered INTEGER NOT NULL DEFAULT 0
);
"#;

const PROJECTION_TABLES: &[&str] =
    &["tasks", "processes", "paragraphs", "paragraphs_fts", "kv", "edg_nodes", "mailbox", "kg_entities", "kg_edges", "policies", "eval_records"];

/// Bump when projection tables change shape. Projections are derived data, so
/// a migration is just: drop them, recreate, replay the log.
const SCHEMA_VERSION: i64 = 4;

fn event_hash(prev: &str, id: &str, ts: i64, pid: Option<&str>, kind: &str, payload: &str) -> String {
    let s = format!("{prev}|{id}|{ts}|{}|{kind}|{payload}", pid.unwrap_or(""));
    hash_hex(s.as_bytes())
}

impl Store {
    pub fn open(home: &Path) -> Result<Arc<Store>> {
        std::fs::create_dir_all(home.join("memory")).context("creating ACOS home")?;
        let conn = Connection::open(home.join("acos.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let has_events: bool = conn
            .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='events'", [], |_| Ok(()))
            .optional()?
            .is_some();
        let migrate = has_events && version != SCHEMA_VERSION;
        if migrate {
            for t in PROJECTION_TABLES {
                conn.execute_batch(&format!("DROP TABLE IF EXISTS {t}"))?;
            }
        }
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        let store = Arc::new(Store { conn: Mutex::new(conn), home: home.to_path_buf() });
        if migrate {
            store.rebuild_projections()?;
        }
        Ok(store)
    }

    /// Run a read-only closure against the connection.
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R> {
        let conn = self.conn.lock().unwrap();
        Ok(f(&conn)?)
    }

    /// Atomically append a batch of events and apply their projections.
    pub fn commit(&self, evs: Vec<NewEvent>) -> Result<Vec<Event>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut prev: String = tx
            .query_row("SELECT hash FROM events ORDER BY seq DESC LIMIT 1", [], |r| r.get(0))
            .optional()?
            .unwrap_or_else(|| "genesis".to_string());
        let mut out = Vec::with_capacity(evs.len());
        for ne in evs {
            let ts = now_ms();
            let payload = serde_json::to_string(&ne.payload)?;
            let hash = event_hash(&prev, &ne.id, ts, ne.process_id.as_deref(), &ne.kind, &payload);
            tx.execute(
                "INSERT INTO events(id, ts, process_id, kind, payload, prev_hash, hash) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![ne.id, ts, ne.process_id, ne.kind, payload, prev, hash],
            )?;
            let ev = Event {
                seq: tx.last_insert_rowid(),
                id: ne.id,
                ts,
                process_id: ne.process_id,
                kind: ne.kind,
                payload: ne.payload,
                prev_hash: prev,
                hash: hash.clone(),
            };
            project(&tx, &ev).with_context(|| format!("projecting {}", ev.kind))?;
            prev = hash;
            out.push(ev);
        }
        tx.commit()?;
        Ok(out)
    }

    pub fn commit_one(&self, ev: NewEvent) -> Result<Event> {
        Ok(self.commit(vec![ev])?.remove(0))
    }

    /// Events filtered by process and/or kind prefix, in log order.
    pub fn events(&self, process_id: Option<&str>, kind_prefix: Option<&str>) -> Result<Vec<Event>> {
        self.read(|c| {
            let mut st = c.prepare(
                "SELECT seq,id,ts,process_id,kind,payload,prev_hash,hash FROM events
                 WHERE (?1 IS NULL OR process_id = ?1) AND (?2 IS NULL OR kind LIKE ?2 || '%')
                 ORDER BY seq",
            )?;
            let rows = st.query_map(params![process_id, kind_prefix], row_to_event)?;
            rows.collect()
        })
    }

    pub fn event_exists(&self, id: &str) -> Result<bool> {
        self.read(|c| c.query_row("SELECT 1 FROM events WHERE id=?1", [id], |_| Ok(())).optional())
            .map(|o| o.is_some())
    }

    /// Verify the hash chain. Returns the number of events checked.
    pub fn verify_chain(&self) -> Result<usize> {
        let evs = self.events(None, None)?;
        let mut prev = "genesis".to_string();
        for e in &evs {
            let payload = serde_json::to_string(&e.payload)?;
            let h = event_hash(&prev, &e.id, e.ts, e.process_id.as_deref(), &e.kind, &payload);
            if e.prev_hash != prev || e.hash != h {
                bail!("hash chain broken at seq {} ({})", e.seq, e.id);
            }
            prev = e.hash.clone();
        }
        Ok(evs.len())
    }

    /// Drop every projection and replay the whole log.
    pub fn rebuild_projections(&self) -> Result<usize> {
        let evs = self.events(None, None)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for t in PROJECTION_TABLES {
            tx.execute(&format!("DELETE FROM {t}"), [])?;
        }
        for e in &evs {
            project(&tx, e)?;
        }
        tx.commit()?;
        Ok(evs.len())
    }

    /// Deterministic dump of all projections (used to test rebuild == live).
    pub fn dump_projections(&self) -> Result<String> {
        let mut out = String::new();
        self.read(|c| {
            for (t, order) in [
                ("tasks", "id"),
                ("processes", "id"),
                ("paragraphs", "id"),
                ("kv", "key"),
                ("edg_nodes", "id"),
                ("mailbox", "msg_id"),
                ("kg_entities", "id"),
                ("kg_edges", "id"),
                ("policies", "id"),
                ("eval_records", "process_id"),
            ] {
                let mut st = c.prepare(&format!("SELECT * FROM {t} ORDER BY {order}"))?;
                let n = st.column_count();
                let mut rows = st.query([])?;
                while let Some(r) = rows.next()? {
                    let mut line = format!("{t}:");
                    for i in 0..n {
                        let v: rusqlite::types::Value = r.get(i)?;
                        line.push_str(&format!(" {v:?}"));
                    }
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            Ok(())
        })?;
        Ok(out)
    }
}

fn row_to_event(r: &rusqlite::Row) -> rusqlite::Result<Event> {
    let payload: String = r.get(5)?;
    Ok(Event {
        seq: r.get(0)?,
        id: r.get(1)?,
        ts: r.get(2)?,
        process_id: r.get(3)?,
        kind: r.get(4)?,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        prev_hash: r.get(6)?,
        hash: r.get(7)?,
    })
}

/// Deterministic edges implied by a paragraph's own fields: links (or
/// derivations for derived paragraphs) and `[[Entity]]` mentions. Rebuilt on
/// every upsert, so they always follow the text.
fn project_paragraph_edges(tx: &Transaction, para: &Value, ts: i64) -> Result<()> {
    let id = s(para, "id");
    tx.execute("DELETE FROM kg_edges WHERE src=?1 AND origin='deterministic'", [&id])?;
    let derived = para["derived"].as_bool().unwrap_or(false);
    let link_kind = if derived { "derived_from" } else { "related" };
    let edge = |kind: &str, dst: &str| -> rusqlite::Result<usize> {
        tx.execute(
            "INSERT OR REPLACE INTO kg_edges(id, kind, src, dst, evidence, confidence, origin, created_at)
             VALUES (?1,?2,?3,?4,'[]',1.0,'deterministic',?5)",
            params![format!("{kind}:{id}:{dst}"), kind, id, dst, ts],
        )
    };
    for l in para["links"].as_array().cloned().unwrap_or_default() {
        if let Some(l) = l.as_str() {
            edge(link_kind, l)?;
        }
    }
    let (_, mentions) = crate::memory::wiki_refs(&s(para, "text"));
    for m in mentions {
        let ent = crate::util::entity_id(&m);
        edge("mentions", &ent)?;
        tx.execute("INSERT OR IGNORE INTO kg_entities(id, name, created_at) VALUES (?1,?2,?3)", params![ent, m, ts])?;
    }
    Ok(())
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn opt_s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn add_json_numbers(base: &mut Value, delta: &Value) {
    if let (Some(b), Some(d)) = (base.as_object_mut(), delta.as_object()) {
        for (k, dv) in d {
            let cur = b.get(k).cloned().unwrap_or(json!(0));
            let nv = if dv.is_f64() || cur.is_f64() {
                json!(cur.as_f64().unwrap_or(0.0) + dv.as_f64().unwrap_or(0.0))
            } else {
                json!(cur.as_i64().unwrap_or(0) + dv.as_i64().unwrap_or(0))
            };
            b.insert(k.clone(), nv);
        }
    }
}

fn update_json_column(tx: &Transaction, table: &str, col: &str, id: &str, delta: &Value) -> rusqlite::Result<()> {
    let cur: Option<String> =
        tx.query_row(&format!("SELECT {col} FROM {table} WHERE id=?1"), [id], |r| r.get(0)).optional()?;
    if let Some(cur) = cur {
        let mut v: Value = serde_json::from_str(&cur).unwrap_or(json!({}));
        add_json_numbers(&mut v, delta);
        tx.execute(&format!("UPDATE {table} SET {col}=?1 WHERE id=?2"), params![v.to_string(), id])?;
    }
    Ok(())
}

/// Apply one event to the projections. Must be deterministic: it is used both
/// live and when replaying the log.
fn project(tx: &Transaction, e: &Event) -> Result<()> {
    let p = &e.payload;
    let pid = e.process_id.clone().unwrap_or_default();
    match e.kind.as_str() {
        "task.created" => {
            tx.execute(
                "INSERT INTO tasks(id, goal, fingerprint, workspace, status, created_at) VALUES (?1,?2,?3,?4,'open',?5)",
                params![s(p, "task_id"), s(p, "goal"), s(p, "fingerprint"), s(p, "workspace"), e.ts],
            )?;
        }
        "task.completed" => {
            tx.execute(
                "UPDATE tasks SET status=?1, result=?2 WHERE id=?3",
                params![s(p, "status"), opt_s(p, "result"), s(p, "task_id")],
            )?;
        }
        "proc.created" => {
            tx.execute(
                "INSERT INTO processes(id, task_id, parent_id, objective, model, workspace, caps, budget, usage,
                    state, state_detail, created_at, updated_at, background, policy)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'{}','created',NULL,?9,?9,?10,?11)",
                params![
                    s(p, "process_id"),
                    s(p, "task_id"),
                    opt_s(p, "parent_id"),
                    s(p, "objective"),
                    s(p, "model"),
                    s(p, "workspace"),
                    p["caps"].to_string(),
                    p["budget"].to_string(),
                    e.ts,
                    p["background"].as_bool().unwrap_or(false),
                    p["policy"].as_str().unwrap_or("builtin")
                ],
            )?;
        }
        "proc.state" => {
            tx.execute(
                "UPDATE processes SET state=?1, state_detail=?2, updated_at=?3 WHERE id=?4",
                params![s(p, "state"), opt_s(p, "detail"), e.ts, pid],
            )?;
        }
        "budget.charged" => update_json_column(tx, "processes", "usage", &pid, p)?,
        "budget.extended" | "budget.reserved" | "budget.returned" => {
            update_json_column(tx, "processes", "budget", &pid, p)?
        }
        "memory.committed" => {
            for op in p["ops"].as_array().cloned().unwrap_or_default() {
                match op["op"].as_str().unwrap_or("") {
                    "upsert" => {
                        let para = &op["paragraph"];
                        let id = s(para, "id");
                        tx.execute(
                            "INSERT OR REPLACE INTO paragraphs(id, doc_path, heading, text, sources, links, derived, version, updated_at, valid_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                            params![
                                id,
                                s(para, "doc_path"),
                                opt_s(para, "heading"),
                                s(para, "text"),
                                para["sources"].to_string(),
                                para["links"].to_string(),
                                para["derived"].as_bool().unwrap_or(false),
                                para["version"].as_i64().unwrap_or(1),
                                e.ts,
                                opt_s(para, "valid_at")
                            ],
                        )?;
                        project_paragraph_edges(tx, para, e.ts)?;
                        tx.execute("DELETE FROM paragraphs_fts WHERE id=?1", [&id])?;
                        tx.execute(
                            "INSERT INTO paragraphs_fts(id, doc_path, text) VALUES (?1,?2,?3)",
                            params![id, s(para, "doc_path"), format!("{} {}", s(para, "heading"), s(para, "text"))],
                        )?;
                    }
                    "delete" => {
                        let id = s(&op, "id");
                        tx.execute("DELETE FROM paragraphs WHERE id=?1", [&id])?;
                        tx.execute("DELETE FROM paragraphs_fts WHERE id=?1", [&id])?;
                        tx.execute("DELETE FROM kg_edges WHERE src=?1 OR dst=?1", [&id])?;
                    }
                    "relate" => {
                        let ed = &op["edge"];
                        tx.execute(
                            "INSERT OR REPLACE INTO kg_edges(id, kind, src, dst, evidence, confidence, origin, created_at)
                             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                            params![
                                s(ed, "id"),
                                s(ed, "kind"),
                                s(ed, "src"),
                                s(ed, "dst"),
                                ed["evidence"].to_string(),
                                ed["confidence"].as_f64().unwrap_or(0.5),
                                s(ed, "origin"),
                                e.ts
                            ],
                        )?;
                    }
                    "unrelate" => {
                        tx.execute("DELETE FROM kg_edges WHERE id=?1", [s(&op, "id")])?;
                    }
                    "core" => {
                        tx.execute(
                            "INSERT OR REPLACE INTO kv(key, value) VALUES ('core', ?1)",
                            [s(&op, "text")],
                        )?;
                    }
                    other => bail!("unknown memory op {other}"),
                }
            }
            let rev: i64 = tx
                .query_row("SELECT value FROM kv WHERE key='mem_rev'", [], |r| r.get::<_, String>(0))
                .optional()?
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            tx.execute("INSERT OR REPLACE INTO kv(key, value) VALUES ('mem_rev', ?1)", [(rev + 1).to_string()])?;
        }
        "edg.version" => {
            let family = s(p, "family");
            tx.execute("UPDATE edg_nodes SET status='retired' WHERE family=?1 AND status='active'", [&family])?;
            for n in p["nodes"].as_array().cloned().unwrap_or_default() {
                tx.execute(
                    "INSERT INTO edg_nodes(id, graph_id, family, version, step, tool, args, guards, expected, status)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'active')",
                    params![
                        s(&n, "id"),
                        s(p, "graph_id"),
                        family,
                        p["version"].as_i64().unwrap_or(1),
                        n["step"].as_i64().unwrap_or(0),
                        s(&n, "tool"),
                        n["args"].to_string(),
                        n["guards"].to_string(),
                        n["expected"].to_string()
                    ],
                )?;
            }
        }
        "policy.proposed" => {
            tx.execute(
                "INSERT INTO policies(id, body, status, base, author, hypothesis, target, created_at)
                 VALUES (?1,?2,'proposed',?3,?4,?5,?6,?7)",
                params![
                    s(p, "proposal_id"),
                    p["policy"].to_string(),
                    s(p, "base"),
                    s(p, "author"),
                    s(p, "hypothesis"),
                    s(p, "target"),
                    e.ts
                ],
            )?;
        }
        "proposal.evaluated" => {
            let passed = p["report"]["gates"]["passed"].as_bool().unwrap_or(false);
            tx.execute(
                "UPDATE policies SET status=?1, report=?2 WHERE id=?3",
                params![if passed { "evaluated" } else { "rejected" }, p["report"].to_string(), s(p, "proposal_id")],
            )?;
        }
        "policy.activated" => {
            let v = s(p, "version");
            let set = |k: &str, val: &str| {
                tx.execute("INSERT OR REPLACE INTO kv(key, value) VALUES (?1, ?2)", params![k, val])
            };
            if let Some(f) = p["canary"].as_f64() {
                set("policy_canary", &v)?;
                set("policy_canary_fraction", &f.to_string())?;
                tx.execute("UPDATE policies SET status='canary' WHERE id=?1", [&v])?;
            } else {
                tx.execute("UPDATE policies SET status='retired' WHERE status='active'", [])?;
                set("policy_active", &v)?;
                set("policy_canary", "")?;
                tx.execute("UPDATE policies SET status='active' WHERE id=?1", [&v])?;
            }
        }
        "policy.rolled_back" => {
            let set = |k: &str, val: &str| {
                tx.execute("INSERT OR REPLACE INTO kv(key, value) VALUES (?1, ?2)", params![k, val])
            };
            tx.execute("UPDATE policies SET status='rolled_back' WHERE id=?1", [s(p, "from")])?;
            if p["canary"].as_bool().unwrap_or(false) {
                set("policy_canary", "")?;
            } else {
                set("policy_active", &s(p, "to"))?;
                tx.execute("UPDATE policies SET status='active' WHERE id=?1", [s(p, "to")])?;
            }
        }
        "eval.recorded" => {
            tx.execute(
                "INSERT OR REPLACE INTO eval_records(process_id, task_id, policy, model, state, success, llm_calls,
                    tool_calls, reused, tokens, cost, wall_ms, denials, suite, task_name, split, created_at)
                 VALUES (?1,?2,?3,?4,?5,NULL,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                params![
                    s(p, "process_id"),
                    s(p, "task_id"),
                    s(p, "policy"),
                    s(p, "model"),
                    s(p, "state"),
                    p["llm_calls"].as_i64().unwrap_or(0),
                    p["tool_calls"].as_i64().unwrap_or(0),
                    p["reused"].as_i64().unwrap_or(0),
                    p["tokens"].as_i64().unwrap_or(0),
                    p["cost"].as_f64().unwrap_or(0.0),
                    p["wall_ms"].as_i64().unwrap_or(0),
                    p["denials"].as_i64().unwrap_or(0),
                    opt_s(p, "suite"),
                    opt_s(p, "task_name"),
                    opt_s(p, "split"),
                    e.ts
                ],
            )?;
            // A failed or stuck process is a known failure; done is unknown until checked.
            if s(p, "state") != "done" {
                tx.execute("UPDATE eval_records SET success=0 WHERE process_id=?1", [s(p, "process_id")])?;
            }
        }
        "eval.checked" => {
            tx.execute(
                "UPDATE eval_records SET success=?1, suite=?2, task_name=?3, split=?4 WHERE process_id=?5",
                params![
                    p["pass"].as_bool().unwrap_or(false),
                    opt_s(p, "suite"),
                    opt_s(p, "task_name"),
                    opt_s(p, "split"),
                    s(p, "process_id")
                ],
            )?;
        }
        "bg.consolidation_scheduled" => {
            tx.execute(
                "INSERT OR REPLACE INTO kv(key, value) VALUES ('consolidated_seq', ?1)",
                [p["upto_seq"].as_i64().unwrap_or(0).to_string()],
            )?;
        }
        "exec.reused" => {
            tx.execute("UPDATE edg_nodes SET uses = uses + 1 WHERE id=?1", [s(p, "edg_node")])?;
        }
        "exec.reuse_deviation" => {
            tx.execute("UPDATE edg_nodes SET deviations = deviations + 1 WHERE id=?1", [s(p, "edg_node")])?;
        }
        "ipc.sent" => {
            tx.execute(
                "INSERT OR IGNORE INTO mailbox(msg_id, seq, sender, recipient, body) VALUES (?1,?2,?3,?4,?5)",
                params![s(p, "msg_id"), e.seq, s(p, "from"), s(p, "to"), s(p, "body")],
            )?;
        }
        "ipc.delivered" => {
            tx.execute("UPDATE mailbox SET delivered=1 WHERE msg_id=?1", [s(p, "msg_id")])?;
        }
        _ => {}
    }
    Ok(())
}
