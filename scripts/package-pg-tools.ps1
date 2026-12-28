# Prepare a local GitHub Releases asset from a verified DBear installation.
# Nothing is uploaded. The runtime accepts only the files pinned in the app.
param(
    [Parameter(Mandatory)][ValidateRange(15,19)][int]$Major,
    [string]$Bin = "$env:LOCALAPPDATA\DBear\tools\postgresql\$Major\bin"
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$packages = Get-Content -LiteralPath "$root\crates\app\src\pg_tools.json" -Raw | ConvertFrom-Json
$package = $packages."$Major"
$dir = Join-Path $root "target\postgresql-tools-$($package.version)"
$files = foreach ($entry in $package.files) {
    $path = Join-Path $Bin $entry.name
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $entry.sha256) {
        throw "SHA-256 inválido em $path"
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notlike 'CN=EnterpriseDB Corporation,*') {
        throw "Assinatura inválida em $path"
    }
    $path
}
[void][IO.Directory]::CreateDirectory($dir)
$zip = Join-Path $dir 'pgsql-windows-x64.zip'
Compress-Archive -LiteralPath $files -DestinationPath $zip
Get-FileHash -LiteralPath $zip -Algorithm SHA256
