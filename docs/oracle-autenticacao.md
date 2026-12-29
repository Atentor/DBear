# Autenticação do Oracle nativo

**A compatibilidade com 10G é experimental.** O fork local implementa o desafio `0x939` com parâmetros de derivação modernos. Ainda falta confirmar um login real com esse verificador. A opção começa desativada em perfis novos e antigos.

Uma conta num Oracle 19c pode ter um verificador antigo, inclusive após uma migração. O que importa é o desafio recebido para aquela conexão. A [documentação de diagnóstico da Oracle](https://python-oracledb.readthedocs.io/en/latest/user_guide/troubleshooting.html#dpy-3015) identifica `0x939` como 10G.

## Como testar o perfil

1. Selecione **Oracle → Nativo**. Confirme o host, a porta TCPS e o serviço ou SID. Use o nome ou IP presente no certificado.
2. Em **Segurança da conexão (TCPS)**, escolha **Verificar certificado e host**. Se a CA for privada, forneça o certificado público da CA em PEM.
3. Somente para uma conta que exija esse método, marque **Permitir verificador de senha 10G (0x939)**. O 10G não distingue maiúsculas de minúsculas e é menos seguro. O TCPS protege o canal, mas não elimina essa limitação.
4. Informe a senha depois de marcar a opção e clique em **Testar**. O DBear separa as credenciais salvas no Windows por política. Mudar o destino, o usuário, a CA, o tipo de serviço, o driver ou o transporte desmarca a permissão.

Se a opção estiver desligada e o servidor solicitar `0x939`, o DBear encerra o login antes de validar a senha. Esse erro não confirma se as credenciais estão certas ou erradas. Para um serviço TCP em rede confiável, selecione **Legado (OCI)** e deixe a pasta em branco para detectar o cliente Oracle instalado. Consulte o [guia de conexão por OCI](oracle-legado.md).

| Versão da senha | Flags de `AUTH_VFR_DATA` | Comportamento nativo do DBear |
| --- | --- | --- |
| 10G | `0x939` | Exige permissão no perfil e TCPS verificado |
| 11G | `0xb152`, `0x1b25` | Implementado desde a [beta.6](https://github.com/oracle/rust-oracledb/issues/63#issuecomment-6834240131) |
| 12C | `0x4815` | Implementado |
| Desconhecida | Outras flags | Recusa com o código original |

## Conferência sem alterações no servidor

Uma conta com autorização de leitura pode conferir os dados abaixo **no mesmo serviço e contêiner da conexão**. Use o nome exato no dicionário para `:usuario`. Não é necessário ler hashes ou senhas.

```sql
SELECT SYS_CONTEXT('USERENV', 'SERVICE_NAME') AS service_name,
       SYS_CONTEXT('USERENV', 'CON_NAME') AS con_name
FROM dual;

SELECT username, account_status, password_versions
FROM dba_users
WHERE username = :usuario;

SELECT value FROM v$parameter WHERE name = 'sec_case_sensitive_logon';
```

[`PASSWORD_VERSIONS`](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/DBA_USERS.html) mostra as versões armazenadas. Se a conta só dispõe de 10G, o cliente não pode escolher 11G ou 12C. Se houver várias versões, confira também [`SEC_CASE_SENSITIVE_LOGON`](https://github.com/oracle/python-oracledb/discussions/190) e a política efetiva [`SQLNET.ALLOWED_LOGON_VERSION_SERVER`](https://docs.oracle.com/en/database/oracle/oracle-database/19/netrf/parameters-for-the-sqlnet.ora.html) do serviço. No 19c, os modos `12` e `12a` excluem 10G. Uma política permissiva junto com login sem distinção de maiúsculas e minúsculas pode levar a 10G. Se houver divergência, confira o destino e os registros de auditoria já disponíveis. O código isolado não revela a política do servidor.

## Origem e negociação

1. [O DBear](../crates/oracle/src/connect.rs) usa `Config::default()`, `set_credentials`, um descritor com SID ou Service Name, timeout e `oracledb::connect`. [A escolha de OCI é independente](../crates/oracle/src/lib.rs). Antes da alteração, o manifesto, o lockfile e a árvore do Cargo confirmavam `oracledb 26.0.0-beta.7`. O [manifesto atual](../crates/oracle/Cargo.toml) e o [lockfile](../Cargo.lock) selecionam a [revisão local `26.0.0-beta.7+dbear.1`](../vendor/oracledb/DBEAR.md). Para conferir, execute `cargo tree --locked -p dbear-oracle -i oracledb`.
2. No [Oracle Net](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/client/mod.rs#L806-L909), o driver abre o transporte, processa CONNECT/ACCEPT e ajusta as capacidades conforme a versão e as flags negociadas. O TTC troca protocolo, tipos e autenticação separadamente ou os reúne em [Fast Auth](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/messages/fast_auth.rs#L72-L107). Os dois caminhos usam o mesmo leitor de autenticação.
3. O [vetor de capacidades](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/client/capabilities.rs#L195-L202) [enviado no TTC](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/messages/data_types.rs#L895-L900) contém `0xea` no índice 4 (`LOGON_TYPES`). Inclui `O5LOGON_NP`, `O7LOGON` e as extensões para identificadores e senhas longos. Também anuncia `O5LOGON`, associado à capacidade O5L de usar 10G. O anúncio é mais amplo que a implementação. Não há evidência de que omitir essa capacidade faria o servidor oferecer outro verificador válido.
4. [`AuthMessage::deserialize_return_parameters`](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/messages/auth.rs#L576-L599) lê as flags de `AUTH_VFR_DATA`. O código `0x939` fica fora das [três constantes aceitas](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/constants.rs#L358-L361) e produz `not implemented: password verifier type 0x939`. [A geração da resposta](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/messages/auth.rs#L227-L264) só trata 11G e 12C. Acrescentar a constante à lista faria o driver tratar 10G como 11G.
5. A [API pública de Config](https://docs.rs/oracledb/26.0.0-beta.7/oracledb/struct.Config.html) não permite selecionar o verificador nem editar essa máscara. [`set_auth_mode`](https://github.com/oracle/rust-oracledb/blob/fca611c868ecf537ea686143fcea6242179830a0/src/messages/auth.rs#L358-L386) controla privilégios como SYSDBA. Não há ajuste de inicialização do DBear que implemente o método ausente.

## Alternativas avaliadas

Na revisão de 28/12/2026, a versão publicada era a beta.7. As branches oficiais eram `main` e `gh-pages`. A [beta.8 em desenvolvimento](https://github.com/oracle/rust-oracledb/blob/b219faa7d1d6edeebf9354571b7025c7990acb05/doc/release_notes.md) mantinha [a mesma restrição](https://github.com/oracle/rust-oracledb/blob/b219faa7d1d6edeebf9354571b7025c7990acb05/src/messages/auth.rs#L587-L598). Não foi encontrada correção nos [pull requests oficiais](https://github.com/oracle/rust-oracledb/pulls?q=is%3Apr+verifier). A Oracle [recusou o suporte a 10G, inclusive opcional, por segurança](https://github.com/oracle/rust-oracledb/issues/87#issuecomment-6803258773).

No projeto independente `oracle-rs`, o [PR 18](https://github.com/stiang/oracle-rs/pull/18) relata login 10G em 19c e depende do [PR 17](https://github.com/stiang/oracle-rs/pull/17) para SQL em 19c. Ambos estavam abertos. Esse relato não valida o DBear nem garante compatibilidade com TCPS, cursores, LOBs, cancelamento, transações, catálogo, depurador e Data Pump. O [oraclemcp-driver-cx](https://github.com/MuhDur/rust-oracledb/blob/cc66ccb00fd8b64a4b21575b968b79d2d17a8494/crates/oracledb-protocol/src/crypto.rs#L181-L201) também limita os verificadores a 11G e 12C.

## Limites do fork local

O alvo é Oracle 12.1 em diante. [O mantenedor indica 12.1 como mínimo técnico e recomenda 19c em diante](https://github.com/oracle/rust-oracledb/issues/119#issuecomment-7927068764). O driver mantém o anúncio de capacidades e seleciona o método solicitado em cada login. Habilitar 10G não o força em uma conta moderna.

O [caminho 10G](../vendor/oracledb/src/messages/auth/legacy.rs) exige `AUTH_SESSKEY` de 32 bytes, `AUTH_PBKDF2_CSK_SALT` de 16 bytes e `AUTH_PBKDF2_SDER_COUNT` entre 3 e 1.000.000. O limite superior restringe o custo de processamento de um desafio. Variantes sem esses parâmetros são recusadas. A resposta final deve trazer uma prova válida em `AUTH_SVR_RESPONSE`. A biblioteca rejeita redirecionamento de TCPS para TCP. Com 10G habilitado, também recusa redirecionamento para um host diferente, o que pode afetar ambientes RAC/SCAN.

## Validação da revisão local

Os [testes de negociação](../crates/oracle/tests/auth_negotiation.rs) usam respostas sintéticas em loopback e sempre terminam com a recusa da sessão. Conferem a máscara `0xea`, a leitura dos códigos, o bloqueio de redirecionamentos e a exigência de autorização. Em TTC normal e Fast Auth, o teste com TLS verificado recebe a resposta do cliente ao desafio 10G e envia uma prova inválida. O DBear recusa a sessão. Esses testes não simulam um login bem-sucedido.

O teste de timeout usa um listener silencioso. O prazo do DBear limita a espera do chamador. A biblioteca [pode manter a leitura bloqueada](https://github.com/oracle/rust-oracledb/issues/107) até o fechamento do socket.

```powershell
cargo test --locked -p oracledb --lib messages::auth::legacy
cargo test --locked -p dbear-oracle --lib --test auth_negotiation
```

Nos bancos descartáveis, o [teste de login nativo](../crates/oracle/tests/native.rs) abre uma sessão, consulta a versão, encerra a sessão, faz uma tentativa com senha inválida e exige `ORA-01017`. Em seguida reconecta com a senha correta, executa SQL, usa um savepoint, faz rollback e commit e abre o catálogo. Os testes complementares verificam cursores, visibilidade de alterações entre duas sessões, timeout de SQL e metadados da tabela.

| Ambiente real | Resultado observado |
| --- | --- |
| Oracle XE 18c, XE 21c e Free 23ai | Passaram os cinco testes de login, SQL, transações, timeout e catálogo em cada versão |
| Oracle AI Database 26ai Free 23.26.4 | Passaram os cinco testes, a suíte de integração nativa e o teste de TCPS com verificação de CA e nome do servidor |
| Oracle 12.1, 12.2 e 19c | Sem instância local para validação |
| Conta com desafio 11G | Leitura dos dois códigos testada localmente, sem login real isolado |
| Conta com desafio 10G em qualquer versão | Sem login real validado |

As contas dos testes TCP tinham `11G 12C` em `DBA_USERS.PASSWORD_VERSIONS`. O código medido após login e reconexão foi **`0x4815` (12C)** nas quatro versões. No 26ai também foi `0x4815` sobre TCPS com a permissão 10G ligada e desligada. CA desconhecida e host divergente foram recusados em ambos os casos. Para reproduzir com o Oracle Free, rode o script abaixo em ambiente de desenvolvimento com Docker. Ele cria e descarta seus próprios bancos.

```powershell
./scripts/test-oracle.ps1 -OracleImage gvenzl/oracle-free:23-full-faststart -Tcps
```

## Validação pendente com uma conta 10G

O [teste separado](../crates/oracle/tests/tcps.rs) exige uma conta de homologação existente que receba o desafio `0x939` em um listener TCPS confiável. Informe no ambiente do processo `DBEAR_ORACLE_10G_HOST`, `DBEAR_ORACLE_10G_PORT`, `DBEAR_ORACLE_10G_SERVICE`, `DBEAR_ORACLE_10G_USER` e `DBEAR_ORACLE_10G_PASSWORD`. Para CA privada, use `DBEAR_ORACLE_10G_CA` com o caminho do PEM. Use o mecanismo de segredos do ambiente e mantenha `RSO_DEBUG_PACKETS` ausente.

```powershell
cargo test --locked -p dbear-oracle --test tcps -- --ignored --exact oracle_10g_over_verified_tcps --nocapture
```

O teste verifica o protocolo por SQL, exige `0x939` na própria sessão, exercita controle de transação, reconecta e carrega o catálogo. Falha se o servidor escolher um verificador moderno. Não cria usuários ou objetos, não troca senhas e não altera a política do servidor.
