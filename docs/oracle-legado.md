# Conectar pelo cliente Oracle (OCI)

O driver **Legado (OCI)** usa o Oracle Client ou Instant Client instalado no computador. Ele também atende a servidores 19c que exigem autenticação legada por TCP.

## Escolher o cliente

| Servidor | Cliente a considerar | Validação do DBear |
|---|---|---|
| 10g R1 (10.1) | Instant Client 11.2 | SQL adaptado, falta teste em servidor 10.1 |
| 10g R2 (10.2) | Instant Client 11.2 ou 12.1 | SQL adaptado, falta teste em servidor 10.2 |
| 11g R1 (11.1) | Instant Client 11.2 | Falta teste em servidor 11.1 |
| 11g R2 (11.2) | Instant Client compatível com a atualização do servidor | XE 11.2.0.2 testado com Instant Client 19.33, SID e Service Name |

Para o cliente 19c no Windows, a Oracle documenta o Oracle Database 11.2.0.4 como versão mínima do servidor. Teste as versões e atualizações específicas de seu ambiente em homologação. [Requisitos do cliente Oracle 19c](https://docs.oracle.com/en/database/oracle/oracle-database/19/ntcli/software-requirements.html).

## Configurar a conexão

No Linux e no macOS, instale o pacote **Basic** compatível com o servidor e com a arquitetura do DBear. Na conexão OCI, o link **Baixar Instant Client Basic no site da Oracle** abre os pacotes do seu sistema. Também é possível selecionar a pasta que contém `libclntsh.so` no Linux ou `libclntsh.dylib` no macOS. No Linux, siga as instruções da Oracle para as dependências do cliente e configure o carregador de bibliotecas antes de iniciar o DBear. [Pacotes e instruções oficiais](https://www.oracle.com/database/technologies/instant-client/downloads.html).

1. Abra **Nova conexão → Oracle**, escolha **Legado (OCI)** e deixe a pasta em branco. No Windows, o DBear procura um cliente x64 em `ORACLE_HOME`, no `PATH`, no Registro e nas instalações em `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\oracle\instantclient_*`. O DBear prepara o ambiente do próprio processo, inclusive `ORACLE_HOME` para o cliente completo.
2. Se precisar do **Oracle Instant Client Basic 19.33 para Windows x64**, clique em **Baixar Instant Client**. O DBear baixa o ZIP por HTTPS diretamente da Oracle, confere o SHA-256 e extrai o pacote em `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\oracle\instantclient_19_33_dbear`, sem exigir administrador nem alterar o `PATH` do sistema. Para usar outra versão compatível com seu servidor, selecione a pasta principal do Oracle Client x64 ou a que contém `oci.dll`. Para Oracle 10g e 11g R1, confira a tabela acima e obtenha o cliente compatível com o administrador. [Pacotes e requisitos para Windows](https://www.oracle.com/br/database/technologies/instant-client/winx64-64-downloads.html) · [Termos do pacote 19.33](https://www.oracle.com/downloads/licenses/oracle-free-license.html).
3. Selecione **Service Name** ou **SID** conforme a informação do administrador. Por exemplo, uma instância local pode usar o SID `XE`, host `127.0.0.1` e porta `1521`. Informe usuário e senha.
4. O modo legado conecta por TCP. Marque **Conectar por TCP sem TCPS** apenas em uma rede protegida e se a política do servidor permitir. O DBear não muda para TCP após uma falha de certificado. Para um serviço que exige TCPS, use o driver nativo com uma versão de servidor compatível.
5. Clique em **Testar** e depois em **Conectar**. Para verificar o servidor conectado, execute `SELECT banner FROM v$version`. A primeira conexão OCI define a instalação do Instant Client usada pelo processo. Para selecionar outra pasta de cliente, reinicie o DBear.

O Instant Client 19.33 requer o runtime do Visual C++ x64 de 2017 ou posterior. Se esse pré-requisito estiver ausente, instale-o antes de testar a conexão. [Redistribuível do Visual C++ da Microsoft](https://learn.microsoft.com/pt-br/cpp/windows/latest-supported-vc-redist).

## Recursos e limites

A paginação usa `ROWNUM`. O designer respeita o limite de 30 bytes por identificador. O catálogo e a grade consultam o dicionário de acordo com a versão do servidor. O Data Pump usa um objeto `DIRECTORY` no servidor e exige privilégios de leitura e gravação.

O editor cancela a própria execução via OCI. O cancelamento de SQL de outra sessão fica indisponível no modo legado. Em redes que não encaminham dados TCP urgentes, o cancelamento pode demorar. O administrador pode avaliar [DISABLE_OOB](https://docs.oracle.com/en/database/oracle/oracle-database/19/netrf/parameters-for-the-sqlnet.ora.html) no arquivo `sqlnet.ora` do cliente. O aplicativo não modifica esse arquivo.

Se aparecer `ORA-03134`, confira a compatibilidade do cliente com o servidor. Para `ORA-12505` ou `ORA-12514`, confirme respectivamente o SID ou o serviço registrado no listener. Para `DPI-1047`, verifique a pasta, a arquitetura x64 e as dependências do cliente.

## Catálogo do Explorador

Tanto no Oracle legado quanto no nativo, o DBear abre uma sessão auxiliar com as credenciais do perfil quando precisa dos metadados. Ela é liberada após 60 segundos sem uso. É preciso que a conta aceite uma segunda sessão. Você pode executar SQL e continuar lendo um resultado paginado durante a atualização.

O Explorador começa pelos esquemas. Ao abrir **Tabelas**, recebe os nomes e identificadores do esquema escolhido. Ao expandir uma tabela, solicita colunas, chaves, índices e triggers daquela tabela. A busca e as sugestões podem consultar os nomes de vários esquemas acessíveis. O DBear usa as views `USER_*` para o proprietário autenticado e as `ALL_*` para consultar outros proprietários e vínculos entre esquemas.

Use **Atualizar catálogo** no Explorador ou **F5** na aba SQL após mudanças externas. A atualização também ocorre ao executar DDL pelo editor ou designer. A barra mostra a etapa, o tempo e a consulta atual. O botão **Cancelar leitura do catálogo** interrompe apenas a leitura auxiliar. Se ela falhar, os metadados anteriores continuam disponíveis e você pode clicar em **Tentar atualizar o catálogo novamente**. Se um DDL já foi aplicado, repita somente a leitura.

Após `ALTER SESSION SET CURRENT_SCHEMA` ou `SET ROLE`, o DBear confere o esquema e os papéis ativos na sessão SQL. A auxiliar tenta reproduzi-los sem repetir o comando do usuário. Se um papel exigir senha ou ativação especial, ou o contêiner for outro, a atualização pode falhar. A transação, os dados temporários e o estado de pacotes PL/SQL permanecem na sessão de origem.

No Windows, consulte `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\logs\oracle-catalog.log`. Cada linha identifica o processo, a thread, o driver, a consulta e o resultado. Os campos `execute_ms`, `fetch_ms` e `total_ms` medem a execução, a leitura com decodificação e o total. `rows` indica quantas linhas foram lidas. O log omite SQL, parâmetros e credenciais. Ao atingir 2 MiB, a versão anterior fica em `oracle-catalog.log.1`.

Se houver timeout, procure a última consulta com resultado `timeout` e confira as linhas anteriores da mesma thread. Com Instant Client anterior ao 18, o DBear mede o comando inteiro e solicita a interrupção via OCI. Várias consultas curtas podem consumir juntas o prazo de uma etapa. Com o cliente 19.33, também há um limite por chamada OCI, que pode gerar `DPI-1067`. O Explorador controla separadamente o prazo de cada etapa, inclusive quando o servidor demora a confirmar o cancelamento.

## Desempenho do editor

O editor solicita ao Instant Client a leitura antecipada de 100 linhas. A rolagem continua no mesmo cursor. Em consultas de uma única tabela, o DBear busca colunas, chaves e referências em uma consulta ao dicionário. Ao salvar, verifica novamente a estrutura da tabela sob bloqueio.

Quando o cliente e o servidor permitem, o DBear antecipa a leitura de LOBs pequenos. Para PL/SQL, lê até 1.000 linhas de `DBMS_OUTPUT` em lote, com limite de 1 MiB de texto. Se a conta não puder compilar o leitor que usa `SYS.DBMS_LOB`, o DBear recupera a saída linha a linha sem repetir o bloco do usuário.

## Reproduzir os testes

Com Docker Desktop, Rust e um cliente compatível já instalado, execute na raiz do projeto em PowerShell.

```powershell
./scripts/test-oracle.ps1 -LegacyClient 'C:\Oracle\instantclient_19_33' -Desktop
```

O script inicia um XE 11g e um PostgreSQL descartáveis. A opção `-Desktop` inclui as telas com Service Name e SID. O teste usa uma pasta temporária de configuração Oracle Net com `DISABLE_OOB=ON` para o encaminhamento de portas do Docker Desktop. Ao terminar, restaura as variáveis originais.

Para testar o catálogo com 2.000 tabelas, 8.000 colunas, 2.000 índices de chave primária, 2.000 procedures e 2.000 triggers, acrescente `-CatalogScale`. A massa também inclui uma tabela de outro esquema com chave composta. O teste verifica a pesquisa, o cancelamento, a alteração de uma tabela e a paginação SQL com transação aberta.

```powershell
./scripts/test-oracle.ps1 -LegacyClient 'C:\Oracle\instantclient_19_33' -CatalogScale
./scripts/test-oracle.ps1 -OracleImage gvenzl/oracle-free:23-full-faststart -CatalogScale
```

O teste `metrics::editor_round_trips` mostra separadamente a primeira execução e a mediana das sete seguintes. Mede do envio do comando ao recebimento do resultado no provedor, sem incluir a renderização da janela. Uma segunda sessão consulta a estatística `SQL*Net roundtrips to/from client` em `V$SESSTAT` e `V$STATNAME`. Somente a conta de testes do XE descartável precisa dessas permissões para a medição.

### Idas e voltas registradas pelo Oracle

Comparação local com XE 11g R2 e Instant Client 19.33 x64. A comparação inicial foi feita em modo release e a contagem atual foi conferida com os testes em modo debug. Os valores são medianas após aquecimento, com a mesma consulta em cada versão. O tempo total depende também do plano de execução, da rede e do volume de dados.

| Cenário | Antes | Depois |
| --- | ---: | ---: |
| Primeiras 100 linhas de uma consulta sem grade editável | 2 | 1 |
| Primeiras 100 linhas de uma tabela com chave primária e referência | 6 | 2 |
| Todas as 2.105 linhas da mesma tabela | 27 | 23 |
| 100 CLOBs pequenos | 202 | 2 |
| Bloco PL/SQL com 200 linhas de saída | 606 | 9 |
| Script de três consultas de uma linha cada | 3 | 3 |

Cada comando do script continua sendo executado uma vez e na ordem original. A leitura em lote da saída PL/SQL usava oito viagens. A nona confere o contexto após o bloco para detectar mudanças de esquema e papéis na sessão SQL. Consulte também as [medições do catálogo com 8.000 objetos](desempenho.md#catálogo-oracle-com-8000-objetos).
