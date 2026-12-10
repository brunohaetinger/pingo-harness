//! Cognitive runtime: the scheduler and the per-process model-directed loop.
//!
//! The loop is deliberately minimal (Freehand-style): the model sees a short
//! description of the runtime, its tools, its memory and a budget meter, and
//! decides everything else. The runtime records every step as events, enforces
//! capabilities and budgets, and offers guarded reuse of resolved decisions.

use crate::edg;
use crate::gateway::{self, clip};
use crate::kernel::{self, state_event, ProcSpec, ProcessInfo};
use crate::llm::{tool_call, ChatMessage, LlmProvider, LlmRequest, ToolCall};
use crate::memory::{self, WriteRequest};
use crate::store::{NewEvent, Store};
use crate::util::{file_state, new_id, shell_state};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinSet;

const OUTPUT_CLIP: usize = 12_000;
const BACKGROUND_SLOTS: usize = 1;

pub const SYSTEM_PROMPT: &str = "You are a cognitive process inside ACOS, a persistent runtime for autonomous agents. \
You decide your own workflow; all actions are logged and survive restarts. \
Use read_file and edit_file for workspace files, and shell (sandboxed: workspace RW, rest RO, no network) to run commands/tests. \
Tool results carry [receipt evt_...] ids and your objective carries [task evt_...]; cite those ids in memory_write sources when saving durable findings. \
A [meter] line shows remaining budget. Call finish when done.";

enum Flow {
    Continue(ChatMessage),
    Finish(String),
    Wait,
}

struct ExecOutcome {
    exit_code: i32,
    output: String,
    output_hash: String,
    pre_state: String,
    post_state: String,
    sandbox: &'static str,
    duration_ms: u64,
    extra: Vec<NewEvent>,
    render_memory: bool,
}

impl ExecOutcome {
    fn simple(exit_code: i32, output: String) -> Self {
        ExecOutcome {
            exit_code,
            output_hash: crate::util::hash_hex(output.as_bytes()),
            output,
            pre_state: String::new(),
            post_state: String::new(),
            sandbox: "n/a",
            duration_ms: 0,
            extra: vec![],
            render_memory: false,
        }
    }
}

pub struct Runtime {
    pub store: Arc<Store>,
    pub llm: Arc<dyn LlmProvider>,
    pub max_concurrency: usize,
    pub verbose: bool,
    notify: Notify,
}

impl Runtime {
    pub fn new(store: Arc<Store>, llm: Arc<dyn LlmProvider>) -> Arc<Self> {
        Arc::new(Runtime { store, llm, max_concurrency: 4, verbose: false, notify: Notify::new() })
    }

    pub fn with(store: Arc<Store>, llm: Arc<dyn LlmProvider>, max_concurrency: usize, verbose: bool) -> Arc<Self> {
        Arc::new(Runtime { store, llm, max_concurrency, verbose, notify: Notify::new() })
    }

    fn log(&self, pid: &str, msg: impl AsRef<str>) {
        if self.verbose {
            let short = &pid[pid.len().saturating_sub(6)..];
            eprintln!("[{short}] {}", msg.as_ref());
        }
    }

    /// Scheduler: run every Ready process (up to `max_concurrency` at once)
    /// until nothing is runnable. Waiting/suspended processes stay persisted.
    pub async fn run_until_idle(self: &Arc<Self>) -> Result<()> {
        for pid in kernel::recover(&self.store)? {
            self.log(&pid, "recovered after interruption");
        }
        let mut set: JoinSet<Result<()>> = JoinSet::new();
        // task id -> (process id, is background)
        let mut running: HashMap<tokio::task::Id, (String, bool)> = HashMap::new();
        loop {
            let busy: HashSet<String> = running.values().map(|(p, _)| p.clone()).collect();
            let mut user_running = running.values().filter(|(_, bg)| !bg).count();
            let mut bg_running = running.len() - user_running;
            for p in kernel::list_processes(&self.store, Some("ready"))? {
                if busy.contains(&p.id) {
                    continue;
                }
                // User processes get `max_concurrency` slots; background work gets
                // its own single slot, so it can never delay a user process.
                if p.background {
                    if bg_running >= BACKGROUND_SLOTS {
                        continue;
                    }
                    bg_running += 1;
                } else {
                    if user_running >= self.max_concurrency {
                        continue;
                    }
                    user_running += 1;
                }
                let rt = self.clone();
                let pid = p.id.clone();
                let h = set.spawn(async move { rt.run_process(&pid).await });
                running.insert(h.id(), (p.id, p.background));
            }
            if set.is_empty() {
                return Ok(());
            }
            tokio::select! {
                res = set.join_next_with_id() => {
                    let (tid, outcome) = match res {
                        Some(Ok((tid, r))) => (tid, r),
                        Some(Err(je)) => (je.id(), Err(anyhow!("process task panicked: {je}"))),
                        None => continue,
                    };
                    if let Some((pid, _)) = running.remove(&tid) {
                        if let Err(e) = outcome {
                            self.log(&pid, format!("failed: {e:#}"));
                            self.store.commit(vec![
                                NewEvent::new(Some(&pid), "proc.error", json!({"error": format!("{e:#}")})),
                                state_event(&pid, "failed", Some(&format!("{e:#}"))),
                            ])?;
                            self.record_eval(&pid)?;
                        }
                    }
                }
                _ = self.notify.notified() => {}
            }
        }
    }

    /// Long-running daemon mode: keep scheduling as work appears.
    pub async fn serve(self: &Arc<Self>, poll: std::time::Duration) -> Result<()> {
        loop {
            self.run_until_idle().await?;
            tokio::time::sleep(poll).await;
        }
    }

    pub fn transcript(&self, pid: &str) -> Result<Vec<ChatMessage>> {
        Ok(self
            .store
            .events(Some(pid), Some("ctx.message"))?
            .into_iter()
            .filter_map(|e| serde_json::from_value(e.payload["message"].clone()).ok())
            .collect())
    }

    fn ctx(pid: &str, m: &ChatMessage) -> NewEvent {
        NewEvent::new(Some(pid), "ctx.message", json!({"message": m}))
    }

    async fn run_process(self: &Arc<Self>, pid: &str) -> Result<()> {
        let p = kernel::get_process(&self.store, pid)?;
        if p.state != "ready" {
            return Ok(());
        }
        self.store.commit_one(state_event(pid, "running", None))?;
        let mut transcript = self.transcript(pid)?;
        if transcript.is_empty() {
            transcript = self.initial_context(&p)?;
            let evs = transcript.iter().map(|m| Self::ctx(pid, m)).collect();
            self.store.commit(evs)?;
        }

        // Tool calls decided before an interruption but never answered.
        match self.handle_pending(pid, &mut transcript).await? {
            Some(Flow::Finish(a)) => return self.finalize(pid, &a),
            Some(Flow::Wait) => return self.wait(pid),
            _ => {}
        }

        // Guarded reuse of previously resolved decisions, before any inference.
        if transcript.len() == 2
            && crate::policy::get(&self.store, &p.policy)?.reuse_enabled
            && self.try_reuse(pid, &mut transcript).await?
        {
            return Ok(());
        }

        let mut turn = 0u32;
        loop {
            turn += 1;
            let p = kernel::get_process(&self.store, pid)?;
            if p.state != "running" {
                // Suspended (or otherwise changed) from outside: stop at this step boundary.
                self.log(pid, format!("stopping: state changed to {}", p.state));
                return Ok(());
            }
            if let Some(dim) = p.exhausted(true) {
                self.log(pid, format!("suspended: budget {dim} exhausted"));
                self.store.commit(vec![
                    NewEvent::new(Some(pid), "budget.exhausted", json!({"dimension": dim})),
                    state_event(pid, "suspended", Some(&format!("budget:{dim}"))),
                ])?;
                return Ok(());
            }
            let (mut messages, has_pruned) = compact_for_llm(&transcript, COMPACT_THRESHOLD_CHARS);
            messages.push(ChatMessage::user(meter(&p, turn)));
            self.store.commit_one(NewEvent::new(
                Some(pid),
                "llm.request",
                json!({"model": p.model, "provider": self.llm.name(), "messages": messages.len()}),
            ))?;
            let has_memory = memory::mem_rev(&self.store).unwrap_or(0) > 0;
            let tools = gateway::tool_definitions(&p, gateway::ToolContext { has_memory, has_pruned });
            let req = LlmRequest { model: p.model.clone(), messages, tools };
            let resp = match self.llm.complete(req).await {
                Ok(r) => r,
                Err(e) => {
                    self.log(pid, format!("LLM error, suspending: {e:#}"));
                    self.store.commit(vec![
                        NewEvent::new(Some(pid), "llm.error", json!({"error": format!("{e:#}")})),
                        state_event(pid, "suspended", Some("llm_error")),
                    ])?;
                    return Ok(());
                }
            };
            let msg = resp.message;
            self.store.commit(vec![
                NewEvent::new(Some(pid), "llm.response", json!({"usage": resp.usage, "tool_calls": msg.calls().len()})),
                Self::ctx(pid, &msg),
                NewEvent::new(
                    Some(pid),
                    "budget.charged",
                    json!({"llm_calls": 1, "tokens_in": resp.usage.prompt_tokens,
                           "tokens_out": resp.usage.completion_tokens, "tokens_cached": resp.usage.cached_tokens,
                           "cost_usd": resp.usage.cost_usd}),
                ),
            ])?;
            transcript.push(msg.clone());
            if msg.calls().is_empty() {
                return self.finalize(pid, msg.content.as_deref().unwrap_or(""));
            }
            for call in msg.calls() {
                match self.dispatch(pid, call).await? {
                    Flow::Continue(m) => transcript.push(m),
                    Flow::Finish(a) => return self.finalize(pid, &a),
                    Flow::Wait => return self.wait(pid),
                }
            }
        }
    }

    fn initial_context(&self, p: &ProcessInfo) -> Result<Vec<ChatMessage>> {
        let anchor = self
            .store
            .events(Some(&p.id), Some("proc.created"))?
            .first()
            .map(|e| e.id.clone())
            .unwrap_or_default();
        let core = memory::core(&self.store)?;
        let recent = memory::recent(&self.store, 5)?;
        let limit = crate::policy::get(&self.store, &p.policy)?.retrieval_limit as usize;
        let related = crate::graph::retrieve(&self.store, &p.objective, None, limit)?;
        let mut u = format!("[task {anchor}] Objective: {}\n\nProcess: {}", p.objective, p.id);
        if let Some(parent) = &p.parent_id {
            u.push_str(&format!(" (child of {parent}; final answer is sent to it)"));
        }
        u.push_str(&format!("\nWorkspace: {}", p.workspace.display()));
        if !core.is_empty() {
            u.push_str(&format!("\n\n## Core memory\n{core}"));
        }
        if !recent.is_empty() {
            u.push_str(&format!("\n\n## Recent memory\n{}", memory::format_paragraphs(&recent)));
        }
        if !related.hits.is_empty() {
            u.push_str(&format!("\n\n## Memory related to the objective\n{}", related.render()));
        }
        Ok(vec![ChatMessage::system(SYSTEM_PROMPT), ChatMessage::user(u)])
    }

    /// Answer tool calls left pending by an interruption. A call whose intent was
    /// recorded but whose receipt was not has an unknown outcome: the model is
    /// told so instead of the runtime blindly repeating a side effect.
    async fn handle_pending(&self, pid: &str, transcript: &mut Vec<ChatMessage>) -> Result<Option<Flow>> {
        let Some(i) = transcript.iter().rposition(|m| m.role == "assistant") else { return Ok(None) };
        let answered: HashSet<String> =
            transcript[i + 1..].iter().filter_map(|m| m.tool_call_id.clone()).collect();
        let pending: Vec<ToolCall> =
            transcript[i].calls().iter().filter(|c| !answered.contains(&c.id)).cloned().collect();
        if pending.is_empty() {
            return Ok(None);
        }
        let intents: HashSet<String> = self
            .store
            .events(Some(pid), Some("exec.intent"))?
            .iter()
            .filter_map(|e| e.payload["call_id"].as_str().map(str::to_string))
            .collect();
        for call in pending {
            let idempotent = matches!(call.function.name.as_str(), "memory_search" | "read_file");
            if intents.contains(&call.id) && !idempotent {
                let m = ChatMessage::tool(
                    &call.id,
                    "[outcome unknown] The runtime was interrupted while this action was executing. \
                     Its effects may or may not have happened: inspect the state before repeating it.",
                );
                self.store.commit(vec![
                    NewEvent::new(Some(pid), "exec.unknown_outcome", json!({"call_id": call.id})),
                    Self::ctx(pid, &m),
                ])?;
                transcript.push(m);
                continue;
            }
            match self.dispatch(pid, &call).await? {
                Flow::Continue(m) => transcript.push(m),
                other => return Ok(Some(other)),
            }
        }
        Ok(None)
    }

    /// Replay the active EDG for this task family while guards hold.
    /// Returns true if the process was finished by reuse (certified final answer).
    async fn try_reuse(&self, pid: &str, transcript: &mut Vec<ChatMessage>) -> Result<bool> {
        let p = kernel::get_process(&self.store, pid)?;
        if !self.store.events(Some(pid), Some("exec.reuse_attempt"))?.is_empty() {
            return Ok(false);
        }
        let (_, family, _, _) = kernel::task_info(&self.store, &p.task_id)?;
        let nodes = edg::active_nodes(&self.store, &family)?;
        if nodes.is_empty() {
            return Ok(false);
        }
        let n_nodes = nodes.len();
        self.store.commit_one(NewEvent::new(
            Some(pid),
            "exec.reuse_attempt",
            json!({"family": family, "nodes": nodes.len()}),
        ))?;
        let mut last_post_state = String::new();
        for node in nodes {
            let p = kernel::get_process(&self.store, pid)?;
            let current = self.pre_state(&p, &node.tool, &node.args).await?;
            let reject = if !p.has_tool(&node.tool) {
                Some("capability")
            } else if p.exhausted(false).is_some() {
                Some("budget")
            } else if current != node.guards.pre_state {
                Some("guard:pre_state")
            } else {
                None
            };
            if let Some(reason) = reject {
                self.log(pid, format!("reuse stopped at step {}: {reason}", node.step));
                self.store.commit_one(NewEvent::new(
                    Some(pid),
                    "exec.reuse_rejected",
                    json!({"edg_node": node.id, "reason": reason}),
                ))?;
                return Ok(false);
            }
            let call = tool_call(&new_id("reuse"), &node.tool, node.args.clone());
            self.store.commit(vec![
                NewEvent::new(
                    Some(pid),
                    "exec.intent",
                    json!({"call_id": call.id, "tool": node.tool, "args": node.args, "origin": "reuse", "edg_node": node.id}),
                ),
                NewEvent::new(Some(pid), "exec.decision", json!({"call_id": call.id, "allowed": true, "by": "guards"})),
            ])?;
            let out = self.execute(&p, &node.tool, &node.args).await?;
            let matches = out.exit_code == node.expected.exit_code && out.output_hash == node.expected.output_hash;
            let receipt = self.receipt_event(pid, &call, &node.args, &out, "reuse");
            let note = if matches { format!("[reused {}]", node.id) } else { "[deviation from recorded outcome]".into() };
            let assistant = ChatMessage::assistant(
                Some("(runtime) Re-applying a previously resolved decision whose guards still hold.".into()),
                vec![call.clone()],
            );
            let result = ChatMessage::tool(&call.id, tool_text(&receipt.id, &out, Some(&note)));
            let mut evs = vec![
                NewEvent::new(
                    Some(pid),
                    "exec.finished",
                    json!({"call_id": call.id, "exit_code": out.exit_code, "duration_ms": out.duration_ms}),
                ),
                receipt.clone(),
            ];
            if matches {
                evs.push(NewEvent::new(
                    Some(pid),
                    "exec.reused",
                    json!({"edg_node": node.id, "certificate": {
                        "id": new_id("cert"), "receipt_event": receipt.id, "skipped_llm_calls": 1,
                        "guards_checked": node.guards, "expected": node.expected}}),
                ));
            } else {
                evs.push(NewEvent::new(
                    Some(pid),
                    "exec.reuse_deviation",
                    json!({"edg_node": node.id, "expected": node.expected,
                           "actual": {"exit_code": out.exit_code, "output_hash": out.output_hash}}),
                ));
            }
            evs.push(Self::ctx(pid, &assistant));
            evs.push(Self::ctx(pid, &result));
            evs.push(NewEvent::new(
                Some(pid),
                "budget.charged",
                json!({"tool_calls": 1, "reused_calls": if matches { 1 } else { 0 }}),
            ));
            evs.extend(out.extra);
            self.store.commit(evs)?;
            transcript.push(assistant);
            transcript.push(result);
            if !matches {
                self.log(pid, format!("reuse deviation at step {}; returning control to the model", node.step));
                return Ok(false);
            }
            last_post_state = out.post_state;
            self.log(pid, format!("reused step {} ({}) without inference", node.step, node.tool));
        }
        // Every recorded action was reproduced with identical outputs. If the
        // source run did nothing else and the workspace ends in the same state,
        // the final model request would be the same one: substitute its answer.
        let Some(fin) = edg::active_final(&self.store, &family)? else { return Ok(false) };
        let post = last_post_state;
        if fin["after_nodes"].as_u64() != Some(n_nodes as u64) || fin["post_state"].as_str() != Some(post.as_str()) {
            self.store.commit_one(NewEvent::new(
                Some(pid),
                "exec.reuse_rejected",
                json!({"edg_node": "final", "reason": "guard:post_state"}),
            ))?;
            return Ok(false);
        }
        let answer = fin["answer"].as_str().unwrap_or("").to_string();
        self.store.commit_one(NewEvent::new(
            Some(pid),
            "exec.reused",
            json!({"edg_node": "final", "certificate": {
                "id": new_id("cert"), "kind": "final_answer", "skipped_llm_calls": 1,
                "guards_checked": {"post_state": post, "after_nodes": n_nodes},
                "answer_hash": crate::util::hash_hex(answer.as_bytes())}}),
        ))?;
        self.log(pid, "final answer substituted from a certified identical run");
        self.finalize(pid, &answer)?;
        Ok(true)
    }

    async fn pre_state(&self, p: &ProcessInfo, tool: &str, args: &Value) -> Result<String> {
        Ok(match tool {
            "shell" => {
                let ws = p.workspace.clone();
                let cmd = args["cmd"].as_str().unwrap_or("").to_string();
                let reads = extract_reads(args);
                tokio::task::spawn_blocking(move || shell_state(&ws, &cmd, &reads)).await.unwrap_or_default()
            }
            "read_file" | "edit_file" => {
                let raw = args["path"].as_str().unwrap_or("");
                match gateway::resolve_workspace_path(&p.workspace, raw) {
                    Ok(path) => file_state(&path),
                    Err(_) => "file:invalid".into(),
                }
            }
            "memory_search" => format!("mem:{}", memory::mem_rev(&self.store)?),
            _ => String::new(),
        })
    }

    fn receipt_event(&self, pid: &str, call: &ToolCall, args: &Value, out: &ExecOutcome, origin: &str) -> NewEvent {
        NewEvent::new(
            Some(pid),
            "exec.receipt",
            json!({"call_id": call.id, "tool": call.function.name, "args": args, "origin": origin,
                   "exit_code": out.exit_code, "output_hash": out.output_hash,
                   "output_preview": clip(&out.output, 2000),
                   "pre_state": out.pre_state, "post_state": out.post_state,
                   "sandbox": out.sandbox, "duration_ms": out.duration_ms, "verified": true}),
        )
    }

    /// The gateway: every model-requested action passes through here.
    async fn dispatch(&self, pid: &str, call: &ToolCall) -> Result<Flow> {
        let p = kernel::get_process(&self.store, pid)?;
        let name = call.function.name.as_str();
        let args: Value = serde_json::from_str(&call.function.arguments).unwrap_or(json!({}));
        self.log(pid, format!("{name} {}", clip(&args.to_string(), 160)));
        match name {
            "finish" => return Ok(Flow::Finish(args["answer"].as_str().unwrap_or("").to_string())),
            "recv" if p.has_tool("recv") && kernel::peek_message(&self.store, pid)?.is_none() => {
                return Ok(Flow::Wait)
            }
            _ => {}
        }
        let intent = NewEvent::new(
            Some(pid),
            "exec.intent",
            json!({"call_id": call.id, "tool": name, "args": args, "origin": "model"}),
        );
        let known = [
            "shell", "read_file", "edit_file", "read_receipt", "memory_search", "memory_write",
            "spawn", "send", "recv", "eval_stats", "propose_policy",
        ]
        .contains(&name);
        let denial = if !known {
            Some(format!("unknown tool '{name}'"))
        } else if name != "read_receipt" && !p.has_tool(name) {
            Some(format!("capability '{name}' is not held by this process"))
        } else { p.exhausted(false).map(|dim| format!("budget exhausted: {dim}")) };
        if let Some(reason) = denial {
            let m = ChatMessage::tool(&call.id, format!("[denied] {reason}"));
            self.store.commit(vec![
                intent,
                NewEvent::new(Some(pid), "exec.decision", json!({"call_id": call.id, "allowed": false, "reason": reason})),
                Self::ctx(pid, &m),
            ])?;
            return Ok(Flow::Continue(m));
        }
        self.store.commit(vec![
            intent,
            NewEvent::new(Some(pid), "exec.decision", json!({"call_id": call.id, "allowed": true, "by": "capability"})),
        ])?;
        let out = self.execute(&p, name, &args).await?;
        let receipt = self.receipt_event(pid, call, &args, &out, "model");
        let m = ChatMessage::tool(&call.id, tool_text(&receipt.id, &out, None));
        let render = out.render_memory;
        let mut evs = vec![
            NewEvent::new(
                Some(pid),
                "exec.finished",
                json!({"call_id": call.id, "exit_code": out.exit_code, "duration_ms": out.duration_ms}),
            ),
            receipt,
            Self::ctx(pid, &m),
            NewEvent::new(Some(pid), "budget.charged", json!({"tool_calls": 1})),
        ];
        evs.extend(out.extra);
        self.store.commit(evs)?;
        if render {
            memory::render(&self.store)?;
        }
        if matches!(name, "spawn" | "send") {
            self.notify.notify_one();
        }
        Ok(Flow::Continue(m))
    }

    async fn execute(&self, p: &ProcessInfo, name: &str, args: &Value) -> Result<ExecOutcome> {
        let pid = p.id.as_str();
        Ok(match name {
            "shell" => {
                let ws = p.workspace.clone();
                let cmd = args["cmd"].as_str().unwrap_or("").to_string();
                let reads = extract_reads(args);
                let pre = {
                    let (ws, cmd, reads) = (ws.clone(), cmd.clone(), reads.clone());
                    tokio::task::spawn_blocking(move || shell_state(&ws, &cmd, &reads)).await.unwrap_or_default()
                };
                let r = gateway::run_shell(&p.workspace, &cmd, args["timeout_s"].as_u64().unwrap_or(60)).await;
                let post = tokio::task::spawn_blocking(move || shell_state(&ws, &cmd, &reads))
                    .await
                    .unwrap_or_default();
                ExecOutcome {
                    exit_code: r.exit_code,
                    output: r.output,
                    output_hash: r.output_hash,
                    pre_state: pre,
                    post_state: post,
                    sandbox: r.sandbox,
                    duration_ms: r.duration_ms,
                    extra: vec![],
                    render_memory: false,
                }
            }
            "read_file" => {
                let raw = args["path"].as_str().unwrap_or("");
                let pre = match gateway::resolve_workspace_path(&p.workspace, raw) {
                    Ok(path) => file_state(&path),
                    Err(_) => "file:invalid".into(),
                };
                let start = args["start_line"].as_u64().map(|v| v as usize);
                let end = args["end_line"].as_u64().map(|v| v as usize);
                let (code, output) = gateway::run_read_file(&p.workspace, raw, start, end);
                let mut o = ExecOutcome::simple(code, output);
                o.pre_state = pre.clone();
                o.post_state = pre;
                o
            }
            "edit_file" => {
                let raw = args["path"].as_str().unwrap_or("");
                let pre = match gateway::resolve_workspace_path(&p.workspace, raw) {
                    Ok(path) => file_state(&path),
                    Err(_) => "file:invalid".into(),
                };
                let old_str = args["old_str"].as_str();
                let new_str = args["new_str"].as_str().unwrap_or("");
                let (code, output) = gateway::run_edit_file(&p.workspace, raw, old_str, new_str);
                let post = match gateway::resolve_workspace_path(&p.workspace, raw) {
                    Ok(path) => file_state(&path),
                    Err(_) => "file:invalid".into(),
                };
                let mut o = ExecOutcome::simple(code, output);
                o.pre_state = pre;
                o.post_state = post;
                o
            }
            "read_receipt" => {
                let evt_id = args["event_id"].as_str().unwrap_or("").trim();
                match self.store.events(Some(pid), Some("exec.receipt"))?.into_iter().find(|e| e.id == evt_id) {
                    Some(ev) => {
                        let tool = ev.payload["tool"].as_str().unwrap_or("");
                        let code = ev.payload["exit_code"].as_i64().unwrap_or(0);
                        let preview = ev.payload["output_preview"].as_str().unwrap_or("");
                        ExecOutcome::simple(0, format!("[recovered {evt_id} ({tool}) exit={code}]\n{preview}"))
                    }
                    None => ExecOutcome::simple(1, format!("receipt '{evt_id}' not found for this process")),
                }
            }
            "memory_search" => {
                let pre = format!("mem:{}", memory::mem_rev(&self.store)?);
                let mode = args["mode"].as_str().and_then(crate::graph::Mode::parse);
                let r = crate::graph::retrieve(
                    &self.store,
                    args["query"].as_str().unwrap_or(""),
                    mode,
                    args["limit"].as_u64().unwrap_or(8).min(25) as usize,
                )?;
                let mut o = ExecOutcome::simple(0, r.render());
                o.pre_state = pre.clone();
                o.post_state = pre;
                o
            }
            "memory_write" => {
                let req: WriteRequest = match serde_json::from_value(args.clone()) {
                    Ok(r) => r,
                    Err(e) => return Ok(ExecOutcome::simple(2, format!("rejected: malformed arguments: {e}"))),
                };
                match memory::validate(&self.store, p, &req) {
                    Err(errs) => ExecOutcome::simple(1, format!("rejected (nothing applied):\n- {}", errs.join("\n- "))),
                    Ok(ops) => {
                        let summary: Vec<String> = ops
                            .iter()
                            .map(|o| match o["op"].as_str() {
                                Some("upsert") => format!(
                                    "upsert {} v{} in {}",
                                    o["paragraph"]["id"].as_str().unwrap_or(""),
                                    o["paragraph"]["version"],
                                    o["paragraph"]["doc_path"].as_str().unwrap_or("")
                                ),
                                Some("delete") => format!("delete {}", o["id"].as_str().unwrap_or("")),
                                Some("relate") => format!(
                                    "relation {} {} {} -> {}",
                                    o["edge"]["id"].as_str().unwrap_or(""),
                                    o["edge"]["kind"].as_str().unwrap_or(""),
                                    o["edge"]["src"].as_str().unwrap_or(""),
                                    o["edge"]["dst"].as_str().unwrap_or("")
                                ),
                                Some("unrelate") => format!("removed relation {}", o["id"].as_str().unwrap_or("")),
                                _ => "core updated".into(),
                            })
                            .collect();
                        let mut o = ExecOutcome::simple(0, format!("committed:\n- {}", summary.join("\n- ")));
                        let origin = if p.background { format!("background:{pid}") } else { format!("process:{pid}") };
                        o.extra.push(memory::commit_event(Some(pid), ops, &origin));
                        o.render_memory = true;
                        o
                    }
                }
            }
            "spawn" => {
                if p.usage.children >= p.budget.children {
                    return Ok(ExecOutcome::simple(1, "rejected: child budget exhausted".into()));
                }
                let tools = kernel::value_to_tools(&args["tools"]);
                let caps = match kernel::attenuate(&p.caps, tools.as_deref()) {
                    Ok(c) => c,
                    Err(e) => return Ok(ExecOutcome::simple(1, format!("rejected: {e}"))),
                };
                // The child's budget is carved out of the parent's remaining budget
                // (at most half of it) and the unused part is returned when it finishes.
                let remaining = p.budget.llm_calls.saturating_sub(p.usage.llm_calls);
                if remaining < 2 {
                    return Ok(ExecOutcome::simple(1, "rejected: not enough llm_calls budget left to delegate".into()));
                }
                let llm_calls = args["llm_calls"].as_u64().unwrap_or(10).clamp(1, remaining / 2);
                let tokens_left = p.budget.tokens.saturating_sub(p.usage.tokens_in + p.usage.tokens_out);
                let budget = kernel::Budget {
                    llm_calls,
                    tool_calls: (p.budget.tool_calls.saturating_sub(p.usage.tool_calls) / 2).max(1),
                    tokens: (tokens_left / 2).max(1),
                    children: p.budget.children.saturating_sub(p.usage.children + 1),
                };
                let spec = ProcSpec {
                    objective: args["objective"].as_str().unwrap_or("").to_string(),
                    model: args["model"].as_str().map(str::to_string).unwrap_or_else(|| p.model.clone()),
                    workspace: p.workspace.clone(),
                    caps,
                    budget,
                    parent: Some(pid.to_string()),
                    background: p.background,
                    policy: Some(p.policy.clone()),
                };
                let (_, child, mut evs) = kernel::spawn_events(&spec);
                evs.push(NewEvent::new(Some(pid), "budget.charged", json!({"children": 1})));
                evs.push(NewEvent::new(
                    Some(pid),
                    "budget.reserved",
                    json!({"llm_calls": -(budget_i(spec.budget.llm_calls)), "tool_calls": -(budget_i(spec.budget.tool_calls)),
                           "tokens": -(budget_i(spec.budget.tokens)), "for_child": child}),
                ));
                let mut o = ExecOutcome::simple(0, format!("spawned {child} (model {}, llm_calls {llm_calls})", spec.model));
                o.extra = evs;
                o
            }
            "send" => {
                let to = args["to"].as_str().unwrap_or("");
                match kernel::ipc_send_events(&self.store, pid, to, args["body"].as_str().unwrap_or("")) {
                    Ok(evs) => {
                        let mut o = ExecOutcome::simple(0, format!("sent to {to}"));
                        o.extra = evs;
                        o
                    }
                    Err(e) => ExecOutcome::simple(1, format!("rejected: {e}")),
                }
            }
            "recv" => match kernel::peek_message(&self.store, pid)? {
                Some((msg_id, from, body)) => {
                    let mut o = ExecOutcome::simple(0, format!("message from {from}:\n{body}"));
                    o.extra.push(NewEvent::new(Some(pid), "ipc.delivered", json!({"msg_id": msg_id})));
                    o
                }
                None => ExecOutcome::simple(1, "no message".into()),
            },
            "eval_stats" => ExecOutcome::simple(0, crate::eval::stats_report(&self.store)?.to_string()),
            "propose_policy" => {
                let hypothesis = args["hypothesis"].as_str().unwrap_or("");
                let target = args["target"].as_str().unwrap_or("");
                match crate::policy::propose_event(&self.store, pid, &args["policy"], hypothesis, target) {
                    Ok(ev) => {
                        let id = ev.payload["proposal_id"].as_str().unwrap_or("").to_string();
                        let mut o = ExecOutcome::simple(
                            0,
                            format!("proposal {id} recorded. It will be evaluated against the active policy; only the user can activate it."),
                        );
                        o.extra.push(ev);
                        o
                    }
                    Err(e) => ExecOutcome::simple(1, format!("rejected: {e:#}")),
                }
            }
            other => ExecOutcome::simple(127, format!("unknown tool {other}")),
        })
    }

    /// One evaluation record per terminal process; feeds the optimizer and the
    /// canary watchdog.
    fn record_eval(&self, pid: &str) -> Result<()> {
        let p = kernel::get_process(&self.store, pid)?;
        let created = self.store.events(Some(pid), Some("proc.created"))?.first().map(|e| e.ts).unwrap_or(0);
        let denials = self
            .store
            .events(Some(pid), Some("exec.decision"))?
            .iter()
            .filter(|e| e.payload["allowed"] == false)
            .count();
        let u = &p.usage;
        self.store.commit_one(NewEvent::new(
            Some(pid),
            "eval.recorded",
            json!({"process_id": pid, "task_id": p.task_id, "policy": p.policy, "model": p.model,
                   "state": p.state, "llm_calls": u.llm_calls, "tool_calls": u.tool_calls,
                   "reused": u.reused_calls, "tokens": u.tokens_in + u.tokens_out, "cost": u.cost_usd,
                   "wall_ms": crate::util::now_ms() - created, "denials": denials}),
        ))?;
        if let Some(reason) = crate::policy::canary_check(&self.store, 5)? {
            eprintln!("acos: canary rolled back automatically ({reason})");
        }
        Ok(())
    }

    fn wait(&self, pid: &str) -> Result<()> {
        self.store.commit_one(state_event(pid, "waiting", Some("recv")))?;
        // Close the lost-wakeup window: a message may have arrived meanwhile.
        if kernel::peek_message(&self.store, pid)?.is_some() {
            self.store.commit_one(state_event(pid, "ready", Some("message arrived")))?;
            self.notify.notify_one();
        }
        self.log(pid, "waiting for a message");
        Ok(())
    }

    fn finalize(&self, pid: &str, answer: &str) -> Result<()> {
        let p = kernel::get_process(&self.store, pid)?;
        let mut evs = vec![
            NewEvent::new(
                Some(pid),
                "task.completed",
                json!({"task_id": p.task_id, "status": "done", "result": answer}),
            ),
            state_event(pid, "done", None),
        ];
        if let Some(parent) = &p.parent_id {
            let u = &p.usage;
            evs.push(NewEvent::new(
                Some(parent),
                "budget.returned",
                json!({"llm_calls": budget_i(p.budget.llm_calls.saturating_sub(u.llm_calls)),
                       "tool_calls": budget_i(p.budget.tool_calls.saturating_sub(u.tool_calls)),
                       "tokens": budget_i(p.budget.tokens.saturating_sub(u.tokens_in + u.tokens_out)),
                       "from_child": pid}),
            ));
            evs.extend(kernel::ipc_send_events(&self.store, pid, parent, &format!("[child {pid} finished]\n{answer}"))?);
        }
        self.store.commit(evs)?;
        let (_, family, _, _) = kernel::task_info(&self.store, &p.task_id)?;
        if let Some(ev) = edg::mine(&self.store, pid, &family)? {
            self.store.commit_one(ev)?;
        }
        self.record_eval(pid)?;
        self.log(pid, "done");
        self.notify.notify_one();
        Ok(())
    }
}

fn budget_i(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn tool_text(receipt_id: &str, out: &ExecOutcome, note: Option<&str>) -> String {
    format!(
        "[receipt {receipt_id}]{} exit={}\n{}",
        note.map(|n| format!(" {n}")).unwrap_or_default(),
        out.exit_code,
        clip(&out.output, OUTPUT_CLIP)
    )
}

fn meter(p: &ProcessInfo, turn: u32) -> String {
    let u = &p.usage;
    format!(
        "[meter] turn {turn} | llm calls {}/{} | tool calls {}/{} (reused {}) | tokens {}/{} | cost ${:.4}",
        u.llm_calls,
        p.budget.llm_calls,
        u.tool_calls,
        p.budget.tool_calls,
        u.reused_calls,
        u.tokens_in + u.tokens_out,
        p.budget.tokens,
        u.cost_usd
    )
}

/// Prefix-cache-safe compaction threshold (~40k tokens). Below this threshold
/// the transcript is sent verbatim so provider prefix caches are never
/// invalidated mid-task (arXiv:2610.28577). Above it, older large tool results
/// are replaced with deterministic receipt bookmarks recoverable via
/// `read_receipt(event_id)` (arXiv:2612.12493).
const COMPACT_THRESHOLD_CHARS: usize = 160_000;

pub fn compact_for_llm(transcript: &[ChatMessage], threshold_chars: usize) -> (Vec<ChatMessage>, bool) {
    const KEEP_RECENT_TOOLS: usize = 4;
    const PRUNE_THRESHOLD: usize = 1200;
    let total_chars: usize = transcript.iter().map(|m| m.content.as_deref().map_or(0, str::len)).sum();
    if total_chars < threshold_chars {
        return (transcript.to_vec(), false);
    }
    let tool_indices: Vec<usize> = transcript
        .iter()
        .enumerate()
        .filter_map(|(i, m)| (m.role == "tool").then_some(i))
        .collect();
    let prune_before = if tool_indices.len() > KEEP_RECENT_TOOLS {
        tool_indices[tool_indices.len() - KEEP_RECENT_TOOLS]
    } else {
        0
    };
    let mut pruned_any = false;
    let out = transcript
        .iter()
        .enumerate()
        .map(|(i, m)| {
            if i < prune_before && m.role == "tool" {
                if let Some(c) = &m.content {
                    if c.len() > PRUNE_THRESHOLD {
                        pruned_any = true;
                        let first_line = c.lines().next().unwrap_or("");
                        let evt_hint = first_line
                            .strip_prefix("[receipt ")
                            .and_then(|s| s.split(']').next())
                            .map(|id| format!("; call read_receipt(event_id=\"{id}\") to recover"))
                            .unwrap_or_default();
                        let mut m2 = m.clone();
                        m2.content = Some(format!(
                            "{first_line}\n…[pruned {} bytes{evt_hint}]",
                            c.len()
                        ));
                        return m2;
                    }
                }
            }
            m.clone()
        })
        .collect();
    (out, pruned_any)
}

fn extract_reads(args: &Value) -> Vec<String> {
    args["reads"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}
