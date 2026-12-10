# Benchmark: ACOS vs. omp vs. Claude Code

Small, reproducible comparison on offline coding and data tasks with automatic pass/fail checks.
First real run: [RESULTS-2026-12-09.md](RESULTS-2026-12-09.md). The adapters were verified with `probe.sh` on omp 19.4.9 and Claude Code 2.1.326 (via OpenRouter).

## Tasks

| Task | Kind | What the checker verifies |
|---|---|---|
| `fix-median` | bug fix guided by failing tests | the tests pass, plus hidden cases; the test file is unchanged |
| `implement-slugify` | implement a function from its docstring | hidden table of edge cases (accents, non-Latin text, truncation) |
| `csv-summary` | data processing | `summary.json` matches the reference aggregation, including skipped malformed rows |
| `log-5xx` | log analysis | `answer.txt` holds the right IP |
| `pagination-bug` | bug fix from a symptom report, no tests given | hidden tests over every page size; the CLI still works |
| `rename-refactor` | multi-file rename | no `calc` left anywhere, no alias, tests and hidden checks pass |

### Hard suite (`tasks-hard/`)

The first suite turned out too easy (every harness passed every run). `tasks-hard/` is meant to separate them:
precise specs with many edge cases, hidden randomized checks, and traps that a plausible-but-careless solution hits.

| Task | Kind | What the checker verifies |
|---|---|---|
| `expr-eval` | implement a parser from a spec | matches Python's own result (value *and* type) on 3,000 hidden random expressions plus fixed precedence/unary/`**` cases; 25 malformed inputs raise `ValueError`; no `eval`/`exec`/`compile`/`ast` |
| `room-booking` | three bugs described only by symptoms | each bug is caught on its own (adjacency, unsorted bookings in `free_slots`, cancel by list index, reused ids), plus a randomized model check; the visible tests already pass on the buggy code |
| `slow-sessions` | performance without changing output | byte-identical output to the original O(n²) code on hidden inputs (exact 30-minute gaps, ties, **mixed UTC offsets**, so sorting timestamps as text fails) and 200k events in under 3 s |
| `ledger-reconcile` | messy data processing from a spec | exact JSON on the sample and 3 hidden generated datasets: BOM, European amounts, D/C signs, quoted thousands, ±2-day window with tie-breaks, error line numbers |
| `todo-migration` | multi-file feature with backward compatibility | v1 files migrate on first save and are untouched by `list`; exact `list` order/format; `edit` partial updates; invalid input exits 2 without touching the file |

Calibration (see [RESULTS-2026-12-09.md](RESULTS-2026-12-09.md)): with Sonnet 5.5 and Haiku 5.5 every harness
still solved all five tasks once; the suite separates them on cost and time, not yet on pass rate.

`heldout.txt` reserves `slow-sessions` and `todo-migration` for gating policy proposals. Run it with
`bench/run.sh -S tasks-hard` and `bench/validate.sh tasks-hard`.

Each task is a folder `tasks/<name>/` (or `tasks-hard/<name>/`) with:
- `prompt.md`: the objective, given verbatim to every harness.
- `setup/`: the starting workspace.
- `check.sh`: exits 0 if the task is solved. It runs inside the workspace, and `$TASK_DIR` points at hidden files.
- `solution/`: a reference fix, used only by `validate.sh`.

All tasks use only the Python standard library and need no network access, because the ACOS sandbox has none.

## Steps

```bash
bench/validate.sh
```
Checks the checkers, with no model calls: each one must fail on `setup/` and pass on `setup/` plus `solution/`.

```bash
cp bench/config.env.example bench/config.env
```
Choose the models. Use the **same underlying model** in every harness. The key comes from `OPEN_ROUTER_KEY` in the repo's `.env`.

```bash
bench/probe.sh
```
Costs a few cents. Runs a trivial task once per harness to confirm CLI flags, authentication, the model id and usage parsing. Do this first: the omp model id format, the omp JSON usage format and `CLAUDE_VIA_OPENROUTER` were written from `--help` output and have **not been verified**.

```bash
bench/run.sh -n 3
```
Fresh mode: each run gets a new workspace and, for ACOS, an empty memory.

```bash
bench/run.sh -n 3 -m repeat -H acos,claude,omp
```
Repeat mode: each task is re-run in the same workspace path, reset to its initial files, and ACOS memory is kept between runs. This shows what carries over between sessions.

```bash
python3 bench/report.py bench/results/<stamp>/results.jsonl --by-task
```

Options for `run.sh`:
- `-S tasks|tasks-hard`: task suite (default `tasks`).
- `-H acos,claude,omp`: harnesses to run.
- `-t task1,task2`: subset of tasks.
- `-n`: repetitions per task.
- `-m fresh|repeat`: mode.
- `-T`: timeout per run in seconds (default 600).

Workspaces go to `$BENCH_WORK` (default `/tmp/acos-bench`), outside the repo, so agents cannot see this repository.

## Comparing fairly

- **Same model:** use one model for all harnesses. For Claude Code, either keep your login (model `CLAUDE_MODEL`) or set `CLAUDE_VIA_OPENROUTER=1` to bill through OpenRouter like the others. The second option also adds `--bare` so your hooks, plugins and CLAUDE.md are not loaded.
- **Clean configuration:**
  - Claude Code runs with `--strict-mcp-config`, an empty MCP config and `--disable-slash-commands`. Without `--bare`, your global CLAUDE.md and hooks still load, so state which setup you used.
  - Set `OMP_PROFILE` so omp uses a fresh profile instead of your settings, extensions and memory.
- **Safety:** Claude Code runs with `--dangerously-skip-permissions` and omp runs with `--approval-mode yolo`, in throwaway directories. Neither has the bwrap sandbox ACOS has. Run inside a VM or container if that matters to you.
- **Metrics are what each tool reports:**
  - "calls" means model calls for ACOS and omp, but agent turns (`num_turns`) for Claude Code.
  - Cost is OpenRouter's reported cost for ACOS and omp, and `total_cost_usd` for Claude Code.
- **Order and noise:** harness order is shuffled for each (rep, task). With 6 tasks and 3 reps, small differences are noise, so report the pass rate together with cost per *passed* task.

## Expectations

ACOS gives the model only `shell` plus memory tools, with a minimal prompt in the style of Freehand. Freehand itself reports doing worse than first-party harnesses with lower-tier models. On one-off coding tasks, expect ACOS to trail on pass rate. Its distinctive claims are guarded reuse in repeat mode (the `reused` column) and recovery and auditability, and this suite does not measure the latter two.

## Output

`bench/results/<stamp>/` (gitignored) contains:
- `results.jsonl`: one line per run.
- `<harness>/<task>/<rep>/`: `raw.json` or `raw.jsonl`, `stderr.log`, `metrics.json`, `check.log` and, for ACOS, the full event log in `acos-home/`.
