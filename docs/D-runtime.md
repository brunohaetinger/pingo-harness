# Deliverable D — Design do runtime

Como uma tarefa atravessa o sistema, em sete cenários. Cada passo cita os eventos gravados (`kind`) — é isso que torna o comportamento auditável e recuperável.

## 0. O ciclo comum

1. **Admissão** — `acos run "<objetivo>"` → `task.created`, `proc.created` (agente, modelo, capabilities, budget) → `proc.state_changed: Ready`.
2. **Contexto inicial** — o montador inclui: prompt de sistema curto (descrição do runtime, estilo Freehand), `core.md`, K parágrafos recentes, top-N do FTS para o objetivo, a lista de ferramentas e o **meter** (budget restante).
3. **Passo** — o scheduler dá uma fatia ao processo. Antes de chamar o LLM, o gateway consulta o EDG (reuso). Sem reuso: `llm.request` → `llm.response` (tokens, custo).
4. **Ações** — cada tool call: `exec.intent` → `exec.decision` (capability/budget/aprovação) → `exec.finished` → `exec.receipt`.
5. **Repetir** até o modelo dar resposta final → `task.completed`, `proc.state_changed: Done`, `eval.recorded`.
6. **Pós-tarefa** — trace bem-sucedido vira candidato a EDG (`edg.candidate`); a consolidação de memória fica agendada para o background.

Ferramentas do MVP (superfície mínima, inspirada no Freehand):

| Ferramenta | Capability | Efeito |
|---|---|---|
| `shell` | `shell:workspace` | comando em sandbox bwrap, cwd = workspace do processo, sem rede, env limpo |
| `memory_search` | `memory.read` | FTS5 sobre parágrafos + core |
| `memory_write` | `memory.write:<escopo>` | propõe `MemoryOp`s; validador decide |
| `spawn` | `proc.spawn` | cria processo filho com caps atenuadas e budget fatiado |
| `send` / `recv` | `ipc` | mailboxes |
| `finish` | — | resposta final |

## 1. Tarefa simples
*"Quantas linhas tem `src/main.rs`?"*

1. `task.created`, `proc.created`.
2. Contexto: core + objetivo. Nenhum EDG para a família ⇒ LLM.
3. LLM → `shell {"cmd":"wc -l src/main.rs"}`. Gateway: capability `shell:workspace` ok ⇒ executa ⇒ receipt (`reads: [src/main.rs, blake3]`, exit 0).
4. LLM → `finish {"answer":"42"}`.
5. `task.completed`. O trace (1 ação) vira candidato a EDG para o fingerprint desse objetivo, com guard `FileHash(src/main.rs)`.

Custo: 2 chamadas ao LLM.

## 2. Pesquisa de longa duração
*"Acompanhe e resuma novidades sobre agent harnesses ao longo da semana."*

- O processo recebe capability `net:fetch` (aprovada pelo usuário na criação, por ser sensível) e um budget semanal.
- A cada sessão o modelo busca fontes, grava achados com `memory_write` — cada parágrafo ancorado ao evento `exec.receipt` da busca que o produziu (`sources: [evt_…]`).
- Quando o budget da fatia acaba ⇒ `Suspended("budget:tokens")`. Um timer do kernel (ou o usuário) dá `proc.resume` com novo budget; o contexto é remontado a partir de core + parágrafos do tópico + últimos N eventos, não do transcript inteiro.
- Persistência entre sessões vem da memória, não de um transcript gigante. Isso é o oposto do "full context".

## 3. Tarefa autônoma de programação
*"Faça os testes de `parser` passarem."*

1. Capabilities: `shell:workspace` (workspace = clone do repo), sem rede.
2. O modelo lê arquivos, edita, roda `cargo test` — tudo via `shell`. Cada `cargo test` gera receipt com `exit_code`, hash da saída e hashes dos arquivos lidos.
3. Falha de ferramenta (exit ≠ 0) não é exceção do runtime: é informação para o modelo.
4. O processo pode criar um filho "tester" (`spawn`) com `shell:workspace` read-only e budget pequeno para revisar o diff — decisão do modelo, não do harness.
5. Ao final: `finish` com resumo; `memory_write` com a lição aprendida ("o parser usa X; o teste Y depende de Z"), ancorada aos receipts.
6. Mineração: a sequência `cargo build` → `cargo test` com pré-requisito "build exit 0" vira um EDG candidato para a família "rodar testes deste repo".

## 4. Tarefa multi-agente
*"Compare três bibliotecas de parsing e recomende uma."*

```mermaid
sequenceDiagram
    participant U as Usuário
    participant C as Coordenador
    participant R1 as Pesquisador A
    participant R2 as Pesquisador B
    U->>C: objetivo
    C->>C: decide paralelizar (modelo)
    C->>R1: spawn(obj: libs 1-2, caps: net:fetch, memory.write:topics/parsing/, budget 30%)
    C->>R2: spawn(obj: lib 3, mesmas caps, budget 20%)
    R1->>R1: pesquisa, memory_write
    R2->>R2: pesquisa, memory_write
    R1-->>C: send(resumo + p_ids)
    R2-->>C: send(resumo + p_ids)
    C->>C: recv x2, memory_search, síntese
    C->>U: finish(recomendação com links para p_ids)
```
- Os filhos escrevem no mesmo tópico; conflitos por `expected_version` são rejeitados pelo validador e o filho tenta de novo.
- O kernel limita `max_children` e a concorrência global; o modelo paga o paralelismo com o próprio budget, então só paraleliza quando compensa.
- Filhos podem usar modelos diferentes (ex.: um modelo barato para coleta, o de fronteira no coordenador).

## 5. Interrupção e recuperação
*O daemon morre (`kill -9`) no meio do passo 3 da tarefa de programação.*

1. Reinício: `acosd` abre o SQLite (o WAL garante que só eventos comitados existem) e verifica a cadeia de hashes.
2. Replay: reconstrói projeções a partir de `cursor` (checkpoint) até o fim do log.
3. Processos em `Running` voltam para `Ready` (`proc.recovered`).
4. Para cada `exec.intent` sem `exec.receipt`:
   - ferramenta declarada idempotente ⇒ reexecuta;
   - caso contrário ⇒ injeta no contexto: "a ação X foi iniciada mas o resultado é desconhecido; verifique o estado antes de repetir" — o modelo decide.
5. Ações com receipt **nunca** são repetidas; o modelo recebe o resultado gravado.
6. Para `llm.request` sem `llm.response`: a chamada é refeita (o custo é registrado de novo; é o único caso de trabalho duplicado).

## 6. Consolidação de memória em background
Processo de sistema `consolidator`, agendado quando o daemon está ocioso ou a cada N eventos `memory.committed`.

- Capabilities: `memory.read`, `memory.propose` (não `memory.write` direto), budget próprio pequeno, modelo barato.
- Entrada: parágrafos modificados desde o último cursor de consolidação + vizinhança (links, mesmo doc).
- Tarefas: juntar duplicatas, mover parágrafos para tópicos melhores, criar parágrafos `derived: true` de síntese (com `sources` = união dos originais), propor arestas causais/entidade (M6), arquivar parágrafos obsoletos (tombstone, nunca apagar Source).
- Saída: um lote de `MemoryOp` → validador → `memory.committed` em uma transação, ou rejeição inteira.
- Nunca roda sobre parágrafos com edição pendente de um processo ativo (lock otimista por versão); prioridade de scheduler sempre abaixo dos processos do usuário.

## 7. Reuso de decisões já resolvidas
*A tarefa 1 é pedida de novo, e depois pedida com o arquivo alterado.*

**Execução 2 (nada mudou):**
1. `task.created` com o mesmo fingerprint.
2. Gateway encontra EDG ativo para a família. Guards: `TaskFingerprint` ok, `FileHash(src/main.rs)` ok.
3. Executa `wc -l src/main.rs` direto ⇒ resultado idêntico ao gravado (exit 0, mesmo hash de stdout) ⇒ `exec.reused` + `ReuseCertificate{skipped_llm_calls: 1}`.
4. O passo seguinte (resposta) ainda envolve o modelo, a não ser que o EDG também tenha um nó terminal com saída determinística e a família tenha sido promovida a "totalmente determinística" pelo avaliador — no MVP o modelo sempre escreve a resposta final, com o resultado do reuso no contexto.

**Execução 3 (arquivo alterado):**
1. Guard `FileHash` falha ⇒ `exec.reuse_rejected{reason:"guard:file_hash"}`.
2. Volta ao caminho normal: LLM decide. O novo trace vira versão 2 do EDG; a v1 fica com `deviations += 1`.

**Desvio pós-execução:** se o guard passa mas o resultado diverge do esperado (exit code diferente), o gateway grava o receipt real, marca `exec.reuse_deviation`, e entrega o resultado ao **modelo** — nunca segue para o próximo nó do EDG.

O que **não** é reusado: decisões que dependem de leituras não declaradas, ferramentas de rede (a menos que marcadas determinísticas), e qualquer coisa com capability sensível.
