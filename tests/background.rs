//! M7: undoable memory batches, deterministic dedupe, background consolidator
//! scheduling and its isolation from user processes.

use acos::kernel::{self, default_caps, Budget, CapSpec, ProcSpec};
use acos::llm::{script, MockProvider};
use acos::maintenance::{self, ConsolidationConfig};
use acos::memory::{self, WriteRequest};
use acos::runtime::Runtime;
use acos::store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Env {
    _d: tempfile::TempDir,
    store: Arc<Store>,
    ws: PathBuf,
    pid: String,
    src: String,
}

fn env() -> Env {
    let d = tempfile::tempdir().unwrap();
    let ws = d.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let store = Store::open(&d.path().join("home")).unwrap();
    let pid = kernel::submit(&store, spec("author", &ws, false)).unwrap();
    let src = store.events(Some(&pid), Some("proc.created")).unwrap()[0].id.clone();
    Env { _d: d, store, ws, pid, src }
}

fn spec(objective: &str, ws: &Path, background: bool) -> ProcSpec {
    ProcSpec {
        objective: objective.into(),
        model: "test/model".into(),
        workspace: ws.to_path_buf(),
        caps: default_caps(),
        budget: Budget::default(),
        parent: None,
        background,
        policy: None,
    }
}

impl Env {
    /// Commit a batch as the author process would (through the validator).
    fn write(&self, req: Value) -> (Vec<Value>, String) {
        let p = kernel::get_process(&self.store, &self.pid).unwrap();
        let req: WriteRequest = serde_json::from_value(req).unwrap();
        let ops = memory::validate(&self.store, &p, &req).unwrap();
        let ev = memory::commit_event(Some(&self.pid), ops.clone(), &format!("process:{}", self.pid));
        let batch = ev.payload["batch_id"].as_str().unwrap().to_string();
        self.store.commit_one(ev).unwrap();
        (ops, batch)
    }
    fn fact(&self, text: &str) -> String {
        let (ops, _) = self.write(json!({"ops": [{"doc": "topics/t.md", "text": text, "sources": [self.src]}]}));
        ops[0]["paragraph"]["id"].as_str().unwrap().to_string()
    }
    /// Semantic snapshot of memory (ignores versions and timestamps).
    fn snapshot(&self) -> Value {
        let paras: Vec<Value> = memory::all(&self.store)
            .unwrap()
            .into_iter()
            .map(|p| json!([p.id, p.doc_path, p.text, p.sources, p.links, p.valid_at]))
            .collect();
        let edges: Vec<String> = self
            .store
            .read(|c| {
                let mut st = c.prepare("SELECT kind || ':' || src || ':' || dst FROM kg_edges ORDER BY 1")?;
                let v = st.query_map([], |r| r.get(0))?.collect();
                v
            })
            .unwrap();
        json!({"paragraphs": paras, "edges": edges, "core": memory::core(&self.store).unwrap()})
    }
}

#[test]
fn undo_restores_memory_exactly_and_refuses_on_later_edits() {
    let e = env();
    let a = e.fact("Alpha uses SQLite.");
    let b = e.fact("Beta uses Postgres.");
    e.write(json!({"core": "original core"}));
    let before = e.snapshot();

    // One batch that creates, updates, deletes, sets core and adds a relation.
    let (_, batch) = e.write(json!({
        "ops": [
            {"doc": "topics/t.md", "text": "Gamma is new [[Gamma]].", "sources": [e.src]},
            {"id": a, "text": "Alpha uses SQLite in WAL mode.", "when": "2026-06"},
            {"id": b, "delete": true}
        ],
        "core": "new core",
        "relations": [{"from": a, "to": "ent_gamma", "kind": "related"}]
    }));
    assert_ne!(e.snapshot(), before);
    maintenance::undo(&e.store, &batch).unwrap();
    assert_eq!(e.snapshot(), before);

    // A batch followed by a later edit to the same paragraph cannot be undone.
    let (_, batch2) = e.write(json!({"ops": [{"id": a, "text": "Alpha v2"}]}));
    e.write(json!({"ops": [{"id": a, "text": "Alpha v3"}]}));
    let err = maintenance::undo(&e.store, &batch2).unwrap_err().to_string();
    assert!(err.contains("changed after this batch"), "{err}");
    assert_eq!(memory::get(&e.store, &a).unwrap().unwrap().text, "Alpha v3");
}

#[test]
fn dedupe_merges_duplicates_keeps_provenance_and_redirects_links() {
    let e = env();
    let first = e.fact("The API runs on port 8080.");
    // Same fact, different wording of whitespace/punctuation, different source.
    let src2 = e.store.events(Some(&e.pid), Some("proc.state")).unwrap()[0].id.clone();
    let (ops, _) = e.write(json!({"ops": [{"doc": "topics/other.md", "text": "the API runs on port 8080", "sources": [src2]}]}));
    let dup = ops[0]["paragraph"]["id"].as_str().unwrap().to_string();
    let (ops, _) = e.write(json!({"ops": [{"doc": "topics/t.md", "text": "Summary.", "derived": true, "links": [dup]}]}));
    let summary = ops[0]["paragraph"]["id"].as_str().unwrap().to_string();

    let batch = maintenance::dedupe(&e.store).unwrap().expect("should merge");
    assert!(memory::get(&e.store, &dup).unwrap().is_none());
    let kept = memory::get(&e.store, &first).unwrap().unwrap();
    assert_eq!(kept.sources.len(), 2, "union of sources: {:?}", kept.sources);
    assert_eq!(memory::get(&e.store, &summary).unwrap().unwrap().links, vec![first.clone()]);
    let origin = e.store.events(None, Some("memory.committed")).unwrap().last().unwrap().payload["origin"].clone();
    assert_eq!(origin, "bg:dedupe");
    // Nothing left to merge; and the merge itself can be undone.
    assert!(maintenance::dedupe(&e.store).unwrap().is_none());
    maintenance::undo(&e.store, &batch).unwrap();
    assert!(memory::get(&e.store, &dup).unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn consolidator_runs_in_background_with_memory_only_capabilities() {
    let e = env();
    kernel::suspend(&e.store, &e.pid, "only used as an author").unwrap();
    let a = e.fact("The 2026-05 failover lost writes.");
    let b = e.fact("We moved the event store to SQLite.");
    let cfg = ConsolidationConfig { model: "cheap/model".into(), min_changes: 3, max_paragraphs: 10 };
    assert!(maintenance::schedule_consolidation(&e.store, &cfg).unwrap().is_none(), "below threshold");
    e.fact("Third change.");

    let pid = maintenance::schedule_consolidation(&e.store, &cfg).unwrap().expect("scheduled");
    let p = kernel::get_process(&e.store, &pid).unwrap();
    assert!(p.background);
    assert_eq!(p.model, "cheap/model");
    assert!(!p.has_tool("shell") && !p.has_tool("spawn") && !p.has_tool("send"));
    assert!(!p.may_write("core"));
    assert!(p.objective.contains(&a) && p.objective.contains(&b));
    // Not scheduled twice while active.
    assert!(maintenance::schedule_consolidation(&e.store, &cfg).unwrap().is_none());

    let (a2, b2) = (a.clone(), b.clone());
    let model = MockProvider::new(move |req| {
        let r = script::tool_results(req);
        match r.len() {
            0 => script::call("shell", json!({"cmd": "echo should-not-run"})), // must be denied
            1 => script::call("memory_write", json!({"relations": [
                {"from": a2, "to": b2, "kind": "causal", "evidence": [a2]}]})),
            _ => script::finish("linked the failover to the storage decision"),
        }
    });
    Runtime::new(e.store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    assert_eq!(kernel::get_process(&e.store, &pid).unwrap().state, "done");
    let rec = e.store.events(Some(&pid), Some("exec.decision")).unwrap();
    assert_eq!(rec[0].payload["allowed"], false, "shell must be denied to the consolidator");
    let causal: i64 = e
        .store
        .read(|c| c.query_row("SELECT COUNT(*) FROM kg_edges WHERE kind='causal'", [], |r| r.get(0)))
        .unwrap();
    assert_eq!(causal, 1);
    // Its own edits do not count as new changes: no self-triggering loop.
    assert_eq!(maintenance::pending_changes(&e.store).unwrap().0.len(), 0);
    let cfg1 = ConsolidationConfig { min_changes: 1, ..cfg };
    assert!(maintenance::schedule_consolidation(&e.store, &cfg1).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn background_work_never_delays_user_processes() {
    let e = env();
    // The author process from env() is ready too; suspend it to keep this test focused.
    kernel::suspend(&e.store, &e.pid, "unused").unwrap();
    let slow = MockProvider::new(|req| {
        if script::objective(req).contains("Objective: user") {
            script::finish("user done")
        } else {
            script::call("memory_search", json!({"query": "anything"}))
        }
    })
    .with_delay(Duration::from_millis(250));
    let mut bg = spec("background chore that never ends", &e.ws, true);
    bg.caps = vec![CapSpec::new("memory_search", "*")];
    bg.budget.llm_calls = 6;
    let bg_pid = kernel::submit(&e.store, bg).unwrap();
    let user = kernel::submit(&e.store, spec("user request", &e.ws, false)).unwrap();
    // A single user slot: if the background process took it, the user would wait ~1.5s.
    let rt = Runtime::with(e.store.clone(), Arc::new(slow), 1, false);
    let h = tokio::spawn({
        let rt = rt.clone();
        async move { rt.run_until_idle().await }
    });
    let t = std::time::Instant::now();
    loop {
        if kernel::get_process(&e.store, &user).unwrap().state == "done" {
            break;
        }
        assert!(t.elapsed() < Duration::from_millis(1000), "user process was delayed by background work");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_ne!(kernel::get_process(&e.store, &bg_pid).unwrap().state, "done", "background still running");
    h.await.unwrap().unwrap();
    let bgp = kernel::get_process(&e.store, &bg_pid).unwrap();
    assert_eq!(bgp.state_detail.as_deref(), Some("budget:llm_calls"));
}
