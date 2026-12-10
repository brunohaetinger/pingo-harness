<p align="center">
  <img src="assets/logo.svg" alt="ACOS — Autonomous Agent Runtime" width="600"/>
</p>

<p align="center">
  <strong>English</strong> · <a href="README.pt-BR.md">Português (BR)</a> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <em>A persistent, event-sourced Rust runtime for autonomous LLM cognitive processes:<br/>the model decides how to solve the problem; the runtime remembers, protects, measures, and never pays twice for the same decision.</em>
</p>

> **Naming:** ACOS is a brand name. It is an *agent runtime* that borrows OS-inspired abstractions (processes, scheduler, memory hierarchy, capabilities, syscall-like tool interface); it runs in user space on top of the host OS and does not replace it.

---

## Why ACOS?

Most coding-agent harnesses treat every session as a disposable chat loop: they send dozens of unused tool schemas on every turn, re-solve identical sub-tasks from scratch, lose state on crashes, and store memory in unverified text dumps.

ACOS unifies **9 recent research papers (2025–2026)** into a single, cohesive Rust runtime built around **one structural invariant**:

> **An append-only, hash-chained event log (SQLite WAL) is the single source of truth.**  
> Processes, persistent memory, knowledge graphs, executable decision graphs (EDGs), and evaluation metrics are all deterministic, rebuildable projections of that log.

---

## Research Foundations & Methodology

ACOS synthesizes complementary ideas from frontier agent systems while resolving their tensions:

| Research Paper | Core Idea Adopted in ACOS | How ACOS Implements It |
|---|---|---|
| **Freehand** *(arXiv:2612.02442)* | Minimal ReAct loop, short prompt, resource `[meter]`; let the model decide the workflow. | `src/runtime.rs`: no hardcoded plan/todo cages; per-turn `[meter]` showing calls, tokens, and USD cost. |
| **HarnessTax** *(arXiv:2612.05657)* | Unused tool schemas inflate cost up to 2–3× without improving accuracy; ~4 core tools sit on the Pareto frontier. | `src/gateway.rs`: **on-demand tool loading** — default coding tasks expose only **4 tools** (`read_file`, `edit_file`, `shell`, `finish`); memory/IPC tools load only when relevant. |
| **HarnessMinusMinus** *(arXiv:2610.32813)* | Don't pay twice for the same resolved decision; mine Executable Decision Graphs (EDGs) with guarded reuse & certificates. | `src/edg.rs` & `src/util.rs`: workspace-portable `task_fingerprint` + **file-scoped content guards** (for `read_file`, `edit_file`, and `shell`), replaying certified steps and final answers in **0 LLM calls (~70ms)**. |
| **SoMem** *(arXiv:2611.11929)* | Agent-organized Markdown memory with immutable Source provenance and deterministic validation. | `src/memory.rs`: `topics/*.md` + `core.md` where every factual paragraph must cite `[task/receipt evt_...]`; invalid batches are rejected atomically; exact batch `undo`. |
| **MAGMA** *(arXiv:2601.03236)* | Multi-graph retrieval (temporal, causal, semantic, entity) routed by question intent. | `src/graph.rs`: zero-LLM intent router (`what` / `why` / `when` / `who`) + BM25/entity anchors + weighted beam traversal over typed edges. |
| **Cache Engineering for Agents** *(arXiv:2610.28577)* | Mutating earlier messages breaks provider prefix KV caches and triggers costly re-prefills. | `src/runtime.rs` & `src/llm.rs`: Anthropic prompt-cache breakpoints on system + last stable message; compaction only triggers above ~40k tokens so short/medium tasks keep 100% prefix cache stability. |
| **Context Bookmarking** *(arXiv:2612.12493)* | Recoverable context compression via deterministic pointers instead of lossy summarization. | `src/runtime.rs`: pruned tool outputs keep their `[receipt evt_...]` bookmark and are recoverable on demand via `read_receipt(event_id)`. |
| **Aeon / AEON** *(arXiv:2601.15311, SSRN 7224638)* | Persistent user-space cognitive substrate with WAL, processes, budgets, capabilities, and IPC. | `src/kernel.rs` & `src/store.rs`: multi-process scheduler, attenuated capabilities on `spawn`, durable IPC mailboxes, `SIGKILL` crash recovery without re-running completed side effects, and `bwrap` sandboxing. |
| **Governed Self-Improvement** *(M8)* | Separate *proposing* optimizations from *deploying* them, with held-out gates and automatic rollback. | `src/policy.rs` & `src/eval.rs`: versioned routing policy (`--model auto` routes Haiku/Sonnet/Opus by task complexity), held-out benchmark gates, canary rollouts, and auto-rollback on regression. |

---

## Architecture at a Glance

```mermaid
flowchart TB
    U["User / CLI / Daemon"] --> K["Cognitive Kernel<br/>(processes, budgets, capabilities, IPC)"]
    K --> CE["Cognitive Engine<br/>(minimal ReAct loop + meter + on-demand tools)"]
    CE --> ROUTER["Policy Router<br/>(--model auto: Haiku / Sonnet / Opus)"]
    ROUTER --> LLM["LLM Provider<br/>(OpenRouter + Prefix Cache)"]
    CE --> GW["Execution Gateway<br/>(capability check + bwrap sandbox)"]
    GW <--> EDG["EDG Store<br/>(file-scoped guards + 0-call replay)"]
    GW --> VAL["Deterministic Validator"]
    VAL --> MEM["SoMem + MAGMA<br/>(topics/*.md + FTS5 + typed graph)"]
    K & CE & GW & MEM --> LOG[("Append-Only Event Log<br/>SQLite WAL + Hash Chain")]
```

Every tool call is strictly separated into four immutable events:
`exec.intent` → `exec.decision` → `exec.finished` → `exec.receipt` (with pre/post state hashes).

---

## Visual Benchmark Results

All benchmarks compare **ACOS** against **Claude Code (`--bare`, 3 tools, no hooks/CLAUDE.md)** using the **same underlying models via OpenRouter**. Full raw tables and methodology are in [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md).

### 1. Optimization Journey on `tasks-hard` (Sonnet 5.5, 5 hard coding tasks, fresh mode)

<p align="center">
  <img src="assets/chart-evolution.svg" alt="ACOS Optimization Evolution on tasks-hard" width="880"/>
</p>

| Run | Pass Rate | Median Wall | Median Cost | Total Tok In | Median Tok In |
|---|---:|---:|---:|---:|---:|
| ACOS v0 (Baseline, shell-only, 7 tools) | 80% (4/5) | 29.7s | $0.0604 | 124.2k | 31.3k |
| ACOS v1 (+ `read_file`/`edit_file`) | **100% (5/5)** | 21.3s | $0.0442 | 124.6k | 13.8k |
| **ACOS v2 (+ 4-tool on-demand & cache-safe)** | **100% (5/5)** | **20.7s** | **$0.0391** | **72.7k (−42%)** | **9.7k** |
| Claude Code `--bare` | 100% (5/5) | 15.0s | $0.0264* | 60.8k | 10.8k |

*\*Claude Code reports Anthropic list pricing (`costBasis: "list"`); ACOS reports OpenRouter billed cost.*

### 2. ACOS Across 4 Operating Regimes

<p align="center">
  <img src="assets/chart-strengths.svg" alt="ACOS vs Claude Code Across 4 Regimes" width="880"/>
</p>

| Regime | ACOS | Claude Code (`--bare`) | Result |
|---|---|---|---|
| **Smart Auto-Routing** (`--model auto`, 6 tasks) | **100% pass · $0.0390 · 39.0s** | 100% pass · $0.0484 · 41.9s | **ACOS −19% cheaper & −7% faster** |
| **Frontier Model** (`Opus 5.5`, `tasks-hard`) | **100% pass · $0.1127 med** | 100% pass · $0.1007 med | **ACOS wins/ties 3 of 5 tasks** |
| **Cross-Workspace EDG Reuse** (3 distinct repos) | **100% pass · $0.0027/task · 0.07s med** | 100% pass · $0.0064/task · 5.3s med | **ACOS 2.4× cheaper, 0 LLM calls on repos 2–3** |
| **Multi-Session Memory Recall** (new workspace) | **100% PASS · 2.9s** | 0% FAIL (stateless) · 5.7s | **Only ACOS recalls cross-session facts** |

---

## Quick Start

### Build & Test (40 automated acceptance & hardening tests, offline)

```bash
cargo test
cargo build --release
```

### Run with an LLM (OpenRouter)

```bash
export OPENROUTER_API_KEY=...
# Smart routing (Haiku for simple tasks, Sonnet default, Opus for hard tasks):
./target/release/acos -v run "describe this repository" --workspace .

# Or force a specific model:
./target/release/acos -v run "fix the parser bug" --workspace . --model anthropic/claude-opus-5.5
```

### Run Offline Demo (no API key required)

```bash
cargo run -- --provider demo -v run "list files" --workspace .
```

### Run Benchmarks

```bash
# 1. Hard coding suite (Sonnet 5.5)
bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh

# 2. Frontier model (Opus 5.5)
BENCH_CONFIG=bench/config-opus.env bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh

# 3. Smart auto-routing (--model auto)
BENCH_CONFIG=bench/config-auto.env bench/run.sh -S tasks -H acos,claude -n 1 -m fresh

# 4. ACOS-native strengths (cross-workspace EDG reuse + multi-session memory)
bash bench/run_acos_strength.sh
```

---

## Documentation

| Document | Contents |
|---|---|
| [`docs/A-research-comparison.md`](docs/A-research-comparison.md) | Critical comparison of Freehand, HarnessMM, Aeon/AEON, SoMem, and MAGMA |
| [`docs/B-architecture.md`](docs/B-architecture.md) | Subsystems, control/data flows, lifecycle, memory, IPC, security boundaries |
| [`docs/C-data-models.md`](docs/C-data-models.md) | Rust + SQLite event-sourced schemas |
| [`docs/D-runtime.md`](docs/D-runtime.md) | Seven step-by-step runtime scenarios |
| [`docs/E-self-improvement.md`](docs/E-self-improvement.md) | Metrics, evaluation gates, canary rollouts, rollback |
| [`docs/F-roadmap.md`](docs/F-roadmap.md) | Milestones M0–M10 with acceptance criteria |
| [`docs/G-prototype.md`](docs/G-prototype.md) | Implemented prototype structure, CLI commands, and verification matrix |
| [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md) | Full optimization, Opus 5.5, auto-routing, and ACOS-strength benchmark report |

> **Sandbox note:** On Linux, `shell` runs inside `bwrap` (workspace RW, rest of filesystem RO, home hidden, network disabled). If `bwrap` is unavailable, ACOS falls back with a warning recorded in every receipt.
