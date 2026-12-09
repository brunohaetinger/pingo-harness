use acos::kernel::{self, default_caps, Budget, ProcSpec};
use acos::llm::{script, LlmProvider, MockProvider, OpenRouter};
use acos::memory;
use acos::runtime::Runtime;
use acos::store::Store;
use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "acos", about = "ACOS prototype: persistent, event-sourced runtime for cognitive processes")]
struct Cli {
    /// Data directory (event log, memory). Env: ACOS_HOME.
    #[arg(long, env = "ACOS_HOME", default_value = ".acos", global = true)]
    home: PathBuf,
    /// LLM provider: openrouter (needs OPENROUTER_API_KEY) or demo (offline scripted model).
    #[arg(long, env = "ACOS_PROVIDER", default_value = "openrouter", global = true)]
    provider: String,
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
        /// OpenRouter model id. Env: ACOS_MODEL.
        #[arg(long, env = "ACOS_MODEL", default_value = "anthropic/claude-sonnet-5.5")]
        model: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        #[arg(long, default_value_t = 40)]
        llm_calls: u64,
        /// Submit without running (start it later with `resume` or `serve`).
        #[arg(long)]
        detach: bool,
    },
    /// Recover interrupted processes and run everything runnable. With an id,
    /// also resume that suspended/waiting process (optionally adding budget).
    Resume {
        id: Option<String>,
        #[arg(long, default_value_t = 0)]
        add_llm_calls: u64,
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
    /// Verify the event log hash chain.
    Verify,
    /// Rebuild all projections (and rendered memory) from the event log.
    Rebuild,
}

#[derive(Subcommand)]
enum MemCmd {
    Search { query: String },
    Recent,
    Core,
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
        Cmd::Run { objective, model, workspace, llm_calls, detach } => {
            let pid = kernel::submit(
                &store,
                ProcSpec {
                    objective,
                    model,
                    workspace,
                    caps: default_caps(),
                    budget: Budget { llm_calls, ..Budget::default() },
                    parent: None,
                },
            )?;
            println!("process {pid}");
            if !detach {
                rt(store.clone())?.run_until_idle().await?;
                report(&store, &pid)?;
            }
        }
        Cmd::Resume { id, add_llm_calls } => {
            if let Some(id) = &id {
                kernel::resume(&store, id, add_llm_calls)?;
            }
            rt(store.clone())?.run_until_idle().await?;
            if let Some(id) = &id {
                report(&store, id)?;
            } else {
                print_ps(&store)?;
            }
        }
        Cmd::Serve => {
            eprintln!("acos: serving from {}", cli.home.display());
            rt(store)?.serve(std::time::Duration::from_secs(1)).await?;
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
            MemCmd::Search { query } => println!("{}", memory::format_paragraphs(&memory::search(&store, &query, 10)?)),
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

fn report(store: &Store, pid: &str) -> Result<()> {
    let p = kernel::get_process(store, pid)?;
    let (_, _, status, result) = kernel::task_info(store, &p.task_id)?;
    println!(
        "state: {}{} | llm calls {} | tool calls {} (reused {}) | tokens {} | ${:.4}",
        p.state,
        p.state_detail.map(|d| format!(" ({d})")).unwrap_or_default(),
        p.usage.llm_calls,
        p.usage.tool_calls,
        p.usage.reused_calls,
        p.usage.tokens_in + p.usage.tokens_out,
        p.usage.cost_usd
    );
    if status == "done" {
        println!("\n{}", result.unwrap_or_default());
    }
    Ok(())
}
