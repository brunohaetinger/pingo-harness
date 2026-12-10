<p align="center">
  <img src="assets/logo.svg" alt="ACOS — Autonomous Agent Runtime" width="600"/>
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>Português (BR)</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <em>Um runtime persistente em Rust, baseado em event sourcing, para processos cognitivos autônomos de LLMs:<br/>o modelo decide como resolver o problema; o runtime lembra, protege, mede e nunca paga duas vezes pela mesma decisão.</em>
</p>

> **Nomenclatura:** ACOS é um nome de marca. É um *runtime de agentes* que adota abstrações inspiradas em SO (processos, scheduler, hierarquia de memória, capabilities, interface de ferramentas tipo syscall); roda em user-space sobre o SO hospedeiro e não o substitui.

---

## Por que o ACOS?

A maioria dos harnesses de agentes trata cada sessão como um chat descartável: reenviam dezenas de schemas de ferramentas não usadas em todo turno, resolvem sub-tarefas idênticas do zero, perdem estado em caso de crash e guardam memória em arquivos de texto sem validação nem proveniência.

O ACOS unifica **9 pesquisas recentes (2025–2026)** em um único runtime coeso em Rust construído sobre **uma invariante central**:

> **Um event log append-only com cadeia de hashes (SQLite WAL) é a única fonte de verdade.**  
> Processos, memória persistente, grafos de conhecimento, grafos executáveis de decisão (EDGs) e métricas de avaliação são todos projeções determinísticas e reconstruíveis desse log.

---

## Fundações de Pesquisa e Metodologia

O ACOS combina ideias complementares de papers recentes e resolve os conflitos entre eles:

| Paper / Pesquisa | Ideia Central Adotada | Como o ACOS Implementa |
|---|---|---|
| **Freehand** *(arXiv:2612.02442)* | Loop ReAct mínimo, prompt curto e medidor `[meter]`; deixar o modelo decidir o fluxo. | `src/runtime.rs`: sem jaulas fixas de plan/todo; linha `[meter]` por turno com chamadas, tokens e custo em USD. |
| **HarnessTax** *(arXiv:2612.05657)* | Schemas de ferramentas não usadas aumentam o custo em até 2–3× sem melhorar acurácia; ~4 ferramentas ficam na fronteira de Pareto. | `src/gateway.rs`: **carregamento sob demanda** — tarefas comuns recebem só **4 ferramentas** (`read_file`, `edit_file`, `shell`, `finish`); ferramentas de memória e IPC só entram quando relevantes. |
| **HarnessMinusMinus** *(arXiv:2610.32813)* | Não pagar duas vezes pela mesma decisão resolvida; minerar EDGs com reuso guardado e certificados. | `src/edg.rs` e `src/util.rs`: `task_fingerprint` portável entre workspaces + **guards por arquivo acessado** (`read_file`, `edit_file` e `shell`), reaplicando passos certificados e respostas finais com **0 chamadas LLM (~70ms)**. |
| **SoMem** *(arXiv:2611.11929)* | Memória em Markdown organizada pelo agente com proveniência imutável (`Source`) e validação determinística. | `src/memory.rs`: `topics/*.md` + `core.md` onde todo fato deve citar `[task/receipt evt_...]`; lotes inválidos são rejeitados por inteiro; `undo` exato por lote. |
| **MAGMA** *(arXiv:2601.03236)* | Recuperação em multigrafo (temporal, causal, semântico, entidade) roteada pela intenção da pergunta. | `src/graph.rs`: roteador de intenção sem LLM (`what` / `why` / `when` / `who`) + âncoras BM25/entidades + busca em feixe (*beam search*) ponderada. |
| **Cache Engineering for Agents** *(arXiv:2610.28577)* | Mutar mensagens antigas quebra o KV/prompt cache de prefixo do provedor e força re-prefill caro. | `src/runtime.rs` e `src/llm.rs`: breakpoints de cache Anthropic em `system` + última mensagem estável; compactação só dispara acima de ~40k tokens para preservar 100% do prefix cache em tarefas normais. |
| **Context Bookmarking** *(arXiv:2612.12493)* | Compressão recuperável via ponteiros determinísticos em vez de resumos com perda. | `src/runtime.rs`: saídas podadas mantêm o marcador `[receipt evt_...]` e podem ser recuperadas sob demanda via `read_receipt(event_id)`. |
| **Aeon / AEON** *(arXiv:2601.15311, SSRN 7224638)* | Substrato cognitivo persistente em user-space com WAL, processos, budgets, capabilities e IPC. | `src/kernel.rs` e `src/store.rs`: scheduler multi-processo, capabilities atenuadas no `spawn`, mailboxes IPC duráveis, recuperação pós-`SIGKILL` sem repetir efeitos colaterais concluídos e sandbox `bwrap`. |
| **Auto-melhoria Governada** *(M8)* | Separar *propor* melhorias de *implantar*, com gates em held-out e rollback automático. | `src/policy.rs` e `src/eval.rs`: política versionada (`--model auto` roteia Haiku/Sonnet/Opus por complexidade), gates contra baseline + held-out, canário e rollback automático em regressão. |

---

## Arquitetura em Uma Imagem

```mermaid
flowchart TB
    U["Usuário / CLI / Daemon"] --> K["Kernel Cognitivo<br/>(processos, budgets, capabilities, IPC)"]
    K --> CE["Motor Cognitivo<br/>(loop ReAct mínimo + meter + tools sob demanda)"]
    CE --> ROUTER["Roteador de Política<br/>(--model auto: Haiku / Sonnet / Opus)"]
    ROUTER --> LLM["Provedor LLM<br/>(OpenRouter + Prefix Cache)"]
    CE --> GW["Gateway de Execução<br/>(capabilities + sandbox bwrap)"]
    GW <--> EDG["EDG Store<br/>(guards por arquivo + replay 0-call)"]
    GW --> VAL["Validador Determinístico"]
    VAL --> MEM["SoMem + MAGMA<br/>(topics/*.md + FTS5 + grafo tipado)"]
    K & CE & GW & MEM --> LOG[("Event Log Append-Only<br/>SQLite WAL + Cadeia de Hashes")]
```

Toda execução de ferramenta é separada em quatro eventos imutáveis:  
`exec.intent` → `exec.decision` → `exec.finished` → `exec.receipt` (com hashes de estado pré e pós-execução).

---

## Resultados Visuais dos Benchmarks

Todos os benchmarks comparam **ACOS** contra **Claude Code (`--bare`, 3 tools, sem hooks/CLAUDE.md)** usando os **mesmos modelos via OpenRouter**. As tabelas completas e os dados brutos estão em [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md).

### 1. Evolução das Otimizações no `tasks-hard` (Sonnet 5.5, 5 tarefas difíceis, modo `fresh`)

<p align="center">
  <img src="assets/chart-evolution.svg" alt="Evolução das Otimizações do ACOS no tasks-hard" width="880"/>
</p>

| Rodada | Taxa de Acerto | Mediana Wall | Mediana Custo | Total Tok In | Mediana Tok In |
|---|---:|---:|---:|---:|---:|
| ACOS v0 (Baseline, só shell, 7 tools) | 80% (4/5) | 29.7s | $0.0604 | 124.2k | 31.3k |
| ACOS v1 (+ `read_file`/`edit_file`) | **100% (5/5)** | 21.3s | $0.0442 | 124.6k | 13.8k |
| **ACOS v2 (+ 4 tools sob demanda e cache-safe)** | **100% (5/5)** | **20.7s** | **$0.0391** | **72.7k (−42%)** | **9.7k** |
| Claude Code `--bare` | 100% (5/5) | 15.0s | $0.0264* | 60.8k | 10.8k |

*\*Claude Code reporta preço de tabela Anthropic (`costBasis: "list"`); ACOS reporta o valor cobrado pelo OpenRouter.*

### 2. ACOS vs Claude Code em 4 Regimes de Operação

<p align="center">
  <img src="assets/chart-strengths.svg" alt="ACOS vs Claude Code em 4 Regimes" width="880"/>
</p>

| Regime | ACOS | Claude Code (`--bare`) | Resultado |
|---|---|---|---|
| **Roteamento Inteligente** (`--model auto`, 6 tarefas) | **100% · $0.0390 · 39.0s** | 100% · $0.0484 · 41.9s | **ACOS 19% mais barato e 7% mais rápido** |
| **Modelo de Fronteira** (`Opus 5.5`, `tasks-hard`) | **100% · $0.1127 med** | 100% · $0.1007 med | **ACOS vence ou empata em 3 de 5 tarefas** |
| **Reuso EDG entre Workspaces** (3 repos distintos) | **100% · $0.0027/tarefa · 0.07s med** | 100% · $0.0064/tarefa · 5.3s med | **ACOS 2.4× mais barato, 0 chamadas LLM nos repos 2–3** |
| **Memória Multi-Sessão** (workspace novo) | **100% PASS · 2.9s** | 0% FAIL (stateless) · 5.7s | **Só o ACOS lembra fatos entre sessões** |

---

## Como Rodar

### Compilar e Testar (40 testes automatizados offline)

```bash
cargo test
cargo build --release
```

### Rodar com LLM (OpenRouter)

```bash
export OPENROUTER_API_KEY=...
# Roteamento automático (Haiku para tarefas simples, Sonnet padrão, Opus para tarefas complexas):
./target/release/acos -v run "descreva este repositório" --workspace .

# Ou forçar um modelo específico:
./target/release/acos -v run "corrija o bug do parser" --workspace . --model anthropic/claude-opus-5.5
```

### Rodar os Benchmarks

```bash
bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh
BENCH_CONFIG=bench/config-opus.env bench/run.sh -S tasks-hard -H acos,claude -n 1 -m fresh
BENCH_CONFIG=bench/config-auto.env bench/run.sh -S tasks -H acos,claude -n 1 -m fresh
bash bench/run_acos_strength.sh
```

---

## Documentação

| Documento | Conteúdo |
|---|---|
| [`docs/A-research-comparison.md`](docs/A-research-comparison.md) | Comparação crítica de Freehand, HarnessMM, Aeon/AEON, SoMem e MAGMA |
| [`docs/B-architecture.md`](docs/B-architecture.md) | Subsistemas, fluxos de dados/controle, ciclo de vida, memória, IPC e segurança |
| [`docs/C-data-models.md`](docs/C-data-models.md) | Schemas Rust + SQLite |
| [`docs/D-runtime.md`](docs/D-runtime.md) | Sete cenários de execução passo a passo |
| [`docs/E-self-improvement.md`](docs/E-self-improvement.md) | Métricas, gates, canário e rollback |
| [`docs/F-roadmap.md`](docs/F-roadmap.md) | Milestones M0–M10 com critérios de aceitação |
| [`docs/G-prototype.md`](docs/G-prototype.md) | Estrutura implementada, CLI e matriz de verificação |
| [`bench/RESULTS-2026-12-09-OPTIMIZATIONS.md`](bench/RESULTS-2026-12-09-OPTIMIZATIONS.md) | Relatório completo de otimizações, Opus 5.5, auto-routing e forças do ACOS |
