# Distribuição do DBear para Windows x64

O [workflow de release](../.github/workflows/release-windows.yml) oferece dois estágios. O piloto recebe um ZIP para instalação manual. A promoção da mesma publicação para estável libera a atualização automática para as instalações elegíveis.

## Primeira instalação assinada

As versões antigas do atualizador não têm a nova política de assinatura. Para adotar a verificação desde a primeira instalação, obtenha do responsável pela distribuição a impressão digital SHA-256 do certificado por um canal de confiança independente do download. Extraia o ZIP em uma pasta nova e confira o executável antes de abri-lo.

```powershell
$esperado = Read-Host 'SHA-256 autorizado do certificado do editor'
$assinatura = Get-AuthenticodeSignature -LiteralPath .\DBear.exe
if ($esperado -notmatch '\A[0-9a-f]{64}\z' -or $assinatura.Status -ne 'Valid' -or
    $assinatura.SignatureType -ne 'Authenticode' -or
    $assinatura.SignerCertificate.GetCertHashString('SHA256') -ne $esperado) {
    throw 'Não foi possível confirmar o editor do DBear.'
}
$assinatura.SignerCertificate.Subject
```

O [Get-AuthenticodeSignature](https://learn.microsoft.com/powershell/module/microsoft.powershell.security/get-authenticodesignature) identifica o certificado do arquivo. No aplicativo, o [WinVerifyTrust](https://learn.microsoft.com/windows/win32/api/wintrust/nf-wintrust-winverifytrust) valida a assinatura incorporada com verificação de revogação. O DBear também exige que a impressão digital do certificado do assinante corresponda a uma das autorizadas na compilação em uso. Em redes que impedem a verificação da cadeia, a troca pode ser recusada. Consulte a mensagem na barra inferior.

## Configuração do repositório

Restrinja a criação de tags de distribuição e proteja o [ambiente do GitHub Actions](https://docs.github.com/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments) `windows-signing`. Restrinja o ambiente às tags aprovadas e habilite revisão antes da assinatura onde o plano do GitHub permitir. Revise o commit da tag, inclusive o workflow e os scripts, antes de autorizar acesso à chave.

| Configuração | Uso |
|---|---|
| Variável do repositório `DBEAR_PUBLISHER_SHA256` | SHA-256 do certificado público de assinatura em formato DER, com 64 dígitos hexadecimais. A primeira impressão identifica o certificado usado para assinar. Separe outras impressões autorizadas com vírgula e sem espaços. |
| Variável `DBEAR_TIMESTAMP_URL` | URL HTTPS do serviço RFC 3161 fornecido pelo editor ou pela autoridade certificadora. |
| Variável opcional do repositório `DBEAR_SIGNING_RUNNER` | Rótulo exclusivo de um executor Windows x64 dedicado, com Windows SDK e o certificado de assinatura acessível em `Cert:\CurrentUser\My` pelo provedor de chaves do Windows. Sem essa variável, o workflow usa `windows-2025`. |
| Segredos do ambiente `DBEAR_SIGNING_PFX` e `DBEAR_SIGNING_PASSWORD` | Apenas no executor descartável hospedado pelo GitHub, se a política da chave permitir exportação. Use PFX em Base64 e sua senha. Com chave gerenciada pelo provedor do Windows, mantenha ambos ausentes. |

Obtenha a impressão do certificado público com `Get-FileHash -Algorithm SHA256 -LiteralPath .\editor.cer` se o arquivo contiver apenas o certificado em DER. Para um certificado instalado, use `$cert.GetCertHashString('SHA256')`. A lista compilada no aplicativo é pública. A chave privada fica fora do código, do artefato e do ZIP. O [SignTool](https://learn.microsoft.com/windows/win32/seccrypto/signtool) assina o executável e aplica carimbo de tempo com SHA-256. O seletor `/sha1` do SignTool serve para localizar na loja o certificado que o script já conferiu por SHA-256.

Na rotação planejada, publique primeiro uma versão de transição assinada com o certificado atual e inclua também o novo na lista. Espere a adoção dessa versão antes de colocar o novo certificado em primeiro lugar. Mantenha o anterior na lista durante a janela de reversão, desde que continue confiável. Instalações que perderem a transição precisam de instalação manual verificada. Se houver comprometimento, retire a confiança no certificado afetado e distribua uma versão verificada por canal independente.

## Testes e promoção

1. Execute `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` e `cargo test --workspace --locked`. Para validar o atualizador no Windows, execute `.\scripts\test-windows-update.ps1` com o Windows SDK instalado. O teste confirma uma assinatura real do SDK e rejeita um editor diferente. Duas compilações de teste sem assinatura exercitam a recusa pelo validador e a troca e reversão de arquivos por um caminho exclusivo dos testes. Esses testes não assinam o DBear.
2. Execute `.\scripts\test-oracle.ps1 -ReleaseChecks` com Docker. O script usa Oracle Free e PostgreSQL em contêineres descartáveis e cobre, entre outros casos, o editor, o designer, a grade, o cancelamento e o CSV. A homologação do cliente OCI legado segue a [matriz específica](oracle-legado.md).
3. Envie uma tag crescente `vX.Y.Z`. O workflow executa os testes acima, assina o executável e compara cada entrada do ZIP com o arquivo de origem. O pacote de desenvolvimento gerado por `.\scripts\package-portable.ps1` continua disponível localmente sem credenciais e sem assinatura oficial.
4. Durante a pré-release, teste o ZIP publicado em uma pasta separada com contas de privilégios mínimos e dados recuperáveis. Registre versões dos bancos e drivers, tempos, volume dos resultados, uso de memória, erros, interrupções e recuperação das abas. Guarde o SHA-256 do ZIP testado e valide o retorno à última versão confiável.
5. Após a aprovação do piloto, confira novamente o SHA-256 do ZIP publicado e remova a marca de pré-release na mesma publicação. Também é possível usar [`gh release edit`](https://cli.github.com/manual/gh_release_edit) com `--prerelease=false --latest`. Mantenha o ZIP original. Um novo binário requer uma nova tag e um novo piloto.

## Reversão

Para suspender novas instalações automáticas, marque a publicação com problema como pré-release. Isso não altera instalações concluídas nem downloads que já tenham começado.

Feche as janelas do DBear, execute `.\DBear.exe --rollback` na pasta da instalação e confirme. A restauração exige `DBear.exe.bak` de uma versão inferior com assinatura válida e editor autorizado. A versão retirada passa a ocupar o arquivo `DBear.exe.bak`. Abra o DBear novamente. A barra inferior indica a pausa das atualizações. Quando a distribuição estiver liberada, remova `DBear.exe.updates-paused` e reabra o programa.

Se o executável não iniciar ou se a cópia anterior não passar pelas verificações, instale manualmente um ZIP confiável em outra pasta e siga a verificação da primeira instalação. A reversão afeta o programa. Ela não desfaz alterações feitas nos bancos de dados.
