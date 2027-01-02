# Microsoft SQL Server no DBear

O suporte está em **BETA**. O executável incorpora o [mssql-rs da Microsoft](https://github.com/microsoft/mssql-rs) e o núcleo `mssql-tds` 0.5.0. A conexão usa TCP. ODBC, JDBC e SQL Server Management Studio são dispensáveis para usar a IDE.

## Primeira conexão

1. Em **Nova conexão**, selecione **SQL Server**. Informe o DNS ou IP e a porta TCP da instância. O padrão é `1433`. Para uma instância nomeada, use `servidor\SQLEXPRESS`. O campo **Porta** muda para **Auto**. O [SQL Server Browser](https://learn.microsoft.com/en-us/sql/database-engine/configure-windows/sql-server-browser-service-database-engine-and-ssas?view=sql-server-ver17) precisa estar acessível por UDP na porta 1434. Se o serviço estiver desativado, use somente o host e preencha a porta TCP do serviço SQL.
2. Preencha **Banco de dados**. Para descobrir bancos, marque **Exibir todos os bancos de dados** e clique em **Listar bancos**. Com o campo vazio, a descoberta começa em `master`. Quem não tem acesso a `master` deve informar um banco acessível.
3. Em **Login SQL**, preencha o usuário e a senha. **Windows** usa a identidade atual no Windows. No Linux e macOS, **Kerberos** usa o ticket da conta conectada. **Microsoft Entra** recebe um token de acesso já emitido para o SQL Server e requer TLS verificado. A IDE não faz login pelo navegador nem renova o token. Ao expirar, abra o perfil e informe um token novo. Somente o login SQL permite salvar senha.
4. O schema em branco usa o padrão do usuário do banco, geralmente `dbo`. O schema escolhido limita o catálogo e a edição da grade. As ferramentas qualificam nomes com o schema. O SQL digitado pelo usuário segue as regras de resolução do servidor.
5. Mantenha a verificação de certificado e host. Clique em **Testar** e, em seguida, em **Conectar**.

```sql
SELECT @@VERSION AS versao, @@SPID AS sessao,
       DB_NAME() AS banco, SCHEMA_NAME() AS [schema],
       SUSER_SNAME() AS login_sql, USER_NAME() AS usuario;
```

### Kerberos no Linux e macOS

Use o nome DNS completo do servidor, por exemplo `sql.empresa.com`, e mantenha a verificação de certificado e host. O serviço precisa ter o [principal de serviço](https://learn.microsoft.com/en-us/sql/database-engine/configure-windows/register-a-service-principal-name-for-kerberos-connections?view=sql-server-ver17) `MSSQLSvc/sql.empresa.com:1433` registrado para a porta real do SQL Server. O DBear pede autenticação mútua sem delegar o ticket. Um perfil Windows não muda de método ao abrir em outra plataforma. Use o endereço final do serviço. A IDE recusa redirecionamentos para outro host e não tenta NTLM. No Unix, o driver não transmite o vínculo de canal TLS (*channel binding*). Se a política do servidor exigir esse vínculo, a conexão pode ser recusada.

No Linux, instale a biblioteca GSSAPI do sistema (`libgssapi-krb5-2` no Ubuntu). No macOS, o DBear usa o framework GSS do sistema. Confira o ticket com `klist`. Se necessário, obtenha um ticket com `kinit` antes de abrir a IDE. O DBear não solicita nem armazena a senha do domínio.

### Certificado e host

Sem arquivo, o driver verifica a identidade do servidor pela cadeia de confiança e pelo nome. O arquivo opcional deve conter o certificado público **do servidor** em PEM. O driver exige correspondência exata com o certificado apresentado. Ao renovar esse certificado, confira a nova cópia com o administrador e atualize o perfil. A opção **Exigir criptografia** usa TLS sem verificar a identidade do servidor. Use-a apenas quando essa condição for aceitável, por exemplo, em um laboratório local isolado.

## Editor e transações

Execute todo o exemplo para criar uma tabela temporária, inserir duas linhas e ler dois resultados na mesma sessão. `GO` em uma linha própria encerra um lote. Variáveis `@nome` têm escopo de lote. Os pontos e vírgulas continuam disponíveis dentro de procedures e blocos `TRY/CATCH`.

```sql
CREATE TABLE #exemplo (id int IDENTITY PRIMARY KEY, nome nvarchar(80));
GO
INSERT INTO #exemplo (nome) VALUES (N'João');
GO 2
DECLARE @limite int = 10;
SELECT TOP (@limite) * FROM #exemplo ORDER BY id;
SELECT COUNT(*) AS total FROM #exemplo;
PRINT N'Leitura concluída';
DROP TABLE #exemplo;
```

Para experimentar o diálogo de parâmetros, execute `SELECT CAST(:total AS decimal(18,2)) AS total;`. Os parâmetros compatíveis de um lote são enviados por `sp_executesql`. Scripts e contextos incompatíveis usam literais escapados. O editor preserva variáveis T-SQL como `@id`, parâmetros de procedures e funções de sistema como `@@ROWCOUNT`.

- Cada aba mantém sua paginação mesmo quando você consulta o catálogo ou executa SQL em outra aba da conexão. Em um lote com múltiplos resultados, o limite de exibição é de 1.000 linhas por conjunto e 100 conjuntos, respeitando a memória disponível. Para paginar um resultado maior, execute a consulta isoladamente.
- **Autocommit** desmarcado abre uma transação para operações usuais de consulta, gravação e DDL. Comandos explícitos de transação continuam sob controle do script. Confira a transação antes de executar operações que exigem autocommit.
- Os pontos de salvamento usam `SAVE TRANSACTION` e `ROLLBACK TRANSACTION`. O SQL Server não oferece `RELEASE SAVEPOINT`. Se a transação ficar inválida, use **Rollback**.
- O botão de cancelar interrompe a consulta em andamento. Confira a transação depois de cancelar. Se a conexão cair, o DBear verifica o contexto antes de retomar trabalho compatível e evita repetir gravações.
- **Somente leitura na IDE** protege os fluxos de edição e restringe o SQL enviado pelo editor. A proteção definitiva depende das permissões do login no servidor. Para trabalhar em outro banco, abra um novo workspace. Após um `USE` manual, volte ao banco original antes de usar ferramentas do perfil.

## Explorador e grade

Expanda o schema para navegar pelos objetos, abrir dados e inspecionar colunas, chaves, índices, dependências, código e diagramas. O designer aceita `IDENTITY` com semente e incremento, índices descendentes e opções de `COLUMNSTORE`. Confira o SQL gerado antes de aplicar. O DDL reconstruído de uma tabela representa a estrutura lógica. Confira armazenamento, permissões, particionamento e recursos especiais antes de migrar.

Views, procedures, funções e triggers compatíveis permitem editar a definição na própria aba. O DBear confere o objeto e a versão do texto antes de aplicar. Módulos assinados, views indexadas e triggers desabilitadas exigem revisão manual. Definições criptografadas ou invisíveis ao login não podem ser recuperadas pela IDE. Não há depuração passo a passo de T-SQL.

Para editar dados, selecione colunas físicas de uma tabela do schema ativo e inclua uma chave primária ou única completa, sem colunas anuláveis. A grade confere a origem das colunas, inclusive aliases, e compara os dados originais com a linha bloqueada antes de salvar. A grade também verifica a precisão, a escala, o tamanho e a codificação de destino. Se o servidor não conseguir representar um texto em `varchar`, a gravação é interrompida em vez de trocar caracteres por `?`. Para dados multilíngues, avalie `nvarchar` ou uma collation UTF-8 compatível. Colunas de identidade, calculadas e `rowversion` são geradas no servidor. Consultas ambíguas ficam disponíveis para leitura. Paginação, CSV e cópia de dados podem usar arquivos temporários locais, portanto reserve espaço em disco para grandes resultados.

## Administração e diagnóstico

A **Central DBA** oferece 27 relatórios e 17 consultas auxiliares. Ela consulta as visões de catálogo e de gerenciamento dinâmico do SQL Server. Entre os diagnósticos estão Query Store, bloqueios, estatísticas, índices, arquivos, ocupação do log, permissões e auditoria. Algumas consultas exigem permissões adicionais ou recursos habilitados. Uma lista vazia pode refletir a visibilidade do login.

No **Gerenciador de sessões**, inspecione a consulta ativa, bloqueadores e planos disponíveis. O plano estimado usa `SHOWPLAN_XML`. O plano em cache depende do servidor. O encerramento por `KILL` é uma ação administrativa sobre a conexão identificada. Para interromper apenas a consulta da própria aba, use o cancelamento do editor.

### Plano estimado e medido

Para comparar as estimativas com a execução, selecione apenas um `SELECT` local sem parâmetros e solicite a medição. Revise o SQL e o banco na confirmação. O DBear examina primeiro o plano estimado e, se for compatível, **executa a consulta de verdade** com `SET STATISTICS XML ON` em uma sessão isolada. O resultado da consulta é descartado. A IDE retém o plano com as métricas disponíveis e reverte a transação.

A medição pode consumir CPU, memória e I/O e afetar outras sessões. O rollback não desfaz efeitos externos. Em produção, prefira começar pelo plano estimado. O modo somente leitura, referências remotas identificadas, dicas de bloqueio e planos incompatíveis impedem a medição.

## Backup e restauração

No menu do banco, escolha **Gerar backup** ou **Restaurar backup**. Informe o caminho do arquivo `.bak` **no servidor**, acessível pela conta do serviço do SQL Server. O DBear abre o script em uma aba do perfil escolhido. Revise o lote inteiro e execute-o sem uma transação aberta.

- O backup completo usa `COPY_ONLY`, `CHECKSUM` e `NOINIT`. Se o arquivo já existe, o novo conjunto é acrescentado. **Comprimir backup** usa `COMPRESSION` e exige uma edição compatível. Confira a coluna `Position` no resultado de `RESTORE HEADERONLY`.
- Para examinar um arquivo existente, marque **Apenas verificar o backup e listar os arquivos**. O script abre os cabeçalhos dos conjuntos, lista os arquivos da posição escolhida e executa `RESTORE VERIFYONLY`. Nenhum banco é criado.
- Para restaurar, informe o nome de um banco novo e a posição do backup completo no arquivo. O script usa `RESTORE VERIFYONLY` e `FILELISTONLY`, cria novos caminhos para os arquivos de dados e log nas pastas padrão e recusa um banco existente.
- Use somente origens confiáveis. Backups especiais, arquivos distribuídos, FILESTREAM, diferenciais e cadeias de log exigem um plano de restauração específico. Valide os dados restaurados antes de utilizá-los.

## Testes locais

Os testes usam Docker com contêineres Linux, Cargo e SQL Server Developer. Ao iniciar o script, você aceita a licença da imagem da Microsoft para o ambiente de desenvolvimento e teste. A porta aleatória fica restrita a `127.0.0.1`. Reserve a porta UDP 1434 em loopback para o teste que simula apenas a resposta do SQL Server Browser. O login TDS, a verificação do certificado e a consulta usam o SQL Server real. Cada execução cria um certificado e uma senha temporários e remove o contêiner ao terminar.

```powershell
./scripts/test-sqlserver.ps1 -Version 2022
./scripts/test-sqlserver.ps1 -Version 2025
```

A suíte cobre TLS, autenticação SQL, reconexão, T-SQL, parâmetros, cancelamento, transações, metadados, grade, designer, CSV, sessões, planos, relatórios e backup com restauração. Há testes de configuração do driver para Windows e Microsoft Entra. A autenticação real com SSPI ou Microsoft Entra, o SQL Server Browser corporativo, o Azure SQL, o Always On, os jobs ativos do SQL Server Agent e as versões anteriores a 2022 exigem validação em ambientes próprios.

Em Linux, `bash scripts/test-kerberos.sh` inicia um KDC MIT temporário em loopback e testa a troca de credenciais GSSAPI, o principal com porta, a autenticação mútua e a ausência de delegação. O teste é independente do SQL Server. A confirmação do login completo exige uma instância integrada ao domínio. No Ubuntu, instale `krb5-kdc`, `krb5-admin-server`, `krb5-user`, `python3-gssapi` e `openssl`. Execute o teste como usuário comum.
