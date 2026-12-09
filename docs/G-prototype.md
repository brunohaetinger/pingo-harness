# Deliverable G — Protótipo

Implementação dos milestones M1–M8 (doc F) em Rust, ~6k linhas incluindo testes. M1–M5 demonstram os 7 requisitos do briefing; M6–M8 acrescentam grafo de conhecimento, processos de background e auto-melhoria governada. M9 (hardening) não foi feito.

## Estrutura

```
Cargo.toml            um crate: lib `acos` + binário `acos`
src/store.rs          event log hash-encadeado (SQLite WAL) + projeções + rebuild
src/kernel.rs         processos, ciclo de vida, capabilities, budgets, mailboxes, recuperação
src/llm.rs            trait LlmProvider (formato OpenAI), OpenRouter, MockProvider
src/gateway.rs        ferramentas visíveis por capability, shell em sandbox bwrap
src/memory.rs         parágrafos com proveniência, validador (inclui relações), FTS5, lotes desfazíveis, render
src/graph.rs          M6: entidades/arestas tipadas, roteador what/why/when/who, travessia em beam
src/maintenance.rs    M7: undo de lotes, dedupe, agendamento do consolidador de background
src/policy.rs         M8: política versionada, rotas de modelo, aprovação, canário, rollback
src/eval.rs           M8: estatísticas do otimizador, executor de suíte, gates
src/edg.rs            mineração de EDG e nós com guards/resultado esperado
src/runtime.rs        scheduler concorrente + loop dirigido pelo modelo + reuso guardado
src/main.rs           CLI
tests/prototype.rs    13 testes de aceitação (modelo mock, sem rede)
tests/hardening.rs    6 testes: formato OpenRouter (servidor falso), isolamento da chave, SIGKILL do binário,
                      IPC entre reinícios, render reproduzível, suspend externo, budget de filhos
tests/graph.rs        5 testes M6   tests/background.rs  4 testes M7   tests/selfimprove.rs  4 testes M8
bench/                benchmark contra omp e Claude Code (ver bench/README.md)
```

Dependências: `tokio`, `rusqlite` (bundled, FTS5), `reqwest` (rustls), `serde`/`serde_json`, `clap`, `uuid`, `blake3`, `anyhow`.

## Uso

```bash
cargo build --release
```

```bash
export OPENROUTER_API_KEY=...        # ou OPEN_ROUTER_KEY; nunca vai para log, memória ou sandbox
export ACOS_MODEL=anthropic/claude-sonnet-5.5   # qualquer id de modelo do OpenRouter
```

```bash
./target/release/acos -v run "conte as linhas de cada arquivo .rs em src/" --workspace .
```

Comandos: `run` (submete e roda; `--detach` só submete; `--json` para relatório legível por máquina, somando processos filhos), `resume [id] [--add-llm-calls N] [--json]`, `suspend <id>` (um processo em execução para no próximo passo), `serve` (daemon), `ps`, `log [id] [--kind exec.]`, `mem search [--mode why]|recent|core|entity <nome>|batches|undo <batch>`, `maintain [--force]` (dedupe + consolidador), `policy show|history|propose|promote|rollback`, `proposals list|show|generate|evaluate|approve [--canary F] [--force]`, `verify` (cadeia de hashes), `rebuild` (projeções a partir do log). `--model auto` (padrão) escolhe o modelo pela política ativa. Dados em `./.acos` (ou `--home` / `ACOS_HOME`); a memória renderizada fica em `.acos/memory/`.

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
| 6 | `kill -9` real | O binário é morto com SIGKILL no meio de uma inferência; `acos resume` conclui sem repetir a ação | `sigkill_of_the_real_binary_then_resume` |
| — | OpenRouter e chave | Formato da API contra um servidor falso; custo/tokens contabilizados; a chave não aparece no banco, na memória nem no workspace | `openrouter_wire_format_usage_and_key_isolation` |
| 7 | IPC durável | Mensagem enviada a um processo em espera sobrevive a reinício | `message_survives_restart_between_send_and_receive` |
| 3 | Render reproduzível | Apagar `memory/` e reconstruir do log dá arquivos idênticos | `rendered_memory_is_reproducible_from_the_log` |
| — | Suspensão externa | `suspend` para processos prontos e em execução | `external_suspend_stops_ready_and_running_processes` |
| 5 | Resposta final certificada | Execução original só com ações reutilizáveis + mesmo estado final: resposta reaplicada com certificado `final_answer`, 0 chamadas; com ação não reutilizável, o modelo decide | `r5_reuse_skips_inference_only_while_guards_hold`, `r5c_final_answer_is_not_substituted_after_a_non_reusable_action` |
| — | Cache de prompt | Breakpoints no prompt de sistema e na última mensagem estável (não na linha `[meter]` transitória), só para modelos Anthropic | `cache_breakpoints_only_for_anthropic_on_system_and_last_message` |
| — | Budget de filhos | Reservado do pai no `spawn`, sobra devolvida ao terminar | `child_budget_is_reserved_from_parent_and_unused_part_returned` |
| M6 | Pergunta "por que" | Resposta só alcançável por aresta causal: FTS não acha, o grafo acha | `why_question_finds_cause_that_text_search_misses` |
| M6 | Entidades e tempo | `[[Atlas]]` liga parágrafos; modo when ordena por `when` | `entity_mentions_connect_paragraphs_and_when_orders_chronologically` |
| M6 | Validador de relações | Ponta inexistente, causal sem evidência, tipo inválido: rejeitados; apagar parágrafo remove arestas | `validator_guards_relations_and_deletes_clean_up_edges` |
| M6 | Migração | Schema antigo: projeções reconstruídas do log, idênticas | `projections_migrate_by_rebuilding_from_the_log` |
| M7 | Undo | Lote misto (criar/editar/apagar/core/relação) desfeito exatamente; recusado se houve edição posterior | `undo_restores_memory_exactly_and_refuses_on_later_edits` |
| M7 | Dedupe | Duplicatas fundidas com união de fontes, links redirecionados, desfazível | `dedupe_merges_duplicates_keeps_provenance_and_redirects_links` |
| M7 | Consolidador | Processo de background só com caps de memória; shell negado; não se autodispara | `consolidator_runs_in_background_with_memory_only_capabilities` |
| M7 | Prioridade | Processo de usuário termina enquanto o de background ainda roda, com 1 slot | `background_work_never_delays_user_processes` |
| M8 | Política | Campos fora da lista branca rejeitados; rotas por palavra-chave; `--force` registrado | `policy_validates_whitelisted_fields_and_routes_models` |
| M8 | Ponta a ponta | Proposta avaliada (gates), canário, promoção, rollback; proposta pior rejeitada e não aprovável | `evaluation_gates_canary_promote_and_rollback` |
| M8 | Canário | Queda de sucesso no canário dispara rollback automático | `canary_rolls_back_automatically_on_regression` |
| M8 | Otimizador | Só lê estatísticas e propõe; shell/aprovação negados; não vê held-out | `optimizer_can_only_propose` |

```bash
cargo test
```

## Simplificações conscientes (e onde são resolvidas)

| Simplificação | Consequência | Milestone |
|---|---|---|
| Guard de shell = hash do workspace inteiro | Conservador: qualquer mudança no workspace invalida o reuso; caro em workspaces enormes | M4+: leituras declaradas/observadas por arquivo |
| Família de tarefas = objetivo normalizado idêntico + mesmo workspace | Reuso só para repetições literais | Aberto (classificador de família avaliado) |
| EDG = prefixo de ações reutilizáveis (shell, memory_search) | Não reutiliza depois da primeira ação com efeito em memória/IPC | Aberto |
| A resposta final só é substituída quando a execução original foi inteira reutilizável (só `shell`/`memory_search`) e o estado final do workspace bate | Execuções com escrita de memória, IPC ou `spawn` ainda pagam a chamada final | Aberto |
| Cache de prompt só com breakpoints explícitos para `anthropic/*` | Outros provedores dependem do cache automático deles | — |
| Validação e commit de memória não são uma única transação | Corrida rara entre dois escritores; `expected_version` mitiga; undo checa versões | M9 |
| Budget do filho reservado do pai, mas só devolvido quando o filho termina com sucesso | Filho falho/suspenso mantém a reserva presa | M9 |
| Edições humanas em `memory/*.md` não são reimportadas | Os arquivos são somente leitura na prática | M6 |
| Roteador de consulta por palavras-chave; arestas "semantic" só quando afirmadas (sem vetores) | Perguntas mal formuladas caem no modo what | M9 (vetores, se medido) |
| Gates sem teste estatístico; poucas repetições | Diferenças pequenas podem ser ruído | Ao rodar com modelo real: `--reps` ≥ 3 |
| Política não altera prompts nem ferramentas (proposital) | Auto-melhoria limitada a roteamento/limiares | Por desenho |
| Sandbox depende de `bwrap`; sem ele roda sem isolamento (com aviso, registrado em cada receipt) | — | M9 (Landlock) |
| Um processo `acos` por vez sobre o mesmo `--home` | `serve` e `run` simultâneos competem pelo mesmo processo | M9 (lock de daemon + API local) |

## Verificação com modelo real
Em 2026-12-09, com `anthropic/claude-haiku-5.5` via OpenRouter, uma tarefa de CSV terminou com sucesso: 5 chamadas, ~12k tokens de entrada, US$ 0,002, memória gravada com proveniência. A execução revelou que o modelo cita ids como foram exibidos (`"receipt evt_…"`); o validador agora normaliza isso em vez de rejeitar.
