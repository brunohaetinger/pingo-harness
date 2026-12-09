# Deliverable F — Roadmap de implementação

Princípio: cada milestone entrega algo usável e testável; nada é construído antes de existir um consumidor. Complexidade: **P** (dias), **M** (1–2 semanas), **G** (3+ semanas), para uma pessoa.

## Decisões de stack
| Escolha | Motivo | Alternativa descartada |
|---|---|---|
| **Rust** (um crate, módulos) | escolha do usuário; daemon de longa duração, concorrência segura, binário único | Python (mais rápido de prototipar, mas o usuário escolheu Rust); dividir em crates só quando o tempo de compilação ou fronteiras de API pedirem |
| **SQLite (WAL) via rusqlite bundled** | um arquivo, transações, FTS5 embutido, zero infraestrutura em workstation | PostgreSQL (só se houver multi-nó, M10+); bancos de grafo dedicados (o volume de uma workstation cabe em tabelas de adjacência) |
| **Event sourcing caseiro** em uma tabela | é ~200 linhas; um framework traria mais do que precisamos | Kafka/NATS (só distribuído) |
| **tokio** | runtime async padrão; tarefas = processos cognitivos | threads do SO por processo |
| **OpenRouter** (API OpenAI-compatible) | escolha do usuário; um endpoint para muitos modelos; local (Ollama/vLLM) usa o mesmo formato depois | SDKs por provedor |
| **bwrap** para sandbox | já instalado, sem root, namespaces de fs/rede | containers (pesado); Landlock (M9, complementar) |
| **Markdown** para memória | legível e editável por humanos e pelo agente (SoMem) | só banco |
| **FTS5** antes de vetores | sem modelo de embedding, determinístico, bom o suficiente no início | sqlite-vec/qdrant (M9 se a recuperação medida pedir) |

## Milestones

### M0 — Blueprint (este conjunto de documentos) · P
- **Aceite:** docs A–G revisados; toda afirmação sobre as fontes tem referência; itens não verificáveis marcados.

### M1 — Kernel e event store · M
- **Objetivo:** processos persistentes que sobrevivem a restart.
- **Componentes:** `events` (append com cadeia de hash, transação), projeções `processes`/`tasks`, lifecycle, CLI `acos` (`run`, `ps`, `log`, `suspend`, `resume`), recuperação (`Running → Ready`).
- **Dependências:** nenhuma.
- **Aceite:** criar processo, matar o daemon, reiniciar ⇒ processo listado com o mesmo estado; cadeia de hash verifica; reconstruir projeções do zero dá o mesmo resultado.
- **Testes:** unidade (append/verify, transições válidas/ inválidas), integração (replay idempotente).

### M2 — Loop cognitivo e gateway · M
- **Objetivo:** execução dirigida pelo modelo, com segurança.
- **Componentes:** trait `LlmProvider` + `OpenRouter` + `Mock`; loop ReAct; gateway com capabilities; sandbox bwrap (fallback: workspace + env limpo, com aviso); meter; budgets (estouro ⇒ suspende).
- **Dependências:** M1.
- **Aceite:** tarefa de shell real resolvida via OpenRouter; comando fora da capability é negado e o modelo é informado; budget esgotado suspende; resume continua.
- **Testes:** mock scriptado; teste de que a chave da API não aparece em nenhum evento.

### M3 — Memória v1 · M
- **Objetivo:** conhecimento persistente e auto-organizado com proveniência.
- **Componentes:** parágrafos + docs + core, `MemoryOp`, validador, FTS5, renderização em `memory/`, ferramentas `memory_search`/`memory_write`, contexto inicial = core + recentes + top-N.
- **Dependências:** M1, M2.
- **Aceite:** fato escrito por um processo é encontrado por outro após restart; edição com âncora inválida é rejeitada sem efeito; apagar `memory/` e reconstruir dá arquivos idênticos.
- **Testes:** validador (casos inválidos), propriedade de reconstrução.

### M4 — Traces, EDG e reuso guardado · M
- **Objetivo:** não pagar duas vezes pela mesma decisão.
- **Componentes:** receipts com hashes de leitura/escrita, mineração de EDG a partir de traces de sucesso, guards, `exec.reused` + certificado, detecção de desvio.
- **Dependências:** M2.
- **Aceite:** repetir tarefa idêntica ⇒ ≥1 chamada de LLM a menos, com certificado; alterar arquivo lido ⇒ guard falha ⇒ LLM decide; resultado divergente ⇒ desvio ⇒ LLM decide.
- **Testes:** os três caminhos acima com mock que conta chamadas.

### M5 — Concorrência e IPC · M  → **protótipo (G) completo**
- **Componentes:** scheduler com limite global de concorrência, `spawn` com atenuação de caps e fatia de budget, mailboxes `send/recv` persistidas, estado `Waiting`.
- **Dependências:** M1–M2.
- **Aceite:** dois processos rodam ao mesmo tempo com modelos diferentes; um envia mensagem e o outro recebe mesmo com restart entre envio e recebimento; filho não consegue capability que o pai não tem.

### M6 — Índice multi-grafo · G  → **implementado** (`src/graph.rs`, `tests/graph.rs`)
- **Componentes:** entidades e arestas tipadas, extração determinística (links, menções marcadas, âncoras temporais), arestas causais/semânticas via consolidação (validadas), roteador de consulta por tipo, travessia em beam limitada.
- **Aceite:** em uma suite de perguntas "por que/quando/quem", o roteador melhora a fração de parágrafos relevantes recuperados vs. só FTS (medido, não suposto).
- **Estado:** arestas determinísticas (links `[[p_…]]`, menções `[[Entidade]]`, `derived_from`) e afirmadas (causal/contradicts com evidência obrigatória, part_of, semantic, related) passam pelo validador; roteador por palavras-chave (what/why/when/who, PT e EN); beam de 2 saltos. Verificado num caso construído (pergunta "por que" cuja resposta só é alcançável pela aresta causal; FTS não acha). **Falta** a suíte de perguntas real para medir a melhoria em agregado.

### M7 — Processos de background · M  → **implementado** (`src/maintenance.rs`, `tests/background.rs`)
- **Componentes:** consolidator, deduplicação, mineração de EDG agendada, arquivamento; prioridades no scheduler.
- **Aceite:** consolidação nunca bloqueia processo do usuário (latência p95 do passo não piora > X%); toda mudança passa pelo validador; desfazer lote funciona.
- **Estado:** lotes com imagem `before` e `acos mem undo` (recusado se algo mudou depois); dedupe determinístico (`bg:dedupe`); consolidador = processo LLM de background com só `memory_search`/`memory_write` (sem core, shell, spawn), disparado por `serve` (a cada 60 s) ou `acos maintain`, sem se autodisparar; slot de background separado — teste mostra que um processo de usuário não espera. **Falta** arquivamento e mineração de EDG agendada (hoje a mineração roda ao fim de cada processo).

### M8 — Avaliação e auto-melhoria · G  → **implementado** (`src/policy.rs`, `src/eval.rs`, `tests/selfimprove.rs`)
- **Componentes:** `eval_records`, suites em `eval/`, runner pareado, propostas, gates, canário, rollback, `acos proposals`.
- **Aceite:** uma proposta de roteamento de modelo é gerada, avaliada, aprovada e revertida ponta a ponta; o otimizador não consegue escrever em `config/` ativo (teste negativo).
- **Estado:** política versionada por eventos com campos em lista branca (modelo padrão, rotas por palavra-chave, modelo de background, reuso, limite de recuperação — nada de prompts/ferramentas/capabilities); `--model auto`; `eval.recorded` por processo; suíte = `bench/tasks` + `heldout.txt`; cada braço roda num store descartável; 4 gates (held-out sem regressão, treino sem regressão, métrica-alvo melhora, negações não aumentam); aprovação só pela CLI (`--force` registrado), limite de 3 ativações/24 h, canário por fração, `promote`, `rollback`, rollback automático do canário por queda de sucesso. Otimizador só tem `eval_stats` e `propose_policy` e nunca vê resultados held-out. **Falta** rodar com modelo real e repetições suficientes para os gates terem significância.

### M9 — Hardening · M
- Landlock além do bwrap, UI/API local de aprovação, vetores se M6 medir necessidade, provedores locais (Ollama/vLLM), cotas de disco, rotação/compactação do log com snapshots.

### M10+ — Opcional
- Home server (daemon + API autenticada), multi-nó (PostgreSQL + fila), só se houver demanda real.

## Dependências
```mermaid
flowchart LR
    M0 --> M1 --> M2 --> M3
    M2 --> M4
    M2 --> M5
    M3 --> M6
    M3 --> M7
    M4 --> M7
    M4 --> M8
    M5 --> M7
    M7 --> M8
    M8 --> M9
```

## Riscos principais
| Risco | Mitigação |
|---|---|
| Reuso que aceita estado errado (guard insuficiente) | Guards conservadores (hash de tudo que a ferramenta lê), desvio sempre volta ao modelo, reuso desligado para ferramentas sem leituras declaradas |
| Memória que degrada com consolidações por LLM | Source imutável, `derived` explícito, lotes reversíveis, métricas de recuperação |
| Custo de consolidação (SoMem é caro) | Budget próprio, modelo barato, só parágrafos alterados |
| Event log crescendo sem limite | Snapshots de projeção + arquivamento de segmentos antigos (M9) |
| Sandbox incompleto fora do Linux | Alvo inicial é Linux (workstation do usuário); fallback explícito e com aviso |
