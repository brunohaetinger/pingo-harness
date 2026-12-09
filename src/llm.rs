//! Model-agnostic LLM interface (OpenAI-compatible chat format), with an
//! OpenRouter implementation and a scripted mock for deterministic tests.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FunctionCall {
    pub name: String,
    /// JSON-encoded arguments, as in the OpenAI format.
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: FunctionCall,
}

fn function_type() -> String {
    "function".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(c: impl Into<String>) -> Self {
        ChatMessage { role: "system".into(), content: Some(c.into()), tool_calls: None, tool_call_id: None }
    }
    pub fn user(c: impl Into<String>) -> Self {
        ChatMessage { role: "user".into(), content: Some(c.into()), tool_calls: None, tool_call_id: None }
    }
    pub fn assistant(c: Option<String>, calls: Vec<ToolCall>) -> Self {
        ChatMessage {
            role: "assistant".into(),
            content: c,
            tool_calls: if calls.is_empty() { None } else { Some(calls) },
            tool_call_id: None,
        }
    }
    pub fn tool(id: &str, c: impl Into<String>) -> Self {
        ChatMessage { role: "tool".into(), content: Some(c.into()), tool_calls: None, tool_call_id: Some(id.into()) }
    }
    pub fn calls(&self) -> &[ToolCall] {
        self.tool_calls.as_deref().unwrap_or(&[])
    }
}

pub fn tool_call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall { id: id.into(), kind: "function".into(), function: FunctionCall { name: name.into(), arguments: args.to_string() } }
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Prompt tokens served from the provider's prompt cache (subset of prompt_tokens).
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub message: ChatMessage,
    pub usage: TokenUsage,
}

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;
    fn complete<'a>(&'a self, req: LlmRequest) -> BoxFut<'a, Result<LlmResponse>>;
}

// ---------------------------------------------------------------- OpenRouter

pub struct OpenRouter {
    client: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl OpenRouter {
    /// Reads `OPENROUTER_API_KEY` (or `OPEN_ROUTER_KEY`). The key lives only in
    /// this struct: it is never written to events, memory, transcripts, or the
    /// sandbox environment.
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var("OPENROUTER_API_KEY")
            .or_else(|_| std::env::var("OPEN_ROUTER_KEY"))
            .context("set OPENROUTER_API_KEY (or OPEN_ROUTER_KEY)")?;
        let base_url =
            std::env::var("OPENROUTER_BASE_URL").unwrap_or_else(|_| "https://openrouter.ai/api/v1".into());
        Self::new(api_key, base_url)
    }

    pub fn new(api_key: String, base_url: String) -> Result<Self> {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(300)).build()?;
        Ok(OpenRouter { client, api_key, base_url })
    }
}

impl LlmProvider for OpenRouter {
    fn name(&self) -> &str {
        "openrouter"
    }

    fn complete<'a>(&'a self, req: LlmRequest) -> BoxFut<'a, Result<LlmResponse>> {
        Box::pin(async move {
            let body = json!({
                "model": req.model,
                "messages": wire_messages(&req.model, &req.messages),
                "tools": req.tools,
                "tool_choice": "auto",
                "usage": {"include": true},
            });
            let mut last_err = anyhow!("no attempt made");
            for attempt in 0..4u32 {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(500 * 2u64.pow(attempt))).await;
                }
                let resp = self
                    .client
                    .post(format!("{}/chat/completions", self.base_url))
                    .bearer_auth(&self.api_key)
                    .header("X-Title", "ACOS prototype")
                    .json(&body)
                    .send()
                    .await;
                let resp = match resp {
                    Ok(r) => r,
                    Err(e) => {
                        last_err = e.into();
                        continue;
                    }
                };
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if status.as_u16() == 429 || status.is_server_error() {
                    last_err = anyhow!("OpenRouter {status}: {}", truncate(&text, 400));
                    continue;
                }
                if !status.is_success() {
                    bail!("OpenRouter {status}: {}", truncate(&text, 400));
                }
                let v: Value = serde_json::from_str(&text).context("OpenRouter returned invalid JSON")?;
                if let Some(err) = v.get("error") {
                    bail!("OpenRouter error: {err}");
                }
                let msg = v["choices"][0]["message"].clone();
                let mut message: ChatMessage =
                    serde_json::from_value(msg).context("unexpected OpenRouter message shape")?;
                message.role = "assistant".into();
                let u = &v["usage"];
                let usage = TokenUsage {
                    prompt_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
                    completion_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
                    cached_tokens: u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
                    cost_usd: u["cost"].as_f64().unwrap_or(0.0),
                };
                return Ok(LlmResponse { message, usage });
            }
            Err(last_err)
        })
    }
}

/// Models whose providers need explicit cache breakpoints. Others (OpenAI,
/// DeepSeek, Gemini 2.5+) cache prefixes automatically or not at all.
fn needs_cache_breakpoints(model: &str) -> bool {
    model.starts_with("anthropic/")
}

/// Serialize messages for the wire. For Anthropic models, mark two prompt-cache
/// breakpoints: the system prompt (caching tools + system) and the last message
/// (caching the whole transcript so far, which the next turn extends). The
/// transcript is append-only, so each turn reads the previous turn's prefix.
pub fn wire_messages(model: &str, messages: &[ChatMessage]) -> Value {
    let mut out: Vec<Value> = messages.iter().map(|m| serde_json::to_value(m).unwrap_or(Value::Null)).collect();
    if !needs_cache_breakpoints(model) {
        return Value::Array(out);
    }
    let mark = |m: &mut Value| {
        if let Some(text) = m["content"].as_str().filter(|t| !t.is_empty()).map(str::to_string) {
            m["content"] = json!([{"type": "text", "text": text, "cache_control": {"type": "ephemeral"}}]);
        }
    };
    if let Some(i) = out.iter().position(|m| m["role"] == "system") {
        mark(&mut out[i]);
    }
    // The runtime appends a fresh [meter] line each turn that is not kept in the
    // transcript; a breakpoint on it would never be read back. Mark the last
    // message that the next turn will still have.
    let mut last = out.len().saturating_sub(1);
    if last > 0 && out[last]["content"].as_str().is_some_and(|c| c.starts_with("[meter]")) {
        last -= 1;
    }
    if last > 0 {
        mark(&mut out[last]);
    }
    Value::Array(out)
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ---------------------------------------------------------------- Mock

type Script = dyn Fn(&LlmRequest) -> ChatMessage + Send + Sync;

/// Deterministic provider for tests: a script inspects the conversation and
/// decides the next message. It counts calls so tests can assert on reuse.
pub struct MockProvider {
    script: Box<Script>,
    pub calls: Arc<AtomicUsize>,
    pub delay: Duration,
}

impl MockProvider {
    pub fn new(script: impl Fn(&LlmRequest) -> ChatMessage + Send + Sync + 'static) -> Self {
        MockProvider { script: Box::new(script), calls: Arc::new(AtomicUsize::new(0)), delay: Duration::ZERO }
    }
    pub fn with_delay(mut self, d: Duration) -> Self {
        self.delay = d;
        self
    }
    pub fn count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl LlmProvider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }
    fn complete<'a>(&'a self, req: LlmRequest) -> BoxFut<'a, Result<LlmResponse>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let message = (self.script)(&req);
            let chars: usize = req.messages.iter().map(|m| m.content.as_deref().map_or(0, str::len)).sum();
            Ok(LlmResponse {
                message,
                usage: TokenUsage { prompt_tokens: (chars / 4) as u64, completion_tokens: 10, cached_tokens: 0, cost_usd: 0.0 },
            })
        })
    }
}

/// Helpers for mock scripts.
pub mod script {
    use super::*;

    pub fn tool_results(req: &LlmRequest) -> Vec<&str> {
        req.messages.iter().filter(|m| m.role == "tool").filter_map(|m| m.content.as_deref()).collect()
    }
    pub fn objective(req: &LlmRequest) -> String {
        req.messages.iter().find(|m| m.role == "user").and_then(|m| m.content.clone()).unwrap_or_default()
    }
    pub fn call(name: &str, args: Value) -> ChatMessage {
        ChatMessage::assistant(None, vec![tool_call(&crate::util::new_id("call"), name, args)])
    }
    pub fn finish(answer: &str) -> ChatMessage {
        call("finish", json!({"answer": answer}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_breakpoints_only_for_anthropic_on_system_and_last_message() {
        let msgs = vec![
            ChatMessage::system("sys"),
            ChatMessage::user("objective"),
            ChatMessage::assistant(None, vec![tool_call("c1", "shell", json!({"cmd": "ls"}))]),
            ChatMessage::tool("c1", "out"),
            ChatMessage::user("[meter] turn 2"),
        ];
        let w = wire_messages("anthropic/claude-sonnet-5.5", &msgs);
        assert_eq!(w[0]["content"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(w[1]["content"], "objective");
        assert!(w[2].get("content").is_none(), "assistant tool-call message untouched");
        assert_eq!(w[3]["content"][0]["text"], "out");
        assert_eq!(w[3]["tool_call_id"], "c1");
        assert_eq!(w[4]["content"], "[meter] turn 2", "the transient meter line is not a breakpoint");
        let plain = wire_messages("openai/gpt-5", &msgs);
        assert_eq!(plain, serde_json::to_value(&msgs).unwrap());
    }
}
