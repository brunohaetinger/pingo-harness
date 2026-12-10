//! Acceptance tests for the prototype (docs/G-prototype.md). All use a
//! scripted mock model: the "model" decides tool calls by reading the
//! conversation; the runtime has no fixed workflow.

use acos::kernel::{self, default_caps, Budget, CapSpec, ProcSpec};
use acos::llm::{script, BoxFut, ChatMessage, LlmProvider, LlmRequest, LlmResponse, MockProvider, TokenUsage};
use acos::memory;
use acos::runtime::Runtime;
use acos::store::{NewEvent, Store};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Env {
    _dir: tempfile::TempDir,
    home: PathBuf,
    ws: PathBuf,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(ws).unwrap();
    Env { _dir: dir, home, ws }
}

fn spec(objective: &str, ws: &Path) -> ProcSpec {
    ProcSpec {
        objective: objective.into(),
        model: "mock-model".into(),
        workspace: ws.to_path_buf(),
        caps: default_caps(),
        budget: Budget::default(),
        parent: None,
            background: false,
            policy: None,
    }
}

fn kinds(store: &Store, pid: &str, prefix: &str) -> Vec<String> {
    store.events(Some(pid), Some(prefix)).unwrap().into_iter().map(|e| e.kind).collect()
}

fn answer(store: &Store, pid: &str) -> String {
    let p = kernel::get_process(store, pid).unwrap();
    kernel::task_info(store, &p.task_id).unwrap().3.unwrap_or_default()
}

fn task_evt(req: &LlmRequest) -> String {
    let o = script::objective(req);
    o.split("[task ").nth(1).unwrap().split(']').next().unwrap().to_string()
}

/// "Look once, then answer with what you saw."
fn look_then_answer(cmd: &'static str) -> MockProvider {
    MockProvider::new(move |req| {
        let r = script::tool_results(req);
        if r.is_empty() {
            script::call("shell", json!({"cmd": cmd}))
        } else {
            script::finish(r.last().unwrap())
        }
    })
}

// ---------------------------------------------------------------- 1. persistent process

#[tokio::test(flavor = "multi_thread")]
async fn r1_process_persists_across_restart() {
    let e = env();
    let pid = {
        let store = Store::open(&e.home).unwrap();
        kernel::submit(&store, spec("say hi", &e.ws)).unwrap()
    }; // store dropped: "daemon stopped" before the process ever ran
    let store = Store::open(&e.home).unwrap();
    assert_eq!(kernel::get_process(&store, &pid).unwrap().state, "ready");
    let rt = Runtime::new(store.clone(), Arc::new(MockProvider::new(|_| script::finish("hi"))));
    rt.run_until_idle().await.unwrap();
    drop(rt);
    drop(store);
    let store = Store::open(&e.home).unwrap();
    assert_eq!(kernel::get_process(&store, &pid).unwrap().state, "done");
    assert_eq!(answer(&store, &pid), "hi");
    assert!(store.verify_chain().unwrap() > 0);
}

// ---------------------------------------------------------------- 2. model-directed execution

#[tokio::test(flavor = "multi_thread")]
async fn r2_model_decides_the_workflow_and_capabilities_are_enforced() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    // Model A: two shell steps. Model B: searches memory. Same objective, same runtime.
    let a = MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("shell", json!({"cmd": "echo one"})),
        1 => script::call("shell", json!({"cmd": "echo two"})),
        _ => script::finish("a"),
    });
    let b = MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("memory_search", json!({"query": "anything"})),
        _ => script::finish("b"),
    });
    let pa = kernel::submit(&store, spec("do the thing", &e.ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(a)).run_until_idle().await.unwrap();
    let pb = kernel::submit(&store, spec("do the other thing", &e.ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(b)).run_until_idle().await.unwrap();
    let tools = |pid: &str| -> Vec<String> {
        store
            .events(Some(pid), Some("exec.intent"))
            .unwrap()
            .iter()
            .map(|e| e.payload["tool"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(tools(&pa), vec!["shell", "shell"]);
    assert_eq!(tools(&pb), vec!["memory_search"]);

    // A process without the shell capability is denied, and the model is told.
    let mut s = spec("try shell", &e.ws);
    s.caps = vec![CapSpec::new("memory_search", "*")];
    let pc = kernel::submit(&store, s).unwrap();
    let model = MockProvider::new(|req| match script::tool_results(req).first() {
        None => script::call("shell", json!({"cmd": "touch pwned"})),
        Some(r) => script::finish(r),
    });
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    assert!(answer(&store, &pc).starts_with("[denied]"));
    assert!(!e.ws.join("pwned").exists());
    let decision = &store.events(Some(&pc), Some("exec.decision")).unwrap()[0];
    assert_eq!(decision.payload["allowed"], false);
}

// ---------------------------------------------------------------- 3. persistent memory

#[tokio::test(flavor = "multi_thread")]
async fn r3_memory_persists_is_validated_and_rebuildable() {
    let e = env();
    {
        let store = Store::open(&e.home).unwrap();
        let writer = MockProvider::new(|req| match script::tool_results(req).len() {
            // First attempt: a fact without a source -> rejected by the validator.
            0 => script::call("memory_write", json!({"ops": [
                {"doc": "topics/storage.md", "text": "ACOS stores its event log in SQLite."}]})),
            // Second attempt cites the task event as provenance.
            1 => script::call("memory_write", json!({"ops": [
                {"doc": "topics/storage.md", "heading": "Persistence",
                 "text": "ACOS stores its event log in SQLite with WAL.", "sources": [task_evt(req)]}],
                "core": "The user prefers Rust."})),
            _ => script::finish("stored"),
        });
        kernel::submit(&store, spec("remember where the log lives", &e.ws)).unwrap();
        Runtime::new(store.clone(), Arc::new(writer)).run_until_idle().await.unwrap();
        let receipts = store.events(None, Some("exec.receipt")).unwrap();
        assert_eq!(receipts[0].payload["exit_code"], 1, "unsourced fact must be rejected");
        assert_eq!(receipts[1].payload["exit_code"], 0);
        assert_eq!(memory::mem_rev(&store).unwrap(), 1, "rejected batch must not change memory");
    }
    // Restart; a different process finds the fact.
    let store = Store::open(&e.home).unwrap();
    let reader = MockProvider::new(|req| match script::tool_results(req).first() {
        None => script::call("memory_search", json!({"query": "where is the event log stored"})),
        Some(r) => script::finish(r),
    });
    let pid = kernel::submit(&store, spec("where is the log?", &e.ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(reader)).run_until_idle().await.unwrap();
    assert!(answer(&store, &pid).contains("SQLite with WAL"));

    // Human-readable rendering with provenance anchors.
    let doc = std::fs::read_to_string(e.home.join("memory/topics/storage.md")).unwrap();
    assert!(doc.contains("SQLite with WAL") && doc.contains("src:evt_"));
    assert_eq!(std::fs::read_to_string(e.home.join("memory/core.md")).unwrap(), "The user prefers Rust.");

    // Projections are reconstructible from the log.
    let before = store.dump_projections().unwrap();
    store.rebuild_projections().unwrap();
    assert_eq!(before, store.dump_projections().unwrap());
}

// ---------------------------------------------------------------- 4. execution traces

#[tokio::test(flavor = "multi_thread")]
async fn r4_trace_separates_intent_decision_execution_receipt() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let pid = kernel::submit(&store, spec("write a file", &e.ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(look_then_answer("echo data > out.txt"))).run_until_idle().await.unwrap();
    assert_eq!(
        kinds(&store, &pid, "exec."),
        vec!["exec.intent", "exec.decision", "exec.finished", "exec.receipt"]
    );
    let r = &store.events(Some(&pid), Some("exec.receipt")).unwrap()[0].payload;
    assert_eq!(r["exit_code"], 0);
    assert_ne!(r["pre_state"], r["post_state"], "receipt must capture the state change");
    let ids: Vec<_> = store.events(Some(&pid), Some("exec.")).unwrap().iter().map(|e| e.payload["call_id"].clone()).collect();
    assert!(ids.windows(2).all(|w| w[0] == w[1]), "all four events refer to the same call");
}

// ---------------------------------------------------------------- 5. guarded reuse

#[tokio::test(flavor = "multi_thread")]
async fn r5_reuse_skips_inference_only_while_guards_hold() {
    let e = env();
    std::fs::write(e.ws.join("data.txt"), "a\nb\nc\n").unwrap();
    let store = Store::open(&e.home).unwrap();
    let model = Arc::new(look_then_answer("wc -l data.txt"));
    let rt = Runtime::new(store.clone(), model.clone());

    // Run 1: model decides (2 calls). An EDG is mined from the trace.
    let p1 = kernel::submit(&store, spec("count lines in data.txt", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 2);
    assert!(answer(&store, &p1).contains("3 data.txt"));

    // Run 2: same family, unchanged workspace -> shell decision reused; the
    // whole source run was reusable and the final state matches, so the final
    // answer is substituted too: 0 calls.
    let p2 = kernel::submit(&store, spec("Count lines in  data.txt", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 2);
    let reused = store.events(Some(&p2), Some("exec.reused")).unwrap();
    assert_eq!(reused.len(), 2);
    let cert = &reused[0].payload["certificate"];
    assert_eq!(cert["skipped_llm_calls"], 1);
    assert!(store.event_exists(cert["receipt_event"].as_str().unwrap()).unwrap());
    assert_eq!(reused[1].payload["certificate"]["kind"], "final_answer");
    assert_eq!(kernel::get_process(&store, &p2).unwrap().usage.reused_calls, 1);
    assert_eq!(kernel::get_process(&store, &p2).unwrap().usage.llm_calls, 0);
    assert_eq!(answer(&store, &p2), answer(&store, &p1));

    // Run 3: the file changed -> guard fails -> the model decides again.
    std::fs::write(e.ws.join("data.txt"), "a\nb\nc\nd\n").unwrap();
    let p3 = kernel::submit(&store, spec("count lines in data.txt", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 4);
    let rej = store.events(Some(&p3), Some("exec.reuse_rejected")).unwrap();
    assert_eq!(rej[0].payload["reason"], "guard:pre_state");
    assert!(answer(&store, &p3).contains("4 data.txt"));
    // A new EDG version replaced the old one.
    let versions: Vec<i64> = store
        .read(|c| {
            let mut st = c.prepare("SELECT DISTINCT version FROM edg_nodes WHERE status='active'")?;
            let v = st.query_map([], |r| r.get(0))?.collect();
            v
        })
        .unwrap();
    assert_eq!(versions, vec![2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn r5b_reuse_deviation_returns_control_to_model() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    // Output differs on every run although the workspace does not change.
    let rt = Runtime::new(store.clone(), Arc::new(look_then_answer("date +%s%N")));
    kernel::submit(&store, spec("what time is it", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    let p2 = kernel::submit(&store, spec("what time is it", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(store.events(Some(&p2), Some("exec.reuse_deviation")).unwrap().len(), 1);
    assert!(store.events(Some(&p2), Some("exec.reused")).unwrap().is_empty());
    assert!(answer(&store, &p2).contains("[deviation from recorded outcome]"));
}

#[tokio::test(flavor = "multi_thread")]
async fn r5c_final_answer_is_not_substituted_after_a_non_reusable_action() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let model = Arc::new(MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("shell", json!({"cmd": "echo hello"})),
        1 => script::call("send", json!({"to": "proc_nobody", "message": "hi"})),
        _ => script::finish("sent"),
    }));
    let rt = Runtime::new(store.clone(), model.clone());
    kernel::submit(&store, spec("greet", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    let first = model.count();
    let p2 = kernel::submit(&store, spec("greet", &e.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    // The shell step is reused, but the model must still decide what follows.
    assert_eq!(store.events(Some(&p2), Some("exec.reused")).unwrap().len(), 1);
    assert!(model.count() > first);
    assert!(kernel::get_process(&store, &p2).unwrap().usage.llm_calls >= 1);
}

// ---------------------------------------------------------------- 6. recovery after interruption

/// First call: append to a counter file. Second call: hang forever (the "crash" point).
struct HangOnSecondCall(AtomicUsize);
impl LlmProvider for HangOnSecondCall {
    fn name(&self) -> &str {
        "hang"
    }
    fn complete<'a>(&'a self, _req: LlmRequest) -> BoxFut<'a, anyhow::Result<LlmResponse>> {
        Box::pin(async move {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(LlmResponse {
                    message: script::call("shell", json!({"cmd": "echo x >> counter.txt"})),
                    usage: TokenUsage::default(),
                })
            } else {
                std::future::pending().await
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn r6_recovers_without_repeating_completed_actions() {
    let e = env();
    let pid = {
        let store = Store::open(&e.home).unwrap();
        let pid = kernel::submit(&store, spec("increment the counter once", &e.ws)).unwrap();
        let rt = Runtime::new(store.clone(), Arc::new(HangOnSecondCall(AtomicUsize::new(0))));
        // The runtime dies mid-task (all its futures are dropped).
        let r = tokio::time::timeout(Duration::from_millis(1500), rt.run_until_idle()).await;
        assert!(r.is_err(), "runtime should have been interrupted");
        assert_eq!(kernel::get_process(&store, &pid).unwrap().state, "running");
        pid
    };
    let store = Store::open(&e.home).unwrap();
    let model = MockProvider::new(|req| script::finish(&format!("results seen: {}", script::tool_results(req).len())));
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    assert_eq!(kernel::get_process(&store, &pid).unwrap().state, "done");
    assert_eq!(kinds(&store, &pid, "proc.recovered").len(), 1);
    assert_eq!(std::fs::read_to_string(e.ws.join("counter.txt")).unwrap(), "x\n", "action with a receipt must not re-run");
    assert_eq!(answer(&store, &pid), "results seen: 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn r6b_action_with_unknown_outcome_is_reported_not_repeated() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let pid = kernel::submit(&store, spec("append once", &e.ws)).unwrap();
    // Reconstruct the log of a crash between "intent recorded" and "receipt recorded".
    let call = acos::llm::tool_call("call_x", "shell", json!({"cmd": "echo y >> c2.txt"}));
    let ctx = |m: &ChatMessage| NewEvent::new(Some(&pid), "ctx.message", json!({"message": m}));
    store
        .commit(vec![
            kernel::state_event(&pid, "running", None),
            ctx(&ChatMessage::system("sys")),
            ctx(&ChatMessage::user(format!("[task evt_x] Objective: append once\n\nYour process id: {pid}"))),
            ctx(&ChatMessage::assistant(None, vec![call])),
            NewEvent::new(Some(&pid), "exec.intent", json!({"call_id": "call_x", "tool": "shell"})),
            NewEvent::new(Some(&pid), "exec.decision", json!({"call_id": "call_x", "allowed": true})),
        ])
        .unwrap();
    let model = MockProvider::new(|req| script::finish(script::tool_results(req).last().unwrap()));
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    assert!(answer(&store, &pid).starts_with("[outcome unknown]"));
    assert!(!e.ws.join("c2.txt").exists(), "unknown-outcome action must not be blindly repeated");
}

// ---------------------------------------------------------------- 7. concurrent processes

#[tokio::test(flavor = "multi_thread")]
async fn r7_two_processes_run_concurrently_with_independent_budgets_and_models() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let model = MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("shell", json!({"cmd": "echo working"})),
        _ => script::finish("ok"),
    })
    .with_delay(Duration::from_millis(400));
    let mut a = spec("task A", &e.ws);
    a.model = "provider/model-a".into();
    let mut b = spec("task B", &e.ws);
    b.model = "provider/model-b".into();
    b.budget.llm_calls = 7;
    let pa = kernel::submit(&store, a).unwrap();
    let pb = kernel::submit(&store, b).unwrap();
    let t = Instant::now();
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    // Each process needs 2 x 400ms of "inference"; sequential would be >= 1600ms.
    assert!(t.elapsed() < Duration::from_millis(1400), "took {:?}", t.elapsed());
    for (pid, model, max) in [(&pa, "provider/model-a", 40), (&pb, "provider/model-b", 7)] {
        let p = kernel::get_process(&store, pid).unwrap();
        assert_eq!(p.state, "done");
        assert_eq!(p.usage.llm_calls, 2);
        assert_eq!(p.budget.llm_calls, max);
        let req = &store.events(Some(pid), Some("llm.request")).unwrap()[0];
        assert_eq!(req.payload["model"], model);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn r7b_parent_spawns_attenuated_child_and_receives_its_answer() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let model = MockProvider::new(|req| {
        let obj = script::objective(req);
        let results = script::tool_results(req);
        if obj.contains("Objective: child") {
            return match results.len() {
                0 => script::call("memory_write", json!({"ops": [{"doc": "topics/x.md", "text": "t", "derived": true, "links": ["p_nope"]}]})),
                1 => script::call("shell", json!({"cmd": "echo hello from child"})),
                _ => script::finish(&format!("child saw: {}", results[0])),
            };
        }
        match results.last() {
            None => script::call("spawn", json!({"objective": "child: greet", "tools": ["shell"], "llm_calls": 5})),
            Some(r) if r.contains("spawned") => script::call("recv", json!({})),
            Some(r) => script::finish(r),
        }
    });
    let parent = kernel::submit(&store, spec("coordinate a child", &e.ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();

    let ans = answer(&store, &parent);
    assert!(ans.contains("message from proc_"), "{ans}");
    assert!(ans.contains("[child proc_"), "{ans}");
    // The child only held `shell`: its memory_write was denied by the gateway.
    assert!(ans.contains("[denied] capability 'memory_write'"), "{ans}");
    let child = kernel::list_processes(&store, None).unwrap().into_iter().find(|p| p.parent_id.is_some()).unwrap();
    assert_eq!(child.caps, vec![CapSpec::new("shell", "workspace")]);
    assert_eq!(child.budget.llm_calls, 5);
    // The parent waited for the message rather than busy-looping.
    assert!(store
        .events(Some(&parent), Some("proc.state"))
        .unwrap()
        .iter()
        .any(|e| e.payload["state"] == "waiting"));
}

#[test]
fn attenuation_never_grants_new_capabilities() {
    let parent = vec![CapSpec::new("shell", "workspace"), CapSpec::new("send", "*")];
    assert!(kernel::attenuate(&parent, Some(&["net".to_string()])).is_err());
    assert_eq!(kernel::attenuate(&parent, Some(&["send".to_string()])).unwrap(), vec![CapSpec::new("send", "*")]);
}

// ---------------------------------------------------------------- budgets and sandbox

#[tokio::test(flavor = "multi_thread")]
async fn budget_exhaustion_suspends_and_resume_continues() {
    let e = env();
    let store = Store::open(&e.home).unwrap();
    let mut s = spec("loop", &e.ws);
    s.budget.llm_calls = 1;
    let pid = kernel::submit(&store, s).unwrap();
    let model = Arc::new(MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("shell", json!({"cmd": "true"})),
        _ => script::finish("finished after resume"),
    }));
    Runtime::new(store.clone(), model.clone()).run_until_idle().await.unwrap();
    let p = kernel::get_process(&store, &pid).unwrap();
    assert_eq!((p.state.as_str(), p.state_detail.as_deref()), ("suspended", Some("budget:llm_calls")));
    kernel::resume(&store, &pid, 2).unwrap();
    Runtime::new(store.clone(), model.clone()).run_until_idle().await.unwrap();
    assert_eq!(answer(&store, &pid), "finished after resume");
    assert_eq!(model.count(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn sandbox_hides_files_outside_workspace_and_clears_env() {
    if acos::gateway::sandbox_mode() != acos::gateway::Sandbox::Bwrap {
        eprintln!("skipping: bwrap not available");
        return;
    }
    let e = env();
    let secret = e.ws.parent().unwrap().join("secret.txt");
    std::fs::write(&secret, "s3cret").unwrap();
    std::env::set_var("ACOS_TEST_SECRET", "leaked");
    let cmd = format!("cat {} ; echo env=[$ACOS_TEST_SECRET]", secret.display());
    let r = acos::gateway::run_shell(&e.ws, &cmd, 10).await;
    assert!(!r.output.contains("s3cret"), "{}", r.output);
    assert!(r.output.contains("env=[]"), "{}", r.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn file_tools_are_confined_to_workspace_and_reusable_across_workspaces() {
    let e1 = env();
    let e2 = env();
    std::fs::write(e1.ws.join("app.py"), "x = 1\n").unwrap();
    std::fs::write(e2.ws.join("app.py"), "x = 1\n").unwrap();
    // Unrelated extra file in e2 should NOT invalidate file-level guard on app.py.
    std::fs::write(e2.ws.join("unrelated.txt"), "noise").unwrap();
    let store = Store::open(&e1.home).unwrap();

    let model = Arc::new(MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("read_file", json!({"path": "app.py"})),
        1 => script::call("edit_file", json!({"path": "app.py", "old_str": "x = 1", "new_str": "x = 2"})),
        _ => script::finish("updated app.py"),
    }));
    let rt = Runtime::new(store.clone(), model.clone());

    // Run 1 in workspace 1: model runs 3 calls.
    kernel::submit(&store, spec("bump x to 2", &e1.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 3);
    assert_eq!(std::fs::read_to_string(e1.ws.join("app.py")).unwrap(), "x = 2\n");

    // Run 2 in workspace 2 (different path, extra unrelated file, same app.py):
    // file-level guards hold -> 0 LLM calls, file edited identically.
    let p2 = kernel::submit(&store, spec("bump x to 2", &e2.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 3, "cross-workspace file-guarded EDG should skip all LLM calls");
    assert_eq!(std::fs::read_to_string(e2.ws.join("app.py")).unwrap(), "x = 2\n");
    assert_eq!(answer(&store, &p2), "updated app.py");

    // Path traversal is rejected.
    let (code, msg) = acos::gateway::run_read_file(&e1.ws, "../secret.txt", None, None);
    assert_ne!(code, 0);
    assert!(msg.contains("escapes workspace"), "{msg}");
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_file_guard_reuses_across_workspaces_with_unrelated_files() {
    let e1 = env();
    let e2 = env();
    std::fs::write(e1.ws.join("calc.py"), "def f(): return 42\n").unwrap();
    std::fs::write(e1.ws.join("repo1.conf"), "a=1\n").unwrap();
    std::fs::write(e2.ws.join("calc.py"), "def f(): return 42\n").unwrap();
    std::fs::write(e2.ws.join("repo2.conf"), "b=2\n").unwrap();
    let store = Store::open(&e1.home).unwrap();

    let model = Arc::new(MockProvider::new(|req| match script::tool_results(req).len() {
        0 => script::call("shell", json!({"cmd": "python3 -c 'from calc import f; print(f())'"})),
        _ => script::finish("42"),
    }));
    let rt = Runtime::new(store.clone(), model.clone());

    kernel::submit(&store, spec("check calc", &e1.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 2);

    // Workspace 2 has different unrelated file repo2.conf, but identical calc.py -> 0 LLM calls.
    let p2 = kernel::submit(&store, spec("check calc", &e2.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 2, "file-scoped shell guard should reuse across workspaces");
    assert_eq!(answer(&store, &p2), "42");

    // Modifying calc.py invalidates the file-scoped shell guard.
    std::fs::write(e2.ws.join("calc.py"), "def f(): return 99\n").unwrap();
    kernel::submit(&store, spec("check calc", &e2.ws)).unwrap();
    rt.run_until_idle().await.unwrap();
    assert_eq!(model.count(), 4, "modifying guarded file must trigger model");
}

#[tokio::test(flavor = "multi_thread")]
async fn on_demand_tools_recoverable_compaction_and_default_routing() {
    let e = env();
    let store = Store::open(&e.home).unwrap();

    // 1. Default policy routes simple tasks to Haiku, hard tasks to Opus, general tasks to Sonnet.
    let def = acos::policy::Policy::default();
    assert!(def.model_for("Fix a typo in README").contains("haiku"));
    assert!(def.model_for("Implement an arithmetic parser").contains("opus"));
    assert!(def.model_for("Add a button to the form").contains("sonnet"));

    // 2. On-demand tool loading: a plain coding task with empty memory gets only 4 tools
    // (read_file, edit_file, shell, finish) — no unused memory/IPC schemas.
    let p_plain = kernel::submit(&store, spec("fix bug in app.py", &e.ws)).unwrap();
    let info_plain = kernel::get_process(&store, &p_plain).unwrap();
    let names_plain: Vec<String> = acos::gateway::tool_definitions(&info_plain, Default::default())
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names_plain, vec!["read_file", "edit_file", "shell", "finish"]);

    // When memory exists, memory_search is exposed; when pruned, read_receipt is exposed.
    let names_ctx: Vec<String> = acos::gateway::tool_definitions(
        &info_plain,
        acos::gateway::ToolContext { has_memory: true, has_pruned: true },
    )
    .iter()
    .map(|t| t["function"]["name"].as_str().unwrap().to_string())
    .collect();
    assert!(names_ctx.contains(&"memory_search".to_string()));
    assert!(names_ctx.contains(&"read_receipt".to_string()));

    // 3. Prefix-cache-safe compaction: below threshold keeps verbatim; above threshold bookmarks
    // older large receipts with read_receipt hint, and read_receipt recovers the output.
    let big = format!("[receipt evt_123] exit=0\n{}", "x".repeat(2000));
    let msgs = vec![
        ChatMessage::tool("c0", big.clone()),
        ChatMessage::tool("c1", "ok1"),
        ChatMessage::tool("c2", "ok2"),
        ChatMessage::tool("c3", "ok3"),
        ChatMessage::tool("c4", "ok4"),
    ];
    let (unchanged, pruned_low) = acos::runtime::compact_for_llm(&msgs, 10_000);
    assert!(!pruned_low);
    assert_eq!(unchanged[0].content.as_deref(), Some(big.as_str()));
    let (compacted, pruned_high) = acos::runtime::compact_for_llm(&msgs, 100);
    assert!(pruned_high);
    assert!(compacted[0].content.as_deref().unwrap().contains("read_receipt(event_id=\"evt_123\")"));

    // End-to-end read_receipt recovery from the event log.
    let model = Arc::new(MockProvider::new(|req| {
        let rs = script::tool_results(req);
        match rs.len() {
            0 => script::call("shell", json!({"cmd": "echo sentinel_value_99"})),
            1 => {
                let evt = rs[0].split("[receipt ").nth(1).unwrap().split(']').next().unwrap();
                script::call("read_receipt", json!({"event_id": evt}))
            }
            _ => script::finish(rs[1]),
        }
    }));
    let pr = kernel::submit(&store, spec("run and recover receipt", &e.ws)).unwrap();
    Runtime::new(store.clone(), model).run_until_idle().await.unwrap();
    assert!(answer(&store, &pr).contains("sentinel_value_99"));
}
