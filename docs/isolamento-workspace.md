# Isolamento do workspace no DBear

O perfil identifica o destino configurado. Cada instância desse perfil na janela tem um ID próprio, que as abas conservam da abertura ao fechamento. O login estabelece o usuário e o schema efetivos de trabalho. A sessão física recebe uma identidade nova em cada login, inclusive ao reconectar ao mesmo destino com as mesmas credenciais.

## Reconexão após uma queda

A reconexão depende de um pedido. O contexto esperado inclui a identidade do workspace de origem. A senha temporária continua disponível em memória apenas para o mesmo perfil, com o mesmo destino, configuração TLS e credencial. Desconectar voluntariamente encerra essa possibilidade de reutilização do login manual.

A verificação de uma sessão ociosa usa o protocolo do driver. A consulta aguarda na aba que a solicitou, mesmo que o usuário mude de aba. Se o login retornar outro contexto, o DBear recusa a execução. Uma leitura interrompida no inspetor pode ser gerada novamente uma vez, depois de localizar o objeto no novo catálogo. Cursores, localizadores de LOB e edições da sessão anterior perdem a validade. Uma transação aberta ou de estado desconhecido bloqueia a passagem de pedidos pendentes para a nova sessão.

SQL manual já entregue ao driver, inclusive `SELECT`, não é reenviado. A Central DBA e o monitor podem recuperar leituras. Alterações e comandos de controle de sessões exigem uma nova ação do operador.

### Como foi verificada a reconexão

Os testes de `crates/app/src/reconnect/integration.rs` usam o modelo de abas do DBear e duas conexões locais descartáveis. A conexão de controle encerra a sessão do editor e altera um valor na tabela de teste. Na atualização de **Dados**, o teste confere o novo valor, a identidade do objeto, a aba, o workspace e a mudança de sessão física.

- PostgreSQL 18.7 e Oracle Free com driver nativo passaram pelos testes de consulta ociosa, atualização de **Dados** e perda de transação com uma gravação pendente. A conexão de controle confirmou que a gravação pendente não foi aplicada.
- PostgreSQL também passou pela expiração com `idle_session_timeout` definido somente na sessão do teste e pela recuperação com uma credencial temporária do Windows, removida ao final.
- Oracle Free com o Instant Client 19.33 passou pela reconexão de consulta e pela atualização de **Dados**. A validação deste fluxo não incluiu Oracle XE.

## Origem do problema

As abas já identificavam a conexão, mas a descoberta do catálogo usava o conjunto de objetos visíveis pelas permissões do login. No Oracle, a árvore enumerava usuários acessíveis e a manutenção consultava objetos inválidos por meio de `ALL_OBJECTS` sem restringir `OWNER`. Bastava o usuário ter privilégios sobre outro schema para que os objetos dele aparecessem como alvos da interface. No PostgreSQL, o catálogo percorria namespaces acessíveis e partes da interface assumiam `public`. O filtro de busca era compartilhado entre as árvores da janela.

## Caminho de uma operação

| Camada | Como o DBear estabelece e verifica o destino |
| --- | --- |
| Perfil e login | O perfil guarda driver, servidor, porta, banco ou serviço/SID, usuário e schema opcional. O contexto incorpora os valores efetivos do banco, o contêiner Oracle quando disponível e o `search_path` no PostgreSQL. |
| Aba e sessão SQL | A aba resolve seu ID de conexão para a sessão de edição do próprio workspace. Comandos gerados pela interface levam a identidade daquela sessão. O driver verifica a identidade, o contexto físico e, nos comandos estruturados, o schema do alvo. |
| Transação | As abas da mesma conexão compartilham a transação daquela sessão. Commit, rollback e modo de autocommit seguem a conexão da aba. Outro perfil, mesmo com credenciais e destino idênticos, tem uma sessão física independente. **Consulta → Nova aba em sessão própria** também abre uma sessão física independente e temporária no destino atual. |
| Catálogo e autocomplete | Cada conexão possui catálogo, árvore, filtro e leitor próprios. A raiz identifica o schema. Grupos, nomes, detalhes e tamanhos são buscados sob demanda. O leitor confere a identidade lógica do login auxiliar e o escopo do fragmento antes de publicá-lo. O editor recebe somente o catálogo de sua conexão. |
| Objetos e resultados | Os inspetores retêm schema, tipo e identidade do objeto. A grade verifica a origem do resultado e o alvo da gravação. Editores e resultados conservam a conexão de origem quando o usuário navega. A DDL de objetos PostgreSQL verifica o namespace do OID, inclusive se a tabela foi movida após a abertura da aba. |
| Operações em segundo plano | Cada leitor, depurador, monitor ou tarefa pertence a uma conexão ou aba. Uma leitura tardia pode preencher o cache de origem. O foco atual determina se uma solicitação de navegação ainda pode abrir um painel em primeiro plano. |
| Histórico e recuperação | O histórico é volátil e tem limite por conexão. A restauração associa as abas ao perfil e ao contexto persistidos. Um script cujo destino desapareceu fica disponível como rascunho. A reconexão descarta cursores anteriores, exige nova leitura para editar a grade e verifica o contexto antes de reutilizar as abas. |

### Oracle

O schema padrão é `SESSION_USER`. Para o próprio usuário, o catálogo utiliza, conforme a operação, `USER_OBJECTS`, `USER_TABLES`, `USER_TAB_COLS` e `USER_CONSTRAINTS`. Para um schema explicitamente escolhido, as consultas a `ALL_*` vinculam o proprietário. Fonte, erros e dependências usam também nome e tipo. Uma dependência pode identificar um objeto externo referenciado pela definição local.

A listagem de inválidos considera exclusivamente o proprietário ativo. O DBear confere os proprietários de todo o lote antes de tentar a primeira recompilação. Depois verifica a identidade de cada objeto e lê os diagnósticos no mesmo schema. O mecanismo vale também para o login com DBA e para o transporte legado via OCI.

A seleção explícita de outro schema usa a sessão privada apropriada. Digitar `ALTER SESSION` no editor não redefine o proprietário das abas. O Data Pump opera no modo schema, com filtro no servidor. O monitor de sessões e as consultas administrativas usam as permissões concedidas pelo Oracle.

### PostgreSQL

O login lê `session_user`, `current_database()`, `current_schema()` e o valor de `search_path`. Sem schema explícito no perfil, o editor conserva o caminho de busca configurado pelo servidor. Um schema explícito exige `USAGE` e é aplicado como identificador individual na sessão. Nomes com espaços, vírgulas ou caracteres especiais preservam sua identidade. Tipos internos necessários ao designer continuam disponíveis, além dos tipos do schema.

Com o cadeado do Explorador aberto, o SQL manual segue as permissões, a resolução de nomes e os efeitos nativos do banco. A consulta a uma tabela externa autorizada pode devolver linhas. A gravação dessas linhas pela grade exige um workspace daquele schema. Para o backup, `pg_dump` recebe um filtro de namespace literal escapado e `pg_restore` recebe o namespace de destino. A manutenção de todo o banco aparece em um submenu administrativo próprio. [Documentação do PostgreSQL sobre schemas e o caminho de busca](https://www.postgresql.org/docs/current/ddl-schemas.html)

## Operação na interface

1. Conecte normalmente para trabalhar no schema padrão. Confira perfil, usuário, banco e schema no explorador e na barra de status. A identificação da aba também está disponível ao passar o ponteiro sobre ela.
2. Para abrir outro schema, use **Abrir workspace em outro schema…** no menu do perfil. Informe o nome exato no campo de schema e conecte. As duas conexões podem permanecer abertas.
3. Execute o SQL manual na aba desejada. Se uma alteração manual de contexto tornar a sessão incompatível com uma ação gráfica, restaure o contexto nessa sessão ou abra outro workspace. As permissões e os efeitos de triggers, cascatas, sinônimos e rotinas continuam sob controle do SGBD.

## Evidências de validação

| Cenário | Evidência automatizada |
| --- | --- |
| Dois usuários no mesmo servidor, objetos homônimos e DBA | Oracle Free e XE 11g com duas procedures inválidas homônimas. PostgreSQL com dois logins, tabelas homônimas, colunas diferentes, superusuário e concessão de leitura entre schemas. |
| Abas, cache, autocomplete e respostas atrasadas | Alternância de abas durante uma leitura, respostas consumidas em ordem inversa, rejeição de login/fragmento de outro contexto, sugestões para objetos com o mesmo nome e OID em catálogos distintos. |
| Recompilação individual e em lote | O teste Oracle verifica que um lote misto é rejeitado antes de qualquer tentativa, recompila a procedure local e lê/corrige a homônima apenas no workspace explicitamente delegado. |
| Transações e reconexão | Uma inserção sem commit fica isolada da outra conexão. Duas sessões fisicamente diferentes recusam comandos destinados uma à outra, mesmo com credenciais idênticas. A mudança do contexto resolvido pelo servidor impede a reutilização do workspace. |
| DDL, backup e restore | Geração de DDL com objeto movido de schema e outro ocupando seu nome anterior. Dump de um schema cujo nome contém metacaracteres e restore de um arquivo com múltiplos schemas, verificando os dados do vizinho. |
| Regressão | Suítes Rust do workspace, exemplos, testes com bancos reais, depuradores, Data Pump, catálogo lazy, grade, restauração de abas, formatação, checagem de tipos, Clippy e build Windows de release. |

Os testes de escala usam 2.000 tabelas com quatro colunas, índices, procedures e triggers no schema de teste. A comparação entre escopos mede o custo de cada operação. Os tempos dependem da máquina e da carga do servidor. A homologação desta alteração cobre Oracle Free 23.26, Oracle XE 11.2 com Instant Client 19.33 e PostgreSQL 18.7. Oracle Database 19c e um computador físico de baixo desempenho ficaram fora da medição.

Na última execução local de escala no Oracle Free, abrir a raiz custou 1,7 ms. A leitura dos nomes de pelo menos 8.000 objetos levou 78,4 ms. Uma consulta SQL executada durante essa leitura levou 1,6 ms. A leitura completa do schema levou 2,43 s e o cancelamento durante a leitura de colunas levou 108 ms. São tempos absolutos de uma execução. A busca por uma coluna presente nas 2.000 tabelas levou 2,55 s.

A execução padrão de Cargo registrou 421 aprovações. A execução com todos os alvos registrou 721, incluindo os testes que também compilam com os exemplos. Ambas terminaram com zero falhas. As integrações opt-in rodaram separadamente, incluindo a janela de inválidos no XE 11g, o depurador PostgreSQL, Data Pump, acesso TCPS e atualização de duas versões locais no Windows. O teste legado `oracle_10g_over_verified_tcps` exige uma conta externa com negociação 0x939. Essa conta não estava disponível.

### Como reproduzir

A suíte padrão roda com `cargo test --workspace --locked`. Use `cargo test --workspace --all-targets --locked` para incluir os executáveis de exemplo. Os testes que exigem servidores dedicados estão marcados com `#[ignore]` e são executados separadamente.

No Windows, `scripts/test-oracle.ps1 -ReleaseChecks -CatalogScale` provisiona bancos descartáveis e o cenário de escala. Para testar XE 11g, informe a pasta do Instant Client compatível em `-LegacyClient`. A integração de backup PostgreSQL usa os utilitários indicados por `DBADMIN_PG_BIN`. O depurador PostgreSQL, a conexão Oracle TCPS e o atualizador Windows têm seus próprios scripts de teste em `scripts/`.

## Arquivos da implementação

| Diretório | Arquivos alterados ou acrescentados |
| --- | --- |
| crates/app/examples | [smoke.rs](../crates/app/examples/smoke.rs) |
| crates/app/src | [backup.rs](../crates/app/src/backup.rs), [catalog_reader.rs](../crates/app/src/catalog_reader.rs), [catalog_reader_tests.rs](../crates/app/src/catalog_reader_tests.rs), [csv_export.rs](../crates/app/src/csv_export.rs), [data_pump.rs](../crates/app/src/data_pump.rs), [desktop.rs](../crates/app/src/desktop.rs), [instances.rs](../crates/app/src/instances.rs), [interaction_tests.rs](../crates/app/src/interaction_tests.rs), [invalid_objects.rs](../crates/app/src/invalid_objects.rs), [model.rs](../crates/app/src/model.rs), [object.rs](../crates/app/src/object.rs), [oracle_object_editor.rs](../crates/app/src/oracle_object_editor.rs), [preferences.rs](../crates/app/src/preferences.rs), [provider.rs](../crates/app/src/provider.rs), [provider_tests.rs](../crates/app/src/provider_tests.rs), [recovery.rs](../crates/app/src/recovery.rs), [recovery_tests.rs](../crates/app/src/recovery_tests.rs), [session_monitor.rs](../crates/app/src/session_monitor.rs), [workspace.rs](../crates/app/src/workspace.rs) |
| crates/app/src/debugger | [mod.rs](../crates/app/src/debugger/mod.rs), [worker.rs](../crates/app/src/debugger/worker.rs) |
| crates/app/src/designer | [definition.rs](../crates/app/src/designer/definition.rs), [editor.rs](../crates/app/src/designer/editor.rs), [table.rs](../crates/app/src/designer/table.rs), [test_db.rs](../crates/app/src/designer/test_db.rs), [types.rs](../crates/app/src/designer/types.rs) |
| crates/database/src | [engine.rs](../crates/database/src/engine.rs), [lib.rs](../crates/database/src/lib.rs), [metadata.rs](../crates/database/src/metadata.rs) |
| crates/explorer/src/ddl | [constraint.sql](../crates/explorer/src/ddl/constraint.sql), [index.sql](../crates/explorer/src/ddl/index.sql), [mod.rs](../crates/explorer/src/ddl/mod.rs), [relations.sql](../crates/explorer/src/ddl/relations.sql), [scoped.sql](../crates/explorer/src/ddl/scoped.sql), [type.sql](../crates/explorer/src/ddl/type.sql) |
| crates/explorer/src | [lib.rs](../crates/explorer/src/lib.rs), [menu.rs](../crates/explorer/src/menu.rs), [relation.rs](../crates/explorer/src/relation.rs) |
| crates/explorer/src/menu | [inspect.rs](../crates/explorer/src/menu/inspect.rs), [native.rs](../crates/explorer/src/menu/native.rs), [oracle.rs](../crates/explorer/src/menu/oracle.rs) |
| crates/explorer/src/menu/oracle | [properties.rs](../crates/explorer/src/menu/oracle/properties.rs), [tests.rs](../crates/explorer/src/menu/oracle/tests.rs) |
| crates/oracle/src | [catalog.rs](../crates/oracle/src/catalog.rs), [context.rs](../crates/oracle/src/context.rs), [debug.rs](../crates/oracle/src/debug.rs), [invalid.rs](../crates/oracle/src/invalid.rs), [lib.rs](../crates/oracle/src/lib.rs), [pump.rs](../crates/oracle/src/pump.rs) |
| crates/oracle/src/catalog | [search.rs](../crates/oracle/src/catalog/search.rs) |
| crates/oracle/src/invalid | [editor.rs](../crates/oracle/src/invalid/editor.rs) |
| crates/oracle/src/legacy | [catalog.rs](../crates/oracle/src/legacy/catalog.rs), [mod.rs](../crates/oracle/src/legacy/mod.rs) |
| crates/oracle/tests | [catalog_scale.rs](../crates/oracle/tests/catalog_scale.rs), [invalid_objects.rs](../crates/oracle/tests/invalid_objects.rs) |
| crates/postgres/src | [backup.rs](../crates/postgres/src/backup.rs), [catalog.rs](../crates/postgres/src/catalog.rs), [catalog.sql](../crates/postgres/src/catalog.sql), [lib.rs](../crates/postgres/src/lib.rs) |
| crates/postgres/src/debug | [mod.rs](../crates/postgres/src/debug/mod.rs) |
| crates/postgres/test-support | [schema.rs](../crates/postgres/test-support/schema.rs) |
| crates/postgres/tests | [backup.rs](../crates/postgres/tests/backup.rs), [debug.rs](../crates/postgres/tests/debug.rs), [grid.rs](../crates/postgres/tests/grid.rs), [native.rs](../crates/postgres/tests/native.rs), [workspace.rs](../crates/postgres/tests/workspace.rs) |
| crates/sql-editor/src | [completion_tests.rs](../crates/sql-editor/src/completion_tests.rs) |
| crates/ui/src | [connection.rs](../crates/ui/src/connection.rs) |
| scripts | [test-oracle.ps1](../scripts/test-oracle.ps1) |
