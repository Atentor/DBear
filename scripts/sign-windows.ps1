# Sign only a release artifact. No Cargo build or publishing runs with credentials.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Binary)
$ErrorActionPreference = 'Stop'
$file = (Resolve-Path -LiteralPath $Binary).Path
if ([IO.Path]::GetFileName($file) -cne 'DBear.exe' -or
    (Get-Item -LiteralPath $file).VersionInfo.ProductName -cne 'DBear') {
    throw 'Expected a DBear release binary.'
}
if ($env:DBEAR_PUBLISHER_SHA256 -notmatch '\A[0-9a-f]{64}(,[0-9a-f]{64})*\z') {
    throw 'Set DBEAR_PUBLISHER_SHA256 to the allowed certificate fingerprints.'
}
$expected = ($env:DBEAR_PUBLISHER_SHA256 -split ',')[0]
$timestamp = [Uri]$env:DBEAR_TIMESTAMP_URL
if (-not $timestamp.IsAbsoluteUri -or $timestamp.Scheme -ne 'https') {
    throw 'Configure DBEAR_TIMESTAMP_URL with the HTTPS RFC 3161 service of the publisher.'
}
$tool = Get-ChildItem (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin\*\x64\signtool.exe') |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (-not $tool) { throw 'Install the Windows SDK signing tools.' }

# A dedicated runner can use a certificate backed by a KSP. A PFX is permitted
# only in a fresh GitHub-hosted VM and is never passed on the command line.
if ($env:DBEAR_SIGNING_PFX) {
    if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or -not $env:DBEAR_SIGNING_PASSWORD) {
        throw 'A PFX requires an ephemeral GitHub-hosted runner and a password.'
    }
    $temp = Join-Path $env:RUNNER_TEMP ("dbear-" + [guid]::NewGuid().ToString('N') + '.pfx')
    try {
        [IO.File]::WriteAllBytes($temp, [Convert]::FromBase64String($env:DBEAR_SIGNING_PFX))
        $password = ConvertTo-SecureString $env:DBEAR_SIGNING_PASSWORD -AsPlainText -Force
        Import-PfxCertificate -FilePath $temp -CertStoreLocation Cert:\CurrentUser\My -Password $password | Out-Null
    } finally {
        if ($password) { $password.Dispose() }
        if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Force }
    }
}
Remove-Item Env:DBEAR_SIGNING_PASSWORD,Env:DBEAR_SIGNING_PFX -ErrorAction SilentlyContinue
$certs = @(Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
    Where-Object { $_.HasPrivateKey -and $_.GetCertHashString('SHA256') -eq $expected })
if ($certs.Count -ne 1) { throw 'Expected one authorized code-signing certificate with a private key.' }
# SignTool names the store selector /sha1. The cert was selected above by
# SHA-256. File and RFC 3161 timestamp digests both use SHA-256.
& $tool.FullName sign /sha1 $certs[0].Thumbprint /fd SHA256 /tr $timestamp.AbsoluteUri /td SHA256 $file
if ($LASTEXITCODE -ne 0) { throw 'Code signing or timestamping failed.' }
& $tool.FullName verify /pa /all /tw $file
if ($LASTEXITCODE -ne 0) { throw 'The signed executable did not pass Windows verification.' }
