# Deliverable C — Modelos de dados centrais

Convenções:
- IDs são UUIDv7 (ordenáveis no tempo) como texto, prefixados pelo tipo (`proc_`, `task_`, `evt_`, `p_`…) para leitura humana.
- Tempos em milissegundos Unix (`i64`).
- Campos `JSON` são `TEXT` com JSON validado na aplicação (serde).
- **Persistência:** o que é marcado *log* existe só como eventos; *projeção* é uma tabela reconstruível a partir do log; *arquivo* é renderizado em disco a partir da projeção.

## 1. Diagrama de relações

```mermaid
erDiagram
    AGENT ||--o{ PROCESS : "executa como"
    PROCESS ||--o{ PROCESS : "spawn (pai/filho)"
    TASK ||--o{ PROCESS : "atendida por"
    PROCESS ||--|| RESOURCE_BUDGET : "tem"
    PROCESS ||--o{ CAPABILITY : "possui"
    PROCESS ||--o{ EVENT : "emite"
    EVENT ||--o| EXECUTION_TRACE : "agrupado em"
    EXECUTION_GRAPH ||--o{ EXECUTION_NODE : "contém"
    EXECUTION_NODE ||--o{ REUSE_CERTIFICATE : "reusado via"
    MEMORY_DOCUMENT ||--o{ PARAGRAPH : "contém"
    PARAGRAPH }o--o{ EVENT : "ancorado em (source)"
    PARAGRAPH }o--o{ KNOWLEDGE_ENTITY : "menciona"
    KNOWLEDGE_RELATION }o--|| KNOWLEDGE_ENTITY : "liga"
    KNOWLEDGE_RELATION }o--o{ PARAGRAPH : "evidência"
    EVALUATION_RECORD }o--|| PROCESS : "mede"
```

Os únicos elos entre conhecimento e execução são: `PARAGRAPH.sources → EVENT` (proveniência) e `EXECUTION_NODE.rationale_paragraph → PARAGRAPH` (opcional, "por que este workflow existe").

## 2. Event (núcleo — *log*)

```rust
struct Event {
    seq: i64,              // ordem total, autoincremento
    id: String,            // evt_<uuidv7>
    ts: i64,
    process_id: Option<String>,
    kind: String,          // ex.: "proc.created", "exec.receipt", "memory.committed"
    payload: serde_json::Value,
    prev_hash: String,     // hash do evento anterior (cadeia à prova de adulteração)
    hash: String,          // blake3(prev_hash || kind || payload || ts)
}
```
```sql
CREATE TABLE events (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  id         TEXT NOT NULL UNIQUE,
  ts         INTEGER NOT NULL,
  process_id TEXT,
  kind       TEXT NOT NULL,
  payload    TEXT NOT NULL,
  prev_hash  TEXT NOT NULL,
  hash       TEXT NOT NULL
);
CREATE INDEX events_proc ON events(process_id, seq);
CREATE INDEX events_kind ON events(kind, seq);
```
Famílias de `kind`: `proc.*`, `llm.*`, `exec.*`, `memory.*`, `ipc.*`, `budget.*`, `approval.*`, `eval.*`, `proposal.*`.

## 3. Agent (*projeção*)
Identidade persistente: quem é, não o que está fazendo agora.
```rust
struct Agent {
    id: String,                 // agent_...
    name: String,               // "coordinator", "researcher"
    persona_doc: Option<String>,// caminho de um doc em memory/ com instruções próprias
    default_model: String,      // ex.: "anthropic/claude-sonnet-5.5" (id OpenRouter)
    default_caps: Vec<CapSpec>,
    memory_scope: String,       // prefixo de escrita, ex.: "topics/"
    created_at: i64,
}
```

## 4. CognitiveProcess (*projeção*)
```rust
enum ProcState { Created, Ready, Running, Waiting(WaitReason), Suspended(String), Done, Failed(String) }

struct CognitiveProcess {
    id: String,                  // proc_...
    agent_id: String,
    parent_id: Option<String>,
    task_id: String,
    objective: String,
    state: ProcState,
    model: String,
    caps: Vec<Capability>,
    budget: ResourceBudget,
    context_policy: ContextPolicy, // pinned msgs, máx. tokens, quem compacta
    cursor: i64,                 // último seq de evento aplicado (checkpoint)
    created_at: i64,
    updated_at: i64,
}
```
```sql
CREATE TABLE processes (
  id TEXT PRIMARY KEY, agent_id TEXT NOT NULL, parent_id TEXT, task_id TEXT NOT NULL,
  objective TEXT NOT NULL, state TEXT NOT NULL, state_detail TEXT,
  model TEXT NOT NULL, caps TEXT NOT NULL, budget TEXT NOT NULL, usage TEXT NOT NULL,
  cursor INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
```
O transcript do processo (mensagens para o LLM) é a projeção `transcript(process_id, idx, role, content JSON)`, derivada de `llm.request/llm.response/exec.receipt`. O modelo pode marcar mensagens como descartáveis (ideia do Freehand) via ferramenta `context.drop`.

## 5. Task (*projeção*)
Unidade de trabalho do usuário; pode ser atendida por vários processos.
```rust
struct Task {
    id: String,             // task_...
    goal: String,
    fingerprint: String,    // blake3(goal normalizado) — chave de família para reuso
    requested_by: String,   // "user" | proc_id
    status: TaskStatus,     // Open | Done | Failed | Cancelled
    acceptance: Option<String>, // critério verificável (opcional)
    result: Option<String>,
    created_at: i64,
}
```

## 6. ResourceBudget
```rust
struct ResourceBudget {
    max_tokens: u64, max_cost_usd_micros: u64, max_llm_calls: u32,
    max_tool_calls: u32, max_wall_ms: u64, max_children: u32,
}
struct ResourceUsage { tokens_in: u64, tokens_out: u64, cost_usd_micros: u64,
    llm_calls: u32, tool_calls: u32, reused_calls: u32, wall_ms: u64, children: u32 }
```
Esgotar qualquer limite ⇒ `Suspended("budget:<campo>")`. Budget de filhos é descontado do pai na criação (alocação), devolvido o que sobrar ao terminar.

## 7. ToolCapability
```rust
struct CapSpec { tool: String, scope: String }  // ex.: {tool:"shell", scope:"workspace"}
struct Capability {
    id: String,          // cap_<uuid> — opaco; o processo só vê o id
    holder: String,      // proc_id
    spec: CapSpec,
    sensitive: bool,     // exige aprovação por uso
    granted_by: String,  // "kernel" | "user" | proc_id pai
    parent_cap: Option<String>, // cadeia de atenuação
    revoked: bool,
}
```
Regra de atenuação: `spec_filho ⊆ spec_pai` (escopo igual ou mais restrito). Verificada pelo kernel em `proc.spawn`.

## 8. MemoryDocument e Paragraph (*projeção* + *arquivo*)
```rust
struct MemoryDocument { path: String /* "topics/rust/sqlite.md" */, title: String, version: u64, updated_at: i64 }

struct Paragraph {
    id: String,              // p_<uuidv7> — estável entre reorganizações
    doc_path: String,
    heading: Option<String>,
    text: String,            // Markdown
    sources: Vec<String>,    // event ids (âncoras de proveniência) — obrigatório ≥1 para fatos
    links: Vec<String>,      // outros p_ids
    valid_from: Option<i64>, // âncora temporal do fato (não da escrita)
    version: u64,
    derived: bool,           // true = síntese/resumo; false = fato observado
}
```
```sql
CREATE TABLE paragraphs (
  id TEXT PRIMARY KEY, doc_path TEXT NOT NULL, ord INTEGER NOT NULL,
  heading TEXT, text TEXT NOT NULL, sources TEXT NOT NULL, links TEXT NOT NULL,
  valid_from INTEGER, version INTEGER NOT NULL, derived INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE paragraphs_fts USING fts5(text, heading, doc_path, content='paragraphs', content_rowid='rowid');
```
Renderização em disco: `memory/topics/x.md` contém `<!-- p:<id> src:<evt>,<evt> -->` antes de cada parágrafo, para que edições humanas possam ser reimportadas.

Uma edição é um `MemoryEdit` proposto:
```rust
enum MemoryOp {
    Upsert { id: Option<String>, doc_path: String, heading: Option<String>, text: String,
             sources: Vec<String>, links: Vec<String>, derived: bool, expected_version: Option<u64> },
    Move { id: String, to_doc: String },
    Delete { id: String, reason: String },   // vira tombstone; Source permanece
    SetCore { text: String },
}
```

## 9. KnowledgeEntity e KnowledgeRelation (*projeção*, M6)
```rust
struct KnowledgeEntity { id: String, kind: String /* person|project|tool|concept */, name: String, aliases: Vec<String> }

enum RelKind { Temporal /* before */, Causal /* led_to, motivated */, Semantic /* similar */, Mentions, PartOf }

struct KnowledgeRelation {
    id: String, kind: RelKind, from: String, to: String, // entity ou paragraph ids
    evidence: Vec<String>,  // paragraph ids que justificam
    confidence: f32,
    origin: String,         // "deterministic" | "llm:<model>" — arestas de LLM passam pelo validador
    created_at: i64,
}
```
Arestas temporais e de menção são determinísticas (âncoras e extração de `[[links]]`/entidades marcadas); causais/semânticas vêm da consolidação.

## 10. ExecutionGraph e ExecutionNode (*projeção*)
```rust
struct ExecutionGraph {
    id: String,            // edg_...
    family: String,        // fingerprint da família de tarefas
    version: u32,
    status: EdgStatus,     // Candidate | Active | Retired
    nodes: Vec<ExecutionNode>,
    source_traces: Vec<String>, // traces de onde foi minerado
    stats: EdgStats,       // usos, sucessos, desvios
}

struct ExecutionNode {
    id: String,
    step: u32,
    tool: String,
    args: serde_json::Value,          // args concretos (ou template no futuro)
    prerequisites: Vec<String>,       // node ids cujo receipt é exigido
    guards: Vec<Guard>,
    expected: ExpectedOutcome,        // ex.: exit_code=0, hashes de saída
    rationale_paragraph: Option<String>,
}

enum Guard {
    FileHash { path: String, blake3: String },
    PrereqReceipt { node: String, exit_code: i32 },
    ToolVersion { tool: String, version: String },
    TaskFingerprint { fp: String },
}
```
```sql
CREATE TABLE edg_nodes (
  id TEXT PRIMARY KEY, graph_id TEXT NOT NULL, family TEXT NOT NULL, step INTEGER NOT NULL,
  tool TEXT NOT NULL, args TEXT NOT NULL, prerequisites TEXT NOT NULL,
  guards TEXT NOT NULL, expected TEXT NOT NULL, status TEXT NOT NULL,
  uses INTEGER NOT NULL DEFAULT 0, deviations INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX edg_family ON edg_nodes(family, step);
```

## 11. ExecutionTrace, Receipt e Certificate
Trace = sequência de eventos `exec.*` de um processo para uma task (*log*; a projeção só indexa).
```rust
struct Receipt {
    intent_event: String,
    tool: String, args: serde_json::Value,
    exit_code: i32, stdout_hash: String, stdout_preview: String,
    reads: Vec<(String, String)>,   // (path, blake3) antes da execução
    writes: Vec<(String, String)>,  // (path, blake3) depois
    duration_ms: u64,
    verified: bool,                 // pós-condição conferida
}

struct ReuseCertificate {
    id: String,
    edg_node: String,
    receipt_event: String,     // receipt da execução reutilizada
    skipped_llm_calls: u32,    // chamadas de modelo evitadas
    guards_checked: Vec<Guard>,
    ts: i64,
}
```

## 12. EvaluationRecord (*projeção*)
```rust
struct EvaluationRecord {
    id: String,
    subject: String,         // proc_id | proposal_id | benchmark run
    config_version: String,  // versão de política/modelo/EDG avaliada
    task_id: Option<String>,
    success: Option<bool>,   // por critério de aceitação verificável
    quality: Option<f32>,    // 0..1 de rubrica/juiz (marcado como tal)
    tokens: u64, cost_usd_micros: u64, llm_calls: u32, reused_calls: u32,
    tool_failures: u32, recoveries: u32, wall_ms: u64,
    retrieval_hits: Option<u32>, context_tokens_peak: u64,
    ts: i64,
}
```

## 13. Persistência — resumo
| Entidade | Fonte da verdade | Projeção | Arquivo |
|---|---|---|---|
| Event | `events` | — | — |
| Agent, Process, Task, Budget, Capability | eventos | tabelas | — |
| Paragraph / Document | eventos `memory.committed` | `paragraphs` + FTS | `memory/**.md` |
| Entity / Relation | eventos `kg.*` | `kg_entities`, `kg_relations` | — |
| EDG / Node | eventos `edg.*` | `edg_nodes` | — |
| Receipt / Certificate | eventos `exec.receipt`, `exec.reused` | índices | — |
| EvaluationRecord | eventos `eval.recorded` | `eval_records` | relatórios opcionais |

Blobs grandes (saídas longas, arquivos baixados) vão para `store/blobs/<blake3>` e são referenciados por hash no payload do evento.
