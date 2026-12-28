# Disposable Oracle Free with a real TCPS listener. Requires Docker and Rust.
# orapki and the private keys remain inside the test container.
[CmdletBinding()]
param([string]$Image = "gvenzl/oracle-free:23-full-faststart")
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Invoke-TestDocker {
    & docker @args
    if ($LASTEXITCODE -ne 0) { throw "Docker failed running $($args[0])." }
}

$name = "dbear-tcps-" + [guid]::NewGuid().ToString("N")
$ca = Join-Path ([IO.Path]::GetTempPath()) "$name.pem"
$container = $null
$previous = @{}
foreach ($key in "APP_USER_PASSWORD","ORACLE_PASSWORD","DBEAR_PKI_PASSWORD","DBEAR_TCPS_PASSWORD","DBEAR_TCPS_CA","DBEAR_TCPS_PORT") {
    $previous[$key] = [Environment]::GetEnvironmentVariable($key, "Process")
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $env:ORACLE_PASSWORD = "Db1" + [guid]::NewGuid().ToString("N").Substring(0, 20)
    $env:APP_USER_PASSWORD = "Db2" + [guid]::NewGuid().ToString("N").Substring(0, 20)
    $env:DBEAR_PKI_PASSWORD = "Db3" + [guid]::NewGuid().ToString("N").Substring(0, 20)
    $container = Invoke-TestDocker run --detach --rm --name $name --publish "127.0.0.1::2484" --env ORACLE_PASSWORD --env APP_USER=DBEAR_TLS --env APP_USER_PASSWORD --env DBEAR_PKI_PASSWORD $Image
    Write-Host "Waiting for the disposable Oracle database ($name)..."
    $deadline = [DateTime]::UtcNow.AddMinutes(4)
    do {
        if ([DateTime]::UtcNow -gt $deadline) { throw "Oracle did not start within four minutes." }
        Start-Sleep -Seconds 2
        $logs = Invoke-TestDocker logs $container
    } until ($logs -match 'DATABASE IS READY TO USE')

    $setup = @'
set -eu
umask 077
base=/tmp/dbear
mkdir -p "$base/ca" "$base/server"
cd "$base"
pki() { orapki "$@" -pwd "$DBEAR_PKI_PASSWORD" >/dev/null; }
pki wallet create -wallet ca
pki wallet add -wallet ca -dn CN=DBearRoot -keysize 2048 -self_signed -validity 2 -sign_alg sha256 -addext_basic_cons CA -addext_ku keyCertSign,cRLSign
pki wallet export -wallet ca -dn CN=DBearRoot -cert ca.pem
pki wallet create -wallet server -auto_login
pki wallet add -wallet server -dn CN=dbear-test.invalid -keysize 2048 -addext_san IPV4Address:127.0.0.1 -addext_ku digitalSignature,keyEncipherment
pki wallet export -wallet server -dn CN=dbear-test.invalid -request server.req
pki cert create -wallet ca -request server.req -cert server.pem -validity 1 -sign_alg sha256
pki wallet add -wallet server -trusted_cert -cert ca.pem
pki wallet add -wallet server -user_cert -cert server.pem
cd "$ORACLE_HOME/network/admin"
lsnrctl stop >/dev/null
sed -i '/PORT = 1521/a\      (ADDRESS = (PROTOCOL = TCPS)(HOST=)(PORT = 2484))' listener.ora
for file in listener.ora sqlnet.ora; do
    cat >>"$file" <<'CONFIG'

WALLET_LOCATION=(SOURCE=(METHOD=FILE)(METHOD_DATA=(DIRECTORY=/tmp/dbear/server)))
TLS_CLIENT_AUTHENTICATION=FALSE
CONFIG
done
lsnrctl start >/dev/null
sqlplus -s '/ as sysdba' <<'SQL'
whenever sqlerror exit failure
alter system register;
exit
SQL
for i in {1..30}; do
    if lsnrctl status | grep -iq 'service "freepdb1"'; then exit 0; fi
    sleep 1
done
lsnrctl status
exit 1
'@
    # Base64 keeps the here-doc and quoting intact under Windows PowerShell.
    $encoded = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($setup.Replace([string][char]13, "")))
    Invoke-TestDocker exec $container /bin/bash -c "echo $encoded | base64 -d | /bin/bash"
    Invoke-TestDocker cp "$($container):/tmp/dbear/ca.pem" $ca
    $env:DBEAR_TCPS_CA = $ca
    $env:DBEAR_TCPS_PASSWORD = $env:APP_USER_PASSWORD
    $env:DBEAR_TCPS_PORT = (Invoke-TestDocker port $container 2484/tcp).Split(':')[-1]
    # Never run the separate existing-account 10G test as part of this fixture.
    cargo test --locked -p dbear-oracle --test tcps -- --ignored --exact verifies_ca_and_server_name_and_uses_tcps --nocapture
    if ($LASTEXITCODE -ne 0) { throw "TCPS test failed." }
} finally {
    Pop-Location
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key], "Process")
    }
    if (Test-Path -LiteralPath $ca) { Remove-Item -LiteralPath $ca }
    if ($container) { Invoke-TestDocker rm --force $container | Out-Null }
}
