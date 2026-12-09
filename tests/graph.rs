//! M6: multi-graph knowledge index and query routing.

use acos::graph::{self, Mode};
use acos::kernel::{self, default_caps, Budget, ProcSpec, ProcessInfo};
use acos::memory::{self, WriteRequest};
use acos::store::Store;
use serde_json::{json, Value};
use std::sync::Arc;

struct Ctx {
    _d: tempfile::TempDir,
    store: Arc<Store>,
    proc: ProcessInfo,
    src: String,
}

fn ctx() -> Ctx {
    let d = tempfile::tempdir().unwrap();
    let ws = d.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let store = Store::open(&d.path().join("home")).unwrap();
    let pid = kernel::submit(
        &store,
        ProcSpec {
            objective: "memory author".into(),
            model: "test/model".into(),
            workspace: ws,
            caps: default_caps(),
            budget: Budget::default(),
            parent: None,
            background: false,
            policy: None,
        },
    )
    .unwrap();
    let proc = kernel::get_process(&store, &pid).unwrap();
    let src = store.events(Some(&pid), Some("proc.created")).unwrap()[0].id.clone();
    Ctx { _d: d, store, proc, src }
}

impl Ctx {
    fn write(&self, req: Value) -> Result<Vec<Value>, Vec<String>> {
        let req: WriteRequest = serde_json::from_value(req).unwrap();
        let ops = memory::validate(&self.store, &self.proc, &req)?;
        self.store.commit_one(memory::commit_event(Some(&self.proc.id), ops.clone(), "test")).unwrap();
        Ok(ops)
    }
    fn fact(&self, text: &str, when: Option<&str>) -> String {
        let ops = self
            .write(json!({"ops": [{"doc": "topics/eng.md", "text": text, "sources": [self.src], "when": when}]}))
            .unwrap();
        ops[0]["paragraph"]["id"].as_str().unwrap().to_string()
    }
}

fn ids(r: &graph::Retrieval) -> Vec<String> {
    r.hits.iter().map(|h| h.paragraph.id.clone()).collect()
}

#[test]
fn classifier_routes_by_question_type() {
    assert_eq!(graph::classify("Why did we choose SQLite?"), Mode::Why);
    assert_eq!(graph::classify("por que trocamos o banco?"), Mode::Why);
    assert_eq!(graph::classify("What happened before the migration?"), Mode::When);
    assert_eq!(graph::classify("quando migramos?"), Mode::When);
    assert_eq!(graph::classify("Which projects involve Atlas?"), Mode::Who);
    assert_eq!(graph::classify("SQLite WAL settings"), Mode::What);
}

/// The roadmap's M6 acceptance check, on a constructed case: the answer to a
/// "why" question shares no words with it and is only reachable through a
/// causal edge. BM25 alone misses it; graph retrieval finds it.
#[test]
fn why_question_finds_cause_that_text_search_misses() {
    let c = ctx();
    let decision = c.fact("We switched the event store to SQLite in WAL mode.", Some("2026-06"));
    let cause = c.fact("Postgres replication lag lost writes during the staging failover.", Some("2026-05"));
    let _noise = c.fact("The CLI prints a table of processes.", None);
    c.write(json!({"relations": [{"from": cause, "to": decision, "kind": "causal", "evidence": [cause]}]})).unwrap();

    let q = "Why did we choose SQLite?";
    let fts: Vec<String> = memory::search(&c.store, q, 10).unwrap().into_iter().map(|p| p.id).collect();
    assert!(fts.contains(&decision) && !fts.contains(&cause), "fts: {fts:?}");

    let r = graph::retrieve(&c.store, q, None, 5).unwrap();
    assert_eq!(r.mode, Mode::Why);
    assert!(ids(&r).contains(&cause), "{}", r.render());
    let hit = r.hits.iter().find(|h| h.paragraph.id == cause).unwrap();
    assert_eq!(hit.via, format!("causal<-{decision}"));
}

#[test]
fn entity_mentions_connect_paragraphs_and_when_orders_chronologically() {
    let c = ctx();
    let a = c.fact("[[Atlas]] adopted the [[Rust]] runtime.", Some("2026-03-01"));
    let b = c.fact("[[Atlas]] moved its storage to SQLite.", Some("2026-01-15"));
    let other = c.fact("[[Beacon]] still uses Go.", Some("2026-02-01"));

    let r = graph::retrieve(&c.store, "Which projects involve Atlas?", None, 10).unwrap();
    assert_eq!(r.mode, Mode::Who);
    assert_eq!(r.entities, vec!["Atlas"]);
    let got = ids(&r);
    assert!(got.contains(&a) && got.contains(&b) && !got.contains(&other), "{}", r.render());

    let r = graph::retrieve(&c.store, "When did Atlas change?", None, 10).unwrap();
    assert_eq!(r.mode, Mode::When);
    let got = ids(&r);
    assert!(got.iter().position(|x| x == &b) < got.iter().position(|x| x == &a), "{}", r.render());
    assert_eq!(graph::mentions_of(&c.store, "ent_atlas").unwrap().len(), 2);
}

#[test]
fn validator_guards_relations_and_deletes_clean_up_edges() {
    let c = ctx();
    let p1 = c.fact("Fact one about caching.", None);
    let p2 = c.fact("Fact two about latency.", None);
    for (bad, why) in [
        (json!({"from": p1, "to": "p_missing", "kind": "related"}), "is not a paragraph id"),
        (json!({"from": p1, "to": p2, "kind": "causal"}), "need evidence"),
        (json!({"from": p1, "to": p2, "kind": "teleports"}), "kind must be"),
        (json!({"from": p1, "to": "ent_nobody", "kind": "related"}), "known entity"),
        (json!({"from": p1, "to": p1, "kind": "related"}), "two different"),
    ] {
        let errs = c.write(json!({"relations": [bad]})).unwrap_err();
        assert!(errs.iter().any(|e| e.contains(why)), "{why}: {errs:?}");
    }
    // An entity introduced in the same batch can be related immediately.
    c.write(json!({
        "ops": [{"doc": "topics/eng.md", "text": "[[Redis]] fronts the API.", "sources": [c.src]}],
        "relations": [{"from": p1, "to": "ent_redis", "kind": "part_of"}]
    }))
    .unwrap();
    // Inline [[p_...]] links become deterministic edges.
    let p3 = c.fact(&format!("Summary referencing [[{p1}]]."), None);
    let edges = |id: &str| -> i64 {
        c.store
            .read(|db| db.query_row("SELECT COUNT(*) FROM kg_edges WHERE src=?1 OR dst=?1", [id], |r| r.get(0)))
            .unwrap()
    };
    assert_eq!(edges(&p1), 2); // part_of -> Redis, related <- p3
    c.write(json!({"ops": [{"id": p1, "delete": true}]})).unwrap();
    assert_eq!(edges(&p1), 0);
    assert!(memory::get(&c.store, &p3).unwrap().is_some());
}

#[test]
fn projections_migrate_by_rebuilding_from_the_log() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let (before, p) = {
        let c = ctx();
        let p = c.fact("[[Atlas]] uses WAL.", Some("2026"));
        // Move this store's files under our own home to reopen them.
        std::fs::create_dir_all(&home).unwrap();
        let dump = c.store.dump_projections().unwrap();
        for f in ["acos.db", "acos.db-wal", "acos.db-shm"] {
            let from = c.store.home.join(f);
            if from.exists() {
                std::fs::copy(&from, home.join(f)).unwrap();
            }
        }
        (dump, p)
    };
    // Simulate a database written by an older schema version.
    {
        let conn = rusqlite::Connection::open(home.join("acos.db")).unwrap();
        conn.execute_batch("PRAGMA user_version = 1; DROP TABLE kg_edges; DROP TABLE kg_entities;").unwrap();
    }
    let store = Store::open(&home).unwrap();
    assert_eq!(store.dump_projections().unwrap(), before);
    assert_eq!(memory::get(&store, &p).unwrap().unwrap().valid_at.as_deref(), Some("2026"));
}
