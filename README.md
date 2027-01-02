# DBear

IDE desktop para **PostgreSQL, MySQL, SQL Server e Oracle**. Abra perfis de diferentes servidores simultaneamente, explore esquemas, execute SQL, edite registros e inspecione objetos. Cada aba mantém o perfil de origem. O DBear continua compatível com o PostgreSQL 18 do RestGo e com servidores independentes.

[Central DBA e limites da implementação](docs/analise-dba.md#entrega-local-e-limites) · [Conectar ao SQL Server](#conectar-ao-sql-server) · [Conectar ao MySQL](#conectar-ao-mysql) · [Conectar ao Oracle](#conectar-ao-oracle) · [Conectar ao PostgreSQL](#conectar-ao-postgresql) · [Depurar rotinas](docs/depuracao.md) · [Testar os provedores](#verificação)

![Editor do DBear no Windows com dados fictícios de um PostgreSQL local](docs/consulta.png)

[Tela inicial](docs/inicio.png) · [Tema escuro](docs/tema-escuro.png)

## Ferramentas para administração

- Abra **Consulta → Central DBA** para conferir saúde, sessões, Top SQL, esperas, parâmetros, permissões, armazenamento, replicação, jobs e recuperação. A consulta usa uma sessão auxiliar. **Ver SQL** abre a consulta no editor do perfil.
- Em [Navegação e manutenção](docs/analise-dba.md#navegação-e-manutenção), veja como filtrar uma tabela, abrir os índices relacionados, inspecionar um objeto e preparar SQL para revisão.
- Em **Consulta → Inventário de conexões**, confira respostas incertas e as últimas coletas. A opção **Túneis SSH** requer o cliente OpenSSH do sistema e a chave do bastion já cadastrada em `known_hosts`.
- Use **Consulta → Comparar resultados e ambientes** para comparar capturas do mesmo motor por chave. Arquivos de captura ficam protegidos pelo usuário do Windows. A geração de SQL exige um destino conectado.
- O **cadeado do Explorador** alterna o modo **Somente leitura na IDE** do perfil selecionado. Nesse modo, o editor aceita apenas consultas de leitura e as ferramentas de gravação ficam bloqueadas. No PostgreSQL, execute um `SELECT` por vez. A preferência fica salva no perfil. As permissões da conta e o acesso por outros aplicativos continuam sob controle do servidor.
- Por padrão, as consultas de um perfil compartilham a transação. **Consulta → Nova aba em sessão própria** abre uma conexão temporária para trabalho independente. Confira os participantes em **Transação, sessões e savepoints**.
- No diálogo de parâmetros, use **Sensível** ou **Não lembrar** para evitar guardar o conteúdo do campo. Os valores comuns e o histórico pessoal opcional usam proteção do usuário no Windows. Revise scripts com literais e resultados antes de compartilhar arquivos.

## Executar no Linux e no macOS

Baixe o pacote da sua plataforma na [página de versões do DBear](https://github.com/Atentor/DBear/releases). A compilação atual inclui os drivers de PostgreSQL, MySQL, SQL Server e Oracle nativo. Consulte as notas da versão baixada para conferir os provedores disponíveis.

| Plataforma | Arquivo | Como abrir |
|---|---|---|
| Linux x86-64 com Wayland ou X11 | `DBear-linux-x86_64.AppImage` | Execute `chmod +x DBear-linux-x86_64.AppImage` e depois `./DBear-linux-x86_64.AppImage`. Em ambientes sem FUSE, use `./DBear-linux-x86_64.AppImage --appimage-extract-and-run`. |
| macOS Apple Silicon | `DBear-macos-arm64.dmg` | Abra o DMG e arraste DBear para Aplicativos. |
| macOS Intel | `DBear-macos-x86_64.dmg` | Abra o DMG e arraste DBear para Aplicativos. |

O AppImage é compilado no Ubuntu 22.04 e inclui o OpenSSL usado pelo driver SQL Server. Mantenha os certificados de confiança da distribuição atualizados. Os diálogos de arquivos usam o portal de desktop XDG da sessão gráfica. Os DMGs têm como alvo macOS 12 ou superior e usam assinatura ad hoc. O Gatekeeper pode pedir autorização em **Privacidade e Segurança** na primeira abertura.

O DBear verifica a assinatura do pacote e instala a atualização em segundo plano. Se a pasta exigir autorização, apenas o instalador solicita privilégios administrativos e confere novamente a assinatura antes da troca. No Linux, isso requer o Polkit com `/usr/bin/pkexec` e um agente de autenticação na sessão gráfica. No macOS, o sistema exibe o pedido de autorização. Abra a cópia instalada em Aplicativos, pois o DMG é somente leitura.

Se cancelar, clique em **Autorizar atualização** na barra inferior ou reabra a IDE para tentar novamente. A versão nova entra em uso na próxima abertura. Quem usa a versão 0.3.1 ou anterior precisa atualizar manualmente uma vez. Na versão 0.3.2, essa troca manual também é necessária se a pasta for protegida.

**Salvar senha** usa o Secret Service da sessão gráfica no Linux e as Chaves do macOS. É possível conectar digitando a senha quando o cofre está indisponível. O DBear recupera as abas e os rascunhos pelo arquivo local `workspace.dat`, acessível apenas ao usuário pelas permissões Unix. O DBear salva o histórico SQL, os parâmetros e o registro de operações em seções criptografadas com AES-256-GCM. A chave fica no cofre da conta. Se o cofre estiver bloqueado, desbloqueie-o e reabra a IDE. Uma cópia do arquivo privado sozinha não permite recuperar esses dados em outra conta. Salvar capturas protegidas de comparações em arquivo depende da DPAPI no Windows.

Para os backups PostgreSQL, instale os utilitários `pg_dump` e `pg_restore` compatíveis com a versão do servidor. Para **Oracle Legado (OCI)**, instale o Instant Client do sistema e da arquitetura do DBear conforme o [guia de conexão](docs/oracle-legado.md).

## Executar no Windows

**Para usar o DBear no Windows x64**, baixe `DBear.exe` de uma versão estável na [página de versões](https://github.com/Atentor/DBear/releases). Salve o executável na pasta de instalação e [verifique a assinatura](docs/distribuicao-windows.md#primeira-instalação-assinada) antes de abri-lo. A compilação atual incorpora os drivers de PostgreSQL, MySQL, SQL Server e **Oracle nativo**. A [configuração do Cargo](.cargo/config.toml) incorpora o runtime do MSVC ao executável. Para servidores com CA privada, disponibilize o certificado público da CA em PEM.

Em **Nova conexão → Oracle → Legado (OCI)**, o DBear procura um cliente Oracle x64. Se precisar do **Oracle Instant Client Basic 19.33**, clique em **Baixar Instant Client**. O DBear baixa o ZIP por HTTPS diretamente da Oracle, confere o SHA-256 e extrai o pacote na pasta do usuário sem exigir administrador nem alterar o `PATH` do sistema. Para selecionar outra versão compatível com o servidor ou obter o runtime do Visual C++ quando necessário, consulte o [guia do modo Legado (OCI)](docs/oracle-legado.md).

### Assistente de configuração

O DBear abre o [assistente](docs/assistente.png) ao iniciar se você ainda não o concluiu e não tem uma conexão configurada. Se já tiver um perfil salvo, mesmo desconectado, o assistente só abre pelo menu **Ajuda → Assistente de configuração**.

Escolha o tema, ajuste as fontes e configure ou importe os atalhos. Na etapa **Editor**, escolha se deseja indentar o script automaticamente e autocompletar pares e blocos. Use **Voltar** para revisar as escolhas. **Cancelar** descarta as alterações. Na última etapa, escolha **Sim, configurar uma conexão** para abrir o formulário de PostgreSQL, MySQL, SQL Server ou Oracle, ou **Agora não** para continuar sem criar uma conexão. Nos dois casos, clique em **Concluir** para salvar as preferências.

### Atualizações automáticas

**Se a sua versão ainda atualiza por ZIP ou foi compilada sem assinatura**, baixe e [valide o novo `DBear.exe` de uma versão estável](docs/distribuicao-windows.md#primeira-instalação-assinada). Feche o DBear e substitua o executável uma vez. As atualizações seguintes são automáticas nas versões oficiais compiladas a partir de uma tag estável com a chave pública do projeto.

Mantenha o nome `DBear.exe`. O DBear verifica as versões estáveis do GitHub ao abrir e a cada quatro horas. Clique na versão exibida na barra inferior para verificar novamente. Se a consulta ou a instalação falhar, passe o mouse sobre **Verificar atualização** para ver o motivo. O DBear tenta de novo após 30 minutos.

Se a pasta for protegida, como `C:\Program Files\Atentor`, o Windows pedirá autorização (UAC) apenas para instalar a atualização. A IDE continua com as permissões normais. Se cancelar, clique em **Autorizar atualização** para tentar de novo ou reabra o DBear. Nas versões até a 0.3.2, substitua o executável manualmente uma vez nessa pasta pela primeira versão com suporte ao UAC.

O download ocorre em segundo plano. O DBear confere o tamanho e o SHA-256 do executável com os dados do GitHub. Antes da troca, verifica o nome e a versão do produto e valida a assinatura Ed25519 com a chave pública incorporada. Só o `DBear.exe` é substituído. A cópia anterior fica em `DBear.exe.bak`. Suas consultas e conexões continuam abertas. **A versão nova entra em uso na próxima abertura.**

Para voltar à versão anterior, feche o DBear e execute `.\DBear.exe --rollback` no PowerShell, na pasta do programa. O arquivo `DBear.exe.bak` precisa conter uma versão anterior assinada com a mesma chave. A restauração pausa as atualizações. [Confira como reativá-las](docs/distribuicao-windows.md#reversão).

### Desempenho

O DBear para Windows x64 usa exclusivamente [desenho 2D pela CPU com GDI](docs/desempenho.md#gdi-no-windows-x64), inclusive em TS/RDP. Em **Ajuda → Primeiros passos**, veja como executar a primeira consulta. Confira a versão, a stack e os bancos compatíveis em **Ajuda → Sobre o DBear**. Os avisos de terceiros ficam em **Ajuda → Créditos**. As abas respondem ao entrar com o mouse e mostram o editor ao pressionar o botão esquerdo. No Explorador, clique com o botão direito na conexão para ver os detalhes do perfil.

O editor oferece até 128 sugestões automáticas. Use **Ctrl+Espaço** para ver a lista completa. Scripts maiores podem ter menos etapas de desfazer para poupar memória. Veja o [roteiro de validação em computadores de segunda geração](docs/desempenho.md#como-repetir).

No editor, o DBear pode exibir as linhas antes de concluir a validação das colunas para edição. Passe o ponteiro sobre o tempo da grade para consultar cada etapa. No Oracle nativo, **LOBs sob demanda** permite adiar a leitura de textos e binários grandes. Consulte [Grades e exportação CSV](docs/grades.md) e as [medições de execução SQL](docs/diagnostico-execucao-sql.md).

### Compilar localmente

Para compilar no Windows, use Rust estável 1.95 ou mais recente com o alvo MSVC, as ferramentas de compilação C++ do Visual Studio para Windows e CMake para as dependências nativas do driver. Na raiz deste repositório, execute `cargo run --locked` para desenvolvimento.

Para gerar o executável local otimizado, use PowerShell.

```powershell
cargo build --release --locked
.\target\release\DBear.exe
```

Para gerar o pacote portátil, execute `./scripts/package-portable.ps1` no PowerShell. O script recompila o DBear, cria `target\release\DBear-portable.zip`, verifica cada arquivo com SHA-256 e mostra os hashes do executável e do ZIP. O pacote inclui o [guia de uso](docs/LEIA-ME.txt), os guias de [depuração](docs/depuracao.md), de [MySQL](docs/mysql.md), de [SQL Server](docs/sql-server.md) e de [Oracle legado](docs/oracle-legado.md) e os avisos de terceiros.

O [backup do PostgreSQL](#reindexar-gerar-e-restaurar-backups) usa `pg_dump` e `pg_restore`. Para as versões disponíveis no [manifesto](crates/app/src/pg_tools.json), o DBear pode baixar e verificar os utilitários automaticamente no Windows x64. Sem acesso à rede, aponte para uma pasta `bin` compatível. O Data Pump do Oracle roda no servidor.

Em **Preferências → Fontes**, escolha a interface, a grade ou o editor de scripts para ajustar a família, o tamanho base (10 a 24 px) e o peso. A prévia mostra as escolhas antes de salvar. **Restaurar padrão** recupera os valores da área selecionada. O tamanho padrão é 14 px nas três áreas. O editor usa JetBrains Mono Light (peso 300) sem ligaduras.

A compilação gera os ícones do Windows e as imagens da interface a partir de [`assets/Logo.png`](assets/Logo.png). A logo e os ícones Lucide ficam incorporados ao executável. Ao redistribuir o aplicativo, inclua os [avisos de terceiros](THIRD_PARTY_NOTICES.md).

### Compilar no Linux ou macOS

Use Rust estável, um compilador C/C++ e CMake. No Ubuntu, instale também `build-essential`, `perl`, `ca-certificates`, `pkg-config`, `libxkbcommon-dev`, `libwayland-dev`, `libx11-dev` e `libxcb-shm0-dev`. No macOS, use as ferramentas de linha de comando do Xcode. O projeto define `MACOSX_DEPLOYMENT_TARGET=12.0` para Intel e Apple Silicon. Execute `cargo run --locked` na raiz do repositório. Para testar uma compilação otimizada, use `cargo run --release --locked`.

O [workflow de validação Unix](.github/workflows/verify-unix.yml) pode ser iniciado manualmente em **Actions**. Ele abre os pacotes nativos, testa o cofre e executa a integração MySQL no Ubuntu e nas duas arquiteturas do macOS. No Ubuntu, também testa o SQL Server e um domínio Kerberos descartável. A execução de verificação não publica uma versão.

## Publicar uma versão para Windows, Linux e macOS

[Configure as chaves do projeto e a aprovação do ambiente](docs/distribuicao-windows.md#configuração-do-repositório) antes do primeiro envio. Crie uma tag nova no commit revisado que contém o [workflow de release](.github/workflows/release-windows.yml) e o código da versão. Os comandos abaixo usam `v0.2.2` como exemplo. Escolha uma versão inédita.

```powershell
git tag v0.2.2
git push origin v0.2.2
```

Use uma versão crescente no formato `vX.Y.Z` ou `X.Y.Z`, com cada número entre 0 e 65535. A tag define a versão do executável, sem precisar editar o `Cargo.toml`. Use uma única tag por versão.

O GitHub Actions compila os quatro pacotes a partir do commit da tag, executa a suíte de testes e abre os pacotes Unix para verificar o primeiro quadro da IDE. Após os testes e a aprovação do ambiente `windows-signing`, o workflow assina o executável Windows com a chave Ed25519 do projeto e publica os quatro arquivos juntos no [GitHub Releases](https://github.com/Atentor/DBear/releases). Uma tag estável também alimenta o atualizador do Windows.

Para homologar antes da distribuição automática, envie uma tag com sufixo, como `v0.2.2-rc.1`. O workflow publica uma pré-release que o atualizador ignora. Para [gerar um executável manual de uma tag existente](docs/distribuicao-windows.md#gerar-o-executável-manual-de-uma-tag-existente), execute **Run workflow** em `main`. As tags `postgresql-tools-*` são reservadas aos utilitários de backup e não disparam o workflow.

## Continuar de onde parou

O DBear verifica a cada cinco segundos se a área de trabalho mudou e salva novamente ao sair, se necessário. Ao reabrir, você volta à aba ativa ou à tela de **Início** se nenhuma aba estava ativa. As abas abertas mantêm a mesma ordem. A janela recupera o tamanho e o estado maximizado. O Explorador lembra o perfil selecionado, o filtro, as pastas expandidas e a largura. O painel de resultados mantém a altura e o estado recolhido de cada aba.

- **Consultas SQL** recuperam o texto, o cursor, a seleção e o caminho do arquivo. Um rascunho continua marcado como alterado. Para gravá-lo no arquivo, pressione **Ctrl + S**. Se o arquivo mudou ou ficou indisponível, use **Ctrl + Shift + S** para guardar uma cópia. Uma aba com apenas o rascunho da consulta fecha diretamente, e o texto sai da área de trabalho.
- **Objetos e Sessões** voltam desconectados. Use **Reconectar** ou **F5** para consultar o servidor. As abas de objetos conferem a identidade no catálogo e recuperam a seção selecionada. Depois de **Exibir todos**, a aba **Dados** volta a carregar em lotes. O gerenciador de sessões lembra a ordenação e o filtro de conexões ociosas.
- **Perfis** precisam estar salvos e manter o mesmo destino. Se faltar o perfil ou o destino mudar, os scripts voltam sem conexão. As abas de objetos e de monitoramento vinculadas a esse perfil ficam de fora.

O DBear pede confirmação de descarte ao fechar abas com edições locais na grade, no designer ou no script de uma definição vinculada ao banco. **Fechar todas** preserva as abas fixadas.

O DBear não repete comandos ao iniciar. Resultados, histórico, transações, operações em andamento e edições pendentes da grade ou do designer ficam fora da restauração. Salve essas edições antes de sair. Para arquivos SQL, a IDE grava uma cópia temporária na mesma pasta, verifica se houve edição externa e só então substitui o original. **Salvar como** permite escolher outro destino.

No Windows, o arquivo `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\config\workspace.dat` é protegido com a DPAPI da conta do usuário. Ele inclui o texto dos scripts abertos, inclusive valores sensíveis digitados no SQL. As senhas de conexão continuam no Gerenciador de Credenciais quando você marca **Salvar senha**.

Se abrir mais de uma instância, cada uma reserva um arquivo separado, como `workspace.1.dat`. Na próxima abertura da instância principal, o DBear reúne as abas das janelas encerradas, inclusive após falhas. Alterações posteriores ao último salvamento podem se perder. Para começar com uma área vazia, feche todas as instâncias e mova os arquivos `workspace*.dat` para outra pasta. Os perfis e o tema permanecem em `settings.json`.

### Produção e transações

Marque **Produção** no formulário de conexão para destacar o perfil no Explorador e na barra inferior. A opção pede confirmação do destino e do SQL do editor antes de cada envio, inclusive consultas. Os perfis antigos continuam com a opção desmarcada. Defina as permissões no próprio banco de dados.

**Autocommit vem ligado por padrão**, inclusive em perfis antigos sem essa preferência. Você pode alterá-lo no formulário de conexão ou na barra inferior. A opção vale para as abas que usam a sessão SQL do perfil. O depurador usa sessões independentes. Se o perfil estiver salvo, o DBear lembra a escolha na próxima abertura.

Para revisar alterações antes de gravá-las, desmarque **Autocommit**. Execute o SQL ou salve as edições da grade. Na barra superior, use **Commit** para confirmar ou **Rollback** para reverter a transação inteira. Os botões disponíveis ficam destacados enquanto a transação estiver aberta ou abortada. Confira a conexão e as abas indicadas antes de prosseguir. Edições da grade ainda não enviadas ficam fora da transação. Depois de reverter, recarregue os dados e atualize o catálogo. O modo manual continua ativo até você ligar o autocommit novamente.

O DBear bloqueia a troca de modo durante uma operação ou enquanto houver uma transação aberta, abortada ou de estado incerto. A barra inferior mostra o último estado consultado no servidor. Se necessário, clique em **Verificar**. No PostgreSQL, uma transação abortada permite reverter ou recuperar um ponto de salvamento pelo editor. A transação que você iniciou pertence à conexão e continua aberta ao fechar uma aba. Ao fechar a janela, escolha **Confirmar (COMMIT)**, **Reverter** ou **Voltar** para cada transação aberta. Cancelar a saída não desfaz uma decisão já enviada.

No PostgreSQL, o modo manual abre a transação no primeiro comando do editor, inclusive `SELECT`, ou ao aplicar uma alteração na grade ou no designer. Para comandos como `VACUUM` e `CREATE DATABASE`, finalize a transação e ligue o autocommit. O DBear respeita os comandos explícitos de controle em scripts. Se houver mais alterações **no mesmo script** depois de `COMMIT` ou `ROLLBACK`, use outro `BEGIN` para mantê-las pendentes.

## Conectar ao SQL Server

1. Em **Nova conexão → SQL Server** (BETA), informe o host, a porta TCP da instância (padrão `1433`) e o banco. Para descobrir os bancos disponíveis, marque **Exibir todos os bancos de dados** e clique em **Listar bancos**.
2. Use **Login SQL**, **Windows** no Windows, **Kerberos** no Linux e macOS ou um token do **Microsoft Entra**. Para localizar uma instância nomeada, informe `servidor\instância` no host. Confira a política de TLS. Se usar um arquivo PEM, selecione o certificado do próprio servidor.
3. Clique em **Testar** e em **Conectar**. Execute `SELECT @@VERSION, DB_NAME(), SUSER_SNAME(), SCHEMA_NAME();`.

O driver [mssql-rs da Microsoft](https://github.com/microsoft/mssql-rs) está incluído. Consulte o [guia do SQL Server](docs/sql-server.md) para lotes `GO`, grade, transações, Central DBA, backups e testes.

## Conectar ao MySQL

1. Em **Nova conexão → MySQL**, informe o host, a porta (padrão `3306`), o banco, o usuário e a senha. O banco selecionado é o schema do workspace. Para escolher entre os bancos visíveis, use **Exibir todos os bancos de dados → Listar bancos**.
2. Mantenha **Verificar certificado e host**. Para uma CA privada, selecione o PEM. Em **Certificado de cliente (mTLS)**, informe o certificado e a chave PEM sem senha quando a conta exigir.
3. Clique em **Testar** e **Conectar**. Execute `SELECT VERSION(), DATABASE(), CURRENT_USER()`. O driver está no DBear. Somente o assistente de backup requer os clientes oficiais `mysqldump` e `mysql`, disponíveis para [download pelo DBear](docs/mysql.md) no Windows x64, Linux x86-64 e macOS 14 ou posterior (Intel e Apple Silicon).

O [guia do MySQL](docs/mysql.md) mostra como executar scripts com `DELIMITER`, usar parâmetros, editar tabelas InnoDB, inspecionar locks e planos, comparar ambientes e restaurar um backup. Resolva as transações pendentes antes do DDL. O MySQL pode confirmar o trabalho anterior mesmo com o autocommit desligado.

## Conectar ao Oracle

1. Em **Nova conexão**, selecione **Oracle** ao lado de **Conexão**. Para servidores modernos, mantenha o driver **Nativo**. Para Oracle 10g, 11g ou um serviço 19c com autenticação legada por TCP, consulte o [guia do driver Legado (OCI)](docs/oracle-legado.md). Preencha o host e a porta do listener e escolha **Service Name** ou **SID**. Para um Oracle Free local, um exemplo de serviço é `FREEPDB1`. Informe apenas o nome do serviço ou o SID da instância, sem URL ou descritor TNS.
2. Informe usuário e senha. Para TCPS com o driver nativo, use o DNS do certificado e a porta TCPS definida pelo administrador. **Verificar certificado e host** começa selecionado. Uma CA privada pode ser fornecida em PEM, sem chave privada. A porta sugerida, 1521, é comum para TCP. Se o listener só oferecer TCP, **Desativado** permite acesso sem TLS em uma rede confiável. O DBear nunca muda de protocolo automaticamente.
3. Use **Testar** e depois **Conectar**. O perfil antigo sem identificador de banco continua PostgreSQL. No Windows, **Salvar senha** vincula a credencial ao provedor, servidor, porta, serviço, usuário e política de TLS.
4. Expanda a conexão no Explorador até **Esquemas**. O catálogo prioriza o esquema atual e lista objetos de aplicação acessíveis. Abra uma tabela para examinar propriedades, registros, chaves e diagrama. A aba **DDL** consulta o servidor sob demanda. **F5** recarrega o catálogo após alterações externas.

O driver nativo negocia os verificadores de senha 11G e 12C automaticamente. Uma conta antiga pode exigir 10G (`0x939`) mesmo em servidores modernos. A [compatibilidade experimental com 10G](docs/oracle-autenticacao.md) requer autorização no perfil e TCPS com verificação de certificado e host. Falta validar um login real com esse método.

![SQL e PL/SQL em uma conexão local com dados de exemplo](docs/oracle.png)

### Executar SQL e PL/SQL

**Ctrl + Enter** executa a seleção ou o comando no cursor. **Ctrl + Shift + Enter** executa o script. Termine instruções SQL com `;` e separe unidades PL/SQL de outros comandos com uma barra sozinha na linha. Confira a saída de `DBMS_OUTPUT` em **Mensagens**.

```sql
BEGIN
    DBMS_OUTPUT.PUT_LINE('Consulta de tabelas do meu esquema');
END;
/

SELECT table_name, num_rows
FROM user_tables
ORDER BY table_name;
```

O editor não é um cliente SQL*Plus. Remova diretivas como `SET SERVEROUTPUT`, `SPOOL` e `@` antes de executar. A barra não repete o comando anterior. O script para no primeiro erro. Comandos anteriores podem ter sido aplicados.

Com **Autocommit** ligado, o editor Oracle confirma DML e PL/SQL após concluir a execução inteira com sucesso. Se já havia uma transação aberta ou o script contém comandos explícitos de controle, a decisão continua com você. Se um script falhar, confira a transação antes de executá-lo novamente.

**O DDL Oracle pode confirmar alterações anteriores mesmo com o autocommit desligado**, inclusive se a execução do DDL falhar. O editor mostra um aviso quando identifica DDL Oracle e o designer recusa aplicar DDL com uma transação aberta. Confira o SQL gerado antes de salvar cada alteração. [Semântica de COMMIT no Oracle](https://docs.oracle.com/en/database/oracle/oracle-database/19/sqlrf/COMMIT.html).

### Editar dados e objetos no Oracle

- Clique em **Objetos inválidos do Oracle**, ao lado do gerenciador de sessões na barra superior. Ao clicar em **Recompilar todos**, a lista acompanha o objeto em processamento e mostra, em cada linha, se ele ficou válido ou se houve erro. A recompilação usa uma sessão separada.
- Os resultados ficam na aba para conferência, inclusive quando você abre o código de um objeto e volta à lista. Clique em **Atualizar** ou pressione **F5** para consultar o Oracle novamente e exibir apenas os objetos que continuam inválidos.
- Dê um duplo clique no objeto inválido ou na mensagem em **Resultado da recompilação** para abrir a aba de edição daquele objeto. O editor posiciona o cursor na linha e na coluna informadas pelo Oracle e sublinha em vermelho o trecho apontado. Use as setas junto à mensagem para navegar entre erros. **Abrir script**, na tela de propriedades ou no menu do Explorador, também abre o editor para rotinas válidas.
- Depois de corrigir a procedure ou função, clique em **Recompilar** ou pressione **Ctrl+Enter**. O DBear envia a definição inteira, mesmo com um trecho selecionado. A aba mostra o resultado e os novos erros. Ao voltar à lista, os objetos corrigidos aparecem como **Válido** até você clicar em **Atualizar**.
- A grade permite editar uma projeção direta de tabela com chave primária completa ou uma coluna única obrigatória. Consultas com junções, agregações e expressões podem ser abertas para leitura. Para testar, abra **Dados** de uma tabela com chave. Altere uma célula, pressione **Ctrl + S** e confira o lote. O DBear relê a linha sob bloqueio e rejeita conflitos. Só confirma o lote automaticamente quando **Autocommit** está ligado e não havia transação aberta.
- A consulta individual do editor busca até 100 linhas por lote. O provedor Oracle e a grade têm limites independentes, ambos de 64 MiB por consulta na configuração padrão. Um cursor ocioso expira em dois minutos. Um script com vários comandos guarda até 100 conjuntos de resultados, 1.000 linhas por consulta e 16 MiB no total. Um LOB de mais de 8 MiB na representação exibida exige uma projeção menor. Use `DBMS_LOB.SUBSTR` para ler um trecho.
- O menu do objeto oferece as ações aplicáveis. Há formulários para tabelas, colunas, chaves, índices, sequências, views, funções, procedures, packages, tipos, sinônimos e triggers. O designer preserva maiúsculas e minúsculas dos nomes entre aspas. Para trabalhar com nomes sem aspas em SQL Oracle, prefira criá-los em maiúsculas.
- O monitor usa uma conexão separada e consulta `V$SESSION` e `V$SQL` da instância. O plano usa o cursor existente por `DBMS_XPLAN.DISPLAY_CURSOR`. Essas consultas dependem dos privilégios da conta. Consultas comuns e o catálogo podem ser usados sem permissão para monitorar o servidor. No modo nativo, cancelar uma execução já iniciada pode exigir `ALTER SYSTEM` e uma conexão auxiliar na mesma instância. Sem esse acesso, o cancelamento pode aguardar o fim do comando ou do lote atual.

### Exportar e importar com Oracle Data Pump

No menu do serviço, escolha **Exportar schema com Data Pump** ou **Importar schema com Data Pump**. Informe um objeto `DIRECTORY` autorizado para leitura e gravação, como `DATA_PUMP_DIR`, e o arquivo `.dmp`. O DBear abre uma sessão exclusiva. Em **Revisar**, confira o login, o serviço, o contêiner e o **schema do workspace**. Um DBA pode ter selecionado o schema de outro usuário.

Deixe a lista de tabelas vazia para usar o schema inteiro ou informe até 24 nomes exatos, um por linha. Na importação, **Remapear schema ou tablespace** aceita o proprietário de origem do arquivo e um par de tablespaces. O proprietário de destino continua sendo o schema do workspace. Esses filtros aceitam nomes Oracle simples sem aspas. Confirme que a conta tem as permissões necessárias e que as referências internas dos objetos correspondem ao ambiente de destino.

O arquivo e o log ficam no servidor Oracle. A exportação preserva arquivos existentes. A importação ignora tabelas existentes e pode executar código. Use somente arquivos confiáveis e prefira um schema vazio. O relatório compara os objetos visíveis antes e depois da importação. Uma seleção sem novos objetos visíveis, com ausências ou com objetos novos inválidos exige conferência. Para detalhes completos, consulte o log do job. Em caso de interrupção, abra **Operações do Data Pump** e use **Acompanhar um trabalho DBear após reconectar** com o identificador `DBEAR_…` de um trabalho ativo do mesmo login. Sair desse monitor mantém o trabalho no servidor. [Referência do DBMS_DATAPUMP](https://docs.oracle.com/en/database/oracle/oracle-database/26/arpls/DBMS_DATAPUMP.html).

O DBear usa a [revisão local `26.0.0-beta.7+dbear.1`](vendor/oracledb/DBEAR.md) do [driver Oracle para Rust](https://github.com/oracle/rust-oracledb). Antes de distribuir, valide a versão de servidor, o serviço, os certificados, os privilégios e o volume de dados usados na sua instalação. A configuração de conexão exposta pelo DBear usa usuário, senha e Service Name ou SID. No modo nativo com TCPS verificado, use **Pasta Oracle Wallet** para indicar uma pasta confiável com `ewallet.pem`. Ela substitui o campo de CA. O ensaio local usou confiança no certificado do servidor. A apresentação de certificado cliente com chave PKCS#8 sem senha exige validação no seu ambiente. O formulário também importa aliases TNS simples de um endereço. Autenticação integrada e carteiras com senha continuam fora deste fluxo.

## Conectar ao PostgreSQL

1. Obtenha o host, a porta, o banco, o usuário, a senha e o modo TLS com o administrador do PostgreSQL ou no painel do RestGo. O acesso direto precisa estar habilitado para a rede do cliente.
2. Em **Nova conexão**, informe o DNS ou IP e a porta do PostgreSQL. Use o nome real do banco provisionado. A porta HTTP, o slug da API e a credencial Master não servem para essa conexão.
3. Escolha o modo TLS conforme a política do servidor. A opção padrão é **Verificar certificado e host**.
4. **Testar** abre uma conexão temporária sem alterar o perfil ou a senha. **Conectar** inicia a sessão SQL. O Explorador carrega os metadados conforme você navega, com até uma conexão auxiliar por perfil ativo. Se o servidor limitar sessões adicionais, use **F5** para atualizar pela sessão do editor após o aviso. **Salvar perfil** guarda os parâmetros da conexão. No Windows, marque também **Salvar senha** se quiser reutilizá-la nas próximas conexões.
5. No Explorador, siga **Bancos de dados → banco do perfil → Esquemas → esquema → Tabelas**. Clique uma vez para expandir a estrutura ou duas vezes para abrir a tabela em uma aba. O tamanho inclui índices e armazenamento auxiliar.
6. Busque objetos e colunas pelo nome. Em **Administrar**, abra as sessões do servidor ou os bloqueios do banco. O botão de atualização do Explorador recarrega o catálogo do perfil.

Para navegar por vários bancos, marque **Exibir todos os bancos de dados** em **Acesso ao banco**. Preencha o usuário e a senha e clique em **Listar bancos** para escolher o banco inicial, ou clique em **Conectar** para ver a lista no Explorador. Com a opção marcada, o campo de banco vazio usa `postgres` para o primeiro acesso. Se o usuário só puder entrar em outro banco, informe esse nome.

O Explorador lista os bancos que aceitam conexões e para os quais o usuário tem a permissão `CONNECT`, excluindo os bancos modelo. Clique em **Abrir** ao lado do banco desejado. O DBear reutiliza um perfil compatível ou abre o formulário com o novo destino preenchido. Nesse caso, informe a senha e marque **Salvar perfil** se quiser guardá-lo. As abas já abertas continuam vinculadas ao banco de origem.

### Abas de objetos

Clique duas vezes ou pressione **Enter** no objeto selecionado. A aba fica ao lado dos scripts SQL. Reabrir o mesmo objeto recupera a aba e a seção selecionada. Objetos de perfis ou esquemas diferentes têm abas independentes, mesmo quando o nome é igual. Passe o mouse sobre uma aba para conferir o caminho completo.

![Propriedades de uma tabela do banco de demonstração](docs/objeto.png)

- **Propriedades** mostra a estrutura da tabela. Escolha uma seção para ver colunas, restrições, chaves estrangeiras, índices, dependências, referências, partições, triggers, regras, políticas, estatísticas, permissões ou DDL. Clique em um valor do resumo para copiá-lo.
- **Dados** abre 200 linhas e acrescenta o próximo lote ao rolar até o fim da [grade](#editar-dados-na-grade). As setas permitem trocar de página. **Exibir todos** consulta a tabela ou view desde o início, sem o limite da página. A consulta ordena tabelas pela chave primária quando disponível. Sem uma ordem definida ou se os dados mudarem entre consultas, uma linha pode mudar de página.
- **[Diagrama](docs/diagrama.png)** exibe as chaves estrangeiras diretas, tanto de entrada como de saída. Use a roda do mouse para ampliar, arraste para mover e clique duas vezes no título de outra tabela para abri-la em uma aba.

As seções variam conforme o objeto. Por exemplo, um esquema lista tabelas, views, índices, sequências e rotinas. Uma função mostra parâmetros, definição e dependências. Uma coluna oferece valores, restrições e valores distintos.

O menu **…** da aba oferece as ações do objeto. **F5** atualiza a seção visível. O ícone de terminal abre a consulta usada pela seção em um editor SQL, sem executá-la.

### DDL de um objeto

Na tela **Propriedades**, clique em **Abrir script** na barra superior do objeto, inclusive quando **Geral** estiver selecionado. Você também pode clicar com o botão direito no objeto no Explorador e escolher **Abrir script**. No PostgreSQL, views, funções e procedures abrem na seção editável **Script** da aba do objeto, vinculada à conexão. Para funções com o mesmo nome, o DBear usa a assinatura selecionada. No Oracle, procedures, funções e packages abrem no editor com **Recompilar**. Abrir o script apenas carrega o texto. Para consultar ou copiar a definição, use **Propriedades → DDL**.

No PostgreSQL, **Aplicar** bloqueia o objeto e confere se a definição mudou desde que você abriu o script. Se houver conflito, salve uma cópia do rascunho com **Ctrl + Shift + S**, clique em **Reverter rascunho** e use **F5** para carregar a definição atual. O bloqueio de rotinas usa renomeações dentro da mesma transação, que podem aparecer na auditoria do PostgreSQL. A rotina mantém o nome e o identificador originais ao concluir a operação.

- Em tabelas, o script inclui colunas, valores padrão, identidade, colunas geradas, sequências próprias, restrições, chaves estrangeiras, índices, partições, triggers, regras, políticas de RLS, estatísticas estendidas, proprietário, comentários e permissões de tabela e coluna. Um índice criado por uma restrição aparece com a própria restrição.
- Em views e views materializadas, o script preserva a consulta, as opções e os objetos associados. Uma view materializada criada com `WITH DATA` consulta os dados disponíveis no destino.
- Também há definições individuais para índices, sequências, tipos, domínios, funções, procedures, agregados e componentes das tabelas. Para objetos herdados, confira a tabela de origem indicada no SQL.
- A DDL de banco ou de esquema cria o próprio objeto. Para transferir a estrutura de um banco PostgreSQL, use **Gerar backup → Escopo administrativo → Banco inteiro → Só estrutura**.

Antes de executar, confira a conexão e os objetos externos que o script referencia, como esquemas, papéis, tipos, tabelas de destino de chaves estrangeiras, funções de trigger e servidores estrangeiros. A DDL não copia registros nem o valor corrente de sequências. Para `CREATE DATABASE` e `CREATE TABLESPACE`, execute a criação separadamente, fora de uma transação, antes dos comandos seguintes.

Senhas de papéis e dados de autenticação de servidores estrangeiros são configurados separadamente. A definição indica quando omite opções de conexão ou parâmetros potencialmente privados. Assinaturas de replicação exigem a conexão do publicador e não têm geração de DDL. Revise corpos de funções e comentários antes de compartilhar scripts.

### Menu do Explorador

Clique com o botão direito no objeto. As ações são vinculadas ao perfil desse objeto, mesmo quando outra aba SQL está ativa.

| Seleção | Ações principais |
| --- | --- |
| Banco | Editor SQL, criar objetos, propriedades, tamanhos, sessões, bloqueios, parâmetros, vacuum, reindexação, backup e restauração |
| Esquema e pastas | Listar objetos, buscar e criar objetos pela aba correspondente |
| Tabela | Prévia de 200 linhas, contagem, colunas, scripts de leitura e escrita, análise e reindexação |
| Coluna | Prévia de valores, valores distintos, contagem de nulos, edição, criação de índice e ajuste de obrigatoriedade quando aplicável |
| View, índice, função e procedure | Propriedades e definição SQL. Views materializadas permitem atualizar os dados. Funções e procedures PL/pgSQL oferecem **Depurar…** |
| Sequência, tipo e agregado | Consultar valor, atributos ou definição conforme o objeto |
| Restrições, triggers, políticas e regras | Propriedades e comandos de alteração vinculados à tabela |

**Propriedades** e **Visualizar 200 linhas** abrem a seção correspondente na aba do objeto. Consultas avulsas, como **Contar linhas**, abrem uma aba SQL com o resultado. **Criar** usa uma aba de propriedades. A manutenção mostra o destino e o comando para confirmação dentro da aba. **Gerar SQL** continua disponível para escrever scripts. Os modelos de UPDATE e DELETE começam com `WHERE FALSE`. Substitua essa condição pelo filtro desejado.

**Renomear** e **Excluir** exibem o destino e o SQL na própria aba. Confira o destino e clique em **Excluir** para confirmar. Ctrl + S não confirma exclusões. **Abrir SQL** permite revisar ou editar o comando sem executá-lo. A árvore é atualizada após o sucesso das alterações geradas pelo menu. As permissões do PostgreSQL continuam valendo. Para renomear ou excluir o banco em uso, a IDE gera o SQL. Selecione outro banco do mesmo servidor na aba, desconecte o banco de destino e só então execute.

Antes de excluir, renomear, esvaziar ou salvar propriedades de uma tabela PostgreSQL, o designer bloqueia a tabela e confere sua identidade no servidor. Ao alterar uma coluna existente da tabela, ele também compara seu nome e número físico. Se outra sessão substituiu a tabela ou a coluna, atualize o Explorador e reabra a edição. Essa conferência não se aplica ao SQL executado manualmente no editor.

### Gerenciador de sessões

Abra **Administrar → Sessões** no Explorador. A grade lista os processos que o PostgreSQL expõe ao perfil, inclusive os de outros bancos do servidor. Clique em uma linha para ver o SQL, os dados do cliente, os horários e o evento de espera. Use **F5** para atualizar e **Mostrar ociosas** para incluir ou ocultar conexões em `idle`. As transações ociosas continuam visíveis.

No menu da linha, você pode copiar os dados, abrir o SQL no editor, cancelar a consulta em andamento ou encerrar a conexão. Confira o PID antes de confirmar uma ação. O PostgreSQL aplica as permissões do usuário e pode ocultar o SQL de outras sessões. Em **Plano de execução**, você pode solicitar um plano estimado para um SELECT compatível do mesmo usuário e banco. O cálculo usa os parâmetros da conexão de monitoramento.

### Reindexar, gerar e restaurar backups

Clique com o botão direito no **banco** no Explorador e abra **Ferramentas**.

**Reindexar**, **Analisar**, **Vacuum** e **Vacuum e análise** usam `VERBOSE` no banco e nos objetos compatíveis. **Vacuum** executa a limpeza sem chamar `ANALYZE`. **Analisar** atualiza as estatísticas sem executar vacuum. Ao concluir, a aba do objeto exibe as mensagens do PostgreSQL em um painel redimensionável com opção de copiar. No editor SQL, consulte **Mensagens**. O limite é de 1 MiB por execução.

- **Reindexar** abre a aba do banco com `REINDEX DATABASE`. Confira o comando e clique em **Executar** fora de uma transação. A reconstrução pode bloquear gravações. Para limitar a operação a uma tabela ou índice, use o menu desse objeto.
- **Gerar backup…** usa [pg_dump](https://www.postgresql.org/docs/18/app-pgdump.html). Escolha o **escopo** e depois o **conteúdo**. O padrão é somente o schema do workspace. **Estrutura e dados**, **Só estrutura** e **Só dados** aplicam-se ao escopo escolhido. O arquivo temporário só substitui o anterior após a conclusão e a leitura do inventário pelo `pg_restore`.
- **Restaurar backup…** usa [pg_restore](https://www.postgresql.org/docs/18/app-pgrestore.html). Selecione um arquivo confiável em formato personalizado (`.backup` ou `.dump`). **Revisar restauração** lê o inventário filtrado, identifica objetos já presentes no destino e recusa seleção vazia. A prévia opcional mostra até 256 KiB do SQL de estrutura produzido localmente. Um backup pode executar código no servidor. A prévia e o inventário não certificam a origem.

**Escopo administrativo** permite operar no banco inteiro, em vários schemas ou em tabelas do schema do workspace. Informe os nomes exatos sem aspas delimitadoras, um por linha. A revisão informa as versões dos utilitários e do servidor e mostra dependências externas visíveis de chaves estrangeiras e views no catálogo consultado. O filtro de tabelas do `pg_restore` pode omitir índices, constraints e dependências. Uma cópia lógica de banco não inclui definições globais de papéis e tablespaces, WAL ou arquivos físicos.

Para ensaiar uma recuperação, crie um banco de teste vazio e conecte um perfil a ele. Para restaurar somente um schema, prepare no destino o namespace com o mesmo nome. Para recuperar todos os schemas, selecione **Banco inteiro** também na restauração. Por padrão, a operação usa o usuário conectado como proprietário dos objetos novos e ignora as permissões do arquivo. Marque **Restaurar proprietários e permissões** se os papéis já existirem no destino e seu usuário tiver os privilégios necessários.

Após o processo, confira o relatório. A IDE busca tabelas, views, sequências, índices e constraints por nome, confere a validade de índices e constraints, compara proprietários quando solicitado e testa presença de dados em até dez tabelas com entradas de dados. A comparação usa os nomes do inventário textual e pode ser inconclusiva com identificadores ambíguos. Revise separadamente as permissões efetivas, as contagens, os valores críticos e o tempo de recuperação do ensaio.

**Excluir antes de recriar os objetos do backup** começa desmarcado. Ativar essa opção pode apagar dados atuais dos objetos recriados. Para uma cópia só de dados, prepare as tabelas antes e considere que os registros serão acrescentados. O DBear usa uma única transação e interrompe a restauração no primeiro erro. Após o sucesso, atualiza o catálogo. Use **F5** nas abas abertas para recarregar os dados. Se cancelar a restauração ou perder a conexão, confira o banco antes de repetir.

#### Configurar os utilitários

No Windows x64, você pode copiar apenas `DBear.exe`. Ao abrir o assistente de backup, o DBear verifica a pasta escolhida anteriormente, `pgsql\bin` ao lado do executável, as instalações padrão do Windows e o `PATH`. Se faltar o utilitário solicitado, o DBear prepara automaticamente `pg_dump`, `pg_restore` e suas DLLs para a versão principal do servidor, do PostgreSQL 15 ao 19. Para gerar e conferir uma cópia, mantenha os dois utilitários na mesma pasta.

O download usa o Windows PowerShell em segundo plano e mostra o progresso na janela. O DBear tenta o GitHub Releases do projeto. Se o pacote estiver indisponível, baixa apenas os trechos necessários do [arquivo oficial da EDB](https://www.enterprisedb.com/download-postgresql-binaries). No PostgreSQL 18 são cerca de 4,6 MB de transferência. O DBear confere os hashes SHA-256 incorporados ao aplicativo e as assinaturas digitais da EnterpriseDB antes de executar os utilitários.

Os arquivos ficam em `%LOCALAPPDATA%\DBear\tools\postgresql\<versão>\bin`, sem alterar o `PATH`. A pasta validada pode ser reutilizada sem internet. Fechar a janela cancela o download. Se a rede bloquear o acesso, o PowerShell estiver indisponível ou a versão não tiver pacote automático, clique em **Escolher** e indique uma pasta confiável, como `C:\Program Files\PostgreSQL\18\bin`. O DBear lembra a escolha após uma operação bem-sucedida.

<details>
<summary>Preparar e testar o pacote opcional do GitHub Releases</summary>

Com os utilitários instalados pelo DBear, execute `./scripts/package-pg-tools.ps1 -Major 18` no PowerShell. Para usar outra pasta de origem, acrescente `-Bin 'C:\caminho\bin'`. O script confere os arquivos descritos no [manifesto](crates/app/src/pg_tools.json) e gera `target\postgresql-tools-18.7-4\pgsql-windows-x64.zip`. A pasta indica o nome exato da tag que o aplicativo procura em `Atentor/RestGO_DBAdmin`. O script não publica arquivos. Antes de redistribuir, confira as licenças dos binários e inclua os avisos aplicáveis.

Para validar o download em pastas temporárias, execute `cargo test --locked -p dbear --bin DBear pg_tools -- --include-ignored`. O teste usa a rede, confere a reutilização das cinco versões e verifica a recuperação de uma DLL alterada.

</details>

Conecte o perfil antes de gerar ou restaurar um backup. O DBear usa a senha salva no Windows ou, se você conectou sem salvá-la, a senha do login atual, mantida em memória até a desconexão voluntária ou o fechamento do aplicativo. Cada utilitário abre outra conexão com o usuário, banco e modo TLS do perfil. Finalize as transações pendentes antes de iniciar. O DBear usa um [arquivo de senha temporário](https://www.postgresql.org/docs/18/libpq-pgpass.html) no diretório local do usuário e o remove ao terminar. A senha fica fora da linha de comando e das configurações.

### Criar e editar objetos

No Explorador, clique com o botão direito em **Tabelas → Criar → Tabela**. Na aba **Propriedades**, confira o perfil e o esquema, informe o nome, ajuste as colunas iniciais e use as seções à esquerda. **Salvar** ou **Ctrl + S** envia as alterações ao PostgreSQL. Depois da gravação, a mesma aba mostra a tabela criada e o Explorador é atualizado.

O ponto na aba indica uma edição pendente. Você pode mudar de aba sem perder o rascunho. **Reverter** descarta a edição atual ou fecha o rascunho de um objeto novo. **Prévia SQL** mostra o comando gerado. **Abrir SQL** copia o script para outra aba sem executá-lo. Ao executar essa cópia, descarte o rascunho original para evitar aplicar a operação duas vezes.

![Editor visual de tabela](docs/criar-tabela.png)

- **Colunas** permite adicionar, duplicar, reordenar e remover colunas. Marque **PK** para a chave primária, **NN** para exigir um valor e **UQ** para unicidade. Marque várias colunas como PK para uma chave composta. Selecione o número da coluna para configurar tamanho, precisão, array, padrão, identidade e comentário.
- **Restrições**, **Chaves estrangeiras**, **Índices**, **Triggers**, **Regras** e **Políticas** podem ser incluídos no rascunho da tabela. Selecione a seção, crie o item e configure suas propriedades. A criação é enviada em conjunto.
- **Tabelas existentes** permitem criar, editar, renomear ou excluir um item por vez em **Propriedades**. Use o botão de criação da seção ou selecione uma linha e clique no lápis ou na lixeira. Também é possível dar [duplo clique no nome da coluna](docs/editar-coluna.png) para editar. Em janelas largas o editor aparece ao lado da lista, com largura ajustável. Em janelas menores ele ocupa a área da aba.
- **Editar propriedades** oferece opções conforme o objeto, como validação de restrições, adiamento de chaves estrangeiras, execução de triggers, predicados de políticas, tablespace de índices e parâmetros de sequências. Para trocar as colunas ou as ações de uma chave estrangeira existente, recrie a chave.
- **[Chave estrangeira](docs/criar-fk.png)** permite escolher o esquema e a tabela de destino. Confira os pares de colunas sugeridos, a ordem e as ações ao atualizar e excluir. A opção CASCADE pode alterar ou excluir registros relacionados.
- **Trigger** permite selecionar uma função compatível, eventos, momento e execução por linha ou comando. **Atualizar data e hora** cria a função e o trigger para registrar o horário em uma coluna de data. O menu do trigger permite ativar e desativar.
- **Editar tabela** altera nome, comentário, proprietário, tablespace e segurança em nível de linha. Confira o destino e as políticas antes de aplicar. O PostgreSQL valida privilégios e compatibilidade.
- **Banco de dados** permite escolher proprietário, modelo, codificação, tablespace e limite de conexões. Crie o banco fora de transação e abra uma conexão para o novo banco quando precisar acessá-lo.
- Também há abas para esquemas, views, views materializadas, tabelas estrangeiras, funções, procedures, sequências, tipos enumerados, agregados, extensões, papéis, publicações, assinaturas, triggers de evento, políticas e regras. Views podem ser montadas selecionando as colunas de uma origem. Lógica personalizada de rotinas, expressões avançadas e consultas livres usam SQL. Papéis são criados sem senha. Assinaturas usam um serviço configurado no servidor e começam desconectadas.

Cada aba usa a sessão do perfil de origem. Se já existir uma transação aberta, os comandos permitidos nela dependem do seu `COMMIT` ou `ROLLBACK`. Depois de reverter, atualize o catálogo. Erros de validação e do servidor preservam o rascunho na aba. Em caso de perda da conexão durante a aplicação, verifique o resultado antes de repetir.

### Tipos e valores de colunas

Abra o [seletor de tipo](docs/tipos.png), digite o nome ou um apelido e pressione **Enter** para escolher o primeiro resultado. Por exemplo, `int8` encontra `bigint`, `decimal` encontra `numeric` e `bool` encontra `boolean`. A lista inclui os tipos acessíveis na conexão, como intervalos, tipos de rede, domínios, enumerações, tipos compostos e tipos de extensões instaladas. Use **F5** para atualizar o catálogo após mudanças externas.

| Objetivo | Como configurar |
|---|---|
| Adicionar uma coluna opcional | Escolha **Sem padrão** e deixe **NN** desmarcado. |
| Gerar um número em uma tabela que já tem chave primária | Escolha `bigint` e **Identidade · se omitido**. A chave existente é preservada. Marque **UQ** se o novo valor também precisar ser único. |
| Definir um padrão fixo | Digite o valor sem aspas. Para um inteiro, digite um número. Em um campo de texto, deixar **Valor fixo** vazio grava uma string vazia. Para uma enumeração, escolha um dos valores do catálogo. |
| Armazenar decimais ou horários | Em `numeric`, configure precisão e escala. Em `time`, `timestamp` e suas variantes com fuso, escolha a precisão dos segundos. |
| Criar um vetor de valores | Marque **Array** e, se desejar, escolha **Array vazio** ou informe um valor como `{1,2,3}`. |
| Calcular o valor com outras colunas | Escolha **Gerada · armazenada** ou **Gerada · virtual** e informe uma expressão como `quantidade * preco`. A segunda opção requer PostgreSQL 18 ou posterior e tipos nativos. |
| Mudar o tipo de uma coluna | Marque **Alterar tipo**. Use **USING** para conversões específicas, como `codigo::integer`. Confira também se o padrão atual é compatível com o novo tipo. |

O botão **Salvar** e o atalho **Ctrl + S** usam as mesmas validações. O PostgreSQL faz a verificação final de expressões, elementos de arrays, regras de domínios e compatibilidade com os dados existentes.

### Modos TLS

| Opção no perfil | Modo PostgreSQL | Comportamento |
| --- | --- | --- |
| Verificar certificado e host | `verify-full` | Exige TLS e verifica a cadeia de confiança e o nome do servidor. Aceita uma CA adicional em PEM. |
| Exigir criptografia | `require` | Exige TLS sem verificar a identidade do servidor. Dispensa o arquivo de CA. |
| Desativado | `disable` | Envia o tráfego sem TLS. Reserve para testes ou redes internas confiáveis. |

**Exigir criptografia** protege o tráfego contra escuta passiva, mas permite que um intermediário se passe pelo servidor. Prefira **Verificar certificado e host** em redes públicas. A barra de status identifica o modo ativo. Se o servidor recusar TLS, os dois modos criptografados interrompem a conexão antes da autenticação. A IDE nunca troca de modo automaticamente.

### Senha salva no Windows

**Salvar senha** começa desmarcado em perfis novos. Após uma conexão bem-sucedida, a IDE grava a senha no Gerenciador de Credenciais do usuário do Windows, neste computador. Para preservar os perfis existentes, o DBear mantém a pasta e os identificadores de credenciais do RestGO DBAdmin. O arquivo `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\config\settings.json` guarda apenas uma referência à credencial junto dos parâmetros do perfil. Ao copiar o perfil para outro computador, digite a senha novamente.

Use `settings.json` para copiar os perfis entre contas. A versão atual guarda parâmetros SQL, histórico, favoritos e registros de operações em `settings-private.json`, na mesma pasta. Os valores protegidos pela conta Windows de origem ficam separados das preferências que uma versão antiga pode salvar após uma reversão. Para guardar esses dados em um backup, inclua os dois arquivos. Se outra conta gravar dados privados no mesmo local, a seção `private_recovery` em `settings-private.json` conserva os valores protegidos anteriores para recuperação manual na conta de origem.

Com a senha salva, a IDE conecta em segundo plano ao clicar no perfil, buscar objetos no perfil selecionado, atualizar o catálogo (F5), abrir uma consulta ou executar SQL. Com apenas um perfil, a IDE já o deixa selecionado ao iniciar. Se houver vários e nenhum estiver selecionado, escolha o banco para a ação solicitada. Abrir um arquivo ou uma consulta rápida prepara o editor e a conexão. O SQL só é enviado quando você pede para executar.

Para alterar os dados de um perfil desconectado, clique nele com o botão direito e escolha **Editar e conectar**. Quando a credencial está disponível, o campo exibe **Senha · salva no Windows** e uma máscara de tamanho fixo. Para substituí-la, digite a nova senha e clique em **Conectar** com **Salvar senha** marcado. **Testar** preserva a senha anterior.

A senha salva só é usada quando o host, a porta, o banco, o usuário, o modo TLS e o caminho da CA coincidem com o perfil original. Se desfizer uma alteração nesses campos, a senha volta a ficar disponível. Se a credencial estiver ausente no Windows, a IDE pede a senha novamente.

Para excluir a senha mesmo sem acesso ao servidor, clique com o botão direito no perfil e selecione **Esquecer senha**. Também é possível desmarcar **Salvar senha** e conectar novamente. Remover o perfil exclui a credencial associada.

### Erro 28000 com `pg_hba.conf` e `no encryption`

O PostgreSQL recusou a conexão sem criptografia antes de verificar a senha. Clique em **Ativar TLS**, confira o nome do servidor e clique em **Testar**. Se o servidor usar uma CA privada, informe o arquivo PEM. Se a recusa do `pg_hba.conf` persistir com TLS, confira no servidor se o IP de origem e o par de banco e usuário estão autorizados.

### Erro TLS `CaUsedAsEndEntity`

O serviço que atende a porta do PostgreSQL apresentou um certificado marcado como autoridade certificadora (`CA:TRUE`) para identificar o servidor. A conexão parou antes de validar a senha. Mantenha **Verificar certificado e host**. Adicionar a CA na IDE não corrige esse erro.

1. No servidor, confira o primeiro certificado de `server.crt`. Ele precisa ser um certificado de servidor (`CA:FALSE`) válido para o DNS ou IP do campo **Host** no `subjectAltName` e corresponder à chave privada. Coloque os certificados intermediários depois dele, conforme a [documentação do PostgreSQL 18](https://www.postgresql.org/docs/18/ssl-tcp.html).
2. No Compose do RestGo, confira `RESTGO_POSTGRES_TLS_CERT_SOURCE` e `RESTGO_POSTGRES_TLS_KEY_SOURCE`. Após corrigir os arquivos, recrie o serviço preservando o volume de dados. O RestGo copia o par ao iniciar. A opção de regerar o certificado do AWP atua em outro serviço.
3. Na IDE, clique em **Testar**. Se aparecer `UnknownIssuer`, confira se o servidor envia a cadeia intermediária completa. Para uma CA privada ausente no sistema, selecione o certificado público da CA em **Certificado CA opcional**. A chave privada fica no servidor.

## Depurar funções e procedures

No **Explorador**, clique na rotina com o botão direito e escolha **Depurar…**. Informe os valores em **Parâmetros**, marque uma linha pela margem e pressione **F5**. Use **F10** para avançar, **F11** para entrar em uma chamada, **F9** para alternar o breakpoint e **Shift + F5** para parar. Selecione um nível na pilha para ver o código e as variáveis daquela chamada.

O depurador executa código real em sessões dedicadas. **Rollback ao final** começa marcado na execução direta. Confirme antes os efeitos que a rotina pode produzir. O [guia de depuração](docs/depuracao.md) traz os requisitos de servidor, exemplos para PostgreSQL e Oracle, limites e orientações para triggers.

![Depurador do DBear com rotina e dados de demonstração](docs/depuracao.png)

## Personalizar atalhos

Abra **Preferências → Atalhos** ou pressione **Ctrl+Alt+K**. Procure pelo nome do comando ou pela combinação atual. Os filtros permitem ver apenas uma área, os comandos modificados ou os que ainda estão sem tecla.

Para editar, clique no comando, escolha **Alterar** ou **Adicionar atalho** e pressione as teclas. Use **Esc** para interromper a gravação. Cada comando aceita até quatro combinações. Você pode escolher a principal, remover combinações e restaurar o padrão de um comando ou da IDE inteira. Se houver conflito, confira qual ação vai perder a tecla antes de transferi-la. **Aplicar** altera a lista em edição. **Salvar** ativa as mudanças e grava as preferências locais.

Em **Usar perfil**, escolha DBear, DBeaver, pgAdmin 4, Oracle SQL Developer, DataGrip ou SSMS. Em **Importar**, selecione o INI do PL/SQL Developer, o CSV de teclas do DBeaver ou um JSON do pgAdmin ou DBear. **Exportar** salva somente o mapa de atalhos em JSON. Consulte os [formatos, exemplos e limites de importação](docs/atalhos-importacao.md).

![Janela de atalhos do DBear em tema escuro](docs/atalhos.png)

## Trabalhar com SQL

A tabela usa o perfil padrão do DBear. Os comandos de edição também estão em **Consulta → Ferramentas do editor**. Os atalhos de execução usam a aba ativa, com as mesmas verificações e confirmações da barra de ferramentas.

| Ação | Atalho |
| --- | --- |
| Nova conexão | Ctrl + Shift + N |
| Nova consulta | Ctrl + N |
| Abrir ou salvar arquivo SQL em UTF-8 | Ctrl + O ou Ctrl + S |
| Salvar como | Ctrl + Shift + S |
| Mostrar sugestões SQL | Ctrl + Espaço |
| Abrir o objeto sob o ponteiro no SQL | Ctrl + clique |
| Localizar ou substituir no script | Ctrl + F ou Ctrl + H |
| Próxima ocorrência ou anterior | F3 ou Shift + F3, também Ctrl + K ou Ctrl + Shift + K |
| Ir para uma linha ou posição, por exemplo `42:8` | Ctrl + G ou Ctrl + L |
| Ir ao par correspondente | Ctrl + Shift + [ |
| Selecionar o conteúdo entre parênteses ou colchetes | Ctrl + Shift + ] |
| Comentar ou descomentar linhas | Ctrl + / |
| Comentar ou descomentar um bloco | Ctrl + Shift + / |
| Duplicar linha ou seleção | Ctrl + D ou Alt + Shift + ↓ |
| Selecionar o comando SQL no cursor | Ctrl + Shift + A |
| Selecionar ou excluir a linha | Ctrl + Shift + L ou Ctrl + Shift + D |
| Mover linhas para cima ou para baixo | Alt + ↑ ou Alt + ↓ |
| Converter a palavra ou seleção para maiúsculas ou minúsculas | Ctrl + Shift + U ou Ctrl + U |
| Alternar marcador na linha | Ctrl + F2 ou clique na margem numerada |
| Próximo marcador ou anterior | F2 ou Shift + F2 |
| Aumentar ou reduzir o recuo das linhas selecionadas | Tab ou Shift + Tab |
| Executar seleção ou comando sob o cursor | Ctrl + Enter |
| Executar script inteiro | Ctrl + Shift + Enter |
| Executar seleção ou, se não houver seleção, o script inteiro | Alt + X |
| Solicitar cancelamento | Ctrl + . |
| Abrir histórico da conexão | Ctrl + Alt + H |
| Recolher ou expandir resultados | Ctrl + T |
| Pedir a próxima página ou todas as linhas | Alt + PageDown ou Alt + End |
| Pedir confirmação de Commit ou Rollback | Ctrl + Alt + Shift + K ou Ctrl + Alt + Shift + R |
| Próxima aba ou aba anterior | Ctrl + Tab ou Ctrl + Shift + Tab |
| Fechar aba | Ctrl + W ou Ctrl + F4 |
| Fechar todas as abas não fixadas | Ctrl + Shift + W |
| Alternar tela cheia | Ctrl + F11 |
| Alternar explorador | Ctrl + B |
| Atualizar a seção da aba de objeto ou o catálogo nas demais abas | F5 |
| Abrir ou reativar o objeto selecionado no Explorador | Enter |
| Propriedades do objeto no Explorador | F4 |
| Editar um item na seção da tabela | Duplo clique ou Enter sobre o nome |
| Salvar alterações do objeto | Ctrl + S |
| Renomear objeto | F2 |
| Solicitar exclusão de objeto | Delete |
| Copiar nome ou informações, quando disponíveis | Ctrl + C ou Ctrl + Shift + C |
| Copiar célula selecionada | Ctrl + C |

Para conferir o trecho que será executado, use **Ctrl + Shift + A**. A seleção segue as regras do dialeto da aba, inclusive para blocos PL/SQL e strings com delimitadores de dólar no PostgreSQL. Os marcadores ficam em memória na própria aba. Para voltar a uma linha depois de editar outro trecho, marque-a com **Ctrl + F2** e use **F2** para percorrer os marcadores.

Nos temas claro e escuro, o editor diferencia tabelas, colunas, apelidos, tipos, operadores, parâmetros como `$1` e os valores `TRUE`, `FALSE` e `NULL`. Os pares de parênteses alternam entre três cores conforme a profundidade. O destaque usa o contexto do próprio script e funciona mesmo sem conexão. A cor de um nome não confirma que ele existe no banco.

Em `SELECT * FROM tbvideos a`, segure **Ctrl** e passe o mouse sobre `tbvideos`. Quando o nome ficar sublinhado, clique para abrir a mesma aba de propriedades do duplo clique no Explorador. Se faltarem informações, o DBear busca só o objeto clicado na conexão da consulta, mesmo enquanto o Explorador carrega a lista. O script e os resultados são preservados. Se houver tabelas de mesmo nome em esquemas diferentes, indique o esquema, como em `public.tbvideos`.

Use a **lupa** na barra da consulta ou clique com o botão direito no script para abrir as ferramentas de edição. Com o cursor junto a um parêntese ou colchete, o editor destaca as duas pontas e marca em vermelho um delimitador sem par. Aspas e comentários protegem os símbolos que fazem parte do texto. **Enter** mantém o recuo da linha e cria um nível adicional após `(` ou `[`.

Use **Ctrl + Alt + F** ou clique na **varinha** ao lado da lupa para indentar a seleção ou, sem seleção, o script inteiro. Para alterar o atalho, procure **Indentar seleção ou script SQL** em **Preferências → Atalhos**. A indentação ajusta espaços, quebras de linha e recuos sem trocar maiúsculas e minúsculas. Use **Ctrl + Z** para desfazer. Para scripts acima de 4 MiB, selecione um trecho de até 4 MiB por vez.

Em documentos acima de 16 KiB, a formatação manual roda em segundo plano. Um relógio ocupa o lugar da varinha durante a análise. Pressione **Esc** para descartar o resultado. Se você alterar o texto, mover a seleção ou trocar de aba durante o processamento, a IDE também descarta o resultado. Se a análise atingir os limites de memória ou profundidade do formatador, o texto permanece intacto. Nesse caso, selecione um trecho menor.

Durante a digitação, o editor limita o trabalho de indentação automática a comandos de até 16 KiB e a uma janela de análise de até 64 KiB. Em documentos maiores, o PostgreSQL pode usar o índice de comandos para restringir a análise. No Oracle, os pontos e vírgulas internos de blocos PL/SQL não delimitam comandos independentes, por isso o editor dispensa a indentação automática acima de 64 KiB. Acima de 1 MiB, a indentação automática e a inserção de pares e blocos são suspensas nos três bancos. A edição normal e a formatação manual continuam disponíveis.

A opção **Autocompletar pares e blocos** vem ativada por padrão em **Preferências → Configurações**. Ao digitar a abertura de `()`, `[]`, `{}`, `''` ou `""`, o editor insere o fechamento e deixa o cursor no meio. Se você selecionar `preço + frete` e digitar `(`, o editor envolve o trecho em `(preço + frete)`. Digitar o fechamento já presente avança o cursor. **Backspace** entre as duas pontas de um par vazio apaga ambas.

Em uma nova linha de um bloco de PL/SQL ou PL/pgSQL, digite `IF` e pressione **Espaço**, **Tab** ou **Enter**. O editor insere `THEN` e `END IF;` e posiciona o cursor antes de `THEN`. Digite a condição, por exemplo `tentativas >= 3`, e pressione **Tab** ou **Enter** para ir à linha já aberta dentro do bloco.

O editor também completa laços como `WHILE … LOOP`, `FOR … LOOP`, `FOREACH … IN ARRAY` no PostgreSQL e `LOOP … END LOOP;`, condicionais `CASE … END CASE;` e blocos `BEGIN … END;` ou `DECLARE … BEGIN … END;`. Se você digitar `if` em minúsculas, ele usa `then` e `end if;`. O corpo ganha um nível extra de recuo apenas com **Indentação automática do script** ativada.

Em um `FOR` gerado pelo editor, digite `i`, pressione **Tab**, digite `1..5` e pressione **Tab** de novo para entrar no laço. Em `DECLARE`, **Enter** cria outra linha para declarações e **Tab** leva ao corpo de `BEGIN`. Use **Esc** para sair da navegação sem apagar o texto. Se houver uma lista de sugestões, o primeiro **Esc** fecha a lista. Dentro de um campo gerado, **Tab** dá prioridade ao campo, exceto quando você abre a lista manualmente ou escolhe uma sugestão com as setas.

Antes de criar um bloco, o editor verifica comentários, textos entre aspas e fechamentos existentes, inclusive `END nome;` em rotinas Oracle. No PostgreSQL, o editor distingue o `BEGIN` de transação, os corpos PL/pgSQL e as rotinas com `LANGUAGE SQL`. Se a busca pelo fechamento ultrapassar 16 KiB sem encontrar um limite seguro, o editor mantém o que você digitou.

A opção **Indentação automática do script** também vem ativada por padrão. Para desativar uma das opções, desmarque-a em **Preferências → Configurações** e clique em **Salvar**. O editor espera você concluir a palavra-chave com espaço, **Enter** ou uma sugestão, para distinguir `AND` do início de um nome como `android`. Ao digitar `;`, ele também ajusta o fim do comando.

Na formatação manual e automática, o editor alinha o fim de palavras como `FROM`, `WHERE` e `AND` com o fim de `SELECT`. Em `GROUP BY` e `ORDER BY`, a primeira palavra segue esse alinhamento. Se você quebrar a linha após uma vírgula, o editor alinha as colunas da lista.

```sql
SELECT id,
       nome
  FROM clientes
 WHERE ativo = 1
   AND cidade = :cidade
 ORDER BY nome;
```

Em consultas com CTEs e subconsultas, cada nível tem seu próprio alinhamento. O editor mantém o `ORDER BY` de uma janela dentro de `OVER (...)` e o `AND` de um intervalo junto de `BETWEEN`. Em um `MERGE`, as ações de cada `WHEN` ficam um nível abaixo da condição.

```sql
MERGE INTO clientes c
USING novos_clientes n
   ON (c.id = n.id)
 WHEN MATCHED THEN
    UPDATE
       SET nome = n.nome
 WHEN NOT MATCHED THEN
    INSERT (id, nome)
    VALUES (n.id, n.nome);
```

O formatador confere os tokens antes de aplicar a mudança. Ele preserva comentários, parâmetros e textos literais, inclusive SQL dinâmico. Em corpos SQL e PL/pgSQL reconhecidos entre delimitadores como `$$`, a conferência também ocorre dentro do corpo. Na formatação manual e ao concluir o comando com `;`, o editor compara ainda as árvores sintáticas de consultas compatíveis de até 64 KiB e 1.024 tokens de código, com limite de recursão. Blocos procedurais, comandos incompletos e extensões que o analisador não reconhece usam a conferência de tokens. Se uma conferência detectar alteração, o editor mantém o texto original. A formatação é local e não executa o script.

Em blocos de PL/SQL e PL/pgSQL, pressione **Enter** após `LOOP` ou `THEN` para avançar um nível de recuo. O editor alinha `END IF` com o `IF` correspondente e `END LOOP` com o início do laço. Neste trecho de uma rotina, a variável `tentativas` começa em zero.

```sql
LOOP
    tentativas := tentativas + 1;
    IF tentativas >= 3 THEN
        EXIT;
    END IF;
END LOOP;
```

**Localizar e substituir** funciona por aba. Selecione uma palavra antes de abrir a busca para preencher o campo. Use **Enter** ou **Shift + Enter** para percorrer as ocorrências. A seta à esquerda mostra o campo de substituição. Use **Tab** para alternar entre os campos e **Esc** para voltar ao script. Com o foco na grade, **Ctrl + F** continua filtrando as linhas carregadas.

Por padrão, a busca percorre todo o script, inclusive comentários e textos entre aspas. Para limitar a troca, selecione um trecho antes de abrir a barra e ative **Buscar apenas na seleção original**. Também há opções para diferenciar maiúsculas de minúsculas, exigir palavras inteiras e usar expressões regulares. Por exemplo, com expressão regular ativa, buscar `item_(\d+)` e substituir por `produto_$1` transforma `item_42` em `produto_42`. Para inserir um cifrão literal nesse modo, use `$$`. **Substituir tudo** pode ser desfeito com um único **Ctrl + Z** no editor. As trocas editam o texto local sem executar SQL.

As sugestões aparecem enquanto você digita. Use **Ctrl + Espaço** para abrir a lista, **↑** e **↓** para navegar e **Tab**, **Enter** ou um clique para aceitar. **Esc** fecha a lista. O editor usa o catálogo da conexão escolhida na aba. Após alterações externas, atualize esse perfil no Explorador.

Ao aceitar uma tabela em `FROM`, após uma vírgula na lista de tabelas ou em `JOIN`, o editor escolhe o primeiro apelido livre em ordem alfabética. Por exemplo, ao completar três tabelas, você obtém `FROM clientes a, pedidos b, itens c`. Digite `a.` para ver as colunas de `clientes`. O editor preserva os apelidos que você escreveu.

Sem seleção, **Ctrl + Enter** executa o comando sob o cursor. Um ponto e vírgula ou uma linha em branco separa comandos. Uma quebra de linha simples mantém o comando unido. Linhas em branco dentro de parênteses, textos entre aspas, comentários de bloco e corpos de funções delimitados por `$$` ou `BEGIN ATOMIC` são preservadas. O editor pressupõe `standard_conforming_strings = on`.

Em `UPDATE` e `DELETE`, uma linha em branco antes do `WHERE`, `AND` ou `OR` mantém a condição junto do comando. Com uma seleção, **Ctrl + Enter** envia apenas o trecho selecionado. O DBear pede confirmação se identificar um `UPDATE` ou `DELETE` sem `WHERE`, `DROP` ou `TRUNCATE`. Confira o trecho e o destino antes de confirmar. A verificação não avalia SQL dinâmico nem condições como `WHERE TRUE`.

**Ctrl + Shift + Enter** executa todo o script da aba sem paginação, mesmo com um único `SELECT`. Para chamar uma função que grava dados para cada linha, revise a aba inteira e use essa opção. Com **Autocommit** ligado e sem transação aberta, a consulta paginada usa uma transação automática de leitura que o DBear reverte ao encerrar o cursor. No modo manual ou com uma transação explícita, a leitura por lotes pode avaliar apenas parte das chamadas e você continua responsável pelo `COMMIT` ou `ROLLBACK`.

Por padrão, as abas SQL de um perfil compartilham uma sessão do PostgreSQL, incluindo transações, tabelas temporárias e parâmetros. Uma operação pode rodar por vez nessa sessão. Para executar consultas independentes em paralelo, use **Consulta → Nova aba em sessão própria** ou abra perfis diferentes. O gerenciador de sessões abre uma conexão adicional enquanto sua aba estiver aberta, o que permite acompanhar uma consulta em andamento no editor. Confira o perfil no seletor antes de executar SQL.

### Reconexão sob demanda

Se o servidor encerrar uma sessão ociosa, a barra de status mostra **Reconexão ao usar** assim que o DBear detectar a queda. Para voltar ao trabalho, execute a consulta na mesma aba ou clique em **Atualizar** na aba **Dados**, na **Central DBA** ou em **Sessões**. O DBear abre outra sessão e confere o usuário, o banco e o schema de origem. Em **Dados**, ele confirma a identidade da tabela antes de consultar novamente.

Depois de cinco segundos sem resposta recente, o DBear verifica a conexão antes de enviar o próximo SQL do editor ou a leitura do inspetor. Não há verificação periódica para manter a sessão aberta. O DBear usa a senha salva no Windows ou mantém a senha do login manual somente em memória após uma queda. **Desconectar** ou fechar o aplicativo descarta essa senha temporária.

Você pode cancelar uma consulta enquanto aguarda a conexão. Se o login falhar, o texto continua no editor e o pedido é descartado. Após uma queda, o DBear pode retomar uma vez um pedido ainda não enviado ou refazer uma leitura interna, como a atualização de **Dados**. SQL manual já enviado, comandos administrativos e gravações não são repetidos. Se a comunicação falhar durante uma alteração, confira o resultado no banco antes de tentar novamente.

A nova sessão não recupera a transação, os cursores, as tabelas temporárias ou os parâmetros definidos por SQL na sessão anterior. Se havia uma transação aberta ou o estado era desconhecido, o DBear interrompe a execução pendente. Recarregue os dados antes de editar e confira as alterações antes de continuar.

## Editar dados na grade

Com **Ctrl + Enter**, um `SELECT` compatível abre um cursor no PostgreSQL e traz até 100 linhas por lote. Ao rolar até o fim da grade, o DBear pede o próximo lote. **Exibir todos** busca os lotes restantes em sequência, respeitando o `LIMIT` e a memória disponível para a grade. A busca, a ordenação local e a cópia usam as linhas carregadas. A ordenação de decimais reconhecidos pelo tipo do banco preserva a precisão.

Cada sessão compartilhada mantém um cursor de leitura do editor por vez. A leitura termina ao chegar ao fim, fechar a aba, iniciar outra operação na mesma sessão ou ficar dois minutos sem buscar um lote. As linhas já recebidas continuam disponíveis enquanto o resultado estiver aberto. Para continuar após o encerramento do cursor, execute a consulta novamente. Se a sessão já estava em uma transação, o DBear fecha apenas o cursor e deixa o controle da transação com o usuário.

No cabeçalho, **PK** indica uma chave primária e **FK** indica uma chave estrangeira. Uma coluna pode ter os dois indicadores. Clique no ícone de abrir ao lado da FK para acessar a tabela referenciada na mesma conexão. Se a tabela já estiver aberta, a IDE ativa a aba existente. Quando houver mais de uma referência, escolha o destino no menu.

Abra **Dados** em uma tabela ou execute um `SELECT` simples de uma única tabela. Inclua todas as colunas da chave primária ou uma coluna com índice único simples e `NOT NULL`. Por exemplo, se `id` for a chave de `public.clientes`, execute o seguinte comando.

```sql
SELECT id, nome, email, ativo
FROM public.clientes
ORDER BY id
LIMIT 200;
```

![Grade com uma célula alterada, uma exclusão e uma inclusão pendentes](docs/grade.png)

| Ação na grade | Como usar |
| --- | --- |
| Editar uma célula | Duplo clique, Enter ou F2. Enter aplica à grade e Esc cancela a edição |
| Editar texto longo | Shift + Enter ou botão do lápis. Ctrl + Enter aplica à grade |
| Alternar booleano | Clique na caixa de seleção ou pressione Espaço |
| Inserir ou duplicar uma linha | Insert ou botões da barra. A duplicação omite a chave e as colunas geradas |
| Marcar uma linha para exclusão ou desmarcá-la | Delete. Em uma linha nova, a ação cancela a inclusão |
| Definir `NULL` | Ctrl + Delete nas células que aceitam nulos |
| Restaurar os valores selecionados | Ctrl + Z com a grade em foco |
| Selecionar um intervalo | Arraste o mouse, use Shift + clique ou Shift + setas |
| Selecionar linhas ou colunas | Clique ou arraste pelos números das linhas ou nomes das colunas. A seta no cabeçalho ordena |
| Incluir ou remover itens separados | Ctrl + clique em células, números ou cabeçalhos |
| Selecionar tudo | Clique em # ou use Ctrl + A na grade. A seleção abrange as linhas carregadas que passam pelo filtro |
| Preencher a seleção | F2 abre uma janela para aplicar o mesmo valor. Ctrl + V cola um valor ou um bloco de tamanho compatível |
| Exportar só a seleção | Clique com o botão direito e escolha **Exportar seleção em CSV, TSV ou JSONL** |
| [Ocultar valores na cópia e na exportação](docs/grades.md#mascarar-valores-antes-de-compartilhar) | No cabeçalho da coluna, clique com o botão direito e marque **Ocultar ao copiar e exportar** |
| Copiar ou colar um bloco de planilha | Ctrl + C ou Ctrl + V. A colagem precisa caber nas células editáveis carregadas |
| Buscar, filtrar e exportar | Ctrl + F, menu da célula e botão de download. Escolha as linhas visíveis ou a leitura integral quando disponível |
| Importar ou transferir | Abra a grade editável de destino e escolha **Consulta → Importar ou transferir para a grade…** |
| Inspecionar valores longos | **Ver conteúdo** permite buscar no valor inteiro, verificar JSON, XML e hexadecimal, comparar com arquivo e salvar o conteúdo carregado em blocos. |

Em uma seleção descontínua, a cópia e a exportação mantêm as linhas e colunas selecionadas em ordem e deixam em branco as interseções fora da seleção. A colagem preserva essas células. Para duplicar ou excluir vários registros, selecione os números das linhas e use o menu do botão direito.

Para importar um arquivo UTF-8, configure o separador do CSV, TSV ou JSONL. Também é possível escolher as linhas já carregadas em outra aba, inclusive de outro perfil. Confira o mapeamento das colunas e os motivos das rejeições em **Validar o lote**. **Adicionar à grade** prepara inserções locais. Revise as chaves e os tipos antes de salvar. Consulte [os limites e o procedimento de retomada](docs/grades.md#importar-e-transferir).

**Salvar** ou **Ctrl + S** abre a confirmação da grade quando há alterações pendentes. Revise o destino e as quantidades antes de confirmar. A gravação inclui todas as alterações da grade, mesmo as ocultas por filtros. **Reverter** descarta as edições locais imediatamente, sem enviar comandos ao banco. Para trocar de página, mudar o perfil da aba ou executar outra consulta nela, salve ou reverta as alterações primeiro.

Uma nova linha mostra `DEFAULT` nos campos ainda não informados. O banco resolve esses valores ao inserir. `NULL`, texto vazio e o texto literal `NULL` são valores distintos. Campos calculados e identidades `GENERATED ALWAYS` ficam protegidos.

O PostgreSQL aplica as permissões e restrições da sessão. A gravação usa parâmetros e verifica a chave e os valores originais das colunas consultadas. Se uma alteração ou exclusão não encontrar a linha esperada, o lote é revertido e as edições ficam disponíveis para revisão. Se já havia uma transação aberta, a gravação usa um ponto de salvamento e mantém a transação aberta para `COMMIT` ou `ROLLBACK`. Após um rollback, recarregue a página ou execute novamente a consulta.

Consultas com joins, agrupamentos, expressões calculadas, múltiplas instruções, views ou origem ambígua permanecem em **Somente leitura**. Passe o mouse sobre o cadeado para ver o motivo.

### Cancelamento e prazos

Use **Ctrl + .** para solicitar o cancelamento. Durante a gravação da grade PostgreSQL, o DBear pode interromper a espera por bloqueios e reverter o lote. No Oracle, a grade confere o pedido entre alterações. A confirmação e a reversão do lote ficam protegidas contra interrupções. Se o resultado for incerto, confira os dados no banco e recarregue a grade antes de tentar novamente.

Estas variáveis opcionais são lidas pelo processo do DBear. Valores inválidos usam o padrão.

| Variável | Padrão | Alcance |
|---|---|---|
| `DBEAR_GRID_LOCK_TIMEOUT_MS` | 10.000 ms | De 1 a 3.600.000 ms por bloqueio na gravação da grade PostgreSQL. Preserva prazos menores da sessão e restaura o valor anterior |
| `DBEAR_ORACLE_CALL_TIMEOUT_SECS` | 60 s | De 1 a 86.400 s por chamada no Oracle nativo e OCI 18 ou superior. No OCI anterior, solicita interrupção de operações compatíveis após o prazo |

Se o Oracle recusar a interrupção, a interface informa a falha e aguarda o resultado. O provedor pode encerrar a sessão se não conseguir recuperá-la após o prazo.

## Limites desta etapa

- A grade retém por padrão até 64 MiB por consulta e 512 MiB no conjunto de resultados abertos. Ajuste `DBEAR_QUERY_LIMIT_MIB` e `DBEAR_RESULTS_LIMIT_MIB` em MiB inteiros positivos. A contagem cobre as linhas e células retidas. A memória total do processo inclui outras estruturas e buffers. Para conjuntos grandes, use a [exportação CSV em lotes](docs/grades.md). O destino é substituído somente após o término da gravação.
- **Executar script**, escritas com `RETURNING`, consultas com bloqueio como `FOR UPDATE` e comandos que o editor não reconhece como uma consulta de leitura única usam uma execução sem cursor. O DBear recebe a resposta completa e guarda até 100 resultados e cerca de 16 MiB nesses casos. Um aviso identifica resultados parciais.
- Para inspecionar o valor completo de uma célula sem editá-la, escolha **Ver conteúdo** no menu do botão direito.
- O histórico guarda na memória até 40 envios de até 256 KiB cada, com sessão local, duração, estado e linhas retornadas ou afetadas. Consultas paginadas mostram o primeiro lote. Em **Consulta → Histórico e trechos SQL**, é possível habilitar a retenção protegida do histórico por 1, 7, 30 ou 90 dias. Favoritos são mantidos até a remoção. Literais digitados fazem parte do SQL salvo. Resultados só são persistidos quando solicitados, por exemplo na exportação ou em uma captura protegida.
- O editor envia SQL diretamente ao servidor. Metacomandos do `psql` e os fluxos interativos `COPY FROM STDIN` e `COPY TO STDOUT` não são suportados. A IDE verifica os comandos do script e recusa o COPY interativo antes do envio ao PostgreSQL, preservando a sessão e a transação pendente.

## Organização do workspace

| Crate | Responsabilidade |
| --- | --- |
| `app` | Janela, abas, atalhos, histórico, depurador e controle de sessões |
| `ui`, `theme` | Componentes de interface, conexão, temas e Lucide |
| `database` | Mecanismos disponíveis, capacidades, contrato de sessão, modelos, comandos, eventos e divisão de scripts Oracle, MySQL e SQL Server |
| `postgres` | Provedor PostgreSQL com Tokio, TLS, catálogo, cursores, gravação, monitor, pldbgapi e backup |
| `mssql` | SQL Server com mssql-rs, T-SQL, catálogo, grade, monitor, Central DBA e scripts de backup |
| `mysql` | Provedor MySQL nativo, TLS e mTLS, catálogo, resultados, gravação, monitor, Central DBA e backup lógico |
| `oracle` | Driver Oracle nativo com TCPS e integração OCI opcional para 10g/11g, catálogo, cursores, gravação, monitor, DBMS_DEBUG e Data Pump |
| `explorer` | Navegação, filtro e geração de prévias SQL |
| `sql-editor` | Edição, realce, sugestões do catálogo e identificação de comandos |
| `data-grid` | Visualização virtualizada, edição, filtros, seleção, cópia e exportação |
| `settings` | Persistência local de perfis, tema e área de trabalho |

## Verificação

Para testar com SQL Server Developer no Docker, execute `./scripts/test-sqlserver.ps1 -Version 2022` ou `-Version 2025`. Consulte os [requisitos dos testes](docs/sql-server.md#testes-locais).

Para testar com MySQL real no Docker, incluindo mTLS, backup, reconexão e replicação, execute `./scripts/test-mysql.ps1 -Version 8.4 -Complete`. Veja as [versões, opções e limites do teste](docs/mysql.md#testes-locais).

Siga o [roteiro de homologação](docs/homologacao.md) para repetir os cenários de integridade, concorrência, recuperação e volume antes de promover uma versão.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Para testar a integração Oracle e a coexistência dos bancos, use Docker Desktop com contêineres Linux e execute `./scripts/test-oracle.ps1 -Desktop -Tcps` no PowerShell. O script cria servidores descartáveis com portas aleatórias em loopback, testa também uma conta sem privilégios de monitoramento, verifica exportação e restauração, abre o DBear em dois tamanhos e testa TCPS com uma CA temporária. A opção `-Xe` usa o Oracle XE 21c. Para testar o XE 11g com o Instant Client instalado, use [`-LegacyClient` com a pasta do cliente](docs/oracle-legado.md#reproduzir-os-testes). O script remove os próprios contêineres e restaura as variáveis de ambiente. As imagens ficam no cache local do Docker. Docker e as ferramentas de compilação são usados para os testes de desenvolvimento.

No Windows, defina `$env:DBADMIN_TEST_VAULT = '1'` antes de executar o script com `-Desktop` para incluir a reconexão automática ao Oracle. O teste salva uma credencial temporária, verifica que um perfil PostgreSQL com o mesmo destino não pode usá-la e a remove. Ao concluir, use `Remove-Item Env:DBADMIN_TEST_VAULT`.

Para testar somente o PostgreSQL, use uma instância descartável com permissão para criar schemas e pelo menos duas conexões. No exemplo, o Docker publica uma porta exclusivamente em loopback. O script usa uma senha aleatória temporária e remove somente o contêiner que criou.

```powershell
$env:PGHOST = '127.0.0.1'
$env:PGPORT = '55473'
$env:PGUSER = 'operador'
$env:PGDATABASE = 'loja'
$env:PGPASSWORD = [guid]::NewGuid().ToString('N')
$env:PGSSLMODE = 'disable'
$container = docker run --detach --rm --publish "127.0.0.1:$($env:PGPORT):5432" `
  --env "POSTGRES_USER=$env:PGUSER" --env "POSTGRES_DB=$env:PGDATABASE" `
  --env "POSTGRES_PASSWORD=$env:PGPASSWORD" postgres:18-bookworm
if ($LASTEXITCODE -ne 0) { throw 'Falha ao criar o PostgreSQL temporário.' }
try {
    for ($attempt = 0; $attempt -lt 45; $attempt++) {
        docker exec $container pg_isready -h 127.0.0.1 -U $env:PGUSER -d $env:PGDATABASE
        if ($LASTEXITCODE -eq 0) { break }
        Start-Sleep -Seconds 1
    }
    if ($LASTEXITCODE -ne 0) { throw 'PostgreSQL indisponível.' }
    cargo test --locked -p restgo-postgres --test native --test grid -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'Falha na integração PostgreSQL.' }
    cargo test --locked -p explorer -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'Falha na inspeção ou recriação de objetos.' }
    cargo test --locked -p dbear --bin DBear -- --ignored postgres_workspace postgres_editor table_drop_rechecks_oid
    if ($LASTEXITCODE -ne 0) { throw 'Falha na área de trabalho, no editor ou no designer.' }
    cargo run --locked --example smoke
    if ($LASTEXITCODE -ne 0) { throw 'Falha na interface nativa.' }
} finally {
    docker stop $container
    Remove-Item Env:PGPASSWORD
}
```

Para testar reindexação, backup e restauração, dentro do bloco `try` acima, defina `$env:DBADMIN_PG_BIN = 'C:\Program Files\PostgreSQL\18\bin'` conforme a instalação local e execute `cargo test --locked -p restgo-postgres --test backup -- --ignored`. O teste cria dois bancos descartáveis e verifica os dados, os índices, o cancelamento, a perda de conexão do utilitário, a preservação do arquivo anterior, o inventário e a reversão de conflitos. O usuário precisa de permissão para criar bancos. O roteiro `scripts/test-oracle.ps1 -ReleaseChecks` executa esse teste e inclui a importação Oracle com remapeamento de proprietário. Informe `DBADMIN_PG_BIN` ou disponibilize utilitários compatíveis no `PATH`.

O exemplo `smoke` abre a janela nativa, usa apenas loopback, executa comandos e testa o cancelamento. As capturas ficam em `target/smoke`. Para testar a interface em 800 × 550 ou com a janela maximizada, defina apenas `$env:DBADMIN_SMALL = '1'` ou `$env:DBADMIN_MAXIMIZED = '1'`, respectivamente. As imagens ficam em `target/smoke-small` ou `target/smoke-maximized`.

Para testar o autocomplete, execute `CREATE TABLE public.tbvideos (id integer, titulo text)` no banco descartável e defina `$env:DBADMIN_TEST_COMPLETION = '1'` antes de `cargo run --locked --example smoke`. Nesse modo, o teste usa o tema escuro, aceita sugestões de tabela em `FROM` e `JOIN`, confere os apelidos `a` e `b`, completa uma coluna após `a.` e executa a consulta resultante.

Para validar as abas de criação e edição, defina `$env:DBADMIN_TEST_DESIGN = '1'` antes de executar o exemplo `smoke` no contêiner descartável acima. O teste cria a tabela `public.cadastro_formulario`, adiciona uma coluna e um índice, verifica a recuperação após um nome duplicado e cria o banco `banco_formulario`. Também abre a edição por duplo clique, renomeia e exclui a coluna criada. Por fim, busca `int8`, tenta marcar outra chave primária, verifica o bloqueio de **Valor fixo** vazio com **Ctrl + S** e salva a coluna como `bigint` com identidade.

A tabela e o banco permanecem até o descarte da instância. A conta de teste precisa de permissão para criar bancos e objetos no esquema `public`. Para testar o SQL gerado pelos editores PostgreSQL, incluindo os tipos e arrays disponíveis no catálogo, execute `cargo test --release --locked -p dbear --bin DBear designer:: -- --include-ignored --skip designer::oracle:: --test-threads=1` com a mesma instância em execução.

Para validar os menus, a grade e as abas, use `DBADMIN_TEST_MENUS=1` com um banco descartável que tenha uma tabela com colunas em `public` e permissão de criação no esquema. O teste edita, insere e exclui linhas em uma tabela temporária, confirma a gravação e consulta o resultado. Também abre a primeira tabela, alterna entre propriedades, dados, diagrama e DDL, abre uma coluna em outra aba e compara a definição exibida com o texto enviado ao editor por **Abrir script**. Use `DBADMIN_SMALL=1` para conferir a janela de 800 × 550. A renomeação confirmada usa uma tabela criada pelo teste em uma transação revertida. Os testes nativos de `explorer` usam esquemas próprios, recriam objetos a partir das DDLs, comparam as definições e revertem as alterações.

Para exercitar a integração com TLS, configure um servidor de teste com certificado apropriado e execute o teste `native` com `PGSSLMODE=verify-full`, `PGHOST` correspondente ao certificado e `PGSSLROOTCERT` apontando para a CA PEM. Opcionalmente, `DBADMIN_TEST_MISMATCH_HOST` indica um segundo endereço do mesmo servidor ausente no certificado para validar a rejeição. Para testar **Exigir criptografia**, use `PGSSLMODE=require` sem configurar `PGSSLROOTCERT`. O teste confere o uso de TLS em `pg_stat_ssl`.

No Windows, `cargo test --release --locked --workspace --lib --bins vault -- --include-ignored` executa os testes do cofre com credenciais temporárias. Para validar a interface e o cofre juntos no PostgreSQL, use uma instância descartável em `127.0.0.1` com uma regra `hostnossl` de rejeição antes de `hostssl` e autenticação por senha. Escolha `verify-full` ou `require` conforme descrito acima, defina `DBADMIN_TEST_VAULT=1` e execute `cargo run --release --locked --example smoke`. Esse teste verifica a recusa sem TLS, a conexão automática pelo Explorador e pelos atalhos, o cancelamento antes do envio, a reconexão após encerrar a própria sessão de teste e a rejeição de senha incorreta. Use apenas credenciais fictícias.
