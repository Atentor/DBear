# RestGO DBAdmin

IDE desktop para bancos PostgreSQL 18 do RestGo. A interface, o editor, a grade e a lógica de conexão são escritos em Rust. A aplicação usa egui e eframe, a fonte de ícones Lucide, Tokio, tokio-postgres e Rustls. A conexão é feita pelo protocolo nativo do PostgreSQL.

![Editor do RestGO DBAdmin no Windows com dados fictícios de um PostgreSQL local](docs/consulta.png)

[Tela inicial](docs/inicio.png) · [Tema escuro](docs/tema-escuro.png)

## Executar no Windows

Use Rust estável 1.95 ou mais recente com o alvo MSVC e as ferramentas de compilação do Visual Studio para Windows. Na raiz deste repositório, execute `cargo run --locked` para desenvolvimento.

Para gerar o executável local otimizado, use PowerShell.

```powershell
cargo build --release --locked
.\target\release\restgo-dbadmin.exe
```

Os ícones ficam incorporados ao executável. No Windows, a interface usa Segoe UI e Consolas quando disponíveis. O aplicativo não requer Node.js, WebView, Java, AWP ou instalação local do servidor PostgreSQL. Consulte os [avisos de licença dos ícones](THIRD_PARTY_NOTICES.md).

## Conectar ao RestGo

1. No painel do RestGo, obtenha o **host externo**, a **porta externa**, o nome do **banco**, o **usuário**, a **senha** e o modo **TLS PostgreSQL**. O acesso direto precisa estar habilitado para a rede do cliente.
2. Em **Nova conexão**, informe o DNS ou IP e a porta do PostgreSQL. Use o nome real do banco provisionado. A porta HTTP, o slug da API e a credencial Master não servem para essa conexão.
3. Mantenha **Verificar certificado e host** para validar a cadeia e o nome do servidor. Para uma autoridade certificadora privada, selecione o arquivo PEM da CA. O modo **Desativado** envia tráfego sem criptografia e deve ficar restrito a ambientes de teste ou redes internas confiáveis configuradas para esse modo.
4. **Testar** abre uma conexão temporária. **Conectar** inicia a sessão e carrega o catálogo. Marque **Salvar perfil** para guardar os dados da conexão sem a senha. O arquivo de preferências no Windows fica em `%LOCALAPPDATA%\Atentor\RestGO DBAdmin\config\settings.json`.
5. Expanda um schema e clique na tabela para ver colunas, tipos e chaves primárias. Clique duas vezes na tabela para abrir e executar uma prévia de até 200 linhas. O menu de contexto permite copiar o nome qualificado. Atualize o catálogo após alterar a estrutura.

## Trabalhar com SQL

| Ação | Atalho |
| --- | --- |
| Nova conexão | Ctrl + Shift + N |
| Nova consulta | Ctrl + N |
| Abrir ou salvar arquivo SQL em UTF-8 | Ctrl + O ou Ctrl + S |
| Salvar como | Ctrl + Shift + S |
| Executar seleção ou comando sob o cursor | Ctrl + Enter |
| Executar script inteiro | Ctrl + Shift + Enter |
| Solicitar cancelamento | Ctrl + . |
| Próxima aba ou aba anterior | Ctrl + Tab ou Ctrl + Shift + Tab |
| Fechar aba | Ctrl + W |
| Alternar explorador | Ctrl + B |
| Atualizar catálogo selecionado | F5 |
| Copiar célula selecionada | Ctrl + C |

O editor reconhece instruções separadas por ponto e vírgula, strings, identificadores entre aspas, comentários e corpos de funções entre delimitadores como `$$`. Para comandos complexos, selecione explicitamente o trecho desejado ou execute o script completo. O editor pressupõe `standard_conforming_strings = on`.

Cada conexão mantém uma única sessão do PostgreSQL. As abas vinculadas a ela compartilham transações, tabelas temporárias e parâmetros da sessão. Só uma operação pode rodar por vez nessa conexão. Para executar consultas independentes em paralelo, abra perfis diferentes. Confira o perfil no seletor antes de executar SQL.

**A grade é somente leitura.** O editor aceita SQL de escrita e de administração conforme as permissões do usuário. As alterações seguem a semântica do PostgreSQL. Para revisar uma alteração antes de efetivá-la, use `BEGIN` e depois `COMMIT` ou `ROLLBACK` na mesma conexão. A desconexão encerra a sessão e desfaz transações abertas. Se a sessão cair, reconecte manualmente e confira o estado do banco antes de reenviar SQL. A IDE não repete comandos automaticamente.

## Limites desta etapa

- O cliente exibe até 1.000 linhas, 100 conjuntos de resultados e aproximadamente 16 MiB por execução, somados entre todos os comandos. Um aviso identifica resultados parciais. O limite de exibição não restringe a execução nem a transferência do servidor. Use filtros ou `LIMIT` para consultas grandes.
- A ordenação pelo cabeçalho atua nas linhas recebidas. Clique duas vezes em uma célula para inspecionar o valor completo. A grade diferencia `NULL` de texto vazio.
- O histórico guarda na memória até 40 envios de até 256 KiB cada, incluindo comandos que falharam. O histórico e os resultados não são gravados no perfil. Scripts salvos pelo usuário contêm o texto digitado.
- O editor envia SQL diretamente ao servidor. Metacomandos do `psql` e os fluxos interativos `COPY FROM STDIN` e `COPY TO STDOUT` não são suportados. Estes dois fluxos encerram a sessão se enviados.
- A edição de linhas pela grade, o designer visual de tabelas e o autocomplete de catálogo ficam para as próximas etapas.

## Organização do workspace

| Crate | Responsabilidade |
| --- | --- |
| `app` | Janela, abas, atalhos, histórico e controle de sessões |
| `ui`, `theme` | Componentes de interface, conexão, temas e Lucide |
| `database`, `postgres` | Contratos, driver assíncrono, TLS, catálogo e cancelamento |
| `explorer` | Navegação, filtro e geração de prévias SQL |
| `sql-editor` | Edição, realce e identificação de comandos |
| `data-grid` | Visualização virtualizada, ordenação e cópia |
| `settings` | Persistência local de perfis e tema |

## Verificação

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

O teste de integração é optativo. Use apenas PostgreSQL descartável com permissão para criar schemas e pelo menos duas conexões. No exemplo, o Docker publica uma porta exclusivamente em loopback. O script usa uma senha aleatória temporária e remove somente o contêiner que criou.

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
    cargo test --locked -p restgo-postgres --test native -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'Falha na integração PostgreSQL.' }
    cargo run --locked --example smoke
    if ($LASTEXITCODE -ne 0) { throw 'Falha na interface nativa.' }
} finally {
    docker stop $container
    Remove-Item Env:PGPASSWORD
}
```

O exemplo `smoke` abre a janela nativa, usa apenas loopback, executa comandos e testa o cancelamento. As capturas ficam em `target/smoke`. Para repetir em 800 × 550, defina `$env:DBADMIN_SMALL = '1'` antes de executá-lo. As imagens dessa execução ficam em `target/smoke-small`.

Para exercitar a integração com TLS, configure um servidor de teste com certificado apropriado e execute apenas o teste `native` com `PGSSLMODE=verify-full`, `PGHOST` correspondente ao certificado e `PGSSLROOTCERT` apontando para a CA PEM. Opcionalmente, `DBADMIN_TEST_MISMATCH_HOST` indica um segundo endereço do mesmo servidor ausente no certificado para validar a rejeição.
