# PostgreSQL 18 on an ephemeral Linux/amd64 container. No existing server or
# user profile is used. Keep the debugger package matched to the Debian image.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$url = 'https://apt.postgresql.org/pub/repos/apt/pool/main/p/pldebugger/postgresql-18-pldebugger_1.11-1.pgdg12+1_amd64.deb'
$sha256 = 'd57d9ef43239e15470d4302862278eb4f5aae3ef8c170a9bf8784b20ea901fd9'
$package = [IO.Path]::GetTempFileName()
$container = $null
$prior = @{}
foreach ($key in @('PGHOST','PGPORT','PGDATABASE','PGUSER','PGPASSWORD','PGSSLMODE','POSTGRES_PASSWORD')) {
    $prior[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $package -TimeoutSec 60
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $package).Hash -ne $sha256) {
        throw 'Unexpected SHA-256 for the pldebugger test package.'
    }
    $env:PGHOST = '127.0.0.1'
    $env:PGUSER = 'postgres'
    $env:PGDATABASE = 'postgres'
    $env:PGSSLMODE = 'disable'
    $env:POSTGRES_PASSWORD = [guid]::NewGuid().ToString('N')
    $env:PGPASSWORD = $env:POSTGRES_PASSWORD
    $boot = 'dpkg -i /tmp/debug.deb && exec docker-entrypoint.sh postgres -c shared_preload_libraries=plugin_debugger'
    $container = docker run --detach --rm --platform linux/amd64 --publish '127.0.0.1::5432' --env POSTGRES_PASSWORD --mount "type=bind,source=$package,target=/tmp/debug.deb,readonly" --entrypoint sh postgres:18-bookworm -ec $boot
    if ($LASTEXITCODE -ne 0 -or !$container) { throw 'Docker failed to start the test database.' }
    $env:PGPORT = (docker port $container 5432/tcp).Split(':')[-1]
    $until = [DateTime]::UtcNow.AddMinutes(2)
    do {
        Start-Sleep -Seconds 1
        if ([DateTime]::UtcNow -gt $until) { throw 'PostgreSQL did not become ready.' }
        docker exec $container pg_isready -h 127.0.0.1 -U postgres | Out-Null
    } until ($LASTEXITCODE -eq 0)
    # Exercise a relocated API as well as the application's normal search path.
    'CREATE SCHEMA "Debugger Schema"; CREATE EXTENSION pldbgapi SCHEMA "Debugger Schema";' |
        docker exec -i $container psql -X -v ON_ERROR_STOP=1 -U postgres
    if ($LASTEXITCODE -ne 0) { throw 'Could not install pldbgapi in the test database.' }
    cargo test --locked -p restgo-postgres --test debug -- --ignored --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'PostgreSQL debugger tests failed.' }
    cargo test --locked -p dbear --bin DBear postgres_debugger_desktop_roundtrip -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'DBear desktop debugger test failed.' }
} finally {
    if ($container) { docker rm --force $container | Out-Null }
    Remove-Item -LiteralPath $package -ErrorAction SilentlyContinue
    foreach ($key in $prior.Keys) {
        [Environment]::SetEnvironmentVariable($key, $prior[$key], 'Process')
    }
    Pop-Location
}
