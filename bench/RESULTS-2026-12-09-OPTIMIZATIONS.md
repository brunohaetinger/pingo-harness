# Benchmark Report — Optimizations, Opus 5.5, Auto-Routing & ACOS Strengths (2026-12-09)

This report documents the iterative optimization of ACOS after the initial `tasks-hard` benchmark exposed a ~1.8–2× cost/latency gap vs. Claude Code (`--bare`) on Sonnet 5.5, followed by evaluations on **Opus 5.5**, **Smart Policy Auto-Routing (`--model auto`)**, and **ACOS-native workloads** (cross-workspace EDG reuse and multi-session persistent memory).

![ACOS Optimization Evolution](../assets/chart-evolution.svg)

---

## 1. What Was Changed (v0 → v1 → v2)

| Version | Changes | Research Basis |
|---|---|---|
| **v0 (Baseline)** | `shell`-only file editing (`cat <<'EOF'`, `python -c`), 7 tool schemas always sent, empty memory sections injected, synchronous full-workspace BLAKE3 hash twice per shell call, literal `task_fingerprint(goal, workspace)`. | Initial M1–M8 prototype (`RESULTS-2026-12-09.md`) |
| **v1 (File Tools & Portable EDGs)** | Added workspace-confined `read_file` & `edit_file` with file-level guards (`file_state`); made `task_fingerprint` workspace-portable; moved `workspace_hash` to `spawn_blocking`; omitted empty memory sections from `initial_context`. | HarnessMM (content-addressed guards) + Freehand (minimal prompt) |
| **v2 (HarnessTax & Cache-Safe Compaction)** | 1) **File-scoped `shell` guards** (`shell_guard_files` with safe fallback to `workspace_hash`). 2) **On-demand tool loading** (4 core tools by default: `read_file`, `edit_file`, `shell`, `finish`; memory/IPC tools exposed only when relevant). 3) **Prefix-cache-safe compaction** (only triggers above ~40k tokens) + deterministic `read_receipt(event_id)` recovery. 4) **Default Haiku/Sonnet/Opus policy routing** for `--model auto`. | [HarnessTax (arXiv:2612.05657)](https://arxiv.org/abs/2612.05657), [Cache Engineering for Agents (arXiv:2610.28577)](https://arxiv.org/abs/2610.28577), [Context Bookmarking (arXiv:2612.12493)](https://arxiv.org/abs/2612.12493) |

---

## 2. `tasks-hard` Evolution — Sonnet 5.5 (`fresh` mode, 5 tasks)

Same underlying model (`anthropic/claude-sonnet-5.5` via OpenRouter). Claude Code ran with `--bare`, `--strict-mcp-config`, `--disable-slash-commands` (3 tools, no hooks/CLAUDE.md).

| Run | Pass | Median Wall | Total Wall | Median Cost | Total Cost | Median Calls | Median Tok In | Total Tok In |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| ACOS v0 (`162458`) | 4/5 (80%) | 29.7s | 121.6s | $0.0604 | $0.2348 | 5 | 31.3k | 124.2k |
| ACOS v1 (`170234`) | 5/5 (100%) | 21.3s | 115.0s | $0.0442 | $0.2624 | 4 | 13.8k | 124.6k |
| **ACOS v2 (`181209`+`181504`)** | **5/5 (100%)** | **20.7s** | **102.8s** | **$0.0391** | **$0.2046** | **4** | **9.7k** | **72.7k** |
| Claude Code (`181209`+`181504`) | 5/5 (100%) | 15.0s | 83.9s | $0.0264* | $0.1379* | 3 | 10.8k | 60.8k |

*\*Note: Claude Code reports `costBasis: "list"` (Anthropic first-party list pricing), while ACOS reports OpenRouter billed cost.*

**Impact of v0 → v2 on Sonnet 5.5:**
- **Pass rate:** 80% → **100%**
- **Total input tokens:** 124.2k → **72.7k (−42%)**; median input tokens (**9.7k**) is now **lower than Claude Code (10.8k)**.
- **Median cost:** $0.0604 → **$0.0391 (−35%)**.
- **Median wall time:** 29.7s → **20.7s (−30%)**.
- On `slow-sessions`, ACOS v2 beat Claude Code on every metric: **14.8s / $0.0259 / 3 calls / 7.2k tok_in** vs **24.9s / $0.0264 / 5 calls / 16.1k tok_in**.

---

## 3. Frontier Model Test — **Opus 5.5** on `tasks-hard` (`fresh` mode)

Config: `bench/config-opus.env` (`anthropic/claude-opus-5.5`), raw data `20261209-170408`.

| Task | ACOS Pass | ACOS Wall | ACOS Cost | ACOS Calls | Claude Pass | Claude Wall | Claude Cost | Claude Calls |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `expr-eval` | ✓ | 183.2s | $0.1634 | 7 | ✓ | 37.8s | $0.1007 | 3 |
| `ledger-reconcile` | ✓ | **37.0s** | **$0.1127** | 4 | ✓ | 39.2s | $0.1252 | 4 |
| `room-booking` | ✓ | **17.5s** | **$0.0465** | **3** | ✓ | 26.1s | $0.0581 | 5 |
| `slow-sessions` | ✓ | 43.4s | $0.0989 | 5 | ✓ | 30.5s | $0.0662 | 4 |
| `todo-migration` | ✓ | **51.3s** | $0.1617 | **5** | ✓ | 51.5s | $0.1606 | 6 |
| **Median / Total** | **5/5** | **43.4s / 332.4s** | **$0.1127 / $0.5832** | **5** | **5/5** | **37.8s / 185.1s** | **$0.1007 / $0.5108** | **4** |

Confirming the Freehand finding, moving from Sonnet to Opus narrowed the median cost gap to **+12%** ($0.1127 vs $0.1007), with ACOS beating or tying Claude Code on **3 of 5 tasks** (`room-booking`, `ledger-reconcile`, `todo-migration`) while running inside a `bwrap` sandbox with full event-log auditing.

---

## 4. Smart Policy Routing (`--model auto`) on `tasks` (`fresh` mode)

Config: `bench/config-auto.env` (ACOS uses `Policy::default()` routing simple tasks to Haiku 5.5, general tasks to Sonnet 5.5, hard tasks to Opus 5.5; Claude Code uses Sonnet 5.5). Raw data: `20261209-181209` + `20261209-181506`.

| Task | ACOS (`--model auto`) | Claude Code (Sonnet 5.5) |
|---|---|---|
| `csv-summary` | ✓ · **6.3s** · $0.0123 | ✓ · 7.0s · $0.0099 |
| `fix-median` | ✓ · **4.4s** · $0.0082 | ✓ · 7.1s · $0.0081 |
| `implement-slugify` *(→ Haiku 5.5)* | ✓ · 9.1s · **$0.0012** | ✓ · 8.9s · $0.0118 |
| `log-5xx` | ✓ · **4.6s** · $0.0069 | ✓ · 6.0s · $0.0051 |
| `pagination-bug` | ✓ · **5.7s** · $0.0092 | ✓ · 6.1s · $0.0066 |
| `rename-refactor` *(→ Haiku 5.5)* | ✓ · 8.9s · **$0.0012** | ✓ · 6.8s · $0.0069 |
| **Total (6 tasks)** | **6/6 · 39.0s · $0.0390 (−19%)** | **6/6 · 41.9s · $0.0484** |

---

## 5. ACOS-Strength Benchmark (`bench/run_acos_strength.sh`, Sonnet 5.5)

Measures the two architectural capabilities ACOS was built for:
- **Scenario A (`cross-ws-edg`):** 3 **distinct** repository directories (different paths + different unrelated config files) sharing the same buggy `paginate.py`. ACOS's file-scoped guards allow full EDG replay across workspaces.
- **Scenario B (`multi-session-mem`):** Session 1 reads `config_notes.txt` and records operational facts with provenance; Session 2 opens in an **empty workspace** and must produce `answer.json` from persistent memory.

Raw data: `acos-strength-20261209-181209`.

| Scenario | Harness | Pass | Median Wall | Median Cost | Cost / Pass | Median Calls | Reused Steps |
|---|---|---:|---:|---:|---:|---:|---:|
| **A — Cross-WS EDG** (3 repos) | **ACOS** | **3/3** | **0.07s** *(ws2/ws3)* | **$0.0000** | **$0.0027** | **0** | **4** |
| **A — Cross-WS EDG** (3 repos) | Claude Code | 3/3 | 5.34s | $0.0064 | $0.0064 | 3 | 0 |
| **B — Multi-Session Recall** | **ACOS** | **100%** | **2.9s** | **$0.0053** | **$0.0053** | **2** | 0 |
| **B — Multi-Session Recall** | Claude Code | **0% (FAIL)** | 5.7s | $0.0046 | — | 2 | 0 |

![ACOS vs Claude Code Across 4 Regimes](../assets/chart-strengths.svg)
