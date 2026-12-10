# Deliverable B — Arquitetura unificada

## 1. Princípios estruturais

1. **O event log é a verdade.** Um log append-only (SQLite em modo WAL) registra tudo que aconteceu: mensagens, decisões, execuções, receipts, edições de memória, mudanças de estado de processos. Todo o resto (tabela de processos, documentos de memória, índices, EDGs, métricas) é uma **projeção reconstruível**. Isso resolve recuperação, auditoria, proveniência e rollback com um único mecanismo.
2. **Propor → validar → commit.** Nenhum componente com saída de LLM muda estado crítico diretamente. Edições de memória, arestas inferidas, EDGs e mudanças de política são propostas, passam por um validador determinístico e só então viram eventos de commit.
3. **O modelo decide; o runtime lembra e protege.** O runtime não impõe workflow. Ele oferece ferramentas, medidores, memória e atalhos verificáveis, e impõe limites (capabilities, budgets, sandbox).
4. **Conhecimento ≠ execução.** Os dois grafos têm tabelas, ciclos de vida e validadores distintos e só se ligam por IDs.
5. **SO em nível de aplicação.** Processos, scheduler, IPC e capabilities são abstrações reais, mas dentro de um daemon user-space (`acosd`) sobre o SO hospedeiro, que continua fazendo o isolamento duro (sandbox).

## 2. Visão de componentes

```mermaid
flowchart TB
    subgraph Clients
        CLI["acos CLI"]
        API["API local (futuro)"]
    end

    subgraph acosd["acosd — daemon (um processo do SO)"]
        direction TB
        subgraph K["Kernel cognitivo"]
            PT["Tabela de processos<br/>+ lifecycle"]
            SCH["Scheduler<br/>(tokio)"]
            CAP["Capabilities"]
            BUD["Budgets / meter"]
            IPC["Mailboxes IPC"]
        end
        subgraph CE["Motor cognitivo"]
            LOOP["Loop ReAct mínimo"]
            CTX["Montador de contexto"]
            ROUTER["Roteador de modelos"]
        end
        subgraph EX["Execução"]
            GW["Gateway de ferramentas"]
            SB["Sandbox (bwrap)"]
            EDG["EDG store + reuso guardado"]
        end
        subgraph MEM["Conhecimento"]
            SRC["Source (view do log)"]
            DOC["Topic docs + Core<br/>(Markdown)"]
            VAL["Validador"]
            IDX["Índices: FTS5, grafos tipados,<br/>vetores (futuro)"]
        end
        subgraph BG["Background"]
            CONS["Consolidação"]
            MINE["Mineração de EDG"]
            EVAL["Avaliação / propostas"]
        end
        LOG[("Event log<br/>SQLite WAL")]
    end

    LLM["Provedores LLM<br/>(OpenRouter, local)"]
    HOST["SO hospedeiro<br/>(fs, rede, processos)"]

    CLI --> PT
    SCH --> LOOP
    LOOP --> CTX --> ROUTER --> LLM
    LOOP --> GW
    GW --> CAP
    GW --> EDG
    GW --> SB --> HOST
    GW --> VAL
    VAL --> DOC
    DOC --> IDX
    CTX --> IDX
    CTX --> DOC
    K --> LOG
    CE --> LOG
    EX --> LOG
    MEM --> LOG
    BG --> VAL
    BG --> LOG
    SCH --> BG
```

### Responsabilidades

| Subsistema | Responsabilidade | Não faz |
|---|---|---|
| **Kernel cognitivo** | Cria, agenda, suspende, retoma e encerra processos; guarda capabilities e budgets; entrega mensagens IPC; faz checkpoint e recuperação a partir do log. | Não raciocina; não chama LLM. |
| **Motor cognitivo** | Executa um passo de raciocínio: monta contexto, escolhe modelo, chama o LLM, interpreta a resposta em chamadas de ferramenta. | Não executa ferramentas; não escreve memória diretamente. |
| **Gateway de execução** | Único caminho para efeitos colaterais: checa capability, consulta reuso, executa em sandbox, grava intent/decision/execution/receipt. | Não decide o que fazer. |
| **EDG store** | Guarda grafos de execução versionados minerados de traces; avalia guards; emite certificados de reuso. | Não sabe *por que* uma ação existe (isso é conhecimento). |
| **Conhecimento** | Source imutável, documentos editáveis pelo agente, validador, índices derivados, roteamento de consultas. | Não executa ações. |
| **Background** | Consolidação, deduplicação, manutenção de índices, mineração de padrões, avaliação, propostas de melhoria. | Não comita sem validador; não ganha capabilities. |

### Como as 7 camadas do briefing foram colapsadas
- Camadas 4 (SoMem) e 5 (MAGMA) viraram **um** subsistema de conhecimento: documentos são a verdade; grafos são índices. Evita duas fontes de verdade concorrentes.
- Camadas 6 (background) e 7 (auto-melhoria) compartilham o mesmo mecanismo: processos agendados com capabilities restritas cuja saída é sempre uma proposta.
- A camada 3 (Cognitive OS, no briefing original) virou o kernel do runtime e é o único dono do estado de processos.

## 3. Fluxo de dados

```mermaid
flowchart LR
    U["Objetivo do usuário"] -->|evento task.created| LOG[(Event log)]
    LOG --> P["Processo"]
    P -->|contexto| M["LLM"]
    M -->|tool call| G["Gateway"]
    G -->|intent, decision| LOG
    G -->|exec| S["Sandbox"]
    S -->|stdout, exit, hashes| G
    G -->|receipt| LOG
    G -->|memory.propose| V["Validador"]
    V -->|memory.committed| LOG
    LOG -->|projeção| D["Docs Markdown"]
    D -->|projeção| I["Índices FTS/grafo"]
    LOG -->|projeção| E["EDG / traces"]
    I -->|retrieval| P
    E -->|reuso guardado| G
```

Ordem de verdade: `event log` → `docs` → `índices`. Apagar `docs/` renderizados ou índices e repetir o replay deve reproduzir o mesmo estado (teste de propriedade em M3).

## 4. Fluxo de controle de um passo

```mermaid
sequenceDiagram
    participant S as Scheduler
    participant P as Processo
    participant C as Motor cognitivo
    participant L as LLM
    participant G as Gateway
    participant R as Reuso (EDG)
    participant X as Sandbox

    S->>P: fatia de execução (budget restante)
    P->>G: há ação planejada pendente?
    G->>R: lookup(fingerprint do estado)
    alt guards válidos
        R-->>G: ação + args guardados
        G->>X: executa
        X-->>G: resultado
        G->>G: verifica resultado esperado
        alt resultado bate
            G-->>P: receipt + certificado (0 chamadas ao LLM)
        else desvio
            G-->>P: desvio → volta ao modelo
        end
    else sem ação reutilizável
        P->>C: passo
        C->>L: contexto + meter
        L-->>C: tool calls / texto final
        C->>G: tool calls
        G->>X: executa (capability ok)
        X-->>G: resultado
        G-->>P: receipt
    end
    P->>S: yield (ou bloqueia em IPC / aprovação)
```

## 5. Ciclo de vida do processo

```mermaid
stateDiagram-v2
    [*] --> Created
    Created --> Ready: admitido (budget alocado)
    Ready --> Running: escalonado
    Running --> Ready: yield / fim da fatia
    Running --> Waiting: recv IPC, aprovação, ferramenta longa
    Waiting --> Ready: evento chegou
    Running --> Suspended: budget esgotado / suspend explícito / shutdown
    Waiting --> Suspended: suspend explícito
    Suspended --> Ready: resume (com budget)
    Running --> Done: resposta final
    Running --> Failed: erro irrecuperável
    Done --> [*]
    Failed --> [*]
```

Regras:
- Toda transição é um evento `proc.state_changed`. Após crash, processos em `Running` voltam para `Ready` no replay.
- Uma ferramenta com receipt já gravado **nunca** é reexecutada no replay; uma ferramenta com `intent` mas sem receipt é tratada como "resultado desconhecido" e o modelo é informado (ferramentas idempotentes declaradas podem ser repetidas automaticamente).

## 6. Arquitetura de memória

```mermaid
flowchart TB
    subgraph Imutável
        SRC["Source<br/>eventos + artefatos (blobs por hash)"]
    end
    subgraph Editável pelo agente
        CORE["core.md (limitado)"]
        TOP["topics/**.md<br/>parágrafos {#p-id} com âncoras [src:...] e links [[p-id]]"]
    end
    subgraph Derivado / reconstruível
        FTS["FTS5 (BM25)"]
        TL["Timeline"]
        G["Grafo tipado:<br/>temporal · entidade · causal · semântico"]
        VEC["Vetores (opcional)"]
    end
    SRC -->|âncoras| TOP
    TOP --> FTS
    TOP --> TL
    TOP --> G
    TOP --> VEC
    CORE --> FTS
```

- Layout em disco (renderizado do log, legível por humanos):
  ```
  memory/
    core.md
    topics/<slug>.md          # inclui projects/, entities/ como subpastas se o agente quiser
    source/<blake3>.blob      # artefatos grandes
  ```
  A organização das pastas de topics é decisão do agente (SoMem); o runtime só valida.
- **Validador** (determinístico): Source intocado; cada parágrafo tem ID único; toda âncora `[src:<event_id>]` resolve; todo link `[[p-id]]` resolve ou é marcado quebrado; `core.md` ≤ limite de tokens; paths dentro de `memory/topics/`.
- **Recuperação por tipo de pergunta** (MAGMA): o roteador escolhe o índice primário — "o que sabemos de X" → FTS/semântico; "o que houve antes de X" → timeline; "por que X" → arestas causais + âncoras para decisões; "quais projetos envolvem X" → entidade. No MVP só FTS + recentes + core.

## 7. Arquitetura de execução

Quatro coisas distintas, quatro eventos distintos:

| Evento | Significado | Produzido por |
|---|---|---|
| `exec.intent` | o modelo (ou reuso) pediu a ação A com args X | Motor cognitivo / reuso |
| `exec.decision` | o gateway autorizou ou negou (capability, budget, aprovação) | Gateway |
| `exec.started` / `exec.finished` | a ação rodou; saída, exit code, duração | Gateway + sandbox |
| `exec.receipt` | o resultado foi verificado contra a pós-condição esperada; hashes do que foi lido/escrito | Gateway |

**EDG** = grafo versionado de nós de ação (ferramenta + template de args) com arestas de controle e de pré-requisito (receipt exigido). É minerado de traces bem-sucedidos e ligado a uma *família de tarefas* por fingerprint.

**Guards** (todos determinísticos e baratos):
- hash dos arquivos que a ação declara ler;
- receipts dos pré-requisitos presentes e com o exit code esperado;
- mesma versão da ferramenta e mesma capability;
- objetivo da tarefa com fingerprint compatível (no MVP: igualdade normalizada; depois: classificador barato aprovado pelo avaliador).

Se qualquer guard falha, ou se o resultado da execução reutilizada diverge do resultado gravado (ex.: exit code diferente), o controle volta ao modelo com uma nota de desvio. Reuso nunca é cego.

## 8. Comunicação entre processos

- **Mailboxes** por processo, persistidas como eventos `ipc.sent` / `ipc.delivered`. Entrega pelo menos uma vez, com deduplicação por `msg_id`.
- **Memória compartilhada controlada:** todos leem o mesmo store de conhecimento conforme capability (`memory.read:<escopo>`); escrita sempre via proposta validada, com detecção de conflito otimista por versão do parágrafo.
- **Spawn:** um processo cria filhos com subconjunto das próprias capabilities e uma fatia do próprio budget (atenuação; nunca ampliação).
- Agentes paralelos são processos do mesmo runtime com objetivos e capabilities diferentes — não instâncias separadas. O kernel limita a concorrência global; o modelo decide quando paralelizar via `proc.spawn`, pagando com o próprio budget.

## 9. Fronteiras de segurança

```mermaid
flowchart LR
    subgraph T0["Confiança total"]
        USER["Usuário (aprovações)"]
        KERN["Kernel + validador + gateway"]
    end
    subgraph T1["Não confiável: saída de LLM"]
        PROC["Processos cognitivos"]
        BGP["Processos de background"]
    end
    subgraph T2["Não confiável: mundo"]
        SBX["Sandbox bwrap<br/>fs: workspace RW, resto RO/oculto<br/>rede: off por padrão<br/>env: limpo"]
        NET["Web / APIs"]
    end
    PROC -->|tool call| KERN
    BGP -->|proposta| KERN
    KERN -->|capability ok| SBX
    SBX --> NET
    USER -->|aprova capabilities sensíveis| KERN
```

- **Capabilities** são tokens opacos emitidos pelo kernel, ligados a processo + escopo (`shell:workspace`, `net:host`, `memory.write:topics/*`, `proc.spawn`, `approval.request`). Só podem ser atenuadas ao repassar.
- **Credenciais** (ex.: `OPENROUTER_API_KEY`) existem só no processo do daemon; nunca entram em contexto, log, memória ou sandbox.
- **Aprovação humana** obrigatória para: capabilities de rede de escrita, comandos fora do workspace, deploy de propostas de auto-melhoria, aumento de budget.
- **Auditoria:** o event log é append-only; nenhum processo cognitivo tem capability para escrevê-lo diretamente.
- **Auto-melhoria** roda com capabilities de leitura + `proposal.create`; a implantação é um ato separado do usuário ou de uma política que o próprio otimizador não pode editar.
