# Distribuição do DBear para Windows x64

O [workflow de release](../.github/workflows/release-windows.yml) testa o commit da tag no Windows e executa as integrações com PostgreSQL e Oracle. Para uma tag nova, a aprovação do ambiente `windows-signing` autoriza a assinatura e a publicação conjunta de `DBear.exe`, do AppImage Linux e dos DMGs macOS para Intel e Apple Silicon. **Confira o commit antes de aprovar.** Uma tag estável disponibiliza o executável para atualização automática assim que a publicação termina.

| Ação | Resultado |
|---|---|
| Enviar uma nova tag `vX.Y.Z` ou `X.Y.Z` | Versão estável assinada no GitHub Releases |
| Enviar uma nova tag com sufixo, como `v0.2.0-rc.1` | Pré-release para homologação, ignorada pelo atualizador |
| Executar **Run workflow** em `main` para uma tag existente | `DBear.exe` sem assinatura, disponível apenas no Actions |

## Primeira instalação assinada

Quem usa uma versão que ainda atualiza por ZIP ou uma compilação manual precisa baixar e verificar o novo `DBear.exe` oficial estável uma vez. A partir dele, o DBear usa a chave pública incorporada durante a compilação para conferir a assinatura Ed25519 de cada novo executável. A verificação do projeto dispensa certificado de assinatura do Windows e carimbo de tempo. O Windows pode exibir o aplicativo como de editor desconhecido.

1. Obtenha a chave pública do projeto por um canal confiável, independente do download. A chave deve ter 64 dígitos hexadecimais, com as letras em minúsculas. Use uma cópia confiável do [script de verificação](../scripts/update-signature.mjs). Se não puder confirmar a chave ou a origem do script, interrompa a instalação.
2. Baixe `DBear.exe` da [versão estável](https://github.com/Atentor/DBear/releases) e salve na pasta de instalação. Para copiar em `Program Files`, autorize a gravação quando o Windows solicitar.
3. Com Node.js instalado, abra uma nova janela do PowerShell na raiz da cópia confiável do repositório e execute os comandos abaixo. Informe o caminho completo do executável baixado.

   ```powershell
   & {
       $ErrorActionPreference = 'Stop'
       $env:DBEAR_UPDATE_PUBLIC_KEY = Read-Host 'Chave pública do projeto em hexadecimal'
       $executavel = Read-Host 'Caminho completo de DBear.exe'
       node .\scripts\update-signature.mjs verify $executavel
       if ($LASTEXITCODE -ne 0) { throw 'Falha ao verificar a assinatura do DBear.' }
       Write-Output 'Assinatura válida'
   }
   ```

4. Feche a janela do PowerShell. Abra `DBear.exe` somente se a verificação terminar com **Assinatura válida**. Para atualizar uma instalação existente, feche o DBear e copie o executável verificado sobre o anterior. Mantenha o nome do arquivo. As próximas verificações ocorrem no próprio DBear e dispensam Node.js.

A assinatura do projeto autentica o executável. O atualizador também confere o tamanho e o SHA-256 informados pelo GitHub. A atualização automática exige uma compilação oficial de tag estável com a chave pública incorporada.

## Atualização em pastas protegidas

Quando o Windows nega a gravação na pasta do programa, o DBear prepara o arquivo na pasta temporária do usuário e verifica a assinatura e a versão antes de solicitar autorização pelo UAC. Apenas uma segunda instância do DBear instalado recebe a elevação. Ela confere novamente a assinatura, copia o arquivo para a pasta de instalação, valida a cópia e troca o executável mantendo o backup. Essa instância encerra sem abrir a IDE ou carregar os perfis.

Ao cancelar, a versão instalada permanece em uso. Clique em **Autorizar atualização** na barra inferior ou reabra a IDE para tentar novamente. Em instalações protegidas até a versão 0.3.2, faça a primeira troca manual conforme descrito acima. Para usar `--rollback` em uma pasta protegida, abra o PowerShell como administrador.

## Gerar o executável manual de uma tag existente

1. Em [Actions → Release do DBear](https://github.com/Atentor/DBear/actions/workflows/release-windows.yml), clique em **Run workflow** na branch padrão `main`.
2. Informe a tag existente, por exemplo `v0.1.3`. O workflow usa o mesmo commit da tag nos testes e na compilação, sem mover a tag.
3. Aguarde a conclusão dos testes do Windows, PostgreSQL e Oracle. Baixe o artefato `DBear.exe` no resumo da execução. Compare `Get-FileHash .\DBear.exe -Algorithm SHA256` com o hash da compilação exibido no resumo.

A execução manual disponibiliza um executável **sem assinatura e sem atualização automática** apenas no GitHub Actions. O hash permite conferir a integridade do arquivo baixado.

## Configuração do repositório

Proteja a criação das tags de distribuição. Em **Settings → Environments**, configure o ambiente `windows-signing`, restrinja o acesso às tags de distribuição e exija a aprovação de um responsável. Configure a variável e o segredo nos respectivos escopos antes de enviar a primeira tag.

| Onde configurar no GitHub | Nome | Conteúdo |
|---|---|---|
| **Settings → Secrets and variables → Actions → Variables** do repositório | `DBEAR_UPDATE_PUBLIC_KEY` | Chave pública Ed25519 bruta de 32 bytes, representada por 64 dígitos hexadecimais com letras minúsculas |
| **Settings → Environments → windows-signing → Environment secrets** | `DBEAR_UPDATE_PRIVATE_KEY` | Chave privada Ed25519 correspondente, em PKCS#8 DER codificado em Base64 |

O [script de assinatura](../scripts/update-signature.mjs) usa o módulo de criptografia nativo do Node.js. O workflow fornece a chave privada apenas à etapa de assinatura do ambiente protegido. A compilação e a verificação usam apenas a chave pública. Mantenha a chave privada fora do repositório, dos logs e dos artefatos. Se a configuração estiver incompleta ou as chaves forem incompatíveis, a publicação é interrompida. Corrija a configuração antes de repetir a execução.

### Recuperação da chave

Mantenha uma cópia de recuperação da chave privada em um cofre seguro, separado do GitHub, com acesso restrito e um procedimento de restauração testado. Se perder o segredo do ambiente, recupere a mesma chave e confira a correspondência com a chave pública autorizada antes de voltar a assinar.

Evite trocar o par de chaves a cada versão. Instalações existentes só aceitam executáveis assinados com a chave em que já confiam. Se houver suspeita de exposição da chave privada, suspenda as publicações, bloqueie o acesso ao segredo e comunique os usuários por um canal confiável. Sem uma chave de confiança recuperável, a migração exige nova instalação manual com a nova chave pública confirmada por canal independente.

## Testes e publicação

1. Execute `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` e `cargo test --workspace --locked`. No Windows com Node.js, execute `.\scripts\test-windows-update.ps1` em uma sessão sem a variável `DBEAR_UPDATE_PRIVATE_KEY`. O teste gera um par de chaves temporário a cada execução, verifica a instalação e a reversão e testa a rejeição de uma assinatura alterada.
2. Execute `.\scripts\test-oracle.ps1 -ReleaseChecks` com Docker. O script usa Oracle Free e PostgreSQL em contêineres descartáveis e cobre o editor, o designer, a grade, o cancelamento e o CSV. A homologação do cliente OCI legado segue a [matriz específica](oracle-legado.md).
3. Se precisar de um piloto, envie primeiro uma tag com sufixo, como `v0.2.0-rc.1`. Teste essa pré-release em uma pasta separada com dados recuperáveis e contas de privilégios mínimos. Siga o [roteiro de homologação](homologacao.md).
4. Para a distribuição automática, crie uma nova tag estável crescente no commit aprovado. Use `vX.Y.Z` ou `X.Y.Z`, com cada número entre 0 e 65535. Use uma única tag por versão. Alterar a classificação da pré-release no GitHub não remove o sufixo da tag e não habilita a atualização.
5. Para cada tag enviada, aguarde os testes. Em **Actions → Review deployments**, confira o identificador do commit, o workflow e o script de assinatura. Aprove o ambiente `windows-signing` uma vez para essa execução. A assinatura, a verificação e a publicação seguem automaticamente.
6. Confira a classificação da versão em Releases e o arquivo `DBear.exe`. Registre o commit, o hash do executável e o resultado da homologação. Se o binário precisar mudar, publique uma nova versão.

Para gerar o pacote local de desenvolvimento, execute `.\scripts\package-portable.ps1` numa sessão sem credenciais de produção e sem a variável `DBEAR_UPDATE_PUBLIC_KEY`. O envio de uma tag `postgresql-tools-*` é reservado aos utilitários de backup e não dispara a publicação do DBear.

## Reversão

Para suspender novas instalações automáticas, marque a publicação com problema como pré-release. Isso não altera instalações concluídas nem downloads que já tenham começado.

Feche as janelas do DBear, execute `.\DBear.exe --rollback` na pasta da instalação e confirme. A restauração exige que `DBear.exe.bak` contenha uma versão anterior válida assinada com a mesma chave do projeto. A versão retirada passa a ocupar o arquivo `DBear.exe.bak`. Abra o DBear novamente. A barra inferior indica a pausa das atualizações. Quando a distribuição estiver liberada, remova `DBear.exe.updates-paused` e reabra o programa.

Se o executável não iniciar ou se a cópia anterior não passar pelas verificações, instale manualmente um executável oficial em outra pasta e siga a [verificação da primeira instalação](#primeira-instalação-assinada). A reversão troca a versão do programa e preserva as alterações feitas nos bancos de dados.
