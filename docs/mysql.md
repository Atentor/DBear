# MySQL no DBear

O DBear usa o protocolo clássico do MySQL por TCP. O driver faz parte do executável. A conexão, o editor, o Explorador, a grade, os diagramas e a Central DBA funcionam sem instalar o MySQL ou um driver ODBC na máquina do usuário. Os utilitários de linha de comando são opcionais e servem ao assistente de backup.

## Primeira conexão

1. Em **Arquivo → Nova conexão**, escolha **MySQL**. Preencha o host, a porta (geralmente `3306`), o usuário e a senha.
2. Informe o banco. Ele também será o schema do workspace. Para escolher pela lista, marque **Exibir todos os bancos de dados** e use **Listar bancos**. Quando o banco estiver em branco, a listagem parte de `information_schema`. Escolha o banco de trabalho antes de editar dados.
3. Mantenha **Verificar certificado e host**. Use o DNS ou IP do certificado do servidor. O driver inclui as raízes da Mozilla. Para uma CA privada, selecione o certificado da CA em PEM. Em **Certificado de cliente (mTLS)**, informe o certificado e a chave privada PEM sem senha se a conta exigir. Guarde a chave em uma pasta com acesso restrito à sua conta.
4. Clique em **Testar** e depois em **Conectar**. Para conferir o destino, execute o exemplo abaixo com **Ctrl + Enter**.

```sql
SELECT VERSION() AS versao, DATABASE() AS banco,
       CURRENT_USER() AS conta, CONNECTION_ID() AS sessao;
```

Use `SHOW SESSION STATUS LIKE 'Ssl_cipher'` para conferir a cifra negociada. **Exigir criptografia** exige TLS sem validar a identidade do servidor. **Desativado** permite uma conexão sem TLS. A IDE nunca troca automaticamente para um modo mais permissivo.

O DBear inicia a sessão em `utf8mb4`. As abas comuns compartilham transação, tabelas temporárias e variáveis de sessão. Para isolar uma consulta, abra uma aba em sessão própria. Cada perfil mantém o destino de origem. Uma alteração por `USE` ou `SET ROLE` no editor pode exigir que você restaure o contexto original ou reconecte antes de usar o designer ou gravar pela grade. A IDE confere o identificador do servidor ao vincular sessões auxiliares.

## Editor e scripts

O editor reconhece identificadores entre crases, comentários `#`, `-- ` e `/* ... */`, variáveis `@nome` e `@@session`, blocos de rotinas e `DELIMITER`. A conclusão usa o catálogo e sugere junções com base nas chaves estrangeiras. Use **Ctrl + Enter** para a seleção ou instrução atual e **Ctrl + Shift + Enter** para executar a aba inteira.

Em um banco de testes vazio, execute o script abaixo. Ele cria uma tabela e uma procedure e devolve dois conjuntos de resultados.

```sql
CREATE TABLE cidades (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    nome VARCHAR(100) NOT NULL,
    uf CHAR(2) NOT NULL,
    UNIQUE KEY uk_cidade (uf, nome)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

INSERT INTO cidades (nome, uf) VALUES ('Belém', 'PA'), ('Recife', 'PE');

DELIMITER //
CREATE PROCEDURE listar_cidades(IN p_uf CHAR(2))
BEGIN
    SELECT id, nome FROM cidades WHERE uf = p_uf ORDER BY nome;
    SELECT COUNT(*) AS total FROM cidades WHERE uf = p_uf;
END//
DELIMITER ;

CALL listar_cidades('PA');
```

Em outra aba, experimente `SELECT id, nome, uf FROM cidades WHERE uf = :uf AND id >= ?`. Preencha `PA` como texto e `1` como número. O diálogo de parâmetros reaparece a cada execução com os últimos valores confirmados. Cada `?` recebe seu próprio campo. As ocorrências do mesmo nome compartilham o valor. Use parâmetros para valores, nunca para nomes de objetos.

Instruções individuais compatíveis usam parâmetros preparados pelo servidor. Em scripts com vários comandos, o editor gera literais. A análise assume as regras padrão de aspas e escapes. Confira scripts que dependam de `ANSI_QUOTES` ou `NO_BACKSLASH_ESCAPES`. O DBear processa `DELIMITER` localmente e envia cada instrução separadamente. O envio de arquivos por `LOAD DATA LOCAL INFILE` está desabilitado. Para carregar CSV, use o assistente de importação.

## Grade, CSV e transações

- **Paginação**. Uma consulta individual compatível exibe uma primeira página de até 100 linhas. A sessão continua lendo o resultado uma vez, sem alterar o SQL. As linhas seguintes ficam em um arquivo temporário local até o fechamento ou substituição do cursor. Para consultas muito grandes, reserve espaço em disco ou aplique filtros e `LIMIT`. Uma nova execução na mesma sessão pode substituir o cursor.
- **Scripts**. A grade exibe até 100 conjuntos de resultados e até 1.000 linhas por conjunto sem paginação, respeitando também o limite de memória. Ao atingir o limite de exibição, os comandos seguintes ainda podem ser executados. Um erro interrompe o script e indica a instrução com falha.
- **Edição**. Execute `SELECT id, nome, uf FROM cidades ORDER BY id`. A edição requer uma única tabela InnoDB persistente, colunas físicas e a chave primária completa ou uma chave única com todas as colunas `NOT NULL`. Consultas com junções, expressões ou sem chave identificável ficam para leitura. Colunas geradas são calculadas pelo servidor. Use `0x` e pares de dígitos hexadecimais para binários.
- **Gravação**. A IDE verifica novamente a estrutura e compara os valores originais sob bloqueio antes de alterar ou excluir registros. Em caso de conflito, recarregue os dados e revise suas edições. A gravação em transação aberta usa um savepoint. As restrições e triggers do servidor continuam valendo.
- **CSV**. Confira o mapeamento, a codificação, o separador e a representação de `NULL`. Revise as alterações antes de gravar. A retomada por chave aceita chaves compostas. Para exportar, confira se escolheu as linhas carregadas ou a leitura integral quando disponível.

Com o autocommit da IDE desligado, uma consulta a dados também pode abrir uma transação. Resolva-a com **Commit** ou **Rollback** antes de trocar de modo ou aplicar DDL no designer. O MySQL pode confirmar alterações anteriores ao executar `CREATE`, `ALTER`, `DROP`, `TRUNCATE` e outros comandos, inclusive quando o DDL falha. Também tenha cuidado ao iniciar outra transação ou reativar o autocommit pelo SQL. Consulte as [instruções com commit implícito](https://dev.mysql.com/doc/refman/8.4/en/implicit-commit.html) e as [regras de transação](https://dev.mysql.com/doc/refman/8.4/en/commit.html).

Use **Ctrl + .** para solicitar o cancelamento de uma consulta. O DBear tenta interrompê-la por uma conexão auxiliar ao mesmo servidor. O cancelamento não desfaz comandos já confirmados. Em caso de perda da conexão durante uma gravação, confira o estado no servidor antes de repetir.

## Objetos e diagramas

No Explorador, abra as propriedades do objeto para consultar colunas, índices, chaves, relacionamentos, definições e demais detalhes disponíveis. Use a pesquisa no código para localizar referências. Os diagramas usam as chaves estrangeiras visíveis à conta.

Os menus exibem as ações aplicáveis a bancos, tabelas, colunas, índices, constraints, views, procedures, functions, triggers e events. Revise o destino e o SQL gerado. Para editar uma view, use **Abrir script** na aba do objeto e **Aplicar** na barra principal. Se a definição tiver mudado, atualize o objeto antes de reaplicar. Para rotinas e triggers, revise o script de criação e planeje a substituição. A IDE não executa um `DROP` automático para trocar o corpo. Não há depuração passo a passo de rotinas MySQL.

## Administração e diagnóstico

A **Central DBA** conta com 27 relatórios MySQL para saúde, SQL, transações, esperas, configurações, catálogo, permissões, armazenamento, partições, replicação, logs, agendamentos e inventário. A disponibilidade depende da versão, dos privilégios e dos instrumentos ativos em `performance_schema`. Consulte `SHOW GRANTS FOR CURRENT_USER()` para conferir as permissões. Uma conta de consulta pode ver apenas parte dos objetos e sessões. O cadeado **Somente leitura na IDE** é uma proteção local adicional. Use também uma conta com privilégios adequados no servidor.

- Abra **Sessões** para acompanhar SQL em execução, bloqueios e conexões. Sem acesso às informações necessárias para identificar a sessão, o DBear tenta `SHOW FULL PROCESSLIST` e desativa as ações de controle. Confira a sessão antes de cancelar a consulta ou encerrar a conexão.
- Para consultar o plano de uma sessão compatível, use `EXPLAIN FOR CONNECTION` pelo monitor. Para o plano de uma seleção, use um único `SELECT` sem parâmetros ou bloqueios. O plano estimado usa `FORMAT=TREE`. A medição usa `EXPLAIN ANALYZE` e **executa a consulta** em sessão separada. Essas opções dependem da versão do servidor.
- Na comparação de ambientes, confira as diferenças, chaves estrangeiras, dependências e o sentido da migração antes de executar o SQL gerado. Prefira testar primeiro em uma cópia.
- No Event Scheduler, `LAST_EXECUTED` indica a última execução registrada. Para saber se o trabalho teve sucesso, consulte o log da rotina ou do servidor.

## Gerar e restaurar backup

Use **Gerar backup** ou **Restaurar backup** no banco selecionado. O assistente usa os clientes oficiais `mysqldump` e `mysql` 8.4 ou superiores. Selecione uma pasta `bin` confiável ou use **Baixar utilitários MySQL 8.4**. O DBear confere o tamanho e o SHA-256 do pacote, extrai somente os clientes, as bibliotecas e os avisos da licença e verifica os programas antes de utilizá-los.

| Plataforma | Pacote da Oracle | Requisitos |
|---|---|---|
| Windows x64 | 8.4.13.1, 268 MiB | Windows x64 |
| Linux x86-64 | 8.4.13.1, 76 MiB | glibc 2.28 ou posterior, `libncurses.so.6` e `libtinfo.so.6` |
| macOS Apple Silicon | 8.4.13.1, 158 MiB | macOS 14 ou posterior |
| macOS Intel | 8.4.11, 164 MiB | macOS 14 ou posterior |

No macOS 12 e 13, selecione uma pasta com clientes compatíveis já instalados. Os utilitários são opcionais para a conexão e a edição SQL.

1. Para gerar um arquivo `.sql`, escolha **Estrutura e dados**, **Somente estrutura** ou **Somente dados**. Ao incluir estrutura, confira as opções de triggers, procedures, functions e events. Para um subconjunto, informe os nomes exatos de tabelas e views, um por linha. A seleção exclui rotinas, events e dependências externas.
2. A operação usa outra conexão. Confirme as alterações que devem entrar na cópia. Evite DDL durante a exportação. O modo `--single-transaction` oferece uma leitura consistente para tabelas InnoDB. O arquivo não inclui contas, permissões globais, definições de tablespaces nem configuração de replicação. Veja o [manual do mysqldump](https://dev.mysql.com/doc/refman/8.4/en/mysqldump.html).
3. Para restaurar, prefira um banco vazio. Revise o arquivo antes de confirmar. **O SQL executará com seus privilégios, pode substituir objetos, mudar de banco e deixar alterações parciais após erro ou cancelamento.** Confira cláusulas `DEFINER` e nomes qualificados. Ao concluir, valide as contagens, as definições e as rotinas.

## Testes locais

Use Docker com contêineres Linux e a cadeia de compilação Rust do projeto. No PowerShell, a partir da raiz do repositório, execute um dos exemplos.

```powershell
./scripts/test-mysql.ps1 -Version 8.4 -Complete
./scripts/test-mysql.ps1 -Version 8.4
./scripts/test-mysql.ps1 -Version 8.4 -Bin 'C:\Program Files\MySQL\MySQL Server 8.4\bin'
```

Use **`-Complete`** com `8.0`, `8.4` ou `lts` para executar todos os testes do provedor e os testes MySQL da IDE. O roteiro prepara uma origem e uma réplica descartáveis, cria uma conta `REQUIRE X509`, emite um certificado de servidor para loopback e testa a perda de conexões com e sem transação aberta. A verificação de replicação exige a chegada de uma linha gravada na origem e confere o UUID e o estado dos serviços de recepção e aplicação no relatório da Central DBA.

O modo completo baixa o pacote oficial, verifica os clientes, gera e restaura backups com TLS e mTLS. Use `-Bin` para indicar outro conjunto de clientes compatíveis. Sem `-Complete`, o roteiro usa um servidor e só inclui o teste de backup com TLS se você informar `-Bin`.

Os servidores usam senhas temporárias e apenas o banco de teste da IDE publica uma porta aleatória em `127.0.0.1`. Os testes incluem uma conta restrita a leitura. Alguns cenários internos usam loopback sem TLS. Ao terminar, o roteiro restaura as variáveis de ambiente e remove os contêineres, volumes, rede e arquivos temporários que criou.

| Imagem | Versão observada nos testes locais | Cobertura |
| --- | --- | --- |
| `mysql:5.7` | 5.7.44 | Conexão local sem TLS, SQL, transações, grade, CSV, catálogo e designer. O TLS oferecido por essa instância foi incompatível com o driver. Para renomear coluna, use `CHANGE COLUMN` com a definição completa. |
| `mysql:8.0` | 8.0.46 | Roteiro completo com Central DBA, sessões, planos, bloqueios, replicação e backup. |
| `mysql:8.4` | 8.4.13 | Roteiro completo com Central DBA, sessões, planos, bloqueios, replicação e backup. |
| `mysql:lts` | 9.7.4 | Roteiro completo. A versão dessa imagem pode mudar. |

A matriz acima usa o DBear em Windows x64 e servidores MySQL locais descartáveis. A replicação foi testada com um único canal, uma origem e uma réplica. Não foram avaliados failover, serviços gerenciados nem MariaDB.

### Testes nativos de Linux e macOS

Em uma conta comum com Rust, Python 3, OpenSSL e `mysqld` no PATH, execute `bash scripts/test-unix-mysql.sh`. No Ubuntu 22.04 instale `mysql-server-core-8.0`, `libncurses6` e `libtinfo6`. No macOS 14 ou posterior, use `brew install mysql@8.4` e `export PATH="$(brew --prefix mysql@8.4)/bin:$PATH"`. O teste cria uma instância temporária em loopback, roda os clientes baixados pela IDE, verifica TLS, mTLS, backup e restauração e descarta a instância.
