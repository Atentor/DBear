# Build and verify the portable Windows package locally. Nothing is uploaded.
[CmdletBinding()]
param(
    [string]$SignedBinary,
    [ValidatePattern('^DBear-[a-zA-Z0-9_-]+\.zip$')]
    [string]$ArchiveName = 'DBear-portable.zip'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if ($SignedBinary) {
        $binary = (Resolve-Path -LiteralPath $SignedBinary).Path
        if ((Get-Item -LiteralPath $binary).VersionInfo.ProductName -cne 'DBear') {
            throw 'Expected the DBear executable.'
        }
        node ./scripts/update-signature.mjs verify $binary
        if ($LASTEXITCODE -ne 0) { throw 'Invalid DBear update signature.' }
    } else {
        if ($env:DBEAR_UPDATE_PUBLIC_KEY) {
            throw 'Manual builds must not set DBEAR_UPDATE_PUBLIC_KEY.'
        }
        if (-not (rustc -vV | Select-String '^host: x86_64-pc-windows-msvc$')) {
            throw 'Use the Windows x64 MSVC toolchain.'
        }
        # Read Cargo's output path, including custom target directories.
        $build = cargo build --locked --release --bin DBear --message-format=json-render-diagnostics
        if ($LASTEXITCODE -ne 0) { throw 'DBear build failed.' }
        $binary = $build | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'DBear' -and $_.executable } |
            Select-Object -ExpandProperty executable
    }
    if (-not $binary -or [IO.Path]::GetFileName($binary) -cne 'DBear.exe') {
        throw 'Missing Windows executable.'
    }
    $files = @(
        $binary, "$root\docs\LEIA-ME.txt", "$root\docs\mysql.md", "$root\docs\sql-server.md", "$root\docs\depuracao.md",
        "$root\docs\oracle-legado.md", "$root\docs\oracle-autenticacao.md",
        "$root\THIRD_PARTY_NOTICES.md", "$root\vendor\oracledb\LICENSE-DES.txt"
    )
    $zip = Join-Path (Split-Path -Parent $binary) $ArchiveName
    Compress-Archive -LiteralPath $files -DestinationPath $zip -CompressionLevel Optimal -Force
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $package = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        if ($package.Entries.Count -ne $files.Count) { throw 'Unexpected ZIP contents.' }
        foreach ($file in $files) {
            $stream = $package.GetEntry([IO.Path]::GetFileName($file)).Open()
            try {
                $packed = Get-FileHash -InputStream $stream -Algorithm SHA256
                if ($packed.Hash -ne (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash) {
                    throw "ZIP verification failed for $file."
                }
            } finally { $stream.Dispose() }
        }
    } finally { $package.Dispose() }
    Get-FileHash -LiteralPath $binary,$zip -Algorithm SHA256
} finally {
    Pop-Location
}
