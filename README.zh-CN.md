<p align="center">
  <img src="assets/logo.svg" alt="ACOS — 自主智能体运行时" width="600"/>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.pt-BR.md">Português (BR)</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <em>面向自主 LLM 认知进程的持久化、事件溯源 Rust 运行时：<br/>模型决定如何解决问题；运行时负责记忆、安全隔离、度量，并避免为同一决策重复付费。</em>
</p>

> **命名说明：** ACOS 是品牌名称。它是一个借鉴操作系统抽象（进程、调度器、内存层次、能力、类系统调用的工具接口）的*智能体运行时*；运行在宿主操作系统的用户态之上，并不取代操作系统。

---

## 为什么构建 ACOS？

大多数代码智能体（Coding Agent）框架把每次会话都当作一次性对话循环：每轮重复发送大量未使用的工具 Schema、对相同子任务反复重新推理、进程崩溃后丢失状态，并将记忆存放在缺乏校验和溯源的纯文本中。

ACOS 将 **9 篇前沿论文（2025–2026）** 的核心思想整合进一个内聚的 Rust 运行时，围绕**唯一结构性不变量**构建：

> **仅追加、带哈希链的事件日志（SQLite WAL）是唯一事实来源（Single Source of Truth）。**  
> 进程表、持久记忆、知识图谱、可执行决策图（EDG）和评估指标，全部是由该日志确定性重建的投影。

---

## 研究基础与方法论

ACOS 吸收各篇论文的互补优势，并在工程上解决它们之间的前提冲突：

| 论文 / 来源 | 采纳的核心思想 | ACOS 中的具体实现 |
|---|---|---|
| **Freehand** *(arXiv:2612.02442)* | 极简 ReAct 循环、短提示词与资源表 `[meter]`，让模型自主决定工作流。 | `src/runtime.rs`：无硬编码 plan/todo 牢笼；每轮附带 `[meter]` 展示调用次数、Token 与美元成本。 |
| **HarnessTax** *(arXiv:2612.05657)* | 未使用的工具 Schema 会使成本膨胀 2–3 倍且不提升成功率；约 4 个核心工具处于帕累托前沿。 | `src/gateway.rs`：**按需加载工具** — 普通编码任务默认仅暴露 **4 个工具**（`read_file`、`edit_file`、`shell`、`finish`），记忆与 IPC 工具仅在相关时加载。 |
| **HarnessMinusMinus** *(arXiv:2610.32813)* | 不为已解决的决策重复付费；挖掘可执行决策图（EDG）并进行带守卫与证书的复用。 | `src/edg.rs` 与 `src/util.rs`：跨工作区可移植的 `task_fingerprint` + **文件级内容守卫**（覆盖 `read_file`、`edit_file`、`shell`），在 **0 次 LLM 调用（~70ms）** 内重放已认证步骤与最终答案。 |
| **SoMem** *(arXiv:2611.11929)* | 智能体自主组织的 Markdown 记忆，具备不可变 Source 溯源与确定性校验。 | `src/memory.rs`：`topics/*.md` + `core.md`，每条事实段落必须引用 `[task/receipt evt_...]`；非法批次整体拒绝；支持按批次精确 `undo`。 |
| **MAGMA** *(arXiv:2601.03236)* | 按问题意图路由的多图检索（时间、因果、语义、实体）。 | `src/graph.rs`：零 LLM 开销的意图路由器（`what` / `why` / `when` / `who`）+ BM25/实体锚点 + 加权束搜索（beam traversal）。 |
| **Cache Engineering for Agents** *(arXiv:2610.28577)* | 修改历史前缀会破坏推理服务端 KV / Prompt 缓存，导致昂贵的重新预填充。 | `src/runtime.rs` 与 `src/llm.rs`：在系统提示词和最后一条稳定消息上设置 Anthropic 缓存断点；上下文压缩仅在超过 ~40k Token 时触发，确保中短任务 100% 命中前缀缓存。 |
| **Context Bookmarking** *(arXiv:2612.12493)* | 通过确定性指针实现可恢复的上下文压缩，而非有损摘要。 | `src/runtime.rs`：被裁剪的工具输出保留 `[receipt evt_...]` 书签，可通过 `read_receipt(event_id)` 按需无损恢复。 |
| **Aeon / AEON** *(arXiv:2601.15311, SSRN 7224638)* | 用户态持久化认知底座，提供 WAL、进程生命周期、预算、能力（Capabilities）与 IPC。 | `src/kernel.rs` 与 `src/store.rs`：多进程调度器、`spawn` 能力衰减、持久化 IPC 邮箱、`SIGKILL` 崩溃恢复（不重复执行已完成副作用）以及 `bwrap` 沙箱。 |
| **受治理的自我改进** *(M8)* | 将优化*提案*与*部署*解耦，结合留出集（held-out）门禁与自动回滚。 | `src/policy.rs` 与 `src/eval.rs`：版本化路由策略（`--model auto` 自动在 Haiku/Sonnet/Opus 间路由）、留出集门禁、金丝雀灰度与回归自动回滚。 |

---

## 系统架构一览

```mermaid
flowchart TB
    U["用户 / CLI / 守护进程"] --> K["认知内核<br/>(进程、预算、能力、IPC)"]
    K --> CE["认知引擎<br/>(极简 ReAct 循环 + meter + 按需工具)"]
    CE --> ROUTER["策略路由器<br/>(--model auto: Haiku / Sonnet / Opus)"]
    ROUTER --> LLM["LLM 服务商<br/>(OpenRouter + 前缀缓存)"]
    CE --> GW["执行网关<br/>(能力校验 + bwrap 沙箱)"]
    GW <--> EDG["EDG 存储<br/>(文件级守卫 + 零调用重放)"]
    GW --> VAL["确定性校验器"]
    VAL --> MEM["SoMem + MAGMA<br/>(topics/*.md + FTS5 + 类型化图谱)"]
    K & CE & GW & MEM --> LOG[("仅追加事件日志<br/>SQLite WAL + 哈希链")]
```

每次工具执行严格拆分为四个不可变事件：  
`exec.intent` → `exec.decision` → `exec.finished` → `exec.receipt`（记录执行前后的状态哈希）。

---

## 可视化基准测试结果

所有基准测试均通过 OpenRouter 使用**相同底层模型**，将 **ACOS** 与 **Claude Code（`--bare` 模式，3 个工具，无 hooks / CLAUDE.md）** 进行对比。完整原始数据与方法见 [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md)。

### 1. `tasks-hard` 优化演进（Sonnet 5.5，5 个高难度编码任务，fresh 模式）

<p align="center">
  <img src="assets/chart-evolution.svg" alt="ACOS 在 tasks-hard 上的优化演进" width="880"/>
</p>

| 版本 / 运行 | 通过率 | 耗时中位数 | 成本中位数 | 总输入 Token | 输入 Token 中位数 |
|---|---:|---:|---:|---:|---:|
| ACOS v0（基线，仅 shell，7 工具） | 80% (4/5) | 29.7s | $0.0604 | 124.2k | 31.3k |
| ACOS v1（新增 `read_file`/`edit_file`） | **100% (5/5)** | 21.3s | $0.0442 | 124.6k | 13.8k |
| **ACOS v2（4 工具按需加载 + 缓存安全压缩）** | **100% (5/5)** | **20.7s** | **$0.0391** | **72.7k (−42%)** | **9.7k** |
| Claude Code `--bare` | 100% (5/5) | 15.0s | $0.0264* | 60.8k | 10.8k |

*\*注：Claude Code 按 Anthropic 官方牌价统计（`costBasis: "list"`），ACOS 按 OpenRouter 实际账单统计。*

### 2. 四种运行场景下的 ACOS vs Claude Code

<p align="center">
  <img src="assets/chart-strengths.svg" alt="ACOS vs Claude Code 四种运行场景对比" width="880"/>
</p>

| 运行场景 | ACOS | Claude Code (`--bare`) | 结论 |
|---|---|---|---|
| **智能自动路由**（`--model auto`，6 个任务） | **100% 通过 · $0.0390 · 39.0s** | 100% 通过 · $0.0484 · 41.9s | **ACOS 便宜 19% 且快 7%** |
| **前沿模型**（`Opus 5.5`，`tasks-hard`） | **100% 通过 · $0.1127 中位数** | 100% 通过 · $0.1007 中位数 | **ACOS 在 5 个任务中赢/平 3 个** |
| **跨工作区 EDG 复用**（3 个不同代码仓库） | **100% 通过 · $0.0027/任务 · 0.07s 中位数** | 100% 通过 · $0.0064/任务 · 5.3s 中位数 | **ACOS 便宜 2.4 倍，仓库 2–3 零次 LLM 调用** |
| **多会话持久记忆召回**（全新空工作区） | **100% 通过 · 2.9s** | 0% 失败（无状态）· 5.7s | **仅 ACOS 能跨会话准确召回事实** |

---

## 快速开始

### 编译与离线测试（40 个验收与加固测试）

```bash
cargo test
cargo build --release
```

### 使用 LLM 运行（OpenRouter）

```bash
export OPENROUTER_API_KEY=...
# 智能自动路由（简单任务用 Haiku，默认 Sonnet，复杂任务用 Opus）：
./target/release/acos -v run "describe this repository" --workspace .

# 或指定具体模型：
./target/release/acos -v run "fix the parser bug" --workspace . --model anthropic/claude-opus-5.5
```

### 运行基准测试

```bash
bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh
BENCH_CONFIG=bench/config-opus.env bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh
BENCH_CONFIG=bench/config-auto.env bench/run.sh -S tasks -H acos,claude -n 1 -m fresh
bash bench/run_acos_strength.sh
```

---

## 文档索引

| 文档 | 内容 |
|---|---|
| [`docs/A-research-comparison.md`](docs/A-research-comparison.md) | Freehand、HarnessMM、Aeon/AEON、SoMem 与 MAGMA 的对比分析 |
| [`docs/B-architecture.md`](docs/B-architecture.md) | 子系统、控制/数据流、生命周期、记忆、IPC 与安全边界 |
| [`docs/C-data-models.md`](docs/C-data-models.md) | Rust + SQLite 事件溯源数据模型 |
| [`docs/D-runtime.md`](docs/D-runtime.md) | 七个逐步运行时场景 |
| [`docs/E-self-improvement.md`](docs/E-self-improvement.md) | 指标、评估门禁、金丝雀与回滚机制 |
| [`docs/F-roadmap.md`](docs/F-roadmap.md) | 里程碑 M0–M10 与验收标准 |
| [`docs/G-prototype.md`](docs/G-prototype.md) | 已实现原型结构、CLI 命令与验证矩阵 |
| [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md) | 完整优化、Opus 5.5、自动路由与 ACOS 优势基准报告 |
