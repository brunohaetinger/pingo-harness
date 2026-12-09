use acos::kernel::{self, default_caps, Budget, ProcSpec};
use acos::llm::{script, LlmProvider, MockProvider, OpenRouter};
use acos::maintenance::{self, ConsolidationConfig};
use acos::{eval, graph, memory, policy};
use acos::runtime::Runtime;
use acos::store::Store;
use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Parser)]
#[command(name = "acos", about = "ACOS prototype: persistent, event-sourced runtime for cognitive processes")]
struct Cli {
    /// Data directory (event log, memory). Env: ACOS_HOME.
    #[arg(long, env = "ACOS_HOME", default_value = ".acos", global = true)]
    home: PathBuf,
    /// LLM provider: openrouter (needs OPENROUTER_API_KEY) or demo (offline scripted model).
    #[arg(long, env = "ACOS_PROVIDER", default_value = "openrouter", global = true)]
    provider: String,
    /// Model for background consolidation. Env: ACOS_BG_MODEL.
    #[arg(long, env = "ACOS_BG_MODEL", default_value = "anthropic/claude-haiku-5.5", global = true)]
    bg_model: String,
    /// Max concurrently running processes.
    #[arg(long, default_value_t = 4, global = true)]
    concurrency: usize,
    /// Print what processes do.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Submit an objective as a new process and run until idle.
    Run {
        objective: String,
        /// OpenRouter model id, or `auto` to route through the active policy. Env: ACOS_MODEL.
        #[arg(long, env = "ACOS_MODEL", default_value = "auto")]
        model: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long, default_value_t = 40)]
        llm_calls: u64,
        /// Submit without running (start it later with `resume` or `serve`).
        #[arg(long)]
        detach: bool,
        /// Print a machine-readable JSON report (for benchmarks).
        #[arg(long)]
        json: bool,
    },
    /// Recover interrupted processes and run everything runnable. With an id,
    /// also resume that suspended/waiting process (optionally adding budget).
    Resume {
        id: Option<String>,
        #[arg(long, default_value_t = 0)]
        add_llm_calls: u64,
        #[arg(long)]
        json: bool,
    },
    /// Suspend a process (a running one stops at its next step).
    Suspend {
        id: String,
        #[arg(long, default_value = "manual")]
        reason: String,
    },
    /// Keep running as a daemon, scheduling processes as they become ready.
    Serve,
    /// List processes.
    Ps,
    /// Show the event log (optionally for one process).
    Log {
        id: Option<String>,
        #[arg(long)]
        kind: Option<String>,
    },
    /// Persistent memory.
    Mem {
        #[command(subcommand)]
        cmd: MemCmd,
    },
    /// Maintenance pass: deduplicate memory and, if enough changed, run the
    /// background consolidator (an LLM process with memory-only capabilities).
    Maintain {
        /// Schedule consolidation even below the usual threshold.
        #[arg(long)]
        force: bool,
    },
    /// Runtime policy: show, history, propose, promote a canary, roll back.
    Policy {
        #[command(subcommand)]
        cmd: PolicyCmd,
    },
    /// Self-improvement proposals: list, generate (optimizer), evaluate, approve.
    Proposals {
        #[command(subcommand)]
        cmd: ProposalCmd,
    },
    /// Verify the event log hash chain.
    Verify,
    /// Rebuild all projections (and rendered memory) from the event log.
    Rebuild,
}

#[derive(Subcommand)]
enum PolicyCmd {
    /// Active policy, canary and recent evaluation stats.
    Show,
    /// Activations and rollbacks, oldest first.
    History,
    /// Propose a policy from a JSON file (fields: default_model, routes, bg_model,
    /// reuse_enabled, retrieval_limit).
    Propose {
        file: PathBuf,
        #[arg(long)]
        hypothesis: String,
        #[arg(long, default_value = "cost")]
        target: String,
    },
    /// Make the running canary the active policy.
    Promote,
    /// Drop the canary, or re-activate the previous policy.
    Rollback {
        #[arg(long, default_value = "manual rollback")]
        reason: String,
    },
}

#[derive(Subcommand)]
enum ProposalCmd {
    List,
    /// Show one proposal with its policy and evaluation report.
    Show { id: String },
    /// Run the optimizer process (reads stats, may propose; cannot activate).
    Generate {
        #[arg(long)]
        model: Option<String>,
    },
    /// Run the suite under baseline and candidate and apply the gates.
    Evaluate {
        id: String,
        #[arg(long, default_value = "bench/tasks")]
        suite: PathBuf,
        #[arg(long, default_value_t = 1)]
        reps: usize,
    },
    /// Activate a proposal (requires passed gates unless --force; recorded either way).
    Approve {
        id: String,
        /// Activate for only this fraction of new processes, e.g. 0.2.
        #[arg(long)]
        canary: Option<f64>,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum MemCmd {
    /// Graph-aware search; mode is inferred from the wording unless given.
    Search {
        query: String,
        #[arg(long)]
        mode: Option<String>,
    },
    Recent,
    Core,
    /// Paragraphs that mention an entity, e.g. `mem entity Atlas`.
    Entity { name: String },
    /// Committed memory batches, newest first.
    Batches,
    /// Undo a committed batch (refused if anything it touched changed since).
    Undo { batch_id: String },
}

fn provider(name: &str) -> Result<Arc<dyn LlmProvider>> {
    Ok(match name {
        "openrouter" => Arc::new(OpenRouter::from_env()?),
        "demo" => Arc::new(MockProvider::new(|req| {
            // Offline demo "model": look around once, then answer.
            let results = script::tool_results(req);
            if results.is_empty() {
                script::call("shell", json!({"cmd": "ls -la | head -20"}))
            } else {
                script::finish(&format!("demo model saw:\n{}", results.last().unwrap()))
            }
        })),
        other => anyhow::bail!("unknown provider '{other}' (use openrouter or demo)"),
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = Store::open(&cli.home)?;
    let rt = |store: Arc<Store>| -> Result<Arc<Runtime>> {
        Ok(Runtime::with(store, provider(&cli.provider)?, cli.concurrency, cli.verbose))
    };
    match cli.cmd {
        Cmd::Run { objective, model, workspace, llm_calls, detach, json } => {
            let pid = kernel::submit(
                &store,
                ProcSpec {
                    objective,
                    model,
                    workspace,
                    caps: default_caps(),
                    budget: Budget { llm_calls, ..Budget::default() },
                    parent: None,
            background: false,
            policy: None,
                },
            )?;
            if !json {
                println!("process {pid}");
            }
            if !detach {
                let t = Instant::now();
                rt(store.clone())?.run_until_idle().await?;
                report(&store, &pid, json, t.elapsed().as_millis() as u64)?;
            } else if json {
                println!("{}", json!({"process_id": pid, "state": "ready"}));
            }
        }
        Cmd::Resume { id, add_llm_calls, json } => {
            if let Some(id) = &id {
                kernel::resume(&store, id, add_llm_calls)?;
            }
            let t = Instant::now();
            rt(store.clone())?.run_until_idle().await?;
            match &id {
                Some(id) => report(&store, id, json, t.elapsed().as_millis() as u64)?,
                None => print_ps(&store)?,
            }
        }
        Cmd::Suspend { id, reason } => {
            kernel::suspend(&store, &id, &reason)?;
            println!("suspended {id}");
        }
        Cmd::Serve => {
            eprintln!("acos: serving from {}", cli.home.display());
            let runtime = rt(store.clone())?;
            let cfg = ConsolidationConfig { model: cli.bg_model.clone(), min_changes: 5, max_paragraphs: 40 };
            let mut last_maintenance = Instant::now();
            loop {
                runtime.run_until_idle().await?;
                if last_maintenance.elapsed() >= std::time::Duration::from_secs(60) {
                    let r = maintenance::tick(&store, &cfg)?;
                    if cli.verbose && r != json!({"dedupe_batch": null, "consolidator": null}) {
                        eprintln!("acos: maintenance {r}");
                    }
                    last_maintenance = Instant::now();
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
        Cmd::Policy { cmd } => match cmd {
            PolicyCmd::Show => println!("{}", serde_json::to_string_pretty(&eval::stats_report(&store)?)?),
            PolicyCmd::History => {
                for e in store.events(None, Some("policy."))? {
                    if e.kind != "policy.proposed" {
                        println!("{:>6} {} {}", e.seq, e.kind, e.payload);
                    }
                }
            }
            PolicyCmd::Propose { file, hypothesis, target } => {
                let body: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
                let ev = policy::propose_event(&store, "user", &body, &hypothesis, &target)?;
                let id = ev.payload["proposal_id"].as_str().unwrap_or("").to_string();
                store.commit_one(ev)?;
                println!("{id}");
            }
            PolicyCmd::Promote => println!("active: {}", policy::promote(&store, "user")?),
            PolicyCmd::Rollback { reason } => println!("active: {}", policy::rollback(&store, &reason)?),
        },
        Cmd::Proposals { cmd } => match cmd {
            ProposalCmd::List => {
                for p in policy::proposals(&store)? {
                    println!("{}", eval::proposal_summary(&p));
                }
            }
            ProposalCmd::Show { id } => {
                let p = eval::require_proposal(&store, &id)?;
                println!("{}", eval::proposal_summary(&p));
                println!("{}", serde_json::to_string_pretty(&policy::get(&store, &id)?)?);
                if let Some(r) = p.report {
                    println!("{}", serde_json::to_string_pretty(&json!({"gates": r["gates"],
                        "baseline": {"train": r["baseline"]["train"], "heldout": r["baseline"]["heldout"]},
                        "candidate": {"train": r["candidate"]["train"], "heldout": r["candidate"]["heldout"]}}))?);
                }
            }
            ProposalCmd::Generate { model } => {
                let active = policy::active_version(&store)?;
                let model = model.unwrap_or(policy::get(&store, &active)?.bg_model);
                let pid = kernel::submit(&store, eval::optimizer_spec(&store, &model)?)?;
                rt(store.clone())?.run_until_idle().await?;
                report(&store, &pid, false, 0)?;
            }
            ProposalCmd::Evaluate { id, suite, reps } => {
                let r = eval::evaluate_proposal(&store, provider(&cli.provider)?, &id, &suite, reps).await?;
                println!("{}", serde_json::to_string_pretty(&r["gates"])?);
            }
            ProposalCmd::Approve { id, canary, force } => {
                policy::approve(&store, &id, canary, force, "user")?;
                match canary {
                    Some(f) => println!("{id} active as canary for {:.0}% of new processes", f * 100.0),
                    None => println!("{id} is now the active policy"),
                }
            }
        },
        Cmd::Maintain { force } => {
            let cfg = ConsolidationConfig {
                model: cli.bg_model.clone(),
                min_changes: if force { 1 } else { 5 },
                max_paragraphs: 40,
            };
            let r = maintenance::tick(&store, &cfg)?;
            println!("{r}");
            if let Some(pid) = r["consolidator"].as_str() {
                rt(store.clone())?.run_until_idle().await?;
                report(&store, pid, false, 0)?;
            }
        }
        Cmd::Ps => print_ps(&store)?,
        Cmd::Log { id, kind } => {
            for e in store.events(id.as_deref(), kind.as_deref())? {
                let pid = e.process_id.as_deref().map(|p| &p[p.len().saturating_sub(6)..]).unwrap_or("-");
                let payload = acos::gateway::clip(&e.payload.to_string(), 300);
                println!("{:>5} {:<6} {:<22} {}", e.seq, pid, e.kind, payload);
            }
        }
        Cmd::Mem { cmd } => match cmd {
            MemCmd::Search { query, mode } => {
                let mode = mode.as_deref().and_then(graph::Mode::parse);
                println!("{}", graph::retrieve(&store, &query, mode, 10)?.render());
            }
            MemCmd::Entity { name } => {
                println!("{}", memory::format_paragraphs(&graph::mentions_of(&store, &acos::util::entity_id(&name))?))
            }
            MemCmd::Batches => {
                for (b, origin, n, seq) in maintenance::batches(&store, 30)? {
                    println!("{seq:>6} {b} {n:>3} op(s)  {origin}");
                }
            }
            MemCmd::Undo { batch_id } => println!("undone by {}", maintenance::undo(&store, &batch_id)?),
            MemCmd::Recent => println!("{}", memory::format_paragraphs(&memory::recent(&store, 10)?)),
            MemCmd::Core => println!("{}", memory::core(&store)?),
        },
        Cmd::Verify => println!("ok: {} events, hash chain intact", store.verify_chain()?),
        Cmd::Rebuild => {
            let n = store.rebuild_projections()?;
            memory::render(&store)?;
            println!("rebuilt projections from {n} events");
        }
    }
    Ok(())
}

fn print_ps(store: &Store) -> Result<()> {
    println!("{:<42} {:<10} {:>9} {:>7} {:>6}  OBJECTIVE", "ID", "STATE", "LLM", "TOOLS", "REUSE");
    for p in kernel::list_processes(store, None)? {
        let obj: String = p.objective.chars().take(50).collect();
        println!(
            "{:<42} {:<10} {:>4}/{:<4} {:>7} {:>6}  {}{}",
            p.id,
            p.state,
            p.usage.llm_calls,
            p.budget.llm_calls,
            p.usage.tool_calls,
            p.usage.reused_calls,
            obj,
            p.state_detail.map(|d| format!("  [{d}]")).unwrap_or_default()
        );
    }
    Ok(())
}

fn report(store: &Store, pid: &str, as_json: bool, wall_ms: u64) -> Result<()> {
    let p = kernel::get_process(store, pid)?;
    let (_, _, status, result) = kernel::task_info(store, &p.task_id)?;
    // Totals include every descendant process (children spawned by this one).
    let all = kernel::list_processes(store, None)?;
    let mut tree = vec![p.id.clone()];
    let mut i = 0;
    while i < tree.len() {
        let cur = tree[i].clone();
        tree.extend(all.iter().filter(|q| q.parent_id.as_deref() == Some(&cur)).map(|q| q.id.clone()));
        i += 1;
    }
    let mut tot = kernel::Usage::default();
    for q in all.iter().filter(|q| tree.contains(&q.id)) {
        let u = &q.usage;
        tot.llm_calls += u.llm_calls;
        tot.tool_calls += u.tool_calls;
        tot.reused_calls += u.reused_calls;
        tot.tokens_in += u.tokens_in;
        tot.tokens_cached += u.tokens_cached;
        tot.tokens_out += u.tokens_out;
        tot.cost_usd += u.cost_usd;
    }
    if as_json {
        let v = json!({
            "process_id": p.id, "state": p.state, "state_detail": p.state_detail, "model": p.model,
            "answer": if status == "done" { result.clone() } else { None },
            "wall_ms": wall_ms, "processes": tree.len(),
            "llm_calls": tot.llm_calls, "tool_calls": tot.tool_calls, "reused_calls": tot.reused_calls,
            "tokens_in": tot.tokens_in, "tokens_cached": tot.tokens_cached, "tokens_out": tot.tokens_out, "cost_usd": tot.cost_usd,
        });
        println!("{v}");
        return Ok(());
    }
    println!(
        "state: {}{} | llm calls {} | tool calls {} (reused {}) | tokens {} | ${:.4} | {} process(es)",
        p.state,
        p.state_detail.map(|d| format!(" ({d})")).unwrap_or_default(),
        tot.llm_calls,
        tot.tool_calls,
        tot.reused_calls,
        tot.tokens_in + tot.tokens_out,
        tot.cost_usd,
        tree.len()
    );
    if status == "done" {
        println!("\n{}", result.unwrap_or_default());
    }
    Ok(())
}
