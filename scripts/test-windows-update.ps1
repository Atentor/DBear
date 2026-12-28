# Exercise the real Windows verifier, swap and rollback with two disposable releases.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
if ($env:DBEAR_UPDATE_PRIVATE_KEY) { throw 'Run tests without signing credentials.' }
$before = @{}
foreach ($key in @('DBEAR_RELEASE_TAG','DBEAR_UPDATE_PUBLIC_KEY','DBEAR_TEST_PACKAGES')) {
    $before[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
$dir = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("dbear-update-" + [guid]::NewGuid().ToString('N')))
$next = Join-Path $dir.FullName 'next'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $env:DBEAR_TEST_PACKAGES = $dir.FullName
    $null = New-Item -ItemType Directory -Path $next
    $keys = node ./scripts/update-signature.mjs test-key | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0 -or !$keys.publicKey -or !$keys.privateKey) { throw 'Missing test key pair.' }
    $env:DBEAR_UPDATE_PUBLIC_KEY = $keys.publicKey
    foreach ($tag in @('v0.1.0','v0.1.1')) {
        $env:DBEAR_RELEASE_TAG = $tag
        $build = cargo build --locked --bin DBear --message-format=json-render-diagnostics
        if ($LASTEXITCODE -ne 0) { throw 'Building the local update fixtures failed.' }
        $exe = $build | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'DBear' -and $_.executable } |
            Select-Object -ExpandProperty executable
        $destination = if ($tag -eq 'v0.1.0') { $dir.FullName } else { $next }
        $copy = Join-Path $destination 'DBear.exe'
        Copy-Item -LiteralPath $exe -Destination $copy
        try {
            $env:DBEAR_UPDATE_PRIVATE_KEY = $keys.privateKey
            node ./scripts/update-signature.mjs sign $copy
            if ($LASTEXITCODE -ne 0) { throw 'Signing a local update fixture failed.' }
        } finally {
            Remove-Item Env:DBEAR_UPDATE_PRIVATE_KEY -ErrorAction SilentlyContinue
        }
        node ./scripts/update-signature.mjs verify $copy
        if ($LASTEXITCODE -ne 0) { throw 'The signed fixture failed verification.' }
    }
    Compress-Archive -LiteralPath $copy -DestinationPath (Join-Path $dir.FullName 'DBear-portable.zip') -CompressionLevel Fastest
    Remove-Item Env:DBEAR_RELEASE_TAG
    cargo test --locked -p dbear --bin DBear -- --ignored two_release_packages
    if ($LASTEXITCODE -ne 0) { throw 'Signature validation, installation or rollback failed.' }
} finally {
    Pop-Location
    foreach ($key in $before.Keys) { [Environment]::SetEnvironmentVariable($key, $before[$key], 'Process') }
    foreach ($name in @('DBear.exe','DBear-portable.zip','next\DBear.exe','next')) {
        Remove-Item -LiteralPath (Join-Path $dir.FullName $name) -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $dir.FullName
}
