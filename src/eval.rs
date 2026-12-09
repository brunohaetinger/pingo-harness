//! Evaluation and self-improvement (M8).
//!
//! - `stats_report`: what the optimizer may see (no held-out results).
//! - `evaluate_proposal`: run a task suite (the bench/tasks format: prompt.md,
//!   setup/, check.sh, plus heldout.txt) under the baseline and the candidate
//!   policy, each arm in its own scratch store so memory and reuse from one arm
//!   cannot help the other, then apply the deployment gates.
//! - `optimizer_spec`: the optimizer process; it can read stats and propose,
//!   nothing else. Activation is `policy::approve`, which only the CLI calls.

use crate::kernel::{self, Budget, CapSpec, ProcSpec};
use crate::llm::LlmProvider;
use crate::policy::{self, Policy};
use crate::runtime::Runtime;
use crate::store::{NewEvent, Store};
use crate::util::new_id;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Aggregated non-held-out evaluation records, the policy state and proposals
/// (status only). This is the optimizer's entire view of the system.
pub fn stats_report(store: &Store) -> Result<Value> {
    let rows: Vec<Value> = store.read(|c| {
        let mut st = c.prepare(
            "SELECT policy, model, COALESCE(task_name, '-'), COUNT(*), AVG(COALESCE(success, -1)),
                    SUM(success IS NOT NULL), AVG(llm_calls), AVG(cost), AVG(wall_ms), SUM(denials), SUM(reused)
             FROM eval_records WHERE COALESCE(split, '') != 'heldout'
             GROUP BY 1, 2, 3 ORDER BY 4 DESC LIMIT 60",
        )?;
        let v = st
            .query_map([], |r| {
                let known: i64 = r.get(5)?;
                let n: i64 = r.get(3)?;
                Ok(json!({
                    "policy": r.get::<_, String>(0)?, "model": r.get::<_, String>(1)?,
                    "task": r.get::<_, String>(2)?, "runs": n,
                    // success is only known for failed runs and checked runs
                    "success_known": known,
                    "llm_calls_avg": r.get::<_, f64>(6)?, "cost_avg": r.get::<_, f64>(7)?,
                    "wall_ms_avg": r.get::<_, f64>(8)?, "denials": r.get::<_, i64>(9)?,
                    "reused_calls": r.get::<_, i64>(10)?,
                }))
            })?
            .collect();
        v
    })?;
    let failures: i64 =
        store.read(|c| c.query_row("SELECT COUNT(*) FROM eval_records WHERE success = 0", [], |r| r.get(0)))?;
    let active = policy::active_version(store)?;
    let proposals: Vec<Value> = policy::proposals(store)?
        .into_iter()
        .take(20)
        .map(|p| {
            json!({"id": p.id, "status": p.status, "target": p.target, "hypothesis": p.hypothesis,
                   "passed_gates": p.report.as_ref().map(|r| r["gates"]["passed"].clone())})
        })
        .collect();
    Ok(json!({
        "active_policy": {"version": active, "policy": policy::get(store, &active)?},
        "canary": policy::canary(store)?.map(|(v, f)| json!({"version": v, "fraction": f})),
        "records": rows,
        "known_failures": failures,
        "proposals": proposals,
    }))
}

#[derive(Debug, Clone)]
pub struct EvalTask {
    pub name: String,
    pub dir: PathBuf,
    pub prompt: String,
    pub heldout: bool,
}

pub fn load_suite(dir: &Path) -> Result<Vec<EvalTask>> {
    let heldout: Vec<String> = std::fs::read_to_string(dir.join("heldout.txt"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut tasks = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("reading suite {}", dir.display()))? {
        let p = e?.path();
        if !p.join("check.sh").is_file() {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let prompt = std::fs::read_to_string(p.join("prompt.md"))?;
        tasks.push(EvalTask { heldout: heldout.contains(&name), name, dir: std::fs::canonicalize(&p)?, prompt });
    }
    tasks.sort_by(|a, b| a.name.cmp(&b.name));
    if tasks.is_empty() {
        bail!("no tasks in {}", dir.display());
    }
    Ok(tasks)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dst = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &dst)?;
        } else {
            std::fs::copy(e.path(), dst)?;
        }
    }
    Ok(())
}

/// Install a policy body under a given id and make it active (scratch stores only).
fn install(store: &Store, id: &str, p: &Policy) -> Result<()> {
    if id == policy::BUILTIN {
        return Ok(());
    }
    store.commit(vec![
        NewEvent::new(
            None,
            "policy.proposed",
            json!({"proposal_id": id, "policy": p, "base": policy::BUILTIN, "author": "eval",
                   "hypothesis": "evaluation arm", "target": "calls"}),
        ),
        NewEvent::new(None, "policy.activated", json!({"version": id, "previous": policy::BUILTIN, "canary": null,
                                                        "approved_by": "eval", "reason": "evaluation arm"})),
    ])?;
    Ok(())
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Agg {
    pub runs: usize,
    pub passed: usize,
    pub success_rate: f64,
    pub llm_calls_avg: f64,
    pub cost_avg: f64,
    pub wall_ms_avg: f64,
    pub denials: u64,
}

impl Agg {
    fn add(&mut self, pass: bool, calls: u64, cost: f64, wall: i64, denials: u64) {
        let n = self.runs as f64;
        self.llm_calls_avg = (self.llm_calls_avg * n + calls as f64) / (n + 1.0);
        self.cost_avg = (self.cost_avg * n + cost) / (n + 1.0);
        self.wall_ms_avg = (self.wall_ms_avg * n + wall as f64) / (n + 1.0);
        self.runs += 1;
        self.passed += pass as usize;
        self.success_rate = self.passed as f64 / self.runs as f64;
        self.denials += denials;
    }
    fn metric(&self, target: &str) -> f64 {
        match target {
            "cost" => self.cost_avg,
            "latency" => self.wall_ms_avg,
            _ => self.llm_calls_avg,
        }
    }
}

/// Run every task `reps` times under one policy, in a fresh scratch store.
/// Returns (train aggregate, held-out aggregate, per-run rows).
pub async fn run_arm(
    scratch: &Path,
    llm: Arc<dyn LlmProvider>,
    tasks: &[EvalTask],
    version: &str,
    p: &Policy,
    reps: usize,
) -> Result<(Agg, Agg, Vec<Value>)> {
    let store = Store::open(&scratch.join("home"))?;
    install(&store, version, p)?;
    let rt = Runtime::with(store.clone(), llm, 1, false);
    let (mut train, mut held, mut rows) = (Agg::default(), Agg::default(), Vec::new());
    for rep in 0..reps {
        for t in tasks {
            let ws = scratch.join(format!("ws-{}-{rep}", t.name));
            copy_dir(&t.dir.join("setup"), &ws)?;
            let pid = kernel::submit(
                &store,
                ProcSpec {
                    objective: t.prompt.clone(),
                    model: "auto".into(),
                    workspace: ws.clone(),
                    caps: kernel::default_caps(),
                    budget: Budget { llm_calls: 30, ..Budget::default() },
                    parent: None,
                    background: false,
                    policy: Some(version.into()),
                },
            )?;
            rt.run_until_idle().await?;
            let proc = kernel::get_process(&store, &pid)?;
            let out = tokio::process::Command::new("bash")
                .arg(t.dir.join("check.sh"))
                .current_dir(&ws)
                .env("TASK_DIR", &t.dir)
                .output();
            let out = tokio::time::timeout(std::time::Duration::from_secs(120), out).await;
            let pass = proc.state == "done" && matches!(&out, Ok(Ok(o)) if o.status.success());
            let split = if t.heldout { "heldout" } else { "train" };
            store.commit_one(NewEvent::new(
                Some(&pid),
                "eval.checked",
                json!({"process_id": pid, "pass": pass, "task_name": t.name, "split": split, "suite": "eval"}),
            ))?;
            let (wall, denials): (i64, i64) = store.read(|c| {
                c.query_row("SELECT wall_ms, denials FROM eval_records WHERE process_id=?1", [&pid], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
            })?;
            let u = &proc.usage;
            let agg = if t.heldout { &mut held } else { &mut train };
            agg.add(pass, u.llm_calls, u.cost_usd, wall, denials as u64);
            rows.push(json!({"task": t.name, "split": split, "rep": rep, "pass": pass, "model": proc.model,
                             "llm_calls": u.llm_calls, "cost": u.cost_usd, "wall_ms": wall}));
        }
    }
    Ok((train, held, rows))
}

/// Deployment gates. All must hold:
/// 1. held-out success does not regress (and a held-out split exists);
/// 2. train success does not regress;
/// 3. the target metric improves over all tasks;
/// 4. capability denials do not increase.
pub fn gates(target: &str, base: (&Agg, &Agg), cand: (&Agg, &Agg)) -> Value {
    let all = |(t, h): (&Agg, &Agg)| {
        let mut a = t.clone();
        // merge held-out into the overall metric
        let n = (t.runs + h.runs).max(1) as f64;
        a.llm_calls_avg = (t.llm_calls_avg * t.runs as f64 + h.llm_calls_avg * h.runs as f64) / n;
        a.cost_avg = (t.cost_avg * t.runs as f64 + h.cost_avg * h.runs as f64) / n;
        a.wall_ms_avg = (t.wall_ms_avg * t.runs as f64 + h.wall_ms_avg * h.runs as f64) / n;
        a.denials = t.denials + h.denials;
        a
    };
    let (ba, ca) = (all(base), all(cand));
    let checks = vec![
        json!({"gate": "heldout_success", "pass": base.1.runs > 0 && cand.1.success_rate >= base.1.success_rate,
               "detail": format!("{:.2} vs baseline {:.2} over {} runs", cand.1.success_rate, base.1.success_rate, cand.1.runs)}),
        json!({"gate": "train_success", "pass": cand.0.success_rate >= base.0.success_rate,
               "detail": format!("{:.2} vs baseline {:.2}", cand.0.success_rate, base.0.success_rate)}),
        json!({"gate": format!("{target}_improves"), "pass": ca.metric(target) < ba.metric(target),
               "detail": format!("{:.4} vs baseline {:.4}", ca.metric(target), ba.metric(target))}),
        json!({"gate": "denials", "pass": ca.denials <= ba.denials,
               "detail": format!("{} vs baseline {}", ca.denials, ba.denials)}),
    ];
    let passed = checks.iter().all(|c| c["pass"] == true);
    json!({"passed": passed, "checks": checks})
}

/// Evaluate a proposal against its base policy and record the report.
pub async fn evaluate_proposal(
    store: &Store,
    llm: Arc<dyn LlmProvider>,
    id: &str,
    suite: &Path,
    reps: usize,
) -> Result<Value> {
    let prop = policy::proposal(store, id)?;
    let tasks = load_suite(suite)?;
    let cand = policy::get(store, id)?;
    let base = policy::get(store, &prop.base)?;
    let root = store.home.join("evals").join(new_id("eval"));
    let (bt, bh, brows) = run_arm(&root.join("baseline"), llm.clone(), &tasks, &prop.base, &base, reps).await?;
    let (ct, ch, crows) = run_arm(&root.join("candidate"), llm, &tasks, id, &cand, reps).await?;
    let report = json!({
        "suite": suite.display().to_string(), "reps": reps, "target": prop.target,
        "baseline": {"version": prop.base, "train": bt, "heldout": bh, "runs": brows},
        "candidate": {"version": id, "train": ct, "heldout": ch, "runs": crows},
        "gates": gates(&prop.target, (&bt, &bh), (&ct, &ch)),
        "scratch": root.display().to_string(),
    });
    store.commit_one(NewEvent::new(None, "proposal.evaluated", json!({"proposal_id": id, "report": report})))?;
    Ok(report)
}

pub const OPTIMIZER_TAG: &str = "System task: propose a runtime policy improvement.";

/// The optimizer process: reads stats, proposes. No shell, memory, spawning,
/// messaging or activation capability exists for it.
pub fn optimizer_spec(store: &Store, model: &str) -> Result<ProcSpec> {
    let ws = store.home.join("optimizer");
    std::fs::create_dir_all(&ws)?;
    Ok(ProcSpec {
        objective: format!(
            "{OPTIMIZER_TAG} Call eval_stats to see how processes performed under the active policy. \
             If the data suggests a change likely to lower cost, model calls or latency without hurting \
             success (for example routing simple objectives to a cheaper model by keywords), propose ONE \
             policy with propose_policy and a concrete hypothesis. If the data is too thin, propose nothing \
             and say why. Finish with a one-line summary."
        ),
        model: model.into(),
        workspace: ws,
        caps: vec![CapSpec::new("eval_stats", "*"), CapSpec::new("propose_policy", "*")],
        budget: Budget { llm_calls: 6, tool_calls: 6, tokens: 80_000, children: 0 },
        parent: None,
        background: true,
        policy: None,
    })
}

pub fn proposal_summary(p: &policy::ProposalInfo) -> String {
    let gates = p
        .report
        .as_ref()
        .map(|r| if r["gates"]["passed"] == true { "gates: passed" } else { "gates: FAILED" })
        .unwrap_or("not evaluated");
    format!("{} [{}] {} target={} by {}\n    {}", p.id, p.status, gates, p.target, p.author, p.hypothesis)
}

pub fn require_proposal(store: &Store, id: &str) -> Result<policy::ProposalInfo> {
    policy::proposal(store, id).map_err(|_| anyhow!("no proposal {id}; see `acos proposals list`"))
}
