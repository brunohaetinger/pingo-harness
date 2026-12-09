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
/// captured by a guard: workspace hash for shell, memory revision for search).
pub const REUSABLE_TOOLS: &[&str] = &["shell", "memory_search"];

pub fn tool_definitions(p: &ProcessInfo) -> Vec<Value> {
    let mut tools = Vec::new();
    let def = |name: &str, desc: &str, params: Value| {
        json!({"type": "function", "function": {"name": name, "description": desc, "parameters": params}})
    };
    if p.has_tool("shell") {
        tools.push(def(
            "shell",
            "Run a shell command (sh -c) in your workspace. Sandboxed: workspace is writable, the rest of the \
             filesystem is read-only, home directories are hidden, there is no network. Combined stdout/stderr is returned.",
            json!({"type": "object", "properties": {
                "cmd": {"type": "string"},
                "timeout_s": {"type": "integer", "description": "default 60"}
            }, "required": ["cmd"]}),
        ));
    }
    if p.has_tool("memory_search") {
        tools.push(def(
            "memory_search",
            "Full-text search over persistent memory paragraphs (shared across processes and restarts).",
            json!({"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer"}
            }, "required": ["query"]}),
        ));
    }
    if p.has_tool("memory_write") {
        tools.push(def(
            "memory_write",
            "Propose edits to persistent memory. Each op upserts or deletes a paragraph in a Markdown doc \
             (path like 'topics/<subject>.md'). Factual paragraphs (derived=false) MUST cite at least one \
             source: an event id shown as [task evt_...] or [receipt evt_...]. Derived paragraphs (summaries) \
             must cite sources or link other paragraph ids. Use expected_version when editing. Optionally \
             replace the always-loaded core memory with `core`. Edits are validated; invalid batches are rejected whole.",
            json!({"type": "object", "properties": {
                "ops": {"type": "array", "items": {"type": "object", "properties": {
                    "id": {"type": "string", "description": "existing paragraph id to update/delete; omit to create"},
                    "doc": {"type": "string"},
                    "heading": {"type": "string"},
                    "text": {"type": "string"},
                    "sources": {"type": "array", "items": {"type": "string"}},
                    "links": {"type": "array", "items": {"type": "string"}},
                    "derived": {"type": "boolean"},
                    "expected_version": {"type": "integer"},
                    "delete": {"type": "boolean"}
                }}},
                "core": {"type": "string"}
            }}),
        ));
    }
    if p.has_tool("spawn") {
        tools.push(def(
            "spawn",
            "Start a concurrent child process with its own objective. It gets a subset of your capabilities \
             (`tools`, default all) and a slice of your budget, and sends you its final answer as a message \
             (receive it with `recv`). Only parallelize when it pays for itself.",
            json!({"type": "object", "properties": {
                "objective": {"type": "string"},
                "model": {"type": "string"},
                "tools": {"type": "array", "items": {"type": "string"}},
                "llm_calls": {"type": "integer"}
            }, "required": ["objective"]}),
        ));
    }
    if p.has_tool("send") {
        tools.push(def(
            "send",
            "Send a message to another process by id.",
            json!({"type": "object", "properties": {"to": {"type": "string"}, "body": {"type": "string"}},
                   "required": ["to", "body"]}),
        ));
    }
    if p.has_tool("recv") {
        tools.push(def(
            "recv",
            "Receive the next message for you. If none is waiting, you are suspended until one arrives.",
            json!({"type": "object", "properties": {}}),
        ));
    }
    tools.push(def(
        "finish",
        "Finish your objective with a final answer.",
        json!({"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"]}),
    ));
    tools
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
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…[truncated {} bytes]", &s[..end], s.len() - end)
}
