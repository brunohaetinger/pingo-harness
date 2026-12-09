# Deliverable G — Protótipo

Implementação mínima dos milestones M1–M5 (doc F) em Rust, ~2,9k linhas incluindo testes. Demonstra os 7 requisitos do briefing; não tenta implementar a arquitetura inteira.

## Estrutura

```
Cargo.toml            um crate: lib `acos` + binário `acos`
src/store.rs          event log hash-encadeado (SQLite WAL) + projeções + rebuild
src/kernel.rs         processos, ciclo de vida, capabilities, budgets, mailboxes, recuperação
src/llm.rs            trait LlmProvider (formato OpenAI), OpenRouter, MockProvider
src/gateway.rs        ferramentas visíveis por capability, shell em sandbox bwrap
src/memory.rs         parágrafos com proveniência, validador, FTS5, render Markdown
src/edg.rs            mineração de EDG e nós com guards/resultado esperado
src/runtime.rs        scheduler concorrente + loop dirigido pelo modelo + reuso guardado
src/main.rs           CLI
tests/prototype.rs    13 testes de aceitação (modelo mock, sem rede)
```

Dependências: `tokio`, `rusqlite` (bundled, FTS5), `reqwest` (rustls), `serde`/`serde_json`, `clap`, `uuid`, `blake3`, `anyhow`.

## Uso

```bash
cargo build --release
```

```bash
export OPENROUTER_API_KEY=...        # nunca vai para log, memória ou sandbox
export ACOS_MODEL=anthropic/claude-sonnet-5.5   # qualquer id de modelo do OpenRouter
```

```bash
./target/release/acos -v run "conte as linhas de cada arquivo .rs em src/" --workspace .
```

Comandos: `run` (submete e roda; `--detach` só submete), `resume [id] [--add-llm-calls N]`, `serve` (daemon), `ps`, `log [id] [--kind exec.]`, `mem search|recent|core`, `verify` (cadeia de hashes), `rebuild` (projeções a partir do log). Dados em `./.acos` (ou `--home` / `ACOS_HOME`); a memória renderizada fica em `.acos/memory/`.

Sem chave: `--provider demo` usa um modelo roteirizado offline (olha o diretório e responde) — útil para ver persistência, reuso e `ps`/`log`.

## Como cada requisito é demonstrado

| # | Requisito | Mecanismo | Teste |
|---|---|---|---|
| 1 | Processo cognitivo persistente | Processo é só eventos + projeção; sobrevive ao fechamento do store | `r1_process_persists_across_restart` |
| 2 | Execução dirigida pelo modelo | Sem workflow fixo: o loop só executa o que o modelo pede; gateway nega capability ausente e informa o modelo | `r2_model_decides_the_workflow_and_capabilities_are_enforced` |
| 3 | Memória persistente | `memory_write` validado (fato sem fonte é rejeitado em bloco), FTS5 entre processos e reinícios, Markdown com âncoras `src:evt_…`, rebuild idêntico | `r3_memory_persists_is_validated_and_rebuildable` |
| 4 | Captura de traces | `exec.intent` → `exec.decision` → `exec.finished` → `exec.receipt` (com hash do workspace antes/depois) | `r4_trace_separates_intent_decision_execution_receipt` |
| 5 | Reuso seguro de decisões | Tarefa repetida: shell reaplicado sem inferência + certificado; arquivo alterado: guard falha, modelo decide, EDG v2; saída divergente: desvio, controle volta ao modelo | `r5_reuse_skips_inference_only_while_guards_hold`, `r5b_reuse_deviation_returns_control_to_model` |
| 6 | Recuperação após interrupção | Runtime morto no meio da tarefa: `Running → Ready`, ação com receipt não é repetida; ação com intent sem receipt vira "outcome unknown" para o modelo | `r6_recovers_without_repeating_completed_actions`, `r6b_action_with_unknown_outcome_is_reported_not_repeated` |
| 7 | ≥2 processos concorrentes | Dois processos com modelos e budgets distintos em paralelo; pai cria filho com capabilities atenuadas, espera em `recv` (estado `waiting`) e recebe a resposta | `r7_two_processes_run_concurrently_…`, `r7b_parent_spawns_attenuated_child_…` |
| — | Budgets | Esgotar `llm_calls` suspende; `resume` com mais budget continua | `budget_exhaustion_suspends_and_resume_continues` |
| — | Sandbox | Arquivo fora do workspace invisível; env limpo | `sandbox_hides_files_outside_workspace_and_clears_env` |

```bash
cargo test
```

## Simplificações conscientes (e onde são resolvidas)

| Simplificação | Consequência | Milestone |
|---|---|---|
| Guard de shell = hash do workspace inteiro | Conservador: qualquer mudança no workspace invalida o reuso; caro em workspaces enormes | M4+: leituras declaradas/observadas por arquivo |
| Família de tarefas = objetivo normalizado idêntico + mesmo workspace | Reuso só para repetições literais | M8: classificador de família avaliado |
| EDG = prefixo de ações reutilizáveis (shell, memory_search) | Não reutiliza depois da primeira ação com efeito em memória/IPC | M7 |
| A resposta final sempre passa pelo modelo | No máximo as chamadas de "decidir ação" são economizadas | M8 (famílias determinísticas promovidas pelo avaliador) |
| Validação e commit de memória não são uma única transação | Corrida rara entre dois escritores; `expected_version` mitiga | M7 |
| Budget do filho é limitado mas não descontado do pai | Pai + filhos podem gastar mais que o budget do pai | M5+ |
| Edições humanas em `memory/*.md` não são reimportadas | Os arquivos são somente leitura na prática | M6 |
| Sem grafos tipados, sem consolidação, sem auto-melhoria | Só FTS + recentes + core | M6, M7, M8 |
| Sandbox depende de `bwrap`; sem ele roda sem isolamento (com aviso, registrado em cada receipt) | — | M9 (Landlock) |
| Um processo `acos` por vez sobre o mesmo `--home` | `serve` e `run` simultâneos competem pelo mesmo processo | M9 (lock de daemon + API local) |
