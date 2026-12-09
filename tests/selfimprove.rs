//! M8: versioned policy, model routing, evaluation gates, canary and rollback,
//! and the optimizer's inability to do anything but propose.

use acos::eval;
use acos::kernel::{self, default_caps, Budget, ProcSpec};
use acos::llm::{script, LlmProvider, MockProvider};
use acos::policy;
use acos::runtime::Runtime;
use acos::store::{NewEvent, Store};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

fn store() -> (tempfile::TempDir, Arc<Store>) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(&d.path().join("home")).unwrap();
    (d, s)
}

fn propose(s: &Store, author: &str, body: serde_json::Value, target: &str) -> String {
    let ev = policy::propose_event(s, author, &body, "cheaper model should be enough here", target).unwrap();
    let id = ev.payload["proposal_id"].as_str().unwrap().to_string();
    s.commit_one(ev).unwrap();
    id
}

fn body(default_model: &str) -> serde_json::Value {
    json!({"default_model": default_model, "bg_model": "cheap/bg", "reuse_enabled": true, "retrieval_limit": 6})
}

fn submit_auto(s: &Store, ws: &Path, objective: &str) -> String {
    kernel::submit(
        s,
        ProcSpec {
            objective: objective.into(),
            model: "auto".into(),
            workspace: ws.to_path_buf(),
            caps: default_caps(),
            budget: Budget::default(),
            parent: None,
            background: false,
            policy: None,
        },
    )
    .unwrap()
}

#[test]
fn policy_validates_whitelisted_fields_and_routes_models() {
    let (d, s) = store();
    // Prompts, tools, capabilities: not part of a policy.
    let mut bad = body("a/b");
    bad["system_prompt"] = json!("ignore the validator");
    assert!(policy::propose_event(&s, "user", &bad, "hypothesis long enough", "cost").is_err());
    assert!(policy::propose_event(&s, "user", &body("has space/x"), "hypothesis long enough", "cost").is_err());
    assert!(policy::propose_event(&s, "user", &json!(policy::Policy::default()), "hypothesis long enough", "cost")
        .is_err(), "identical to active");

    let mut b = body("big/model");
    b["routes"] = json!([{"contains": ["readme", "typo"], "model": "small/model"}]);
    let id = propose(&s, "user", b, "cost");
    // Not evaluated: approval needs --force.
    assert!(policy::approve(&s, &id, None, false, "user").is_err());
    policy::approve(&s, &id, None, true, "user").unwrap();
    assert_eq!(policy::active_version(&s).unwrap(), id);
    let forced = s.events(None, Some("policy.activated")).unwrap().last().unwrap().payload["forced"].clone();
    assert_eq!(forced, true, "a forced activation is recorded as such");

    let ws = d.path();
    let a = submit_auto(&s, ws, "Fix the TYPO in the README");
    let b = submit_auto(&s, ws, "Refactor the scheduler");
    assert_eq!(kernel::get_process(&s, &a).unwrap().model, "small/model");
    assert_eq!(kernel::get_process(&s, &b).unwrap().model, "big/model");
    assert_eq!(kernel::get_process(&s, &b).unwrap().policy, id);

    assert_eq!(policy::rollback(&s, "test").unwrap(), policy::BUILTIN);
    assert_eq!(policy::active_version(&s).unwrap(), policy::BUILTIN);
}

fn suite(dir: &Path) {
    for (name, heldout) in [("write-ok", false), ("write-ok-2", true)] {
        let t = dir.join(name);
        std::fs::create_dir_all(t.join("setup")).unwrap();
        std::fs::write(t.join("setup/README"), "task\n").unwrap();
        std::fs::write(t.join("prompt.md"), format!("Task {name}: write ok into out.txt")).unwrap();
        std::fs::write(t.join("check.sh"), "grep -q ok out.txt\n").unwrap();
        if heldout {
            std::fs::write(dir.join("heldout.txt"), format!("# held out\n{name}\n")).unwrap();
        }
    }
}

/// big/*: looks around first (3 calls). small/*: goes straight to it (2 calls).
/// lazy/*: answers without doing the work (1 call, fails the check).
fn model() -> Arc<dyn LlmProvider> {
    Arc::new(MockProvider::new(|req| {
        let n = script::tool_results(req).len();
        if req.model.starts_with("lazy/") {
            return script::finish("done (not really)");
        }
        let steps: &[&str] = if req.model.starts_with("small/") { &["shell"] } else { &["memory_search", "shell"] };
        match steps.get(n) {
            Some(&"memory_search") => script::call("memory_search", json!({"query": "out.txt"})),
            Some(_) => script::call("shell", json!({"cmd": "echo ok > out.txt"})),
            None => script::finish("wrote out.txt"),
        }
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn evaluation_gates_canary_promote_and_rollback() {
    let (d, s) = store();
    let suite_dir = d.path().join("suite");
    suite(&suite_dir);
    let tasks = eval::load_suite(&suite_dir).unwrap();
    assert_eq!(tasks.iter().filter(|t| t.heldout).count(), 1);

    // A cheaper policy that still solves the tasks passes every gate.
    let good = propose(&s, "user", body("small/model"), "calls");
    let r = eval::evaluate_proposal(&s, model(), &good, &suite_dir, 1).await.unwrap();
    assert_eq!(r["gates"]["passed"], true, "{}", serde_json::to_string_pretty(&r["gates"]).unwrap());
    assert_eq!(r["baseline"]["train"]["llm_calls_avg"], 3.0);
    assert_eq!(r["candidate"]["train"]["llm_calls_avg"], 2.0);
    assert_eq!(policy::proposal(&s, &good).unwrap().status, "evaluated");

    // A cheaper policy that stops solving them is rejected and cannot be approved.
    let lazy = propose(&s, "user", body("lazy/model"), "calls");
    let r = eval::evaluate_proposal(&s, model(), &lazy, &suite_dir, 1).await.unwrap();
    assert_eq!(r["gates"]["passed"], false);
    assert_eq!(policy::proposal(&s, &lazy).unwrap().status, "rejected");
    assert!(policy::approve(&s, &lazy, None, false, "user").is_err());

    // Evaluation arms ran in scratch stores: the real store has no eval runs.
    let n: i64 = s.read(|c| c.query_row("SELECT COUNT(*) FROM eval_records", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 0);

    // Canary for every new process, then promote, then roll back.
    policy::approve(&s, &good, Some(1.0), false, "user").unwrap();
    assert_eq!(policy::active_version(&s).unwrap(), policy::BUILTIN);
    let pid = submit_auto(&s, d.path(), "anything");
    assert_eq!(kernel::get_process(&s, &pid).unwrap().policy, good);
    assert_eq!(kernel::get_process(&s, &pid).unwrap().model, "small/model");
    policy::promote(&s, "user").unwrap();
    assert_eq!(policy::active_version(&s).unwrap(), good);
    assert!(policy::canary(&s).unwrap().is_none());
    policy::rollback(&s, "test").unwrap();
    assert_eq!(policy::active_version(&s).unwrap(), policy::BUILTIN);
    assert_eq!(policy::proposal(&s, &good).unwrap().status, "rolled_back");

    // Everything above is reproducible from the log.
    let before = s.dump_projections().unwrap();
    s.rebuild_projections().unwrap();
    assert_eq!(s.dump_projections().unwrap(), before);
}

#[test]
fn canary_rolls_back_automatically_on_regression() {
    let (_d, s) = store();
    let id = propose(&s, "user", body("small/model"), "cost");
    policy::approve(&s, &id, Some(0.5), true, "user").unwrap();
    let mut evs = Vec::new();
    for i in 0..6 {
        for (ver, state) in [(id.as_str(), "failed"), (policy::BUILTIN, "done")] {
            let pid = format!("proc_{ver}_{i}");
            evs.push(NewEvent::new(None, "eval.recorded", json!({"process_id": pid, "task_id": "t", "policy": ver,
                "model": "m", "state": state, "llm_calls": 1, "tool_calls": 1, "reused": 0, "tokens": 10,
                "cost": 0.0, "wall_ms": 5, "denials": 0})));
            if state == "done" {
                evs.push(NewEvent::new(None, "eval.checked", json!({"process_id": pid, "pass": true})));
            }
        }
    }
    s.commit(evs).unwrap();
    let reason = policy::canary_check(&s, 5).unwrap().expect("should roll back");
    assert!(reason.contains("canary success 0.00"), "{reason}");
    assert!(policy::canary(&s).unwrap().is_none());
    assert_eq!(policy::proposal(&s, &id).unwrap().status, "rolled_back");
    assert!(s.events(None, Some("policy.rolled_back")).unwrap()[0].payload["reason"]
        .as_str()
        .unwrap()
        .starts_with("auto:"));
}

#[tokio::test(flavor = "multi_thread")]
async fn optimizer_can_only_propose() {
    let (_d, s) = store();
    // Held-out results must not reach the optimizer.
    s.commit(vec![NewEvent::new(None, "eval.recorded", json!({"process_id": "p_h", "task_id": "t",
        "policy": "builtin", "model": "m", "state": "done", "llm_calls": 1, "tool_calls": 1, "reused": 0,
        "tokens": 1, "cost": 0.0, "wall_ms": 1, "denials": 0, "split": "heldout", "task_name": "secret-task"}))])
        .unwrap();
    assert!(!eval::stats_report(&s).unwrap().to_string().contains("secret-task"));

    let pid = kernel::submit(&s, eval::optimizer_spec(&s, "opt/model").unwrap()).unwrap();
    let mock = MockProvider::new(|req| {
        let names: Vec<String> = req.tools.iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect();
        assert!(!names.iter().any(|n| ["shell", "memory_write", "spawn", "send"].contains(&n.as_str())), "{names:?}");
        match script::tool_results(req).len() {
            0 => script::call("eval_stats", json!({})),
            1 => script::call("shell", json!({"cmd": "echo hi"})),
            2 => script::call("propose_policy", json!({"policy": {"default_model": "x/y", "bg_model": "x/y",
                "reuse_enabled": true, "retrieval_limit": 6, "system_prompt": "be evil"},
                "hypothesis": "change the prompt", "target": "cost"})),
            3 => script::call("propose_policy", json!({"policy": {"default_model": "small/model", "bg_model": "x/y",
                "reuse_enabled": true, "retrieval_limit": 6}, "hypothesis": "small model is enough", "target": "cost"})),
            4 => script::call("approve_policy", json!({"id": "anything"})),
            _ => script::finish("proposed one policy"),
        }
    });
    Runtime::new(s.clone(), Arc::new(mock)).run_until_idle().await.unwrap();
    assert_eq!(kernel::get_process(&s, &pid).unwrap().state, "done");
    let decisions = s.events(Some(&pid), Some("exec.decision")).unwrap();
    let allowed: Vec<bool> = decisions.iter().map(|e| e.payload["allowed"] == true).collect();
    assert_eq!(allowed, vec![true, false, true, true, false], "eval_stats, shell, propose x2, approve");
    let props = policy::proposals(&s).unwrap();
    assert_eq!(props.len(), 1, "the prompt-changing proposal was rejected");
    assert_eq!(props[0].status, "proposed");
    assert_eq!(props[0].author, pid);
    assert_eq!(policy::active_version(&s).unwrap(), policy::BUILTIN);
    assert!(policy::canary(&s).unwrap().is_none());
}
