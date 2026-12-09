# ACOS — Autonomous Cognitive Operating System

Um ambiente persistente para processos cognitivos de agentes LLM: o modelo decide como resolver o problema; o runtime lembra, protege, mede e evita pagar duas vezes pela mesma decisão.

Ideia central: **um event log append-only é a única fonte de verdade**. Processos, memória, grafos de execução e métricas são projeções reconstruíveis dele, o que dá recuperação, auditoria, proveniência e rollback com um único mecanismo.

## Documentos

| | |
|---|---|
| [A — Comparação das pesquisas](docs/A-research-comparison.md) | Freehand, HarnessMM, os dois Aeon, SoMem, MAGMA: o que é verificado, conflitos, lacunas, licenças |
| [B — Arquitetura](docs/B-architecture.md) | Subsistemas, fluxos de dados e controle, ciclo de vida, memória, execução, IPC, segurança |
| [C — Modelos de dados](docs/C-data-models.md) | Schemas Rust + SQLite e persistência |
| [D — Runtime](docs/D-runtime.md) | Sete cenários passo a passo |
| [E — Auto-melhoria](docs/E-self-improvement.md) | Métricas, benchmark, gates, rollback, limites |
| [F — Roadmap](docs/F-roadmap.md) | Milestones M0–M10 com critérios de aceitação |
| [G — Protótipo](docs/G-prototype.md) | O que foi implementado, como usar, simplificações |
| [Benchmark](bench/README.md) | ACOS vs. omp vs. Claude Code em 6 tarefas verificáveis |

## Protótipo

```bash
cargo test
```

```bash
OPEN_ROUTER_KEY=... cargo run --release -- -v run "descreva este repositório" --workspace .
```

```bash
cargo run -- --provider demo -v run "list files" --workspace .
```

Auto-melhoria governada (M8): `acos proposals generate` (otimizador propõe), `acos proposals evaluate <id>` (gates contra baseline + held-out), `acos proposals approve <id> --canary 0.2`, `acos policy rollback`.

Requer Linux com `bwrap` para o sandbox (sem ele o shell roda sem isolamento, com aviso).
