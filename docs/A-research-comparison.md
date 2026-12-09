# Deliverable A — Comparação das fundações de pesquisa

> Data da pesquisa: 2026-12-09. Todos os números citados são **dos próprios autores** e não foram reproduzidos aqui.
> Legenda de status: **Verificado** (li o paper/código), **Parcial** (só abstract/metadados), **Não verificável**.

## 1. Fontes consultadas

| Projeto | Referência primária | Código | Licença | Status da verificação |
|---|---|---|---|---|
| Freehand | arXiv:2612.02442 (Zeng et al., Microsoft Research, 01/12/2026) | github.com/microsoft/FreeHand (Python, "Alpha") | MIT | Verificado (README, AGENTS.md, `prompt.md`, `runtime/agent.py`) |
| HarnessMinusMinus | arXiv:2610.32813 v3 (Jiang, Gao, Xu, Zhao — Tsinghua + MSR Asia) | github.com/microsoft/HarnessMinusMinus (Python) | Apache-2.0 | Verificado (abstract + README); paper completo não lido linha a linha |
| Aeon (memória) | arXiv:2601.15311 v3 (M. Arslan) | github.com/mustafarslan/aeon (C++23 + Python) | MIT | Verificado (HTML do paper v3 + README) |
| AEON (substrato) | SSRN 7224638 (V. Sharma, 08/2026) | nenhum código público encontrado | desconhecida | **Parcial** — SSRN retornou HTTP 403; só o abstract via snippets |
| SoMem | arXiv:2611.11929 (Fu et al., CityU HK + Tencent) | github.com/Qi202/SoMem (Python) | MIT | Verificado (HTML do paper) |
| MAGMA | arXiv:2601.03236 v2, ACL 2026 long (Jiang et al., UT Dallas + UF) | github.com/FredJiang0324/MAGMA (Python) | MIT | Verificado (HTML do paper v2) |

Observações de verificação:
- Existe um repositório `chengwu2020/HarnessMM` quase idêntico ao da Microsoft; a relação (fork/staging) não foi confirmada.
- O README do Freehand e o abstract divergem na economia de custo (45% vs 49%).
- O site `aeoncore.in` usa vocabulário parecido com o AEON do SSRN ("dream consolidation", "heartbeat"), mas não tem autores nem paper vinculado. **Não é usado como fonte.**
- A fase "dream process" pedida no briefing **não aparece em nenhuma fonte verificada**. Aeon (Arslan) só faz compactação de armazenamento; o AEON (Sharma) menciona "autonomous background optimization" no abstract, sem detalhes legíveis. A consolidação em background do ACOS é, portanto, uma síntese própria a partir de SoMem (organização periódica) + MAGMA (slow path).

## 2. Comparação por projeto

### 2.1 Freehand — "deixe as decisões para o modelo"
- **Filosofia:** aplicação da Bitter Lesson a harnesses. Prompts, ferramentas, timeouts e compactação pré-definidos são "muleta" para modelos fracos e "jaula" para modelos de fronteira.
- **Arquitetura:** um único loop ReAct, só biblioteca padrão. Prompt de sistema de ~200 palavras que descreve o runtime sem impor regras.
- **Mecanismos:**
  - Uma única ferramenta: `bash` (com `timeout_s`). MCP é acessado *via* bash, não como ferramenta.
  - O modelo gerencia o próprio contexto: o transcript é um arquivo editável, e o que o modelo deixar no arquivo é o que vai na próxima chamada.
  - "Meter": linha anexada a cada turno com nº do turno, tamanho do contexto, tokens (parcela em cache), custo e tempo.
  - Trace de chamadas fora da vista do modelo.
  - AGENTS.md proíbe explicitamente: plan mode, ferramenta de todo, ferramenta de sub-agente, compactação automática, prompts de aprovação.
- **Resultados alegados:** melhor score e menor custo nos 11 cenários reportados (ex.: Terminal-Bench 4 com Opus 5.5: 61,9% a $3,34/tarefa vs Claude Code 54,9% a $4,91). Com modelos de tier inferior o resultado **inverte** (Sonnet 5.5: 34,9% Freehand vs 41,6% Claude Code).
- **Forças:** superfície mínima; meter dá ao modelo consciência de recursos; nenhuma dependência.
- **Limitações:** sem sandbox nem aprovação (roda com as permissões do usuário); sem persistência entre sessões além de arquivos; não aborda memória de longo prazo, concorrência ou reuso.

### 2.2 HarnessMinusMinus — "não pague duas vezes pela mesma decisão"
- **Filosofia:** harnesses chamam o modelo após cada resultado de ferramenta mesmo quando a próxima ação já foi decidida. Guardar decisões resolvidas e pular chamadas redundantes. Os pesos do modelo não mudam; só o harness é otimizado.
- **Arquitetura — Executable Decision Graph (EDG):**
  - Nós = operações (montar prompt, compactar contexto, chamar modelo/ferramenta, checar condição).
  - Arestas de controle (o que roda depois) e arestas de pré-requisito (qual operação anterior precisa ter devolvido um *receipt* de sucesso).
  - O paper **não** chama o EDG de DAG; aciclicidade não foi confirmada.
- **Mecanismos:**
  - *Guarded Decision Reuse (GDR):* uma ação já planejada só roda se os receipts de pré-requisito e as checagens do estado atual passarem; senão o modelo decide de novo.
  - *Certified Callback Substitution (CCS):* executa a ação planejada como tool call nativa com argumentos guardados e grava um **certificado** ligando o receipt ao ID da requisição de modelo que foi evitada.
  - *Recursive Self-Improvement (RSI):* edita nós/arestas/operadores; aceita a mudança se tokens/tarefa caem **e** a meta de sucesso no treino é mantida; a validação escolhe as regras congeladas para teste.
- **Resultados alegados (atores Qwen3.5-4B/9B):** HumanEval/DeepSeek Harness 96,28k → 11,62k tokens/tarefa (−87,93%) com sucesso 71,43% → 85,71%; MBPP −80,35% tokens; GAIA2 −12,41%; MiniWoB++ (HarnessMM-V) −29,56%. Custos de otimização offline reportados à parte.
- **Forças:** economia grande em famílias de tarefas repetitivas; certificados auditáveis; funciona sobre harnesses existentes.
- **Limitações:** exige loop de treino/validação por família de tarefas; código muito acoplado a benchmarks específicos; ganhos medidos em modelos pequenos; reprodutibilidade parcial (só MBPP recomputável a partir de agregados).

### 2.3 Aeon (Arslan) — memória como recurso gerenciado
- **Filosofia:** memória de agente deve ser gerenciada como um SO gerencia memória, não um saco de embeddings ("Vector Haze").
- **Arquitetura Core–Shell:** Core em C++23 ("Ring 0" — metáfora) com:
  - *Atlas:* árvore de vetores mmap, fan-out 64, INT8 opcional.
  - *Trace:* grafo episódico ordenado no tempo, em blocos de 1024 eventos.
  - *Semantic Lookaside Buffer:* cache de 64 centróides recentes, particionado por sessão.
  - *Sidecar Blob Arena:* arquivo append-only para texto completo.
  - Shell em Python para LLM/prompts; zero-copy via nanobind.
- **Persistência:** arquivos mmap com gerações; WAL com checksum; leituras lock-free (epoch reclamation); *shadow compaction* estilo Redis BGSAVE.
- **Importante:** os termos de SO são **metáforas**. Tudo roda em user space; não há modelo de processo, scheduler, IPC nem capabilities. Não há consolidação semântica nem "dream".
- **Resultados alegados:** microbenchmarks (ex.: busca Atlas FP32 a 1M nós ~10,5 µs; overhead do WAL <1%). **Nenhuma avaliação de qualidade de tarefa de agente.**
- **Valor para o ACOS:** padrões de engenharia de persistência (WAL + compactação em sombra + cache quente), não o modelo cognitivo.

### 2.4 AEON (Sharma) — substrato cognitivo persistente
- **O que é verificável (abstract):** propõe um "Persistent Cognitive Operating Substrate" que assume parte das funções de um SO, combinando execução persistente, aprendizado contínuo, memória semântica, comunicação baseada em capabilities e otimização autônoma em background; **coexiste** com o SO em vez de substituí-lo; avaliação em hardware restrito (o perfil do autor sugere ESP8266/Arduino — inferência).
- **Não verificável:** componentes, modelo de processos, detalhes de capabilities, números, licença.
- **Valor para o ACOS:** apenas a tese de posicionamento — **um substrato em nível de aplicação, ao lado do SO**, com capabilities e persistência como primitivas. Nenhum mecanismo concreto é importado dele.

### 2.5 SoMem — memória que o agente organiza
- **Filosofia:** o LLM decide a organização (o que resumir, agrupar, revisar); o runtime garante consistência de evidência e regras de acesso. Edições são *staged* antes de aceitas.
- **Estruturas:**
  - *Source:* arquivo imutável dos registros originais (proveniência).
  - *Topic docs:* Markdown editável; cada parágrafo é uma unidade com ID, texto, links para outros parágrafos e âncoras ligando trechos a tempos de evento e registros Source.
  - *Core:* Markdown limitado em tamanho, sempre no contexto inicial.
  - Views derivadas automaticamente: Graph (links/backlinks), Timeline (ano/mês/dia), Recent (K mais novos).
- **Escrita:** Source primeiro → agente cria/revisa parágrafos → validador (Source intocado, estrutura válida, refs resolvem, tempos/paths permitidos, limites de Core) → normalização + reparo de links. Rejeição deixa a memória intacta.
- **Leitura:** loop livre de ferramentas: Core + Recent + lista de arquivos → BM25/embeddings, leitura por faixa de linhas, seguir links, consultar Source.
- **Resultados alegados:** LoCoMo 88,96 (vs E-mem 86,30); LongMemEval-S 76,50; BEAM-100K 54,02. Ablação: sem Source −8,64, sem Topic −2,92 (únicos estatisticamente distinguíveis de zero).
- **Limitações:** custo alto (LoCoMo $229,73 total vs Mem0 $6,75); ~5–7 chamadas e ~20 s por consulta; validador checa estrutura, não verdade; avaliado só em QA sobre histórico conversacional.

### 2.6 MAGMA — memória multi-grafo
- **Filosofia:** cada evento de memória vive em quatro grafos de relação; recuperação = travessia guiada pela intenção da pergunta.
- **Estruturas:** multigrafo dirigido ordenado no tempo + índice vetorial + índice de palavras-chave. Arestas: temporais (imutáveis), causais (inferidas), semânticas (similaridade), de entidade (ligam eventos a nós de entidade).
- **Escrita:** *fast path* sem LLM (segmenta evento, aresta temporal, indexa embedding, enfileira) + *slow path* em background (LLM lê vizinhança 2-hop e infere arestas causais/entidade).
- **Leitura:** classifica pergunta (Why/When/Entity), resolve datas relativas → âncoras por RRF (vetor + keyword + filtro temporal, k=60) → beam search ponderado por tipo de aresta (≤5 hops, ≤200 nós) → contexto ordenado causal/temporalmente e comprimido ao orçamento.
- **Resultados alegados:** LoCoMo 0,700 (judge, gpt-4o-mini) vs Nemori 0,590; LongMemEval 61,2%; 0,7–4,2k tokens/consulta; 1,47 s. Ablação: sem roteamento adaptativo 0,637; grafo único 0,531–0,590.
- **Limitações:** qualidade depende do LLM de consolidação (pode alucinar arestas); mais complexo que vetor puro; só dois benchmarks.
- **Não compare** 88,96 (SoMem, accuracy, modelo forte) com 0,700 (MAGMA, judge score, gpt-4o-mini): métricas e modelos diferentes.

## 3. Mapa de conceitos: sobreposições, conflitos e lacunas

### 3.1 Sobreposições (redundâncias a eliminar)
| Conceito | Aparece em | Decisão no ACOS |
|---|---|---|
| Registro imutável de origem | SoMem (Source), Aeon (Trace + Blob Arena), MAGMA (eixo temporal), HarnessMM (receipts) | **Um único event log** append-only. Source do SoMem, eixo temporal do MAGMA e receipts do HarnessMM são *views* desse log. |
| Grafo de relações | SoMem (view Graph), MAGMA (4 grafos) | Um índice de conhecimento derivado dos parágrafos aceitos, com arestas tipadas (MAGMA) — substitui a view Graph do SoMem. |
| Linha do tempo | SoMem (Timeline), MAGMA (arestas temporais), Aeon (Trace) | Derivada do event log + âncoras temporais dos parágrafos. |
| Trabalho em background | SoMem (organização periódica), MAGMA (slow path), Aeon (compactação), HarnessMM (RSI offline) | Um só mecanismo: **processos de background agendados pelo kernel**, com capabilities restritas e saída sempre *staged*. |
| Gate de aceitação | SoMem (validador de edições), HarnessMM (aceite por tokens + sucesso) | Padrão único **propor → validar → commit**, aplicado a memória, a EDGs e a políticas. |

### 3.2 Conflitos de premissa
1. **Freehand × HarnessMM** — o primeiro tira estrutura do harness (ganha com modelos de fronteira); o segundo adiciona estrutura aprendida (ganha com modelos pequenos). *Resolução:* o modelo decide por padrão; reuso é um atalho que o runtime oferece só quando os guards são checáveis por máquina; qualquer desvio devolve o controle. O roteamento de modelos usa isso: fronteira para tarefas novas, modelo barato + reuso para rotina.
2. **Freehand × segurança** — Freehand não tem sandbox nem aprovações por design. *Resolução:* manter a superfície mínima de ferramentas, mas toda ação passa por um gateway com capabilities e sandbox. Aprovação humana só para capabilities marcadas como sensíveis (não para cada comando).
3. **SoMem × MAGMA quanto à fonte da verdade** — SoMem: documentos editados pelo agente; MAGMA: grafos gerados automaticamente. *Resolução:* documentos (validados) são a verdade semântica; grafos são índices reconstruíveis. Arestas inferidas por LLM passam pelo mesmo validador.
4. **Custo de memória** — SoMem é caro para construir (o paper admite). *Resolução:* fast path do MAGMA na escrita (sem LLM), organização do SoMem só no background e com orçamento.
5. **Metáfora de SO** — Aeon usa termos de SO como metáfora; o briefing pede abstrações reais (processos, scheduler, IPC). *Resolução:* implementá-las de verdade, mas em **nível de aplicação** (daemon user-space), não em kernel.

### 3.3 Lacunas que nenhuma fonte cobre
- Modelo de processos cognitivos com ciclo de vida, suspensão/retomada e budgets (só o AEON do SSRN menciona, sem detalhes verificáveis).
- Capabilities concretas para ferramentas e memória.
- Concorrência entre agentes com memória compartilhada controlada.
- Distinção formal entre *conhecimento*, *decisão*, *execução* e *resultado verificado* (HarnessMM chega perto com receipts).
- Auto-melhoria com separação entre **propor** e **autorizar implantação**, e rollback.
- Recuperação após crash no nível da tarefa (Aeon faz no nível do armazenamento).

## 4. Licenças e reuso
Todas as fontes com código verificado são permissivas (MIT ou Apache-2.0). Como o ACOS é escrito em Rust e todas as implementações são Python/C++, **reusamos ideias, não código**. Se algum trecho for portado literalmente no futuro, manter o aviso de copyright (MIT) ou NOTICE (Apache-2.0). O texto dos papers no arXiv segue a licença do arXiv; o Aeon está em CC BY 4.0.

## 5. O que é realisticamente integrável

| Mecanismo | Origem | Integrável no MVP? | Complexidade |
|---|---|---|---|
| Prompt mínimo + poucas ferramentas + meter | Freehand | Sim (M2) | Baixa |
| Contexto gerenciado pelo modelo | Freehand | Parcial: o modelo pode pedir para descartar/fixar mensagens; transcript editável fica para depois | Média |
| Receipts + guards + reuso com certificado | HarnessMM | Sim, para reuso intra-família guiado por fingerprint (M4) | Média |
| RSI que edita o EDG | HarnessMM | Não no MVP; só propostas com aprovação (M8) | Alta |
| WAL + compactação em sombra | Aeon | Sim, via SQLite WAL (não reimplementar) | Baixa |
| Árvore de vetores SIMD / SLB | Aeon | Não; prematuro para escala de workstation | Alta |
| Source + Topic + Core + validador | SoMem | Sim (M3) | Média |
| Grafos tipados + roteamento de consulta | MAGMA | Depois (M6); FTS5 primeiro | Média–alta |

## 6. Oportunidades de melhoria sobre as fontes
1. **Guards declarativos e baratos:** em vez de RSI por benchmark, cada ferramenta declara o que lê (arquivos, rede, env) e o runtime faz o hash disso como guard. Reuso vira um cache endereçado por conteúdo com verificação de receipt.
2. **Proveniência ponta a ponta:** ligação explícita `parágrafo → evento Source → trace de execução → requisição de modelo`, unindo SoMem e HarnessMM.
3. **Validador comum** para edições de memória, arestas de grafo e EDGs.
4. **Segurança como primitiva** (ausente em Freehand e Aeon).
5. **Métricas comparáveis:** o meter do Freehand vira o registro de avaliação usado pelo loop de auto-melhoria.
