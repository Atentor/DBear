# Two local, unsigned DBear fixtures exercise the Windows file swap. Separately
# check Authenticode trust and publisher pinning with the SDK's signed SignTool.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$before = @{}
foreach ($key in @('DBEAR_RELEASE_TAG','DBEAR_PUBLISHER_SHA256','DBEAR_TEST_PACKAGES','DBEAR_TEST_TRUSTED_FILE','DBEAR_TEST_TRUSTED_SHA256')) {
    $before[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
$dir = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("dbear-update-" + [guid]::NewGuid().ToString('N')))
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $env:DBEAR_TEST_PACKAGES = $dir.FullName
    $tool = Get-ChildItem (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin\*\x64\signtool.exe') |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
    if (-not $tool) { throw 'Install the Windows SDK signing tools.' }
    $env:DBEAR_TEST_TRUSTED_FILE = $tool.FullName
    $signature = Get-AuthenticodeSignature -LiteralPath $tool.FullName
    if ($signature.Status -ne 'Valid' -or $signature.SignatureType -ne 'Authenticode') {
        throw 'The test needs an SDK SignTool with a valid embedded signature.'
    }
    $env:DBEAR_TEST_TRUSTED_SHA256 = $signature.SignerCertificate.GetCertHashString('SHA256')
    foreach ($tag in @('v0.1.0','v0.1.1')) {
        $env:DBEAR_RELEASE_TAG = $tag
        $build = cargo build --locked --bin DBear --message-format=json-render-diagnostics
        if ($LASTEXITCODE -ne 0) { throw 'Building the local update fixtures failed.' }
        $exe = $build | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'DBear' -and $_.executable } |
            Select-Object -ExpandProperty executable
        if ($tag -eq 'v0.1.0') {
            Copy-Item -LiteralPath $exe -Destination $dir.FullName
        } else {
            Compress-Archive -LiteralPath $exe -DestinationPath (Join-Path $dir.FullName 'DBear-portable.zip') -CompressionLevel Fastest
        }
    }
    Remove-Item Env:DBEAR_RELEASE_TAG
    # Supply a valid pin to the test binary so rejecting unsigned fixtures
    # exercises Windows trust rather than the missing-policy fallback.
    $env:DBEAR_PUBLISHER_SHA256 = $env:DBEAR_TEST_TRUSTED_SHA256
    cargo test --locked -p dbear --bin DBear -- --ignored two_release_packages verifies_windows_signature_and_rejects_another_publisher
    if ($LASTEXITCODE -ne 0) { throw 'Signature validation, installation or rollback failed.' }
} finally {
    Pop-Location
    foreach ($key in $before.Keys) { [Environment]::SetEnvironmentVariable($key, $before[$key], 'Process') }
    foreach ($name in @('DBear.exe','DBear-portable.zip')) {
        Remove-Item -LiteralPath (Join-Path $dir.FullName $name) -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $dir.FullName
}
