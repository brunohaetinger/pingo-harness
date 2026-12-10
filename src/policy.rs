//! Versioned runtime policy (M8): the only surface self-improvement may touch.
//!
//! A policy holds model routing, the background model, whether decision reuse
//! is on, and the retrieval limit. It does NOT hold prompts, tools,
//! capabilities, sandbox or validator settings: those are code, outside the
//! reach of the optimizer. Policies are proposed as events, evaluated by the
//! kernel against a baseline, activated only by an explicit approval (fully or
//! as a canary), and rolled back by activating the previous version.

use crate::store::{NewEvent, Store};
use crate::util::{hash_hex, new_id, now_ms};
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const BUILTIN: &str = "builtin";
pub const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-5.5";
/// Max activations (excluding rollbacks) per 24h, unless forced by the user.
pub const MAX_ACTIVATIONS_PER_DAY: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    /// Matches when the objective contains any of these (case-insensitive).
    pub contains: Vec<String>,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub default_model: String,
    #[serde(default)]
    pub routes: Vec<Route>,
    pub bg_model: String,
    pub reuse_enabled: bool,
    pub retrieval_limit: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            default_model: DEFAULT_MODEL.into(),
            routes: vec![
                Route {
                    contains: vec![
                        "typo".into(), "rename".into(), "slugify".into(), "count".into(),
                        "summarize".into(), "list files".into(), "status".into(),
                    ],
                    model: "anthropic/claude-haiku-5.5".into(),
                },
                Route {
                    contains: vec![
                        "parser".into(), "compiler".into(), "migration".into(), "reconcile".into(),
                        "performance".into(), "optimize".into(), "concurrency".into(), "deadlock".into(),
                        "architecture".into(),
                    ],
                    model: "anthropic/claude-opus-5.5".into(),
                },
            ],
            bg_model: "anthropic/claude-haiku-5.5".into(),
            reuse_enabled: true,
            retrieval_limit: 6,
        }
    }
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        let model_ok = |m: &str| !m.trim().is_empty() && m.len() <= 120 && !m.contains(char::is_whitespace);
        if !model_ok(&self.default_model) || !model_ok(&self.bg_model) {
            bail!("model ids must be non-empty, without spaces");
        }
        if self.routes.len() > 20 {
            bail!("at most 20 routes");
        }
        for r in &self.routes {
            if r.contains.is_empty() || r.contains.iter().any(|k| k.trim().len() < 2) || !model_ok(&r.model) {
                bail!("each route needs keywords (>= 2 chars) and a model id");
            }
        }
        if !(1..=25).contains(&self.retrieval_limit) {
            bail!("retrieval_limit must be within 1..=25");
        }
        Ok(())
    }

    pub fn model_for(&self, objective: &str) -> &str {
        let o = objective.to_lowercase();
        self.routes
            .iter()
            .find(|r| r.contains.iter().any(|k| o.contains(&k.to_lowercase())))
            .map(|r| r.model.as_str())
            .unwrap_or(&self.default_model)
    }
}

fn kv(store: &Store, key: &str) -> Result<Option<String>> {
    store.read(|c| c.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0)).optional())
}

pub fn active_version(store: &Store) -> Result<String> {
    Ok(kv(store, "policy_active")?.unwrap_or_else(|| BUILTIN.into()))
}

/// (canary version, fraction of new processes routed to it)
pub fn canary(store: &Store) -> Result<Option<(String, f64)>> {
    Ok(match (kv(store, "policy_canary")?, kv(store, "policy_canary_fraction")?) {
        (Some(v), Some(f)) if !v.is_empty() => Some((v, f.parse().unwrap_or(0.0))),
        _ => None,
    })
}

pub fn get(store: &Store, version: &str) -> Result<Policy> {
    if version == BUILTIN {
        return Ok(Policy::default());
    }
    let body: Option<String> =
        store.read(|c| c.query_row("SELECT body FROM policies WHERE id=?1", [version], |r| r.get(0)).optional())?;
    let body = body.ok_or_else(|| anyhow!("unknown policy {version}"))?;
    Ok(serde_json::from_str(&body)?)
}

/// Pick the policy version for a new process: the canary for a random
/// `fraction` of processes, otherwise the active one.
pub fn choose_version(store: &Store) -> Result<String> {
    if let Some((v, f)) = canary(store)? {
        let h = hash_hex(new_id("draw").as_bytes());
        let bucket = u64::from_str_radix(&h[..8], 16).unwrap_or(0) % 10_000;
        if (bucket as f64) < f * 10_000.0 {
            return Ok(v);
        }
    }
    active_version(store)
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalInfo {
    pub id: String,
    pub status: String,
    pub base: String,
    pub author: String,
    pub hypothesis: String,
    pub target: String,
    pub report: Option<Value>,
}

pub fn proposals(store: &Store) -> Result<Vec<ProposalInfo>> {
    store.read(|c| {
        let mut st = c.prepare(
            "SELECT id, status, base, author, hypothesis, target, report FROM policies ORDER BY created_at DESC, id DESC",
        )?;
        let rows = st.query_map([], |r| {
            let report: Option<String> = r.get(6)?;
            Ok(ProposalInfo {
                id: r.get(0)?,
                status: r.get(1)?,
                base: r.get(2)?,
                author: r.get(3)?,
                hypothesis: r.get(4)?,
                target: r.get(5)?,
                report: report.and_then(|s| serde_json::from_str(&s).ok()),
            })
        })?;
        rows.collect()
    })
}

pub fn proposal(store: &Store, id: &str) -> Result<ProposalInfo> {
    proposals(store)?.into_iter().find(|p| p.id == id).ok_or_else(|| anyhow!("no proposal {id}"))
}

pub const TARGETS: &[&str] = &["cost", "calls", "latency"];

/// Record a proposal. Anyone with the `propose_policy` capability (or the user)
/// may propose; proposing changes nothing that runs.
pub fn propose_event(store: &Store, author: &str, policy: &Value, hypothesis: &str, target: &str) -> Result<NewEvent> {
    let p: Policy = serde_json::from_value(policy.clone()).map_err(|e| anyhow!("invalid policy: {e}"))?;
    p.validate()?;
    if !TARGETS.contains(&target) {
        bail!("target must be one of {TARGETS:?}");
    }
    if hypothesis.trim().len() < 10 {
        bail!("state a hypothesis (what should improve and why)");
    }
    let base = active_version(store)?;
    if p == get(store, &base)? {
        bail!("proposal is identical to the active policy");
    }
    Ok(NewEvent::new(
        None,
        "policy.proposed",
        json!({"proposal_id": new_id("pol"), "policy": p, "base": base, "author": author,
               "hypothesis": hypothesis, "target": target}),
    ))
}

fn activations_last_day(store: &Store) -> Result<usize> {
    let cutoff = now_ms() - 86_400_000;
    Ok(store
        .events(None, Some("policy.activated"))?
        .iter()
        .filter(|e| e.ts >= cutoff && e.payload["reason"] != "rollback")
        .count())
}

/// The user's approval. Requires a passing evaluation unless `force` (which is
/// recorded). `canary` activates the version for only that fraction of new
/// processes; `promote` later makes it the active policy.
pub fn approve(store: &Store, id: &str, canary_fraction: Option<f64>, force: bool, approved_by: &str) -> Result<()> {
    let p = proposal(store, id)?;
    let allowed = matches!(p.status.as_str(), "evaluated" | "proposed" | "retired" | "rolled_back")
        || (force && p.status == "rejected");
    if !allowed {
        bail!("proposal {id} is {}", p.status);
    }
    let passed = p.report.as_ref().and_then(|r| r["gates"]["passed"].as_bool()).unwrap_or(false);
    if !passed && !force {
        bail!("proposal {id} has not passed evaluation gates (use --force to override; it will be recorded)");
    }
    if !force && activations_last_day(store)? >= MAX_ACTIVATIONS_PER_DAY {
        bail!("rate limit: {MAX_ACTIVATIONS_PER_DAY} activations in the last 24h");
    }
    if let Some(f) = canary_fraction {
        if !(0.0..=1.0).contains(&f) || f == 0.0 {
            bail!("canary fraction must be within (0, 1]");
        }
    }
    store.commit_one(NewEvent::new(
        None,
        "policy.activated",
        json!({"version": id, "previous": active_version(store)?, "canary": canary_fraction,
               "approved_by": approved_by, "forced": force && !passed, "reason": "approval"}),
    ))?;
    Ok(())
}

/// Make the current canary the active policy.
pub fn promote(store: &Store, approved_by: &str) -> Result<String> {
    let (v, _) = canary(store)?.ok_or_else(|| anyhow!("no canary to promote"))?;
    store.commit_one(NewEvent::new(
        None,
        "policy.activated",
        json!({"version": v, "previous": active_version(store)?, "canary": null,
               "approved_by": approved_by, "reason": "promote"}),
    ))?;
    Ok(v)
}

/// Roll back: drop a running canary, or re-activate the previous version.
pub fn rollback(store: &Store, reason: &str) -> Result<String> {
    if let Some((v, _)) = canary(store)? {
        store.commit_one(NewEvent::new(
            None,
            "policy.rolled_back",
            json!({"from": v, "to": active_version(store)?, "canary": true, "reason": reason}),
        ))?;
        return active_version(store);
    }
    let active = active_version(store)?;
    let previous = store
        .events(None, Some("policy.activated"))?
        .iter()
        .rev()
        .find(|e| e.payload["version"] == active.as_str() && e.payload["canary"].is_null())
        .and_then(|e| e.payload["previous"].as_str().map(str::to_string))
        .ok_or_else(|| anyhow!("nothing to roll back to"))?;
    store.commit_one(NewEvent::new(
        None,
        "policy.rolled_back",
        json!({"from": active, "to": previous, "canary": false, "reason": reason}),
    ))?;
    Ok(previous)
}

/// Canary watchdog: compare outcomes of processes under the canary with those
/// under the active policy since the canary started; roll back automatically
/// on a clear regression in success.
pub fn canary_check(store: &Store, min_samples: usize) -> Result<Option<String>> {
    let Some((v, _)) = canary(store)? else { return Ok(None) };
    let since: i64 = store
        .events(None, Some("policy.activated"))?
        .iter()
        .rev()
        .find(|e| e.payload["version"] == v.as_str())
        .map(|e| e.ts)
        .unwrap_or(0);
    let active = active_version(store)?;
    let rate = |ver: &str| -> Result<(usize, f64)> {
        let rows: Vec<Option<bool>> = store.read(|c| {
            let mut st = c.prepare("SELECT success FROM eval_records WHERE policy=?1 AND created_at>=?2")?;
            let v = st.query_map(params![ver, since], |r| r.get(0))?.collect();
            v
        })?;
        let known: Vec<bool> = rows.into_iter().flatten().collect();
        let n = known.len();
        let ok = known.iter().filter(|x| **x).count();
        Ok((n, if n == 0 { 1.0 } else { ok as f64 / n as f64 }))
    };
    let (cn, cr) = rate(&v)?;
    let (_, br) = rate(&active)?;
    if cn >= min_samples && cr + 0.2 < br {
        let reason = format!("canary success {cr:.2} vs active {br:.2} over {cn} runs");
        rollback(store, &format!("auto: {reason}"))?;
        return Ok(Some(reason));
    }
    Ok(None)
}
