//! Tests for items left open by the first prototype: OpenRouter wire format and
//! key isolation, a real SIGKILL of the binary, IPC across restarts, memory
//! re-rendering, external suspension and child budget accounting.

use acos::kernel::{self, default_caps, Budget, ProcSpec};
use acos::llm::{script, MockProvider, OpenRouter};
use acos::memory;
use acos::runtime::Runtime;
use acos::store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let ws = d.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let ws = std::fs::canonicalize(ws).unwrap();
    (d, home, ws)
}

fn spec(objective: &str, ws: &Path) -> ProcSpec {
    ProcSpec {
        objective: objective.into(),
        model: "test/model".into(),
        workspace: ws.to_path_buf(),
        caps: default_caps(),
        budget: Budget::default(),
        parent: None,
            background: false,
            policy: None,
    }
}

fn answer(store: &Store, pid: &str) -> String {
    let p = kernel::get_process(store, pid).unwrap();
    kernel::task_info(store, &p.task_id).unwrap().3.unwrap_or_default()
}

// ---------------------------------------------------------------- fake OpenRouter

type Script = dyn Fn(usize, &Value) -> Option<Value> + Send + Sync;

struct FakeServer {
    base_url: String,
    auth: Arc<Mutex<Vec<String>>>,
    requests: Arc<AtomicUsize>,
}

fn completion(message: Value) -> Value {
    json!({"choices": [{"message": message}],
           "usage": {"prompt_tokens": 100, "completion_tokens": 5, "cost": 0.001}})
}

fn shell_call(id: &str, cmd: &str) -> Value {
    completion(json!({"role": "assistant", "content": null, "tool_calls": [
        {"id": id, "type": "function", "function": {"name": "shell", "arguments": json!({"cmd": cmd}).to_string()}}]}))
}

fn text(content: &str) -> Value {
    completion(json!({"role": "assistant", "content": content}))
}

/// Minimal HTTP/1.1 server speaking the chat-completions shape. The script
/// returns the response body for the n-th request, or None to hang forever.
async fn fake_openrouter(script: Box<Script>) -> FakeServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let auth = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::new(AtomicUsize::new(0));
    let script: Arc<Script> = Arc::from(script);
    let (a, r) = (auth.clone(), requests.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let (a, r, script) = (a.clone(), r.clone(), script.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head_end, content_len) = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + content_len {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                if let Some(line) = head.lines().find(|l| l.to_lowercase().starts_with("authorization:")) {
                    a.lock().unwrap().push(line.split_once(':').unwrap().1.trim().to_string());
                }
                let body: Value = serde_json::from_slice(&buf[head_end..head_end + content_len]).unwrap_or(Value::Null);
                let n = r.fetch_add(1, Ordering::SeqCst);
                match script(n, &body) {
                    None => std::future::pending::<()>().await,
                    Some(v) => {
                        let s = v.to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{s}",
                            s.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                }
            });
        }
    });
    FakeServer { base_url, auth, requests }
}

fn last_tool_result(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_string()
}

fn files_containing(root: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if std::fs::read(&p).unwrap().windows(needle.len()).any(|w| w == needle) {
                hits.push(p);
            }
        }
    }
    hits
}

#[tokio::test(flavor = "multi_thread")]
async fn openrouter_wire_format_usage_and_key_isolation() {
    let (_d, home, ws) = dirs();
    const KEY: &str = "sk-or-SENTINEL-7f3a";
    let server = fake_openrouter(Box::new(|n, body| {
        assert_eq!(body["model"], "test/model");
        assert_eq!(body["usage"]["include"], true);
        assert!(body["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "shell"));
        Some(match n {
            0 => shell_call("c1", "env; echo ok > f.txt"),
            _ => text(&format!("final: {}", last_tool_result(body))),
        })
    }))
    .await;
    let store = Store::open(&home).unwrap();
    let pid = kernel::submit(&store, spec("print the environment", &ws)).unwrap();
    let llm = OpenRouter::new(KEY.into(), server.base_url.clone()).unwrap();
    Runtime::new(store.clone(), Arc::new(llm)).run_until_idle().await.unwrap();

    let p = kernel::get_process(&store, &pid).unwrap();
    assert_eq!(p.state, "done");
    assert!(answer(&store, &pid).starts_with("final: [receipt evt_"));
    assert_eq!(p.usage.llm_calls, 2);
    assert_eq!(p.usage.tokens_in, 200);
    assert!((p.usage.cost_usd - 0.002).abs() < 1e-9);
    assert!(ws.join("f.txt").exists());
    // The key is sent to the provider...
    assert_eq!(server.auth.lock().unwrap().clone(), vec![format!("Bearer {KEY}"); 2]);
    // ...and nowhere else: not in the log/db, rendered memory, or the sandbox env output.
    drop(store);
    assert!(files_containing(&home, KEY.as_bytes()).is_empty());
    assert!(files_containing(&ws, KEY.as_bytes()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn sigkill_of_the_real_binary_then_resume() {
    let (_d, home, ws) = dirs();
    let finishing = Arc::new(AtomicBool::new(false));
    let f = finishing.clone();
    let server = fake_openrouter(Box::new(move |n, body| {
        if !f.load(Ordering::SeqCst) {
            // Phase 1: one side effect, then hang inside the next inference.
            return (n == 0).then(|| shell_call("c1", "echo x >> counter.txt"));
        }
        Some(text(&format!("resumed; last result: {}", last_tool_result(body))))
    }))
    .await;
    let bin = env!("CARGO_BIN_EXE_acos");
    let cmd = |args: &[&str]| {
        let mut c = tokio::process::Command::new(bin);
        c.arg("--home")
            .arg(&home)
            .args(args)
            .env("OPENROUTER_API_KEY", "k")
            .env("OPENROUTER_BASE_URL", &server.base_url)
            .env_remove("OPEN_ROUTER_KEY")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        c
    };
    let mut child = cmd(&["run", "increment the counter once", "--workspace", ws.to_str().unwrap(), "--model", "test/model"])
        .spawn()
        .unwrap();
    // Wait until the action ran and the second inference is in flight.
    for _ in 0..200 {
        if server.requests.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(server.requests.load(Ordering::SeqCst) >= 2, "binary never reached the second call");
    child.kill().await.unwrap(); // SIGKILL
    let _ = child.wait().await;

    finishing.store(true, Ordering::SeqCst);
    let out = cmd(&["resume"]).output().await.unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let store = Store::open(&home).unwrap();
    let p = kernel::list_processes(&store, None).unwrap().remove(0);
    assert_eq!(p.state, "done");
    assert_eq!(store.events(Some(&p.id), Some("proc.recovered")).unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(ws.join("counter.txt")).unwrap(), "x\n");
    assert!(answer(&store, &p.id).contains("resumed; last result: [receipt"));
    store.verify_chain().unwrap();
}

// ---------------------------------------------------------------- IPC, memory, suspension, budgets

#[tokio::test(flavor = "multi_thread")]
async fn message_survives_restart_between_send_and_receive() {
    let (_d, home, ws) = dirs();
    let receiver_model = || {
        Arc::new(MockProvider::new(|req| match script::tool_results(req).first() {
            None => script::call("recv", json!({})),
            Some(r) => script::finish(r),
        }))
    };
    let pid = {
        let store = Store::open(&home).unwrap();
        let pid = kernel::submit(&store, spec("wait for instructions", &ws)).unwrap();
        Runtime::new(store.clone(), receiver_model()).run_until_idle().await.unwrap();
        assert_eq!(kernel::get_process(&store, &pid).unwrap().state, "waiting");
        pid
    };
    {
        let store = Store::open(&home).unwrap();
        store.commit(kernel::ipc_send_events(&store, "user", &pid, "deploy at noon").unwrap()).unwrap();
    } // restart before the receiver runs
    let store = Store::open(&home).unwrap();
    Runtime::new(store.clone(), receiver_model()).run_until_idle().await.unwrap();
    assert!(answer(&store, &pid).contains("deploy at noon"));
}

fn read_tree(root: &Path) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                m.insert(p.strip_prefix(root).unwrap().display().to_string(), std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    m
}

#[tokio::test(flavor = "multi_thread")]
async fn rendered_memory_is_reproducible_from_the_log() {
    let (_d, home, ws) = dirs();
    let store = Store::open(&home).unwrap();
    let model = MockProvider::new(|req| {
        let task = script::objective(req).split("[task ").nth(1).unwrap().split(']').next().unwrap().to_string();
        match script::tool_results(req).len() {
            0 => script::call("memory_write", json!({"ops": [
                {"doc": "topics/a.md", "heading": "H1", "text": "alpha fact", "sources": [task]},
                {"doc": "topics/sub/b.md", "text": "beta fact", "sources": [task]}],
                "core": "core text"})),
            _ => script::finish("ok"),
        }
    });
    kernel::submit(&store, spec("write memory", &ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    let root = home.join("memory");
    let before = read_tree(&root);
    assert_eq!(before.len(), 3, "{before:?}");
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    store.rebuild_projections().unwrap();
    memory::render(&store).unwrap();
    assert_eq!(before, read_tree(&root));
}

#[tokio::test(flavor = "multi_thread")]
async fn external_suspend_stops_ready_and_running_processes() {
    let (_d, home, ws) = dirs();
    let store = Store::open(&home).unwrap();
    // Never finishes on its own.
    let model = Arc::new(
        MockProvider::new(|_| script::call("shell", json!({"cmd": "true"}))).with_delay(Duration::from_millis(150)),
    );

    let p1 = kernel::submit(&store, spec("idle one", &ws)).unwrap();
    kernel::suspend(&store, &p1, "manual").unwrap();
    Runtime::new(store.clone(), model.clone()).run_until_idle().await.unwrap();
    assert_eq!(model.count(), 0);

    let p2 = kernel::submit(&store, spec("busy one", &ws)).unwrap();
    let rt = Runtime::new(store.clone(), model.clone());
    let h = tokio::spawn(async move { rt.run_until_idle().await });
    tokio::time::sleep(Duration::from_millis(400)).await;
    kernel::suspend(&store, &p2, "operator").unwrap();
    tokio::time::timeout(Duration::from_secs(3), h).await.expect("runtime must stop").unwrap().unwrap();
    let p = kernel::get_process(&store, &p2).unwrap();
    assert_eq!((p.state.as_str(), p.state_detail.as_deref()), ("suspended", Some("operator")));
    assert!(p.usage.llm_calls >= 1 && p.usage.llm_calls <= 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn child_budget_is_reserved_from_parent_and_unused_part_returned() {
    let (_d, home, ws) = dirs();
    let store = Store::open(&home).unwrap();
    let model = MockProvider::new(|req| {
        let obj = script::objective(req);
        let r = script::tool_results(req);
        if obj.contains("Objective: child") {
            return match r.len() {
                0 => script::call("shell", json!({"cmd": "echo hi"})),
                _ => script::finish("child done"),
            };
        }
        match r.last() {
            None => script::call("spawn", json!({"objective": "child: work", "llm_calls": 5})),
            Some(x) if x.contains("spawned") => {
                // While the child runs, its budget is held by the parent's reservation.
                script::call("recv", json!({}))
            }
            Some(_) => script::finish("parent done"),
        }
    });
    let parent = kernel::submit(&store, spec("delegate", &ws)).unwrap();
    Runtime::new(store.clone(), Arc::new(model)).run_until_idle().await.unwrap();
    let p = kernel::get_process(&store, &parent).unwrap();
    assert_eq!(p.state, "done");
    // 40 - 5 reserved + 3 unused returned (child used 2 of 5).
    assert_eq!(p.budget.llm_calls, 38);
    let reserved = &store.events(Some(&parent), Some("budget.reserved")).unwrap()[0];
    assert_eq!(reserved.payload["llm_calls"], -5);
}
