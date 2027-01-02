# Requires Docker (Linux containers), Cargo and a working local DBear toolchain.
[CmdletBinding()]
param(
    [ValidateSet('5.7', '8.0', '8.4', 'lts')]
    [string]$Version = '8.4',
    [string]$Bin,
    [switch]$Complete
)

$ErrorActionPreference = 'Stop'
if ($Complete -and $Version -eq '5.7') { throw 'Full replication and TLS tests require MySQL 8 or newer.' }
if ($Bin) {
    if ($Version -eq '5.7') { throw 'The optional backup test requires MySQL 8 or newer with TLS.' }
    $Bin = (Resolve-Path -LiteralPath $Bin).Path
}
$previous = @{}
function Set-MySqlTestVariable([string]$Name, [string]$Value) {
    if (-not $previous.ContainsKey($Name)) {
        $previous[$Name] = [Environment]::GetEnvironmentVariable($Name, 'Process')
    }
    [Environment]::SetEnvironmentVariable($Name, $Value, 'Process')
}
function Invoke-MySqlCargoTest {
    & cargo test --locked --no-fail-fast @args
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed ($LASTEXITCODE)" }
}

function Wait-MySqlTestServer([string]$Id) {
    $deadline = [DateTime]::UtcNow.AddMinutes(3)
    do {
        # During initialization the image starts a temporary server without TCP.
        $ErrorActionPreference = 'Continue'
        docker exec --env MYSQL_PWD $Id mysql --protocol=TCP --host=127.0.0.1 --user=root --connect-timeout=2 --execute 'SELECT VERSION()' 2>$null
        $ready = $LASTEXITCODE -eq 0
        $ErrorActionPreference = 'Stop'
        if ($ready) { return }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'MySQL startup timed out.' }
        Start-Sleep -Seconds 1
    } while ($true)
}

function Invoke-MySqlTestSql([string]$Id, [string]$Sql) {
    docker exec --env MYSQL_PWD $Id mysql --user=root --batch --skip-column-names --execute $Sql
    if ($LASTEXITCODE -ne 0) { throw 'Test database setup failed.' }
}

function Initialize-MySqlTestCertificates {
    # Keep the CA key inside the disposable server. Reissue its leaf with the
    # loopback IP as a SAN, retaining the existing trust chain and client key.
    $ssl = @('exec', '--user', 'mysql', '--workdir', '/var/lib/mysql', $container, 'openssl')
    & docker @ssl req -new -key server-key.pem -subj /CN=localhost -out server.csr
    if ($LASTEXITCODE) { throw 'Could not create the server request.' }
    $extensions = "basicConstraints=CA:FALSE`nsubjectAltName=IP:127.0.0.1,DNS:localhost`nextendedKeyUsage=serverAuth"
    $extensions | docker exec -i --user mysql --workdir /var/lib/mysql $container openssl x509 -req -in server.csr -CA ca.pem -CAkey ca-key.pem -set_serial 101 -days 2 -extfile /dev/stdin -out server-cert.pem
    if ($LASTEXITCODE) { throw 'Could not issue the test server certificate.' }
    Invoke-MySqlTestSql $container "ALTER INSTANCE RELOAD TLS; CREATE USER 'dbear_cert'@'%' IDENTIFIED BY '$password' REQUIRE X509; GRANT SELECT ON dbear.* TO 'dbear_cert'@'%'; GRANT ALL ON dbear_backup.* TO 'dbear_cert'@'%';"
    foreach ($file in @('ca.pem','client-cert.pem','client-key.pem')) {
        docker cp "${container}:/var/lib/mysql/$file" (Join-Path $scratch $file)
        if ($LASTEXITCODE) { throw "Could not copy $file." }
    }
    Set-MySqlTestVariable DBEAR_MYSQL_TLS_DIR $scratch
}

function Initialize-MySqlTestReplication {
    Wait-MySqlTestServer $source
    Invoke-MySqlTestSql $source "CREATE USER 'test_repl'@'%' IDENTIFIED BY '$password' REQUIRE SSL; GRANT REPLICATION SLAVE ON *.* TO 'test_repl'@'%';"
    $uuid = Invoke-MySqlTestSql $source 'SELECT @@server_uuid'
    $status = if ($Version -eq '8.0') { 'SHOW MASTER STATUS' } else { 'SHOW BINARY LOG STATUS' }
    $file, $position, $rest = (Invoke-MySqlTestSql $source $status) -split "`t"
    if (-not $file -or $position -notmatch '^\d+$') { throw 'Missing binlog coordinates.' }
    Invoke-MySqlTestSql $container "CHANGE REPLICATION SOURCE TO SOURCE_HOST='dbear-source',SOURCE_USER='test_repl',SOURCE_PASSWORD='$password',SOURCE_SSL=1,SOURCE_LOG_FILE='$file',SOURCE_LOG_POS=$position; START REPLICA;"
    Invoke-MySqlTestSql $source 'CREATE DATABASE dbear_replica; CREATE TABLE dbear_replica.probe(id INT PRIMARY KEY); INSERT INTO dbear_replica.probe VALUES(42);'
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    while ((Invoke-MySqlTestSql $container "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema='dbear_replica' AND table_name='probe'") -ne '1' -or
           (Invoke-MySqlTestSql $container 'SELECT COUNT(*) FROM dbear_replica.probe') -ne '1') {
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Replica did not receive the test row.' }
        Start-Sleep -Milliseconds 300
    }
    Set-MySqlTestVariable DBEAR_MYSQL_TEST_SOURCE_UUID $uuid
    Write-Host 'Replicated test row over TLS.'
}

$container = $null
$network = $null
$source = $null
$scratch = $null
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $password = [guid]::NewGuid().ToString('N')
    Set-MySqlTestVariable MYSQL_ROOT_PASSWORD $password
    Set-MySqlTestVariable MYSQL_PWD $password
    $networkOptions = @()
    $serverOptions = @()
    if ($Complete) {
        $scratch = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("dbear-mysql-" + [guid]::NewGuid().ToString('N')))).FullName
        $networkId = docker network create ("dbear-repl-" + [guid]::NewGuid().ToString('N'))
        if ($LASTEXITCODE -ne 0 -or $networkId -notmatch '^[0-9a-f]{64}$') { throw 'Could not create replication network.' }
        $network = $networkId
        $networkOptions = @('--network', $network)
        $serverOptions = @('--server-id=2')
        $sourceId = docker run --detach @networkOptions --network-alias dbear-source --env MYSQL_ROOT_PASSWORD "mysql:$Version" --server-id=1
        if ($LASTEXITCODE -ne 0 -or $sourceId -notmatch '^[0-9a-f]{64}$') { throw 'Could not create replication source.' }
        $source = $sourceId
    }
    $id = docker run --detach @networkOptions --publish 127.0.0.1::3306 --env MYSQL_ROOT_PASSWORD --env MYSQL_DATABASE=dbear "mysql:$Version" @serverOptions
    if ($LASTEXITCODE -ne 0 -or $id -notmatch '^[0-9a-f]{64}$') { throw 'Could not create the test server.' }
    $container = $id
    $address = docker port $container 3306/tcp
    if ($LASTEXITCODE -ne 0 -or $address -notmatch '^127\.0\.0\.1:(\d+)$') { throw 'Expected loopback port.' }
    $port = $Matches[1]
    Wait-MySqlTestServer $container
    Invoke-MySqlTestSql $container "CREATE DATABASE dbear_admin; CREATE DATABASE dbear_backup; CREATE USER 'dbear_reader'@'%' IDENTIFIED BY '$password'; GRANT SELECT ON dbear.* TO 'dbear_reader'@'%';"

    Set-MySqlTestVariable DBEAR_MYSQL_PORT $port
    Set-MySqlTestVariable DBEAR_MYSQL_PASSWORD $password
    Set-MySqlTestVariable DBEAR_MYSQL_READER dbear_reader
    Set-MySqlTestVariable DBEAR_MYSQL_CATALOG_URL "mysql://root:$password@127.0.0.1:$port/dbear"
    Set-MySqlTestVariable DBEAR_MYSQL_ADMIN_URL "mysql://root:$password@127.0.0.1:$port/dbear_admin"
    Set-MySqlTestVariable MYSQL_HOST '127.0.0.1'
    Set-MySqlTestVariable MYSQL_TCP_PORT $port
    Set-MySqlTestVariable MYSQL_DATABASE dbear_admin
    Set-MySqlTestVariable MYSQL_USER root
    Set-MySqlTestVariable MYSQL_PASSWORD $password
    if ($Complete) {
        Set-MySqlTestVariable DBEAR_MYSQL_TEST_PLAINTEXT '0'
        Initialize-MySqlTestCertificates
        Initialize-MySqlTestReplication
        Set-MySqlTestVariable DBEAR_MYSQL_TEST_TOOLS (Join-Path $scratch 'tools')
        $failures = @()
        try {
            Invoke-MySqlCargoTest -p dbear --bin DBear '--' --include-ignored mysql --test-threads=1
        } catch { $failures += "DBear: $_" }
        if (-not $Bin) {
            $dumpName = if ([Environment]::OSVersion.Platform -eq 'Win32NT') { 'mysqldump.exe' } else { 'mysqldump' }
            $dump = Get-ChildItem -LiteralPath $scratch -Recurse -File -Filter $dumpName | Select-Object -First 1
            if (-not $dump) { throw 'Supply -Bin with MySQL 8.4+ clients for this platform.' }
            $Bin = $dump.DirectoryName
        }
        Set-MySqlTestVariable DBEAR_MYSQL_BIN $Bin
        try {
            Invoke-MySqlCargoTest -p dbear-mysql '--' --include-ignored --test-threads=1
        } catch { $failures += "Provider: $_" }
        try {
            Invoke-MySqlCargoTest -p ui -p sql-editor -p explorer -p database '--' --include-ignored mysql --test-threads=1
        } catch { $failures += "Editor and explorer: $_" }
        if ($failures.Count) { throw ($failures -join [Environment]::NewLine) }
        return
    }
    $library = @('mysql_catalog_scopes')
    $desktop = @('mysql_designer_and', 'mysql_csv_resume', 'mysql_foreign_key')
    if ($Version -eq '5.7') {
        Set-MySqlTestVariable DBEAR_MYSQL_TEST_PLAINTEXT '1'
    } else {
        Set-MySqlTestVariable DBEAR_MYSQL_TEST_PLAINTEXT '0'
        $library += 'live_'
        $desktop += @('mysql_admin_integration','mysql_idle_sql_then_inspector_reload','mysql_transaction_loss_does_not_repeat_writes')
    }
    Invoke-MySqlCargoTest -p dbear-mysql --test native '--' --ignored --skip mutual_tls --test-threads=1
    Invoke-MySqlCargoTest -p dbear-mysql --lib '--' --ignored @library --test-threads=1
    Invoke-MySqlCargoTest -p dbear --bin DBear '--' --ignored @desktop --test-threads=1
    if ($Bin) {
        Set-MySqlTestVariable DBEAR_MYSQL_BIN $Bin
        Invoke-MySqlCargoTest -p dbear-mysql --lib mysql_official_tools_round_trip '--' --ignored
    }
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
    }
    Pop-Location
    foreach ($created in @($container, $source)) {
        if ($created) {
            docker rm --force --volumes $created | Out-Null
            if ($LASTEXITCODE -ne 0) { Write-Warning "Cleanup failed for $created" }
        }
    }
    if ($network) {
        docker network rm $network | Out-Null
        if ($LASTEXITCODE -ne 0) { Write-Warning "Cleanup failed for $network" }
    }
    if ($scratch) {
        $resolved = (Resolve-Path -LiteralPath $scratch).Path
        if ((Split-Path -Parent $resolved) -eq [IO.Path]::GetTempPath().TrimEnd('\','/') -and
            (Split-Path -Leaf $resolved) -match '^dbear-mysql-[0-9a-f]{32}$') {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
