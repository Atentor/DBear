# Diagnóstico da execução SQL no DBear

**29/12/2026 · Oracle e PostgreSQL · Windows x64**

## Resultado após a implementação

O editor entrega uma prévia somente leitura enquanto verifica a origem e as chaves. A sessão original continua responsável por metadados, transações, cancelamento e paginação. O DBear não repete a instrução para obter a prévia. A grade só habilita a edição após a identificação. A gravação continua sujeita à revalidação no servidor.

No teste de dez linhas, a primeira página apareceu em um quadro separado nas 21 repetições aquecidas de cada banco, tanto localmente quanto com 20 ms de atraso adicional. O ensaio verifica a presença da primeira linha nas formas do egui e mede até concluir a tesselação na CPU. Não inclui GPU nem apresentação física. As medianas abaixo estão em milissegundos, com atraso adicional.

| Banco | Primeiro quadro antes | Primeiro quadro agora | p95 agora | Quadro com metadados agora | Sessão livre agora |
| --- | ---: | ---: | ---: | ---: | ---: |
| Oracle Free 23 nativo | 130,85 | 22,08 | 22,35 | 45,16 | 65,82 |
| PostgreSQL 18.7 | 149,62 | 85,99 | 86,73 | 129,90 | 150,76 |

Sem atraso artificial, a primeira linha apareceu em 1,16 ms no Oracle e 3,00 ms no PostgreSQL após aquecimento. Na primeira consulta local da série Oracle, o primeiro quadro levou 42,43 ms e o quadro com as chaves levou 1.733,11 ms. O custo de aquecer o dicionário ainda pode ser alto.

### Tempo no provedor

Medições independentes da interface, com os mesmos 20 ms adicionais. A resposta final inclui os metadados da grade quando aplicáveis. A conferência da transação acontece depois. A coluna de prévia mede até o provedor produzir o primeiro lote. Para LOBs sob demanda, o carregamento posterior do conteúdo fica fora dos dois tempos.

| Caminho | Resposta anterior em ms | Prévia nova em ms | Resposta nova em ms | Chamadas Oracle antes e agora |
| --- | ---: | ---: | ---: | ---: |
| Oracle, dez linhas editáveis | 130,10 | 21,28 | 44,42 | 6 → 2 |
| Oracle, primeira página com 100 linhas | 130,74 | 21,93 | 46,01 | 6 → 2 |
| Oracle, 200 linhas de DBMS_OUTPUT | 4.338,58 | — | 151,58 | 206 → 7 |
| Oracle, 100 CLOBs completos | 2.257,50 | 2.176,44 | 2.201,62 | 107 → 103 |
| Oracle, mesmos 100 CLOBs sob demanda | — | 43,12 | 66,45 | — → 3 |
| PostgreSQL, dez linhas editáveis | 148,32 | 84,62 | 128,11 | — |
| PostgreSQL, primeira página com 100 linhas | 127,69 | 68,86 | 116,16 | — |

Foram 21 repetições aquecidas por consulta comum e três por cenário com CLOB e saída PL/SQL na série com atraso. O modo padrão ainda lê o conteúdo completo. Para adiar essa leitura, consulte [LOBs sob demanda](grades.md#lobs-sob-demanda-no-oracle-nativo).

### Repetição em novas instâncias

Repeti o teste dos provedores com 20 ms adicionais, 51 amostras aquecidas por consulta comum e 11 nos demais casos. Os tempos estão em milissegundos. A leitura integral mede a soma do tempo decorrido desde o envio até o último lote, incluindo os controles intermediários. A verificação final da transação está fora do intervalo.

| Consulta | Amostras | Mediana da prévia | Mediana da resposta | p95 da resposta |
| --- | ---: | ---: | ---: | ---: |
| Oracle, dez linhas editáveis | 51 | 21,32 | 44,48 | 44,92 |
| Oracle, primeira página com 100 linhas | 51 | 21,66 | 44,78 | 45,55 |
| Oracle, 2.105 linhas até o fim do cursor | 11 | 21,63 | 555,67 | 556,49 |
| Oracle, 200 linhas de DBMS_OUTPUT | 11 | — | 149,89 | 151,53 |
| Oracle, 100 CLOBs completos | 11 | 2.160,19 | 2.183,74 | 2.187,10 |
| Oracle, mesmos 100 CLOBs pendentes | 11 | 42,73 | 66,36 | 67,39 |
| PostgreSQL, dez linhas editáveis | 51 | 84,84 | 128,63 | 129,28 |
| PostgreSQL, primeira página com 100 linhas | 51 | 63,73 | 107,62 | 108,25 |
| PostgreSQL, 2.105 linhas até o fim do cursor | 11 | 63,77 | 193,75 | 194,73 |

As séries têm cargas de fundo diferentes na máquina de desenvolvimento. Para a primeira página no PostgreSQL, por exemplo, as medianas de resposta foram 116,16 e 107,62 ms. A primeira consulta Oracle de dez linhas nessa repetição ainda levou 1.896,22 ms para completar os metadados, com prévia em 75,50 ms. Considere o primeiro acesso e a variação entre execuções ao definir metas para outro ambiente.

### Mudanças e regressões cobertas

- **PostgreSQL.** A classificação de um único SELECT orienta o leitor e a atualização do catálogo. O teste restaura uma aba de definição, lê 150 de 150 linhas, executa consultas curtas pelos dois atalhos e confirma a atualização após um DDL real. O envio em sequência de DECLARE e FETCH conserva a ordem e o erro original. A suíte verifica transações anteriores, funções com escrita, cancelamento e reutilização da sessão.
- **Oracle.** A primeira página de 100 linhas e os metadados da tabela usam uma chamada cada no caso medido. O leitor de saída usa GET_LINES. Os testes incluem caracteres suplementares, linhas vazias e longas, limites e erro de compilação do leitor em conta restrita. O erro ORA-06550 foi provocado com uma referência indisponível no leitor de teste, sem mudar privilégios de PUBLIC.
- **Interface.** Cada execução tem seu próprio canal de prévia. Uma prévia de até 1 MiB e no máximo 100 linhas pode coexistir brevemente com a resposta final. A IDE descarta a prévia ao cancelar, desconectar ou receber o resultado. O teste com 125 linhas confere o bloqueio da exportação, o carregamento de LOBs após o fim do cursor e a liberação da exportação. Os tempos são locais e temporários.

### Consulta simultânea com a carga do catálogo

Em uma execução do teste `oracle_catalog_scale` com Oracle Free 23, o esquema tinha pelo menos 8.000 objetos, incluindo 2.000 tabelas com índices, procedimentos e triggers. A sessão auxiliar demorou 147,77 ms para listar os nomes. Na sessão do editor, com transação aberta, a primeira página de uma consulta de 205 linhas levou 4,35 ms durante essa leitura. Depois da listagem, a próxima página começou na linha 101. O teste confirmou a transação anterior e o efeito do rollback.

A primeira carga das propriedades de uma tabela levou 3,15 s e o catálogo completo levou 4,48 s. São observações individuais em uma instância local, com o perfil de testes do Cargo. Essas leituras de metadados ainda podem ser lentas. O resultado sustenta manter o leitor auxiliar separado e evitar uma atualização completa após um SELECT.

### Como verificar uma nova compilação

No Windows x64, a partir da raiz do projeto, use PowerShell, Rust, Docker, Node.js e instâncias de teste descartáveis. Os testes de integração criam suas próprias contas no Docker. A leitura das estatísticas de sessão é uma exigência do ensaio de chamadas de rede. A instalação comum do editor dispensa essa permissão.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --release --locked
.\scripts\test-oracle.ps1 -OracleImage gvenzl/oracle-free:23-full-faststart -ReleaseChecks -Desktop -CatalogScale
.\scripts\test-oracle-tcps.ps1
.\scripts\test-postgres-debugger.ps1
.\scripts\test-windows-update.ps1
.\scripts\package-portable.ps1
```

Para o Oracle XE 11g, repita `test-oracle.ps1` com `-LegacyClient` e o caminho do Instant Client x64. Nesta validação foi usado o OCI 19.33. Execute os roteiros em sequência para evitar que o vinculador do Windows tente substituir um teste em uso. Os testes de atualização geram chaves temporárias. Para distribuir uma versão estável, siga a [homologação](homologacao.md) e o [processo de distribuição](distribuicao-windows.md).

## Diagnóstico anterior à implementação

As seções a seguir registram a linha de base e as propostas que motivaram as mudanças. “Atual” nessas comparações identifica a árvore baseada em `2ed808b` antes da implementação. As descrições de código e os números de linha dessa etapa são históricos.

A comparação com a revisão `1f0c0f3`, anterior à inclusão do controle de autocommit por perfil, não mostrou uma regressão generalizada de leitura. Havia custos recorrentes amplificados pela rede e picos no primeiro acesso ao dicionário. Os protótipos foram executados em uma cópia isolada.

## Do comando ao primeiro quadro

Para dez linhas de uma tabela com chave primária e chave estrangeira, medi o fluxo desde `App::execute(false)` até o primeiro quadro em que o egui desenhou a primeira linha. A conexão já estava aberta. O teste acrescentou 20 ms no caminho de ida ao banco. Todos os tempos são medianas de 21 execuções após aquecimento, em milissegundos.

| Banco | Tempo interno da grade | Resposta recebida pela IDE | Primeiro quadro pronto em CPU | Sessão livre para outro SQL |
| --- | ---: | ---: | ---: | ---: |
| Oracle Free 23, nativo | 130,04 | 130,10 | 130,85 | 151,24 |
| PostgreSQL 18.7 | 105,19 | 148,93 | 149,62 | 170,44 |

Preparar o quadro após o recebimento custou 0,75 ms no Oracle e 0,70 ms no PostgreSQL. O p95 foi de 0,85 e 0,80 ms, respectivamente. Isso coloca a investigação nos provedores e na sessão para este cenário. O ensaio não inclui a apresentação pela GPU, a sincronização do monitor ou a latência física do teclado.

O [indicador da grade](../crates/app/src/workspace.rs#L510) usa `QueryResult.elapsed`. No PostgreSQL, o [cronômetro do cursor](../crates/postgres/src/cursor.rs#L78) termina antes de [identificar a origem, os tipos e as chaves](../crates/postgres/src/lib.rs#L487). No Oracle nativo, a [identificação](../crates/oracle/src/query.rs#L182) já está incluída. O [histórico](../crates/app/src/activity.rs#L32) mede do envio até o processamento da resposta. A espera anterior ao envio fica fora desses dois relógios.

Após a resposta, [a IDE confere o estado da transação](../crates/app/src/model.rs#L1581). Uma execução seguinte pode [ficar aguardando](../crates/app/src/model.rs#L1075). No Oracle há outra chamada ao banco. No PostgreSQL há uma sondagem quando o cursor foi fechado. Com cursor ativo, o provedor PostgreSQL responde localmente.

## Como a rede muda o custo

O ensaio abaixo mede do envio ao evento de resposta do provedor, sem desenho e sem a verificação posterior de transação. A primeira página tem 100 linhas de uma tabela com 2.105 registros. A segunda página usa o mesmo cursor. Os valores são medianas em ms. O p95 se refere à coluna com atraso.

| Consulta pelo editor | Local | Com 20 ms adicionais | p95 com atraso | Idas e voltas Oracle |
| --- | ---: | ---: | ---: | ---: |
| Oracle nativo, `SELECT 1 FROM dual` | 0,55 | 21,31 | 21,52 | 1 |
| Oracle nativo, 10 linhas editáveis | 6,90 | 130,10 | 130,65 | 6 |
| Oracle nativo, primeira página | 7,20 | 130,74 | 132,26 | 6 |
| Oracle nativo, segunda página | 0,59 | 21,13 | 21,35 | 1 |
| Oracle XE 11g com OCI, primeira página | 4,10 | 45,04 | 45,51 | 2 |
| PostgreSQL, `SELECT 1` | 3,20 | 125,92 | 126,27 | — |
| PostgreSQL, 10 linhas editáveis | 5,10 | 148,32 | 148,74 | — |
| PostgreSQL, primeira página | 4,66 | 127,69 | 128,34 | — |
| PostgreSQL, segunda página | 0,57 | 20,94 | 21,28 | — |

Como controle, o mesmo SQL de dez linhas enviado pelo comando interno `Execute` levou 42,18 ms no Oracle e 21,08 ms no PostgreSQL com atraso. Esse comando não oferece as mesmas garantias de paginação e edição do editor. A diferença agrega o trabalho adicional do fluxo da IDE, inclusive o que o servidor executa em nome dela. Nenhuma dessas colunas mede isoladamente a CPU do banco.

### Oracle

- **Abertura da grade.** O driver nativo [antecipa duas linhas e lê lotes de 100](../vendor/oracledb/src/statement/options.rs#L65). O [editor](../crates/oracle/src/query.rs#L161) precisa de outra chamada para completar a primeira página. Para uma projeção direta sem esquema explícito, [a identificação](../crates/oracle/src/grid.rs#L125) ainda procura o esquema corrente, consulta colunas e restrições e busca referências. Foram seis idas e voltas no total. O [caminho OCI](../crates/oracle/src/grid/oci.rs#L7) combina esses metadados e já antecipa 100 linhas. Para controlar a diferença de versão do servidor, também executei OCI 19.33 sobre o mesmo Free 23. A primeira página levou 44,31 ms e duas idas e voltas.
- **Primeira execução.** No primeiro ensaio local no Free, a consulta de dez linhas pelo editor demorou 2.098 ms. As duas seguintes levaram cerca de 7 ms. Na primeira série, `V$SQL` registrou 1.269 ms acumulados para o SQL interno de colunas e 862 ms para o de referências, em 14 execuções de cada. Esses números acumulados indicam o custo do dicionário e não isolam a primeira execução. Uma primeira execução do próprio protótipo também passou de um segundo. Reduzir as chamadas ajuda nas repetições, mas ainda vale exibir os dados antes de habilitar a edição.
- **CLOB.** Para as mesmas 100 linhas, projetar três colunas comuns levou 130,24 ms e seis idas e voltas. Incluir a coluna CLOB com textos curtos levou 2.257,50 ms e 107 idas e voltas. O [leitor nativo](../crates/oracle/src/values.rs#L53) acessa cada LOB. Uma prévia explícita com `DBMS_LOB.SUBSTR(note, 250, 1)` levou 42,63 ms e duas idas e voltas. A expressão também deixa a grade somente leitura. Todos os valores de teste cabiam em 250 caracteres. Em dados reais, uma prévia pode omitir conteúdo e deve ser identificada como parcial. A IDE não deve reescrever o SQL automaticamente.
- **PL/SQL.** A [saída nativa](../crates/oracle/src/query.rs#L115) chama `GET_LINE` repetidamente. Um bloco de 200 linhas de saída fez 206 idas e voltas e levou 4.338,58 ms. O [OCI](../crates/oracle/src/legacy/query.rs#L160) já usa `GET_LINES` e um CLOB temporário. A conferência de contexto após PL/SQL também precede a entrega ao aplicativo.

### PostgreSQL

Uma leitura paginável em sessão livre, com autocommit, passa por [duas consultas a pg_locks enviadas juntas](../crates/postgres/src/cursor.rs#L24), `BEGIN READ ONLY`, `DECLARE`, `FETCH` e, quando faltam linhas para completar o lote, `ROLLBACK` da transação interna. Depois, o [provedor prepara o SQL para descrever o resultado](../crates/postgres/src/grid_source.rs#L143) sem executar novamente o comando do usuário. As consultas de chaves e editabilidade são enviadas juntas quando aplicáveis. Essa sequência explica por que dez linhas podem demorar mais que as primeiras 100. Para o caso medido, são aproximadamente sete esperas sequenciais e seis, respectivamente, estimadas pelo código.

O modo de execução também importa. [Scripts e consultas que não passam pela classificação de leitura](../crates/postgres/src/query.rs#L49) seguem o caminho sem cursor. Nele, [o provedor consome a resposta inteira](../crates/postgres/src/query.rs#L191), mesmo quando atingiu o limite de retenção. Isso preserva erros posteriores e evita repetir comandos. Uma consulta grande nesse modo pode demorar muito mais que uma primeira página.

#### Falha reproduzida ao reutilizar uma aba de definição

Em uma base descartável com mil tabelas, executei `SELECT * FROM generate_series(1,150)` numa aba comum e numa aba com a marca de [atualização após DDL](../crates/app/src/designer/definition.rs#L302). O teste exercitou o modelo da IDE, alternando sete pares da versão atual e do protótipo. Os tempos são medianas locais desde o disparo, sem atraso adicional.

| Aba | Primeira resposta | Sessão livre | Linhas após solicitar a próxima página |
| --- | ---: | ---: | ---: |
| Comum, atual | 4,63 ms | 5,76 ms | 150 de 150 |
| Definição reutilizada, atual | 3,51 ms | 272,85 ms | 100 de 150, cursor encerrado |
| Definição reutilizada, protótipo | 3,24 ms | 4,63 ms | 150 de 150 |

A [marca da aba](../crates/app/src/model.rs#L1514) permanece ativa quando se troca o DDL por um SELECT. O DBear solicita o catálogo completo na sessão principal e o [provedor fecha o cursor](../crates/postgres/src/lib.rs#L382). A demora afeta principalmente a próxima ação. O mesmo resultado parcial apareceu nas sete repetições. A marca também é [salva com a aba](../crates/app/src/recovery.rs#L195).

## O que mudou em relação à revisão anterior

Com 20 ms adicionais, comparei a leitura da primeira página na revisão `1f0c0f3` com a árvore de trabalho baseada em `2ed808b`. A revisão antiga teve 11 amostras aquecidas e a atual teve 21.

| Banco | Revisão anterior | Atual |
| --- | ---: | ---: |
| Oracle Free nativo | 131,02 ms | 130,74 ms |
| Oracle XE com OCI | 826,62 ms | 45,04 ms |
| PostgreSQL | 127,97 ms | 127,69 ms |

O OCI antigo fazia seis idas e voltas e o atual fez duas. A diferença de tempo também depende do custo do SQL de dicionário no XE. Para PL/SQL nativo com 200 linhas houve um aumento de 203 para 206 chamadas entre as revisões. O novo fluxo inclui proteção de autocommit e conferência de contexto. Não há informação sobre a versão, o plano, bloqueios ou a latência do ambiente em que a lentidão foi percebida.

## Decisão de engenharia

Manteria o [contrato de sessão assíncrona](../crates/app/src/provider.rs#L1), o [leitor auxiliar de catálogo](../crates/app/src/catalog_reader.rs#L1), a grade virtualizada e os cursores. Uma conexão arbitrária por comando perderia continuidade de transações, objetos temporários e estado da sessão. Aumentar todos os lotes também não resolve consultas auxiliares nem leituras individuais de CLOB.

Os tempos da tabela usam 20 ms de atraso adicional, exceto no teste da aba de definição.

| Prioridade | Mudança | Resultado do ensaio |
| --- | --- | --- |
| 1 | Atualizar o catálogo pelo efeito da execução. Proteger a continuação da consulta em abas de definição. | O teste local da aba voltou a alcançar 150 linhas. O protótipo só cobre o caso com cursor aberto. |
| 2 | No Oracle nativo, antecipar a página de 100 linhas, usar uma consulta de dicionário e manter a revalidação sob bloqueio ao salvar. | Primeira página de 130,74 para 44,15 ms. Seis chamadas caíram para duas. |
| 3 | Ler DBMS_OUTPUT em lote no nativo, com limites e tratamento de permissões. | Para 200 linhas, de 4.338,58 para 148,59 ms. Foram sete chamadas. |
| 4 | No PostgreSQL, enviar DECLARE e FETCH em ordem sem esperar a resposta intermediária, preservando o protocolo estendido e o erro original. | Dez linhas de 148,32 para 127,74 ms. Primeira página de 127,69 para 106,87 ms. |
| 5 | Entregar as linhas primeiro, com edição desabilitada até confirmar a origem. Avaliar prévia explícita de LOBs e leitura integral sob demanda. | Proposta arquitetural pendente. A consulta única de metadados não elimina os picos iniciais nem o custo por LOB. |

Para a entrega em etapas, associar os eventos à execução e à aba de origem, descartar respostas antigas e respeitar esquema, permissões e transação da sessão. Manter a confirmação de estado antes de liberar ações que dependam dela. Medir separadamente fila, conexão, primeira página, metadados, primeiro quadro e liberação da sessão. Evitar registrar SQL ou valores sensíveis por padrão.

## Método e limites

- Windows x64, Ryzen 7 8700F, compilação release com alvo genérico. PostgreSQL 18.7, Oracle Free 23.26.4 e Oracle XE 11.2.0.2 em Docker local. OCI com Instant Client 19.33. Instâncias e credenciais descartáveis em loopback, sem TLS. A árvore de trabalho incluía alterações locais ainda fora do histórico Git.
- Cada série usa sessão persistente e tabela com chave primária, referência à própria tabela, texto e uma coluna adicional de texto ou CLOB. O SQL da primeira página foi `SELECT id,label,parent_id FROM t ORDER BY id`. Para 10 ou 100 linhas, acrescentei `WHERE id <= 10` ou `WHERE id <= 100`. O cronômetro exclui login e preparação dos dados.
- Um intermediário TCP local adicionou 20 ms no sentido cliente para servidor, preservando a ordem e permitindo requisições simultâneas. No Oracle, outra sessão leu `SQL*Net roundtrips to/from client` em `V$SESSTAT` antes e depois. As leituras do observador ficaram fora da medição. Não foram simuladas perdas, limitação de banda ou carga de produção.
- Medianas e p95 por posição, excluindo a primeira execução de cada série. As consultas comuns tiveram 21 repetições. CLOB e saída de 200 linhas tiveram três repetições com atraso e cinco locais. O ensaio de interface usou 1366 × 768 e verificou a presença do texto da primeira linha nas formas do egui.
- Os protótipos passaram nos 13 testes de integração da grade PostgreSQL e em cinco testes Oracle nativos selecionados, incluindo cursores, autocommit, conflitos, revalidação após mudança de estrutura e recusa de LOB excessivo. Antes da incorporação, ainda cabe testar permissões restritas, saída Unicode e limites, cancelamento entre etapas, transações manuais, alterações de esquema, abas restauradas e DDL real. O ensaio não homologa uma nova versão.
