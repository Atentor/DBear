# Depurar funções e procedures no DBear

Use um banco de desenvolvimento ou uma cópia de homologação. **Uma pausa mantém a chamada em andamento** e pode bloquear outras transações. Para executar uma rotina, o DBear abre sessões próprias com o perfil selecionado. A depuração direta usa até duas conexões adicionais. Ela não vê tabelas temporárias, mudanças de sessão ou gravações ainda não confirmadas no editor SQL.

## Primeira execução

1. No Explorador, clique com o botão direito na função ou procedure e selecione **Depurar…**. Confira o destino e a assinatura. Em caso de falha, veja **Mensagens** e use **Recarregar** após corrigir a configuração.
2. Em **Parâmetros**, informe as entradas. No PostgreSQL, marque **NULL** para passar um nulo. No Oracle, escolha **Literal**, **Expressão**, **NULL** ou, para entradas opcionais, **Padrão**.
3. No PostgreSQL, mantenha **Rollback ao final** marcado no primeiro teste. No Oracle, a depuração direta reverte a transação pendente ao encerrar. Clique na margem de uma instrução executável para marcar um ponto de parada. Comentários, linhas em branco e partes de uma instrução multilinha podem nunca receber o controle.
4. Use **F5**. A primeira pausa permite conferir parâmetros e marcar outros pontos. A seta indica a instrução que será executada. Pressione **F10** para verificar o efeito dela em **Variáveis**.
5. Em **Monitorar**, adicione nomes de variáveis ou use o ícone de olho em **Variáveis**. Ao mudar de nível na **Pilha de chamadas**, os valores correspondem ao nível selecionado. O painel inferior é redimensionável. Em janelas estreitas, a pilha fica em uma aba.
6. Use **F5** para continuar. Veja **Resultado** e **Mensagens**. Ao terminar, **Recarregar** consulta a definição atual sem repetir a execução.

| Atalho na aba de depuração | Efeito |
| --- | --- |
| F5 | Iniciar, continuar ou recarregar uma chamada encerrada |
| F9 | Alternar o ponto de parada da linha selecionada |
| F10 | Avançar sem entrar na chamada |
| F11 | Entrar em uma chamada depurável |
| Shift + F5 ou Ctrl + . | Interromper a depuração |

O DBear pede confirmação para produção, chamadas externas, execução sem rollback e chamadas Oracle. A opção de rollback independe do autocommit do editor. Ao fechar uma aba em execução, confirme a interrupção. Aguarde a resposta antes de repetir o teste. Se o processo for encerrado à força ou a rede cair, verifique as sessões e transações no servidor. No PostgreSQL, procure por `DBear - Alvo`, `DBear - Depurador` e `DBear - Observador`.

Em perfis salvos, o DBear guarda na área de trabalho as linhas marcadas na rotina de entrada e uma identificação da versão do fonte. Uma alteração no código invalida as marcações anteriores. Pontos adicionados em chamadas internas valem para a execução atual. O DBear não restaura abas de depuração, parâmetros, blocos de teste, identificadores de sessão, variáveis nem resultados. Evite dados sensíveis em scripts, mensagens ou logs do servidor.

## Testar com depuração

Em **Consulta → Testar com depuração…**, informe a rotina como em `test public.dbear_desconto`. Se houver mais de uma correspondência, selecione a assinatura. O DBear abre a aba **Teste** para a rotina escolhida.

Em **Caso de teste**, preencha os parâmetros ou o bloco PL/SQL solicitado. Marque os pontos de parada no código e use **F5** para executar. A aba traz os mesmos controles de passo, pilha de chamadas, variáveis, monitoramento e mensagens do depurador.

Nas chamadas diretas que retornam valores, marque **Conferir a primeira célula do resultado** para comparar o texto retornado com o valor esperado. Use **Esperar NULL** para conferir um nulo. Por exemplo, a chamada `dbear_desconto` com `840` e `Premium` pode verificar `714.00`. **Resultado** exibe a comparação e os valores retornados. **Preparar novo teste** recarrega a definição e mantém os valores informados enquanto ela for a mesma. Use **F5** novamente para executar.

## PostgreSQL e PL/pgSQL

O administrador precisa instalar [pldebugger](https://github.com/EnterpriseDB/pldebugger) correspondente à versão do servidor. Use **pldebugger 1.11 ou posterior** com a API **pldbgapi 1.2** da série 1.x. A versão 1.11 corrige uma falha de autorização descrita no [aviso da EDB](https://www.enterprisedb.com/docs/security/advisories/cve2026145349/).

1. Inclua `$libdir/plugin_debugger` em `shared_preload_libraries`, preservando as bibliotecas existentes. Reinicie o PostgreSQL após instalar ou atualizar a biblioteca.
2. Em cada banco de teste, o administrador cria a extensão com `CREATE EXTENSION pldbgapi;`. Para atualizar uma instalação existente, use `ALTER EXTENSION pldbgapi UPDATE;`. Use um esquema onde apenas administradores possam criar objetos.
3. Conecte com o proprietário da rotina e conceda apenas os privilégios necessários. Confira `USAGE` nos esquemas e `EXECUTE` na rotina e nas funções de depuração. O diagnóstico lista as funções que faltam. Um serviço gerenciado precisa oferecer o plugin. O DBear não instala componentes nem reinicia o servidor.

Para conferir a instalação, execute no banco desejado com uma conta autorizada a consultar as configurações.

```sql
SHOW shared_preload_libraries;
SELECT e.extversion, n.nspname AS esquema
FROM pg_catalog.pg_extension e
JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
WHERE e.extname = 'pldbgapi';
```

Exemplo de concessões para execução direta, supondo um esquema dedicado chamado `debug_api` e o proprietário da rotina chamado `dev_loja`. Adapte os nomes à instalação e revise com o administrador.

```sql
GRANT USAGE ON SCHEMA debug_api TO dev_loja;
GRANT EXECUTE ON FUNCTION
    debug_api.pldbg_oid_debug(oid),
    debug_api.pldbg_attach_to_port(integer),
    debug_api.pldbg_wait_for_breakpoint(integer),
    debug_api.pldbg_step_into(integer),
    debug_api.pldbg_step_over(integer),
    debug_api.pldbg_continue(integer),
    debug_api.pldbg_get_source(integer, oid),
    debug_api.pldbg_get_variables(integer),
    debug_api.pldbg_get_stack(integer),
    debug_api.pldbg_select_frame(integer, integer),
    debug_api.pldbg_set_breakpoint(integer, oid, integer),
    debug_api.pldbg_drop_breakpoint(integer, oid, integer),
    debug_api.pldbg_abort_target(integer)
TO dev_loja;
```

### Exemplo de função

Em um esquema de teste, crie e confirme a função abaixo. Atualize o Explorador e abra **Depurar…**.

```sql
CREATE FUNCTION public.dbear_desconto(subtotal numeric, categoria text)
RETURNS numeric LANGUAGE plpgsql AS $$
DECLARE
    percentual numeric := 0;
    desconto numeric(12, 2);
BEGIN
    IF categoria = 'Premium' AND subtotal >= 500 THEN
        percentual := 0.15;
    END IF;
    desconto := round(subtotal * percentual, 2);
    RETURN subtotal - desconto;
END;
$$;
```

Informe `840` e `Premium`. Marque a linha de `RETURN` e continue até ela. Confira `desconto = 126.00` e o retorno `714.00`. A numeração corresponde ao corpo PL/pgSQL armazenado pelo servidor, inclusive a primeira linha vazia após `$$`.

O DBear resolve sobrecargas pelo objeto selecionado e usa parâmetros tipados. Uma função `STRICT` pode retornar sem pausa se receber `NULL`. Para procedures que executam `COMMIT` ou `ROLLBACK`, [o PostgreSQL exige uma chamada fora do bloco de transação](https://www.postgresql.org/docs/18/sql-call.html). Desmarcar o rollback permite gravações definitivas. Valores de sequências e efeitos externos podem persistir mesmo com rollback.

### Chamada externa e trigger

Em uma instância isolada, uma conexão de superusuário pode escolher **Aguardar chamada externa**. O ponto de entrada vale para a próxima chamada da rotina **em qualquer sessão do banco**. Para um trigger, abra a função que retorna `trigger` e dispare o evento na aplicação de teste. Esse modo também permite usar argumentos polimórficos resolvidos pelo chamador.

Aguarde a mensagem de escuta antes de fazer a chamada. A espera inicial dura até 120 segundos. A execução depurada tem limite de 15 minutos. Com pontos de parada externos ativos, avançar até um ponto pode exigir várias viagens ao servidor. **Parar** libera a observação. Confira o resultado e a transação no cliente de origem. A execução direta limita a prévia de resultados a 1.000 linhas e cerca de 1 MiB.

## Oracle e PL/SQL

O DBear usa [SYS.DBMS_DEBUG](https://docs.oracle.com/en/database/oracle/oracle-database/26/arpls/DBMS_DEBUG.html), API legada que a Oracle considera obsoleta em favor de JDWP. A integração usa o protocolo do banco sem abrir uma porta na estação. Verifique a disponibilidade desse pacote na versão instalada, o acesso a `EXECUTE`, o privilégio `DEBUG CONNECT SESSION` e os direitos de execução e depuração no objeto. As conexões precisam chegar à mesma instância.

No menu da rotina, **Ferramentas → Preparar compilação com DEBUG** abre o comando no editor. Revise o destino e execute quando puder recompilar o objeto. A compilação é DDL e pode confirmar alterações pendentes. O depurador exige código visível, válido, interpretado e compilado com informações de depuração. Para entrar em uma rotina interna, prepare também o código dela.

### Entradas e valores padrão

| Escolha | Exemplo | O que o Oracle recebe |
| --- | --- | --- |
| Padrão | `PDATA_REF IN DATE DEFAULT SYSDATE` | O argumento é omitido. O Oracle avalia o padrão da rotina ao fazer a chamada. |
| Literal | `COLOMBO`, `123.45`, `2026-03-12 13:14:15` | Um valor do tipo da entrada. Use ponto decimal e data em formato ISO. Texto é informado sem aspas. |
| Expressão | `SYSDATE - 1`, `DATE '2026-03-12'` | O Oracle avalia a expressão na sessão de execução, com os privilégios do perfil. |
| NULL | `PDATA_REF` em **NULL** | Um nulo explícito, inclusive quando há um valor padrão. |

As entradas opcionais começam em **Padrão**. Para depurar uma rotina em que as sete entradas tenham valores padrão, basta conferir o destino e iniciar. Para substituir apenas uma delas, mude seu modo e informe o valor. O DBear usa os nomes dos argumentos na chamada. O Oracle trata um literal de texto vazio como nulo. Para `BOOLEAN`, use `TRUE`, `FALSE` ou **NULL**. **Resultado** mostra os valores finais dos parâmetros `OUT` e `IN OUT` e o retorno de functions.

### Exemplo de procedure

```sql
CREATE PROCEDURE dbear_calcular(n IN NUMBER, total OUT NUMBER) IS
BEGIN
    total := n * 3;
    total := total + 2;
END;
/
ALTER PROCEDURE dbear_calcular COMPILE DEBUG PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS;
```

Informe `12` e marque a linha que soma 2. O valor antes da soma é `36` e o parâmetro de saída retorna `38`. Confira `DBMS_OUTPUT` em **Mensagens**. Para um **Package Body**, um **Trigger** ou parâmetros complexos, informe um único bloco `BEGIN … END;` ou `DECLARE … BEGIN … END;` em **Parâmetros**, sem barra final. O bloco deve chamar a rotina ou produzir o evento do trigger.

**F10** exibe a linha que o interpretador sinaliza ao concluir o passo. Ao voltar de uma chamada, essa linha pode variar com a versão do Oracle. Para conferir o estado antes de uma instrução específica, marque um breakpoint nessa linha. O DBear mostra se o Oracle o aceitou.

O rollback se aplica à transação pendente. DDL, commits internos, transações autônomas e efeitos externos podem persistir. No 11g via OCI, **Continuar** percorre os eventos PL/SQL em lotes para permitir que **Parar** interrompa a chamada em uma pausa do interpretador. Uma instrução SQL longa pode adiar essa pausa. Enquanto a sessão encerra, você pode usar as outras abas. Uma pausa interativa de 270 segundos encerra a depuração.

A pilha exibe até 32 níveis recentes. O DBear identifica até 96 declarações escalares no fonte e consulta o Oracle para confirmar quais estão no escopo. Use **Monitorar** para consultar parâmetros, variáveis e campos de registros no nível selecionado. Para calcular, por exemplo, `(TOTAL - 0.5) * 2`, use operandos numéricos, parênteses e os operadores `+`, `-`, `*` e `/`. O cálculo usa uma cópia dos valores na conexão de controle. Chamadas de functions ficam fora desse modo de leitura. O limite é de 100 itens monitorados e 4.000 bytes por prévia de variável. A saída de `DBMS_OUTPUT` tem limite de 1.000 linhas ou 16.000 bytes.

### Depurar uma chamada Oracle de outro cliente

O cliente de origem precisa participar da depuração. Use uma conexão de teste exclusiva na mesma instância. Por exemplo, no SQL*Plus, prepare a sessão abaixo. Guarde o identificador apenas pelo tempo do teste e evite salvar a saída em logs. O bloco usa `NODEBUG_ON_TIMEOUT`, que permite ao cliente prosseguir caso o depurador deixe de responder.

```sql
SET SERVEROUTPUT OFF
VARIABLE dbear_id VARCHAR2(4000)
DECLARE
    anterior BINARY_INTEGER;
BEGIN
    :dbear_id := SYS.DBMS_DEBUG.INITIALIZE;
    anterior := SYS.DBMS_DEBUG.SET_TIMEOUT(300);
    SYS.DBMS_DEBUG.SET_TIMEOUT_BEHAVIOUR(SYS.DBMS_DEBUG.NODEBUG_ON_TIMEOUT);
END;
/
PRINT dbear_id
```

No DBear, abra **Depurar…** em `DBEAR_CALCULAR`, escolha **Aguardar chamada externa**, cole o identificador e confirme. Quando **Mensagens** indicar a espera, execute o trecho abaixo na **mesma conexão SQL*Plus**, em até 90 segundos. Evite chamadas automáticas do cliente entre os dois blocos.

```sql
BEGIN
    SYS.DBMS_DEBUG.DEBUG_ON;
END;
/
DECLARE
    resultado NUMBER;
BEGIN
    dbear_calcular(12, resultado);
    SYS.DBMS_DEBUG.DEBUG_OFF;
EXCEPTION WHEN OTHERS THEN
    SYS.DBMS_DEBUG.DEBUG_OFF;
    RAISE;
END;
/
```

Na chamada externa, **Parar** solicita a liberação da execução. Confira a conclusão no cliente de origem, que é responsável por confirmar ou reverter a transação. Encerre essa conexão de teste depois do ciclo.

## Repetir a validação local

No repositório, com Docker Desktop em modo Linux e as ferramentas de compilação instaladas, execute `./scripts/test-postgres-debugger.ps1` para PostgreSQL 18 em Linux x64 ou `./scripts/test-oracle.ps1` para Oracle Free e os testes de coexistência. Os scripts usam bancos descartáveis em loopback. O teste PostgreSQL baixa o pacote de depuração do repositório PGDG e confere o SHA-256 antes de instalar no contêiner.

Para Oracle XE 11gR2, passe `-LegacyClient 'C:\Oracle\instantclient_19_33'` a `test-oracle.ps1`, ajustando o caminho da instalação OCI. O roteiro inclui a suíte do depurador e o teste da interface. Consulte o [relatório de diagnóstico, validação e reprodução em 19c](auditoria-depurador-oracle.md).
