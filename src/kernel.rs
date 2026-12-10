//! Cognitive kernel: processes, lifecycle, capabilities, budgets, mailboxes.
//! Application-level OS abstractions; the host OS still does hard isolation.

use crate::store::{NewEvent, Store};
use crate::util::{new_id, task_fingerprint};
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapSpec {
    pub tool: String,
    /// Tool-specific scope: "workspace" for shell, a path prefix for memory_write, "*" otherwise.
    pub scope: String,
}

impl CapSpec {
    pub fn new(tool: &str, scope: &str) -> Self {
        CapSpec { tool: tool.into(), scope: scope.into() }
    }
}

pub fn default_caps() -> Vec<CapSpec> {
    vec![
        CapSpec::new("shell", "workspace"),
        CapSpec::new("read_file", "workspace"),
        CapSpec::new("edit_file", "workspace"),
        CapSpec::new("memory_search", "*"),
        CapSpec::new("memory_write", "topics/"),
        CapSpec::new("memory_write", "core"),
        CapSpec::new("memory_write", "graph"),
        CapSpec::new("spawn", "*"),
        CapSpec::new("send", "*"),
        CapSpec::new("recv", "*"),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Budget {
    pub llm_calls: u64,
    pub tool_calls: u64,
    pub tokens: u64,
    pub children: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Budget { llm_calls: 40, tool_calls: 120, tokens: 400_000, children: 4 }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub llm_calls: u64,
    pub tool_calls: u64,
    pub reused_calls: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    #[serde(default)]
    pub tokens_cached: u64,
    pub cost_usd: f64,
    pub children: u64,
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub id: String,
    pub task_id: String,
    pub parent_id: Option<String>,
    pub objective: String,
    pub model: String,
    pub workspace: PathBuf,
    pub caps: Vec<CapSpec>,
    pub budget: Budget,
    pub usage: Usage,
    pub state: String,
    pub state_detail: Option<String>,
    pub background: bool,
    pub policy: String,
}

impl ProcessInfo {
    pub fn has_tool(&self, tool: &str) -> bool {
        self.caps.iter().any(|c| c.tool == tool)
    }
    /// memory_write scope check: the doc path must start with a held prefix.
    pub fn may_write(&self, target: &str) -> bool {
        self.caps.iter().any(|c| c.tool == "memory_write" && (c.scope == "*" || target.starts_with(&c.scope)))
    }
    /// First budget dimension that is exhausted, if any.
    pub fn exhausted(&self, for_llm: bool) -> Option<&'static str> {
        if for_llm && self.usage.llm_calls >= self.budget.llm_calls {
            return Some("llm_calls");
        }
        if !for_llm && self.usage.tool_calls >= self.budget.tool_calls {
            return Some("tool_calls");
        }
        if self.usage.tokens_in + self.usage.tokens_out >= self.budget.tokens {
            return Some("tokens");
        }
        None
    }
}

pub struct ProcSpec {
    pub objective: String,
    pub model: String,
    pub workspace: PathBuf,
    pub caps: Vec<CapSpec>,
    pub budget: Budget,
    pub parent: Option<String>,
    /// Background (system) work: runs in its own slot and never delays user processes.
    pub background: bool,
    /// Policy version; None = choose (active, or canary for a sample of processes).
    pub policy: Option<String>,
}

/// Fill in the policy version and resolve `model == "auto"` through its routes.
pub fn resolve_policy(store: &Store, mut spec: ProcSpec) -> Result<ProcSpec> {
    let version = match spec.policy.take() {
        Some(v) => v,
        None => crate::policy::choose_version(store)?,
    };
    if spec.model == "auto" {
        spec.model = crate::policy::get(store, &version)?.model_for(&spec.objective).to_string();
    }
    spec.policy = Some(version);
    Ok(spec)
}

/// Events that create a task and its process and make it Ready.
pub fn spawn_events(spec: &ProcSpec) -> (String, String, Vec<NewEvent>) {
    let task_id = new_id("task");
    let pid = new_id("proc");
    let ws = spec.workspace.to_string_lossy().to_string();
    let evs = vec![
        NewEvent::new(
            spec.parent.as_deref(),
            "task.created",
            json!({"task_id": task_id, "goal": spec.objective,
                   "fingerprint": task_fingerprint(&spec.objective),
                   "workspace": ws, "requested_by": spec.parent.clone().unwrap_or("user".into())}),
        ),
        NewEvent::new(
            Some(&pid),
            "proc.created",
            json!({"process_id": pid, "task_id": task_id, "parent_id": spec.parent,
                   "objective": spec.objective, "model": spec.model, "workspace": ws, "background": spec.background, "policy": spec.policy.clone().unwrap_or_else(|| crate::policy::BUILTIN.into()),
                   "caps": spec.caps, "budget": spec.budget}),
        ),
        state_event(&pid, "ready", None),
    ];
    (task_id, pid, evs)
}

pub fn submit(store: &Store, spec: ProcSpec) -> Result<String> {
    let ws = std::fs::canonicalize(&spec.workspace)?;
    let spec = resolve_policy(store, ProcSpec { workspace: ws, ..spec })?;
    let (_, pid, evs) = spawn_events(&spec);
    store.commit(evs)?;
    Ok(pid)
}

pub fn state_event(pid: &str, state: &str, detail: Option<&str>) -> NewEvent {
    NewEvent::new(Some(pid), "proc.state", json!({"state": state, "detail": detail}))
}

const PROC_COLS: &str =
    "id, task_id, parent_id, objective, model, workspace, caps, budget, usage, state, state_detail, background, policy";

fn row_to_proc(r: &rusqlite::Row) -> rusqlite::Result<ProcessInfo> {
    let caps: String = r.get(6)?;
    let budget: String = r.get(7)?;
    let usage: String = r.get(8)?;
    let ws: String = r.get(5)?;
    Ok(ProcessInfo {
        id: r.get(0)?,
        task_id: r.get(1)?,
        parent_id: r.get(2)?,
        objective: r.get(3)?,
        model: r.get(4)?,
        workspace: PathBuf::from(ws),
        caps: serde_json::from_str(&caps).unwrap_or_default(),
        budget: serde_json::from_str(&budget).unwrap_or_default(),
        usage: serde_json::from_str(&usage).unwrap_or_default(),
        state: r.get(9)?,
        state_detail: r.get(10)?,
        background: r.get(11)?,
        policy: r.get(12)?,
    })
}

pub fn get_process(store: &Store, id: &str) -> Result<ProcessInfo> {
    store
        .read(|c| {
            c.query_row(&format!("SELECT {PROC_COLS} FROM processes WHERE id=?1"), [id], row_to_proc)
                .optional()
        })?
        .ok_or_else(|| anyhow!("no such process {id}"))
}

pub fn list_processes(store: &Store, state: Option<&str>) -> Result<Vec<ProcessInfo>> {
    store.read(|c| {
        let mut st = c.prepare(&format!(
            "SELECT {PROC_COLS} FROM processes WHERE (?1 IS NULL OR state=?1) ORDER BY created_at, id"
        ))?;
        let rows = st.query_map(params![state], row_to_proc)?;
        rows.collect()
    })
}

pub fn task_info(store: &Store, task_id: &str) -> Result<(String, String, String, Option<String>)> {
    store.read(|c| {
        c.query_row(
            "SELECT goal, fingerprint, status, result FROM tasks WHERE id=?1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    })
}

/// After a crash, nothing is really running: Running -> Ready.
pub fn recover(store: &Store) -> Result<Vec<String>> {
    let running = list_processes(store, Some("running"))?;
    let mut evs = Vec::new();
    for p in &running {
        evs.push(NewEvent::new(Some(&p.id), "proc.recovered", json!({"from": "running"})));
        evs.push(state_event(&p.id, "ready", Some("recovered after interruption")));
    }
    if !evs.is_empty() {
        store.commit(evs)?;
    }
    Ok(running.into_iter().map(|p| p.id).collect())
}

/// Resume a suspended (or waiting) process, optionally extending its budget.
pub fn resume(store: &Store, pid: &str, extra_llm_calls: u64) -> Result<()> {
    let p = get_process(store, pid)?;
    if !matches!(p.state.as_str(), "suspended" | "waiting" | "ready") {
        bail!("process {pid} is {} and cannot be resumed", p.state);
    }
    let mut evs = Vec::new();
    if extra_llm_calls > 0 {
        evs.push(NewEvent::new(Some(pid), "budget.extended", json!({"llm_calls": extra_llm_calls})));
    }
    evs.push(state_event(pid, "ready", Some("resumed")));
    store.commit(evs)?;
    Ok(())
}

/// A non-persisted identity for kernel-side maintenance that must still go
/// through the memory validator (dedupe, undo checks).
pub fn system_identity(store_home: &std::path::Path) -> ProcessInfo {
    ProcessInfo {
        id: "system".into(),
        task_id: String::new(),
        parent_id: None,
        objective: "maintenance".into(),
        model: "system".into(),
        workspace: store_home.to_path_buf(),
        caps: vec![CapSpec::new("memory_write", "*"), CapSpec::new("memory_search", "*")],
        budget: Budget::default(),
        usage: Usage::default(),
        state: "running".into(),
        state_detail: None,
        background: true,
        policy: crate::policy::BUILTIN.into(),
    }
}

/// Suspend a process. A running process notices at its next step boundary.
pub fn suspend(store: &Store, pid: &str, reason: &str) -> Result<()> {
    let p = get_process(store, pid)?;
    if !matches!(p.state.as_str(), "ready" | "running" | "waiting" | "created") {
        bail!("process {pid} is {} and cannot be suspended", p.state);
    }
    store.commit(vec![state_event(pid, "suspended", Some(reason))])?;
    Ok(())
}

/// Capability attenuation: a child may only receive capabilities its parent holds.
pub fn attenuate(parent: &[CapSpec], requested_tools: Option<&[String]>) -> Result<Vec<CapSpec>> {
    match requested_tools {
        None => Ok(parent.to_vec()),
        Some(tools) => {
            let mut out = Vec::new();
            for t in tools {
                let held: Vec<_> = parent.iter().filter(|c| &c.tool == t).cloned().collect();
                if held.is_empty() {
                    bail!("capability '{t}' is not held by the parent and cannot be granted");
                }
                out.extend(held);
            }
            Ok(out)
        }
    }
}

pub fn ipc_send_events(store: &Store, from: &str, to: &str, body: &str) -> Result<Vec<NewEvent>> {
    let target = get_process(store, to)?;
    let msg_id = new_id("msg");
    let mut evs = vec![NewEvent::new(
        Some(from),
        "ipc.sent",
        json!({"msg_id": msg_id, "from": from, "to": to, "body": body}),
    )];
    if target.state == "waiting" {
        evs.push(state_event(to, "ready", Some("message arrived")));
    }
    Ok(evs)
}

/// Oldest undelivered message for a process.
pub fn peek_message(store: &Store, pid: &str) -> Result<Option<(String, String, String)>> {
    store.read(|c| {
        c.query_row(
            "SELECT msg_id, sender, body FROM mailbox WHERE recipient=?1 AND delivered=0 ORDER BY seq LIMIT 1",
            [pid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
    })
}

pub fn value_to_tools(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
}
