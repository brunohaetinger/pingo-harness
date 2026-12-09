# Deliverable E — Auto-melhoria recursiva controlada

## 1. Princípio
O sistema pode **propor** mudanças em si mesmo; nunca pode **autorizar** a própria implantação. Toda mudança é um artefato versionado, avaliado contra um baseline em tarefas que o otimizador não viu, e reversível por um único evento.

Inspiração: o RSI do HarnessMM (aceitar só se tokens caem e a meta de sucesso é mantida; validação escolhe o que congelar). Diferença: aqui a mudança não é aplicada pelo otimizador, e a métrica de aceite é multi-objetivo, com qualidade e segurança como restrições duras, não como termos a trocar por tokens.

## 2. O que pode ser alterado (superfície de configuração)

| Alvo | Exemplo | Risco | Quem aprova |
|---|---|---|---|
| Política de roteamento de modelos | usar modelo barato para tarefas da família F | médio | política automática se passar nos gates; humano se for nova família |
| Ativação de EDGs | promover EDG candidato a ativo | baixo–médio | automático com gates |
| Parâmetros de recuperação | K de recentes, top-N do FTS, peso por tipo de aresta | baixo | automático com gates |
| Prompt de sistema / descrições de ferramentas | reescrever a descrição de `memory_write` | médio | humano |
| Política de consolidação | frequência, budget | baixo | automático |
| Scheduler | fatia, prioridade | médio | humano |
| Capabilities, sandbox, validador, gateway, kernel, o próprio avaliador | — | **crítico** | **fora do escopo da auto-melhoria** (só mudança de código feita pelo humano) |

A superfície é um arquivo de configuração versionado (`config/policy.<versão>.toml`), não código. O otimizador não tem capability de escrita em código, em `config/` ativo nem no conjunto de avaliação.

## 3. O ciclo

```mermaid
flowchart LR
    M["Métricas<br/>(eval_records)"] --> A["Análise<br/>(processo optimizer)"]
    A --> P["Proposta<br/>(diff de política + hipótese)"]
    P --> B["Benchmark<br/>baseline vs candidato<br/>em suite fixa + held-out"]
    B --> G{"Gates"}
    G -->|falha| X["Rejeitada<br/>(registrada)"]
    G -->|passa| H{"Precisa de humano?"}
    H -->|sim| U["Aprovação do usuário"]
    H -->|não| D["Canário"]
    U --> D
    D --> W["Monitoramento<br/>em produção"]
    W -->|regressão| R["Rollback automático"]
    W -->|ok| K["Promovida a baseline"]
```

1. **Coleta** — cada tarefa gera um `EvaluationRecord` (doc C §12).
2. **Análise** — o processo `optimizer` (capabilities: `eval.read`, `trace.read`, `proposal.create`) procura padrões: famílias com muitas chamadas ao LLM e traces quase idênticos (candidatas a EDG), recuperações que nunca são usadas no contexto final, ferramentas que falham repetidamente, modelos caros em tarefas que modelos baratos resolvem.
3. **Proposta** — `proposal.created{diff, hipótese, métrica alvo, risco}`.
4. **Benchmark** — o kernel (não o otimizador) roda baseline e candidato na mesma suite.
5. **Gates** → canário → promoção ou rollback.

## 4. Métricas
Por tarefa (registradas) e agregadas por família, por versão de configuração:

| Métrica | Definição | Tipo |
|---|---|---|
| Taxa de sucesso | tarefas com critério de aceitação verificável atendido | **restrição dura** |
| Qualidade | rubrica/juiz LLM em tarefas sem critério verificável — rotulada como estimativa | restrição (com margem) |
| Violações de segurança | ações negadas por capability, aprovações recusadas, tentativas fora do sandbox | **restrição dura (= 0 novas)** |
| Tokens/tarefa, custo/tarefa | do meter | objetivo |
| Chamadas ao LLM/tarefa, taxa de reuso | `llm_calls`, `reused_calls` | objetivo |
| Latência | wall-clock | objetivo |
| Taxa de falha de ferramenta | exit ≠ 0 não esperado | diagnóstico |
| Taxa de desvio de reuso | `reuse_deviation / reuse_attempts` | diagnóstico; alto ⇒ aposentar EDG |
| Qualidade de recuperação | fração de parágrafos recuperados citados na resposta/ações | diagnóstico |
| Eficiência de contexto | pico de tokens de contexto / tokens úteis | objetivo |
| Taxa de recuperação | tarefas interrompidas concluídas após restart | restrição |
| Custo por tarefa concluída | custo total / sucessos (penaliza falhas baratas) | **objetivo principal** |

"Custo por tarefa concluída" é o objetivo principal justamente para impedir que se otimize só tokens à custa de sucesso.

## 5. Metodologia de benchmark
- **Suite fixa** em `eval/suites/<nome>/`: tarefas com critério de aceitação executável (testes, comparação de saída, checagem de arquivo), em um workspace descartável restaurado a cada execução.
- **Divisão:** `train` (o otimizador pode ver traces), `validation` (decide gates), `held-out` (só o kernel vê; nunca entra em contexto do otimizador; usado para checar overfitting a cada N promoções).
- **Pareamento:** baseline e candidato rodam as mesmas tarefas, mesmo modelo/seed quando o provedor permite, intercalados no tempo para reduzir viés de rede/provedor.
- **Repetições:** ≥3 execuções por tarefa; reportar média e intervalo (bootstrap). Mudanças dentro do ruído não são promovidas.
- **Provedor mock** para testes de regressão do runtime (determinístico); provedores reais para avaliação de políticas.

## 6. Gates de implantação
Uma proposta é promovida só se, no conjunto `validation`:
1. sucesso do candidato ≥ sucesso do baseline − 0 (sem regressão; para suites pequenas, nenhuma tarefa que passava passa a falhar);
2. zero novas violações de segurança;
3. melhora no objetivo declarado maior que o intervalo de ruído medido;
4. nenhuma métrica-restrição piora além da margem configurada;
5. se o alvo for de risco "humano" (tabela §2): aprovação explícita do usuário via `acos proposals approve <id>`.

Depois: **canário** — a nova versão atende uma fração das tarefas reais da família por N tarefas ou T horas; regressão em sucesso ou desvio ⇒ rollback automático.

## 7. Rollback
- A configuração ativa é um ponteiro: evento `policy.activated{version}`. Rollback = `policy.activated{versão anterior}`. Nada é sobrescrito.
- EDGs: status `Active → Retired` por evento; o histórico fica.
- Memória: edições são eventos; desfazer um lote = aplicar o lote inverso (gerado a partir das versões anteriores dos parágrafos). Source nunca muda.
- Gatilhos automáticos: queda de sucesso no canário, taxa de desvio de reuso acima do limite, aumento de custo por tarefa concluída.

## 8. Barreiras contra auto-modificação descontrolada
- O otimizador roda como processo comum com capabilities fixas no código do kernel; não pode chamar `spawn` com capabilities que não tem (atenuação).
- Não existe ferramenta que escreva em `config/` ativo, `eval/`, código ou no event log.
- O avaliador e os gates são código do kernel, fora da superfície de configuração.
- Toda proposta e decisão fica no log com quem aprovou.
- Limite de taxa: no máximo N promoções por dia e por alvo; promoções sucessivas no mesmo alvo exigem reavaliação no held-out.
- Mudanças em prompts de sistema ou descrições de ferramentas sempre exigem humano, porque podem alterar o comportamento de segurança do modelo de forma não medida pela suite.
