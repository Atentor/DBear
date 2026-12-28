# Oracle 10g e 11g no DBear

O modo legado usa o Oracle Instant Client instalado pelo usuário. O DBear não baixa nem redistribui esse pacote. Para PostgreSQL e Oracle nativo, basta o executável do DBear.

## Escolher o cliente

| Servidor | Cliente a considerar | Validação do DBear |
|---|---|---|
| 10g R1 (10.1) | Instant Client 11.2 | SQL adaptado, falta teste em servidor 10.1 |
| 10g R2 (10.2) | Instant Client 11.2 ou 12.1 | SQL adaptado, falta teste em servidor 10.2 |
| 11g R1 (11.1) | Instant Client 11.2 | Falta teste em servidor 11.1 |
| 11g R2 (11.2) | Instant Client compatível com a atualização do servidor | XE 11.2.0.2 testado com Instant Client 19.33, SID e Service Name |

Confira a [compatibilidade cliente-servidor da Oracle](https://python-oracledb.readthedocs.io/en/v3.1.1/user_guide/installation.html) antes de escolher a versão. Um cliente recente pode não conseguir conectar a um banco antigo. Teste as versões e atualizações específicas de seu ambiente em homologação.

## Configurar a conexão

1. Obtenha o **Oracle Instant Client Basic para Windows x64** de uma fonte oficial ou do administrador da empresa. Extraia o pacote completo em uma pasta local confiável e instale a versão do Visual C++ indicada pela Oracle. Consulte os [pacotes e requisitos para Windows](https://www.oracle.com/database/technologies/instant-client/winx64-64-downloads.html).
2. Abra **Nova conexão → Oracle** e selecione **Legado · 10g e 11g**. Informe a pasta que contém `oci.dll`, por exemplo `C:\Oracle\instantclient_11_2`. Se deixar em branco, o DBear procura o cliente nas pastas locais absolutas do `PATH`. Evite copiar DLLs isoladas.
3. Selecione **Service Name** ou **SID** conforme a informação do administrador. Por exemplo, uma instância local pode usar o SID `XE`, host `127.0.0.1` e porta `1521`. Informe usuário e senha.
4. O modo legado conecta por TCP. Marque **Conectar por TCP sem TCPS** apenas em uma rede protegida e se a política do servidor permitir. O DBear não muda para TCP após uma falha de certificado. Para um serviço que exige TCPS, use o driver nativo com uma versão de servidor compatível.
5. Clique em **Testar** e depois em **Conectar**. Para verificar o servidor conectado, execute `SELECT banner FROM v$version`. A primeira conexão OCI define a instalação do Instant Client usada pelo processo. Para selecionar outra pasta de cliente, reinicie o DBear.

## Recursos e limites

A paginação usa `ROWNUM`. O designer respeita o limite de 30 bytes por identificador. O catálogo e a grade consultam o dicionário de acordo com a versão do servidor. O Data Pump usa um objeto `DIRECTORY` no servidor e exige privilégios de leitura e gravação.

O editor cancela a própria execução via OCI. O cancelamento de SQL de outra sessão fica indisponível no modo legado. Em redes que não encaminham dados TCP urgentes, o cancelamento pode demorar. O administrador pode avaliar [DISABLE_OOB](https://docs.oracle.com/en/database/oracle/oracle-database/19/netrf/parameters-for-the-sqlnet.ora.html) no arquivo `sqlnet.ora` do cliente. O aplicativo não modifica esse arquivo.

Se aparecer `ORA-03134`, confira a compatibilidade do cliente com o servidor. Para `ORA-12505` ou `ORA-12514`, confirme respectivamente o SID ou o serviço registrado no listener. Para `DPI-1047`, verifique a pasta, a arquitetura x64 e as dependências do cliente.

## Desempenho do editor

O editor solicita ao Instant Client a leitura antecipada de 100 linhas. A rolagem continua no mesmo cursor. Em consultas de uma única tabela, o DBear busca colunas, chaves e referências em uma consulta ao dicionário. Ao salvar, verifica novamente a estrutura da tabela sob bloqueio.

Quando o cliente e o servidor permitem, o DBear antecipa a leitura de LOBs pequenos. Para PL/SQL, lê até 1.000 linhas de `DBMS_OUTPUT` em lote, com limite de 1 MiB de texto. Se a conta não puder compilar o leitor que usa `SYS.DBMS_LOB`, o DBear recupera a saída linha a linha sem repetir o bloco do usuário.

## Reproduzir os testes

Com Docker Desktop, Rust e um cliente compatível já instalado, execute na raiz do projeto em PowerShell.

```powershell
./scripts/test-oracle.ps1 -LegacyClient 'C:\Oracle\instantclient_19_33' -Desktop
```

O script inicia um XE 11g e um PostgreSQL descartáveis. A opção `-Desktop` inclui as telas com Service Name e SID. O teste usa uma pasta temporária de configuração Oracle Net com `DISABLE_OOB=ON` para o encaminhamento de portas do Docker Desktop. Ao terminar, restaura as variáveis originais.

O teste `metrics::editor_round_trips` mostra separadamente a primeira execução e a mediana das sete seguintes. Mede do envio do comando ao recebimento do resultado no provedor, sem incluir a renderização da janela. Uma segunda sessão consulta a estatística `SQL*Net roundtrips to/from client` em `V$SESSTAT` e `V$STATNAME`. Somente a conta de testes do XE descartável precisa dessas permissões para a medição.

### Idas e voltas registradas pelo Oracle

Comparação local com o DBear em modo release, XE 11g R2 e Instant Client 19.33 x64. Os valores são medianas após aquecimento, com a mesma consulta em cada versão. O tempo total depende também do plano de execução, da rede e do volume de dados.

| Cenário | Antes | Depois |
| --- | ---: | ---: |
| Primeiras 100 linhas de uma consulta sem grade editável | 2 | 1 |
| Primeiras 100 linhas de uma tabela com chave primária e referência | 6 | 2 |
| Todas as 2.105 linhas da mesma tabela | 27 | 23 |
| 100 CLOBs pequenos | 202 | 2 |
| Bloco PL/SQL com 200 linhas de saída | 606 | 8 |
| Script de três consultas de uma linha cada | 3 | 3 |

Cada comando do script continua sendo executado uma vez e na ordem original. A redução mais expressiva ocorre quando a saída ou os valores exigiam chamadas individuais ao servidor.
