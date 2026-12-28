# Embedded in DBear. The working directory is a fresh directory on the cache volume.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$work = (Get-Location).Path
$cache = Join-Path (Split-Path $work -Parent) 'bin'
$bin = Join-Path $work 'bin'
$utf8 = [Text.UTF8Encoding]::new($false)

function Report-InstallationProgress([int]$percent, [string]$message) {
    [IO.File]::WriteAllText((Join-Path $work 'progress'), "$percent|$message", $utf8)
}

function Test-ToolCache {
    if (!(Test-Path -LiteralPath $cache -PathType Container)) { return $false }
    if ((Get-Item -LiteralPath $cache -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'A pasta dos utilitários é um link. Selecione uma instalação local.'
    }
    if (@(Get-ChildItem -LiteralPath $cache -Force).Count -ne $package.files.Count) { return $false }
    foreach ($entry in $package.files) {
        $file = Join-Path $cache $entry.name
        if (!(Test-Path -LiteralPath $file -PathType Leaf)) { return $false }
        $info = Get-Item -LiteralPath $file -Force
        if ($info.Length -ne $entry.size -or ($info.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
        if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $entry.sha256) { return $false }
    }
    return $true
}

function Read-ToolFile($entry, [IO.Stream]$stream) {
    $path = Join-Path $bin $entry.name
    try {
        $bytes = [byte[]]::new($entry.size)
        $position = 0
        while ($position -lt $bytes.Length) {
            $count = $stream.Read($bytes, $position, $bytes.Length - $position)
            if (!$count) { throw "Arquivo incompleto. $($entry.name)" }
            $position += $count
        }
        if ($stream.ReadByte() -ne -1) { throw "Arquivo maior que o esperado. $($entry.name)" }
        [IO.File]::WriteAllBytes($path, $bytes)
    } finally { $stream.Dispose() }
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $entry.sha256) {
        throw "SHA-256 inválido. $($entry.name)"
    }
}

function Get-ToolBytes([string]$url, $entry) {
    $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::Get, $url)
    if ($entry) {
        $request.Headers.Range = [Net.Http.Headers.RangeHeaderValue]::new($entry.offset, ($entry.offset + $entry.length - 1))
    }
    $response = $null
    try {
        $response = $client.SendAsync($request).GetAwaiter().GetResult()
        if (!$response.IsSuccessStatusCode) { throw "HTTP $([int]$response.StatusCode)" }
        $bytes = $response.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
        if ($entry -and ([int]$response.StatusCode -ne 206 -or $bytes.Length -ne $entry.length)) {
            throw 'O servidor não entregou o trecho solicitado do pacote.'
        }
        return ,$bytes
    } finally {
        $request.Dispose()
        if ($response) { $response.Dispose() }
    }
}

try {
    $package = Get-Content -LiteralPath (Join-Path $work 'package.json') -Raw | ConvertFrom-Json
    $version = $package.version
    Report-InstallationProgress 2 'Verificando utilitários locais…'
    if (Test-ToolCache) { exit 0 }
    [void][IO.Directory]::CreateDirectory($bin)
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.Net.Http
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $client = [Net.Http.HttpClient]::new()
    $client.MaxResponseContentBufferSize = 12MB
    $client.Timeout = [TimeSpan]::FromSeconds(12)
    $client.DefaultRequestHeaders.UserAgent.ParseAdd('DBear/1.0')
    Report-InstallationProgress 5 "Buscando PostgreSQL $version no GitHub…"
    $archive = $null
    try {
        $zipBytes = Get-ToolBytes "https://github.com/Atentor/RestGO_DBAdmin/releases/download/postgresql-tools-$version/pgsql-windows-x64.zip" $null
        $archive = [IO.Compression.ZipArchive]::new([IO.MemoryStream]::new($zipBytes))
    } catch {
        # Private or unpublished release. Fetch only the pinned DEFLATE streams
        # from the original EDB archive, never the whole server distribution.
        $archive = $null
    }
    $index = 0
    foreach ($entry in $package.files) {
        $percent = 10 + 68 * $index / $package.files.Count
        if ($archive) {
            Report-InstallationProgress $percent "Extraindo $($entry.name)…"
            $item = $archive.GetEntry($entry.name)
            if (!$item -or $item.Length -ne $entry.size) { throw "Pacote incompleto. $($entry.name)" }
            Read-ToolFile $entry $item.Open()
        } else {
            Report-InstallationProgress $percent "Baixando $($entry.name) da EDB…"
            $bytes = Get-ToolBytes "https://get.enterprisedb.com/postgresql/postgresql-$version-windows-x64-binaries.zip" $entry
            $stream = [IO.Compression.DeflateStream]::new([IO.MemoryStream]::new($bytes), [IO.Compression.CompressionMode]::Decompress)
            Read-ToolFile $entry $stream
        }
        $index++
    }
    if ($archive) { $archive.Dispose() }
    $client.Dispose()
    Report-InstallationProgress 80 'Verificando assinaturas digitais…'
    foreach ($entry in $package.files) {
        $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $bin $entry.name)
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notlike 'CN=EnterpriseDB Corporation,*') {
            throw "Assinatura inválida. $($entry.name)"
        }
    }
    Report-InstallationProgress 95 'Conferindo os utilitários…'
    foreach ($tool in 'pg_dump.exe','pg_restore.exe') {
        $output = & (Join-Path $bin $tool) --version
        if ($LASTEXITCODE -ne 0 -or !$output.EndsWith($version.Split('-')[0])) {
            throw "Não foi possível executar $tool. Confira o runtime do Visual C++ x64."
        }
    }
    if (Test-Path -LiteralPath $cache) {
        if (Test-ToolCache) { exit 0 }
        # Preserve a damaged/older installation for diagnosis. Only replace
        # directories managed by DBear, never a manual selection.
        if (!(Test-Path -LiteralPath (Join-Path (Split-Path $work -Parent) '.dbear'))) {
            throw 'Pasta de destino já ocupada. Escolha a pasta bin manualmente.'
        }
        [IO.Directory]::Move($cache, "$cache.old-$([guid]::NewGuid().ToString('N'))")
    }
    [IO.File]::WriteAllText((Join-Path (Split-Path $work -Parent) '.dbear'), $version)
    [IO.Directory]::Move($bin, $cache)
    exit 0
} catch {
    [IO.File]::WriteAllText((Join-Path $work 'error'), $_.Exception.Message, $utf8)
    exit 1
}
