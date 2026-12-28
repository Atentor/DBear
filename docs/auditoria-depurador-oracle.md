# Auditoria do depurador PL/SQL do DBear

## Diagnóstico reproduzido

O binário anterior falhou contra Oracle XE 11.2.0.2, com Instant Client 19.33 x64 e banco AL32UTF8. O teste chamou uma function isolada, `DBEAR_DEBUG_CALC`, com um único parâmetro `NUMBER`. O Oracle devolveu os três `PLS-00382` da linha 8, nas colunas 19, 37 e 60, com os respectivos comandos ignorados nas colunas 9, 23 e 49. O esquema `ONER` e os dados da procedure relatada ficaram fora do teste.

Este era o texto integral de `probe::advance` enviado na primeira sincronização da sessão de controle. Os espaços da linha 8 fazem parte do bloco.

```sql
DECLARE
        r SYS.DBMS_DEBUG.RUNTIME_INFO;
        flags BINARY_INTEGER:=TO_NUMBER(:flags);
        rc BINARY_INTEGER;
    BEGIN
        IF flags IS NULL THEN rc:=SYS.DBMS_DEBUG.SYNCHRONIZE(r,14);
        ELSE rc:=SYS.DBMS_DEBUG.CONTINUE(r,flags,14); END IF;
        :status:=rc; :finished:=r.terminated; :depth:=r.stackdepth;
    END;
```

| Destino | Expressão indicada na linha 8 | Tipo declarado no Oracle |
| --- | --- | --- |
| `:status`, coluna 9 | `rc`, coluna 19 | `BINARY_INTEGER`, código de retorno |
| `:finished`, coluna 23 | `r.terminated`, coluna 37 | `BINARY_INTEGER`, indicador de término |
| `:depth`, coluna 49 | `r.stackdepth`, coluna 60 | `BINARY_INTEGER`, número de níveis |

O adaptador OCI do depurador alocava todos os binds de saída como `OracleType::Varchar2(32767)`. O tamanho é expresso em caracteres. Na conexão multibyte, o ODPI-C calculava capacidade superior a 32.767 bytes e convertia o bind dinâmico em LOB ao preparar o PL/SQL. As três atribuições tentavam colocar inteiros em binds CLOB. O compilador rejeitava o bloco de controle antes de obter a primeira pausa. [Alocação da variável no ODPI-C 5.4.1](https://github.com/oracle/odpi/blob/v5.4.1/src/dpiVar.c) · [Seleção de LOB para binds PL/SQL](https://github.com/oracle/odpi/blob/v5.4.1/src/dpiStmt.c)

Os tipos dos campos e as constantes para avançar foram conferidos na especificação de `SYS.DBMS_DEBUG` instalada no próprio XE e na referência 19c. O 19c classifica o pacote como obsoleto e documenta as assinaturas usadas pelo DBear. [DBMS_DEBUG no 11gR2](https://docs.oracle.com/cd/E11882_01/appdev.112/e40758/d_debug.htm) · [DBMS_DEBUG no 19c](https://docs.oracle.com/en/database/oracle/oracle-database/19/arpls/DBMS_DEBUG.html)

## Sessões, protocolo e transação

1. A IDE abre uma conexão de controle com o perfil selecionado. Confere objeto, fonte, atributos de compilação, assinatura, acesso ao pacote e privilégio de conexão de depuração. A opção **Preparar compilação com DEBUG** apresenta o DDL no editor para execução explícita. O DDL especifica `INTERPRETED` e `PLSQL_OPTIMIZE_LEVEL=1`, preservando as demais configurações com `REUSE SETTINGS`. Conferimos no catálogo do XE e do Free os atributos resultantes para procedure, function, package body e trigger. [Compilação para depuração no Oracle 19c](https://docs.oracle.com/en/database/oracle/oracle-database/19/adfns/coding-subprograms-and-packages.html)
2. Ao iniciar uma chamada direta, o DBear abre a conexão de execução na mesma instância e relê o objeto. A sessão de execução habilita `DBMS_OUTPUT`, obtém o identificador com `INITIALIZE` e configura timeout. A sessão de controle se anexa com `ATTACH_SESSION`. A sessão de execução ativa `DEBUG_ON` e envia o bloco da chamada uma única vez.
3. A sessão de controle chama `SYNCHRONIZE` e `CONTINUE`. Os binds de status, término, profundidade e controle de pausa usam `NUMBER(10,0)` no OCI e `DB_TYPE_NUMBER` no nativo. Um timeout de espera leva a nova sincronização enquanto a chamada original segue em andamento. Quando o Oracle confirma uma pausa, `GET_RUNTIME_INFO` solicita a profundidade e o DBear valida o código de retorno antes de consultar a pilha.
4. A margem do editor usa `ALL_SOURCE.LINE`. O DBear valida a sequência e confere a identidade e o texto da rotina novamente ao iniciar. `SET_BREAKPOINT` exige linha executável e `DELETE_BREAKPOINT` recebe o identificador atribuído pelo Oracle. `PRINT_BACKTRACE` fornece os níveis que `GET_VALUE` consulta. Uma mudança de fonte detectada antes da chamada exige recarregar.
5. O bloco de execução chama `DEBUG_OFF` tanto no sucesso quanto na exceção e propaga a exceção original. O controlador se desanexa e a sessão dedicada solicita rollback do trabalho pendente. O depurador não envia `COMMIT`. As decisões transacionais tomadas pela própria rotina, incluindo commits explícitos e transações autônomas, continuam tendo efeito. Em uma chamada externa, a sessão de origem decide como terminar sua transação.
6. No XE 11.2.0.2, um teste separado de cancelamento durante execução provocou `ORA-00600 [kgantc_1]` no servidor ao usar a interrupção assíncrona OCI. Para servidores legados, o DBear usa pausas cooperativas e `ABORT_EXECUTION`. Se o Oracle estiver dentro de uma instrução SQL longa, a interrupção aguarda o retorno ao interpretador. Percorrer eventos em lotes pode aumentar a duração de loops extensos em **Continuar**. A IDE permite usar outras abas e mantém a execução sob controle até o encerramento.

| Operação administrativa | Contrato conferido |
| --- | --- |
| `PROBE_VERSION`, `INITIALIZE` e `ATTACH_SESSION` | A versão usa dois parâmetros inteiros de saída. O identificador de sessão retornado por `INITIALIZE` e recebido por `ATTACH_SESSION` é `VARCHAR2`. |
| `SET_TIMEOUT`, `SET_TIMEOUT_BEHAVIOUR` e `DEBUG_ON` | O timeout é inteiro e a função devolve um inteiro. A configuração do comportamento é uma procedure. O DBear usa os parâmetros booleanos padrão de `DEBUG_ON` dentro de PL/SQL. |
| `SYNCHRONIZE`, `CONTINUE` e `GET_RUNTIME_INFO` | O pacote preenche um `RUNTIME_INFO` local e devolve `BINARY_INTEGER`. O controlador verifica separadamente o evento, o indicador de término e a profundidade. |
| `SET_BREAKPOINT` e `DELETE_BREAKPOINT` | O programa é identificado por `PROGRAM_INFO`. Linha, identificador e códigos são inteiros. O DBear passa `0` em `fuzzy` para exigir a linha escolhida. |
| `PRINT_BACKTRACE` e `GET_VALUE` | A tabela de frames é indexada a partir de 1. A leitura recebe nome e nível do frame, devolve o valor em `VARCHAR2` e um código inteiro que distingue sucesso de valor nulo ou indisponível. |
| `SYS.DBMS_OUTPUT.ENABLE` e `GET_LINE` | A execução habilita um buffer de 1.000.000 de bytes. A leitura usa uma variável de linha `VARCHAR2(32767)` e um status inteiro. A IDE apresenta uma prévia também quando a rotina produz mensagens antes de lançar uma exceção. |

No XE com CPU limitada e cache esvaziado, o prazo único de um segundo também fazia `PRINT_BACKTRACE` falhar dentro de `SYS.PBREAK`. Em outra repetição, um evento de linha chegou com profundidade ausente e o controlador antigo interpretou isso como pilha vazia, permitindo que a execução passasse pelo breakpoint. A correção separa a espera por eventos da troca de mensagens com o alvo já parado. Uma pausa em linha exige uma profundidade válida para prosseguir. O teste de function com passo e breakpoint passou 32 vezes seguidas no XE sob contenção, com invalidação de cache entre as chamadas.

## Argumentos da rotina

`ALL_ARGUMENTS` fornece posição, nome, tipo, direção e `DEFAULTED`. O gerador usa associação nominal. Com todas as entradas em **Padrão**, o bloco da sessão de execução para a assinatura do relato tem a forma abaixo. Ele foi exercitado com a procedure equivalente do esquema de teste.

```sql
BEGIN
BEGIN
  "ONER"."PCESTRELTRIBPRODUTO_RTC"();
END;
SYS.DBMS_DEBUG.DEBUG_OFF;
EXCEPTION WHEN OTHERS THEN
  SYS.DBMS_DEBUG.DEBUG_OFF;
  RAISE;
END;
```

Se apenas `PUF_DESTINO` for informado, somente `"PUF_DESTINO" => v4` aparece na lista. O Oracle calcula `PDATA_REF DEFAULT SYSDATE` na chamada. Escolher **NULL** cria um argumento nulo explícito. Escrever `SYSDATE` como literal de `VARCHAR2` transmite o texto. No modo **Expressão**, o Oracle avalia a expressão na sessão de execução. [Argumentos no catálogo do Oracle 19c](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/ALL_ARGUMENTS.html)

Inteiros e datas/horas usam binds numéricos ou temporais. Decimais exatos que exigem mais que um inteiro usam dígitos validados, normalização do separador e conversão no Oracle, preservando a precisão de `NUMBER`. O resultado numérico usa ponto decimal. `CHAR` e `VARCHAR2` preservam o valor de entrada sem preencher um buffer inteiro com espaços. `BOOLEAN` usa variáveis PL/SQL e admite os três estados. Os resultados de functions, `OUT` e `IN OUT` são formatados para apresentação após a chamada. O teste com separador decimal vírgula, formato de data `DD/MM/RR` e idioma francês cobre esse caminho nos dois drivers.

## Validação

| Ambiente | Evidência |
| --- | --- |
| XE 11.2.0.2 + OCI Instant Client 19.33 x64 | Reprodução do defeito original. Onze testes de integração e um da IDE passaram. |
| Oracle AI Database 26ai Free, versão 23.26.4.0.0 + driver nativo | Onze testes de integração e um da IDE passaram. |
| Oracle AI Database 26ai Free, versão 23.26.4.0.0 + OCI Instant Client 19.33 | Onze testes de integração passaram em uma terceira instância descartável. Esse teste exercita o caminho OCI para servidores modernos. |
| Oracle Database 19c + OCI | Assinaturas administrativas conferidas na documentação. Validação em servidor 19c pendente. Não havia instância ou imagem autorizada disponível. |
| PostgreSQL 18 + pldebugger | Sete testes de integração do backend e um da IDE passaram após a alteração no contrato de argumentos compartilhado. |

A suíte cria procedures, functions, trigger, package e sequência no esquema descartável `DBEAR`. A procedure com a assinatura de sete entradas reproduz tanto a chamada inteiramente por padrão quanto a omissão de argumentos intermediários. Uma sequência e o conteúdo do `DBMS_OUTPUT` confirmam uma execução por início. Os demais casos exercitam os dois tipos de passo, breakpoints, pilha, níveis, variáveis, resultados de até 24.000 caracteres, cancelamento, exceção, fonte alterada e transações observadas de outra conexão. No teste da IDE, a procedure parou na linha 4 com `TOTAL = 36` e devolveu `38`.

Uma procedure de teste insere duas linhas, faz commit por conta própria entre as inserções e lança uma exceção. A outra conexão encontra somente a primeira linha. A suíte também confirma que o Oracle recusa um breakpoint em comentário e o DBear mantém a marcação desativada.

No monitor, `GET_VALUE` lê parâmetros e variáveis do nível selecionado. O DBear calcula expressões aritméticas sobre cópias dos valores numéricos na sessão de controle. Em 11g/OCI e Free/nativo, o teste mudou o separador decimal apenas na sessão alvo e avaliou `(EXACT_N - 0.125) * 2` com resultado exato `24691357802469135780246913578`. Um operando nulo produziu `NULL` e a divisão por zero gerou um diagnóstico restrito àquele item. O monitor não chama código de aplicação.

Ao final da matriz, `V$SESSION` informou zero sessões do módulo `DBear - Depuracao` e o catálogo informou zero objetos das fixtures nos três bancos Oracle. Os roteiros gerais do provedor também passaram nos dois modos, incluindo Data Pump, catálogo, edição, controles do designer e uso simultâneo de Oracle e PostgreSQL.

O teste geral do workspace registrou 381 aprovações e zero falhas. Os 101 testes optativos desse comando incluem suítes que exigem serviços externos. Os testes de integração listados na tabela foram acionados separadamente. A compilação de release, a formatação e o Clippy do workspace passaram.

O fluxo das sessões está em [debug.rs](../crates/oracle/src/debug.rs). As assinaturas de controle e os tipos de bind estão em [probe.rs](../crates/oracle/src/debug/probe.rs) e [driver.rs](../crates/oracle/src/debug/driver.rs). A montagem da chamada fica em [invocation.rs](../crates/oracle/src/debug/invocation.rs). As procedures, functions e asserções reproduzíveis estão na [suíte de integração Oracle](../crates/oracle/tests/debugger.rs).

### Repetição

```powershell
# XE 11gR2 com OCI instalado nesta pasta
.\scripts\test-oracle.ps1 -LegacyClient 'C:\Oracle\instantclient_19_33'

# Oracle Free com o driver nativo
.\scripts\test-oracle.ps1 -OracleImage gvenzl/oracle-free:23-full-faststart

# PostgreSQL descartável e verificações sem servidor
.\scripts\test-postgres-debugger.ps1
cargo test --locked --workspace
```

Para executar a pendência do 19c, disponibilize uma instância **descartável** em loopback e um esquema de teste vazio chamado `DBEAR`. A suíte cria e remove objetos próprios e configura um trigger de logon temporário nesse esquema para o teste de NLS. A conta precisa de conexão, quota para as tabelas de teste, criação de table, procedure, sequence e trigger, acesso ao pacote e `DEBUG CONNECT SESSION`. Configure `ORACLE_HOST=127.0.0.1`, `ORACLE_PORT`, `ORACLE_SERVICE`, `ORACLE_USER=DBEAR`, `ORACLE_PASSWORD` e `DBEAR_TEST_OCI` com a pasta do Instant Client compatível. Confira a versão do **servidor** com `SELECT banner FROM v$version` e execute:

```powershell
cargo test --locked -p dbear-oracle --test debugger -- --ignored --test-threads=1
cargo test --locked -p dbear --bin DBear oracle_debugger_desktop_roundtrip -- --ignored
```

