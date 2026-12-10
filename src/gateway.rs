//! Execution gateway pieces: tool definitions shown to the model (filtered by
//! capability) and sandboxed shell execution.

use crate::kernel::ProcessInfo;
use crate::util::hash_hex;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Tools whose resolved decisions may be reused (their inputs are fully
/// captured by a guard: file hash for read/edit, workspace hash for shell,
/// memory revision for search).
pub const REUSABLE_TOOLS: &[&str] = &["shell", "read_file", "edit_file", "memory_search"];

/// Signals used to expose optional tools on demand (reducing unused-tool
/// prompt overhead, aka HarnessTax) without revoking held capabilities.
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolContext {
    pub has_memory: bool,
    pub has_pruned: bool,
}

fn objective_mentions(objective: &str, keywords: &[&str]) -> bool {
    let o = objective.to_lowercase();
    keywords.iter().any(|k| o.contains(k))
}

pub fn tool_definitions(p: &ProcessInfo, ctx: ToolContext) -> Vec<Value> {
    let mut tools = Vec::new();
    let def = |name: &str, desc: &str, params: Value| {
        json!({"type": "function", "function": {"name": name, "description": desc, "parameters": params}})
    };
    let memory_only = !p.has_tool("shell") && !p.has_tool("read_file");
    let wants_mem_read = ctx.has_memory
        || memory_only
        || objective_mentions(&p.objective, &["memory", "memória", "remember", "session", "sessão", "earlier", "previous", "prior", "history", "histórico", "recorded"]);
    let wants_mem_write = memory_only
        || objective_mentions(&p.objective, &["memory", "memória", "remember", "record", "persist", "consolidat", "salvar", "lembrar", "registrar"]);
    let wants_ipc = p.parent_id.is_some()
        || p.usage.children > 0
        || objective_mentions(&p.objective, &["spawn", "child", "parallel", "concurrent", "delegate", "ipc", "message", "subagent"]);

    if p.has_tool("read_file") {
        tools.push(def(
            "read_file",
            "Read a workspace file with line numbers. Optional 1-based start_line/end_line.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "start_line": {"type": "integer"},
                "end_line": {"type": "integer"}
            }, "required": ["path"]}),
        ));
    }
    if p.has_tool("edit_file") {
        tools.push(def(
            "edit_file",
            "Edit or create a workspace file. With old_str, replaces its unique exact match with new_str. Without old_str, writes new_str as the full file.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"},
                "old_str": {"type": "string"},
                "new_str": {"type": "string"}
            }, "required": ["path", "new_str"]}),
        ));
    }
    if p.has_tool("shell") {
        tools.push(def(
            "shell",
            "Run a sandboxed sh -c command in workspace (workspace RW, rest RO, no network). Returns combined stdout/stderr.",
            json!({"type": "object", "properties": {
                "cmd": {"type": "string"},
                "timeout_s": {"type": "integer"}
            }, "required": ["cmd"]}),
        ));
    }
    if ctx.has_pruned {
        tools.push(def(
            "read_receipt",
            "Recover the full recorded output of an earlier pruned tool receipt by its event id (evt_...).",
            json!({"type": "object", "properties": {
                "event_id": {"type": "string"}
            }, "required": ["event_id"]}),
        ));
    }
    if p.has_tool("memory_search") && wants_mem_read {
        tools.push(def(
            "memory_search",
            "Search persistent memory (BM25 + knowledge graph). Optional mode: what|why|when|who.",
            json!({"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer"},
                "mode": {"type": "string", "enum": ["what", "why", "when", "who"]}
            }, "required": ["query"]}),
        ));
    }
    if p.has_tool("memory_write") && wants_mem_write {
        tools.push(def(
            "memory_write",
            "Propose validated edits to persistent memory (topics/*.md, core, or relations). Factual ops (derived=false) must cite [task/receipt evt_...] in sources. Use [[Name]] for entities, [[p_...]] for links.",
            json!({"type": "object", "properties": {
                "ops": {"type": "array", "items": {"type": "object", "properties": {
                    "id": {"type": "string"}, "doc": {"type": "string"}, "heading": {"type": "string"},
                    "text": {"type": "string"}, "sources": {"type": "array", "items": {"type": "string"}},
                    "links": {"type": "array", "items": {"type": "string"}}, "derived": {"type": "boolean"},
                    "when": {"type": "string"}, "expected_version": {"type": "integer"}, "delete": {"type": "boolean"}
                }}},
                "core": {"type": "string"},
                "relations": {"type": "array", "items": {"type": "object", "properties": {
                    "from": {"type": "string"}, "to": {"type": "string"},
                    "kind": {"type": "string", "enum": ["causal", "contradicts", "part_of", "semantic", "related"]},
                    "evidence": {"type": "array", "items": {"type": "string"}},
                    "confidence": {"type": "number"}, "id": {"type": "string"}, "delete": {"type": "boolean"}
                }, "required": ["from", "to", "kind"]}}
            }}),
        ));
    }
    if p.has_tool("spawn") && p.budget.children > 0 && wants_ipc {
        tools.push(def(
            "spawn",
            "Spawn a concurrent child process with attenuated capabilities and budget slice; receive its answer with recv.",
            json!({"type": "object", "properties": {
                "objective": {"type": "string"}, "model": {"type": "string"},
                "tools": {"type": "array", "items": {"type": "string"}}, "llm_calls": {"type": "integer"}
            }, "required": ["objective"]}),
        ));
    }
    if p.has_tool("send") && wants_ipc {
        tools.push(def(
            "send",
            "Send an IPC message to another process by id.",
            json!({"type": "object", "properties": {"to": {"type": "string"}, "body": {"type": "string"}},
                   "required": ["to", "body"]}),
        ));
    }
    if p.has_tool("recv") && wants_ipc {
        tools.push(def(
            "recv",
            "Receive the next IPC message (suspends until one arrives).",
            json!({"type": "object", "properties": {}}),
        ));
    }
    if p.has_tool("eval_stats") {
        tools.push(def(
            "eval_stats",
            "Read aggregated non-held-out evaluation stats, active policy, canary, and proposals.",
            json!({"type": "object", "properties": {}}),
        ));
    }
    if p.has_tool("propose_policy") {
        tools.push(def(
            "propose_policy",
            "Propose a runtime policy (default_model, routes, bg_model, reuse_enabled, retrieval_limit).",
            json!({"type": "object", "properties": {
                "policy": {"type": "object"}, "hypothesis": {"type": "string"},
                "target": {"type": "string", "enum": ["cost", "calls", "latency"]}
            }, "required": ["policy", "hypothesis", "target"]}),
        ));
    }
    tools.push(def(
        "finish",
        "Finish your objective with a final answer.",
        json!({"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"]}),
    ));
    tools
}

/// Resolve a relative or workspace-scoped path strictly inside `workspace`.
/// Rejects path traversal and symlinks escaping the workspace root.
pub fn resolve_workspace_path(workspace: &Path, raw: &str) -> Result<std::path::PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("empty path".into());
    }
    let ws = std::fs::canonicalize(workspace).map_err(|e| format!("workspace error: {e}"))?;
    let p = Path::new(raw);
    let candidate = if p.is_absolute() { p.to_path_buf() } else { ws.join(p) };
    // Walk up until an existing ancestor can be canonicalized, then re-append tail.
    let mut cur = candidate.as_path();
    let mut tail = Vec::new();
    while !cur.exists() {
        let Some(name) = cur.file_name() else { return Err(format!("invalid path: {raw}")) };
        if name == ".." {
            return Err(format!("path escapes workspace: {raw}"));
        }
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else { return Err(format!("invalid path: {raw}")) };
        cur = parent;
    }
    let mut resolved = std::fs::canonicalize(cur).map_err(|e| format!("cannot resolve {raw}: {e}"))?;
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    if !resolved.starts_with(&ws) {
        return Err(format!("path escapes workspace: {raw}"));
    }
    Ok(resolved)
}

pub fn run_read_file(workspace: &Path, raw_path: &str, start_line: Option<usize>, end_line: Option<usize>) -> (i32, String) {
    let path = match resolve_workspace_path(workspace, raw_path) {
        Ok(p) => p,
        Err(e) => return (1, format!("error: {e}")),
    };
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(e) => return (1, format!("error reading {raw_path}: {e}")),
    };
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();
    let s = start_line.unwrap_or(1).max(1);
    let e = end_line.unwrap_or(total).min(total);
    if s > e || total == 0 {
        return (0, format!("({raw_path}: {total} lines)"));
    }
    let mut out = String::with_capacity((e - s + 1) * 48);
    for idx in s..=e {
        out.push_str(&format!("{idx:>4}: {}\n", lines[idx - 1]));
    }
    if e < total {
        out.push_str(&format!("... ({} more lines)\n", total - e));
    }
    (0, out)
}

pub fn run_edit_file(workspace: &Path, raw_path: &str, old_str: Option<&str>, new_str: &str) -> (i32, String) {
    let path = match resolve_workspace_path(workspace, raw_path) {
        Ok(p) => p,
        Err(e) => return (1, format!("error: {e}")),
    };
    if let Some(old) = old_str {
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(e) => return (1, format!("error reading {raw_path}: {e}")),
        };
        let count = content.matches(old).count();
        if count == 0 {
            return (1, format!("error: old_str not found in {raw_path}"));
        }
        if count > 1 {
            return (1, format!("error: old_str matched {count} times in {raw_path}; include more context"));
        }
        let updated = content.replacen(old, new_str, 1);
        if let Err(e) = std::fs::write(&path, &updated) {
            return (1, format!("error writing {raw_path}: {e}"));
        }
        (0, format!("edited {raw_path} ({} bytes)", updated.len()))
    } else {
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return (1, format!("error creating parent dirs for {raw_path}: {e}"));
            }
        }
        if let Err(e) = std::fs::write(&path, new_str) {
            return (1, format!("error writing {raw_path}: {e}"));
        }
        (0, format!("wrote {raw_path} ({} bytes)", new_str.len()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sandbox {
    Bwrap,
    /// No isolation beyond cwd + cleared environment. Used when bwrap is
    /// missing or unusable; recorded in every receipt.
    None,
}

pub fn sandbox_mode() -> Sandbox {
    static MODE: OnceLock<Sandbox> = OnceLock::new();
    *MODE.get_or_init(|| {
        if std::env::var("ACOS_SANDBOX").as_deref() == Ok("none") {
            return Sandbox::None;
        }
        let ok = std::process::Command::new("bwrap")
            .args(["--ro-bind", "/", "/", "--unshare-net", "--die-with-parent", "true"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            Sandbox::Bwrap
        } else {
            eprintln!("acos: warning: bwrap unavailable; shell runs WITHOUT filesystem/network isolation");
            Sandbox::None
        }
    })
}

#[derive(Debug, Clone)]
pub struct ShellResult {
    pub exit_code: i32,
    pub output: String,
    pub output_hash: String,
    pub duration_ms: u64,
    pub sandbox: &'static str,
}

pub async fn run_shell(workspace: &Path, cmd: &str, timeout_s: u64) -> ShellResult {
    let ws = workspace.to_string_lossy().to_string();
    let mode = sandbox_mode();
    let mut command = match mode {
        Sandbox::Bwrap => {
            let mut c = tokio::process::Command::new("bwrap");
            c.args(["--ro-bind", "/", "/", "--tmpfs", "/home", "--tmpfs", "/root", "--tmpfs", "/tmp"])
                .args(["--dev", "/dev", "--proc", "/proc"])
                .args(["--bind", &ws, &ws])
                .args(["--unshare-net", "--unshare-pid", "--die-with-parent", "--clearenv"])
                .args(["--setenv", "PATH", "/usr/local/bin:/usr/bin:/bin"])
                .args(["--setenv", "HOME", &ws, "--setenv", "LANG", "C.UTF-8"])
                .args(["--chdir", &ws, "--", "sh", "-c", cmd]);
            c
        }
        Sandbox::None => {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", cmd])
                .current_dir(workspace)
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("HOME", &ws);
            c
        }
    };
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let started = Instant::now();
    let sandbox = if mode == Sandbox::Bwrap { "bwrap" } else { "none" };
    let (exit_code, output) = match command.spawn() {
        Err(e) => (127, format!("failed to start: {e}")),
        Ok(child) => match tokio::time::timeout(Duration::from_secs(timeout_s.max(1)), child.wait_with_output()).await {
            Err(_) => (124, format!("timed out after {timeout_s}s")),
            Ok(Err(e)) => (126, format!("wait failed: {e}")),
            Ok(Ok(out)) => {
                let mut s = String::from_utf8_lossy(&out.stdout).to_string();
                if !out.stderr.is_empty() {
                    s.push_str("\n[stderr]\n");
                    s.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                (out.status.code().unwrap_or(-1), s)
            }
        },
    };
    ShellResult {
        exit_code,
        output_hash: hash_hex(output.as_bytes()),
        output,
        duration_ms: started.elapsed().as_millis() as u64,
        sandbox,
    }
}

pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let head_budget = (max * 2) / 3;
    let tail_budget = max - head_budget;
    let mut head_end = head_budget;
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len().saturating_sub(tail_budget);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head_end {
        return s.to_string();
    }
    format!(
        "{}\n…[truncated {} bytes]…\n{}",
        &s[..head_end],
        tail_start - head_end,
        &s[tail_start..]
    )
}
