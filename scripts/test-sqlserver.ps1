# Requires Docker Linux containers and Cargo. Uses SQL Server Developer for tests.
[CmdletBinding()]
param(
    [ValidateSet('2022', '2025')]
    [string]$Version = '2022'
)
$ErrorActionPreference = 'Stop'
$previous = @{}
function Set-SqlServerTestVariable([string]$Name, [string]$Value) {
    $previous[$Name] = [Environment]::GetEnvironmentVariable($Name, 'Process')
    [Environment]::SetEnvironmentVariable($Name, $Value, 'Process')
}
function Invoke-SqlServerCargoTest {
    & cargo test --locked --no-fail-fast @args
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed ($LASTEXITCODE)" }
}
$container = $null
$cert = Join-Path ([IO.Path]::GetTempPath()) ("dbear-sql-" + [Guid]::NewGuid().ToString('N') + ".pem")
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $secret = 'Db9!' + [Guid]::NewGuid().ToString('N')
    Set-SqlServerTestVariable 'MSSQL_SA_PASSWORD' $secret
    Set-SqlServerTestVariable 'SQLCMDPASSWORD' $secret
    Set-SqlServerTestVariable 'DBEAR_MSSQL_PASSWORD' $secret
    $image = "mcr.microsoft.com/mssql/server:$Version-latest"
    # A fresh leaf for pinning tests. The private key never leaves the container.
    $start = @'
umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1,DNS:localhost -keyout /var/opt/mssql/server.key -out /var/opt/mssql/server.pem
printf '[network]\ntlscert = /var/opt/mssql/server.pem\ntlskey = /var/opt/mssql/server.key\n' > /var/opt/mssql/mssql.conf
exec /opt/mssql/bin/sqlservr
'@
    $id = docker run --detach --env ACCEPT_EULA=Y --env MSSQL_PID=Developer --env MSSQL_SA_PASSWORD --publish 127.0.0.1::1433 --entrypoint /bin/bash $image -ec $start.Replace([string][char]13,'')
    if ($LASTEXITCODE -ne 0 -or $id -notmatch '^[a-f0-9]{64}$') { throw 'Could not start a disposable SQL Server.' }
    $container = $id
    $address = docker port $container 1433/tcp
    if ($LASTEXITCODE -ne 0 -or $address -notmatch '^127\.0\.0\.1:(\d+)$') { throw 'Missing local TCP port.' }
    Set-SqlServerTestVariable 'DBEAR_MSSQL_PORT' $Matches[1]
    $client = @('exec','--env','SQLCMDPASSWORD',$container,'/opt/mssql-tools18/bin/sqlcmd','-C','-b','-l','2','-S','localhost','-U','sa')
    $deadline = [DateTime]::UtcNow.AddMinutes(3)
    do {
        Start-Sleep -Seconds 2
        docker exec --env SQLCMDPASSWORD $container sh -c '/opt/mssql-tools18/bin/sqlcmd -C -b -l 2 -S localhost -U sa -Q RETURN >/dev/null 2>&1'
        if ($LASTEXITCODE -eq 0) { break }
        if ([DateTime]::UtcNow -gt $deadline) {
            docker @client -Q 'SELECT 1'
            throw 'SQL Server did not become ready.'
        }
    } while ($true)
    docker @client -Q 'SELECT @@VERSION; CREATE DATABASE dbear;'
    if ($LASTEXITCODE -ne 0) { throw 'Could not create dbear.' }
    docker cp "${container}:/var/opt/mssql/server.pem" $cert
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the SQL Server certificate.' }
    Set-SqlServerTestVariable 'DBEAR_MSSQL_CERT' $cert
    Invoke-SqlServerCargoTest -p dbear-mssql '--' --include-ignored --test-threads=1
    Invoke-SqlServerCargoTest -p dbear --bin DBear '--' mssql sql_server --include-ignored --test-threads=1
    Invoke-SqlServerCargoTest -p database -p sql-editor -p ui -p data-grid -p explorer -p settings '--' mssql sql_server beta_badge --include-ignored
} finally {
    if ($container) { docker container rm --force --volumes $container | Out-Null }
    if (Test-Path -LiteralPath $cert) { Remove-Item -LiteralPath $cert -Force }
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key], 'Process')
    }
    Pop-Location
}
