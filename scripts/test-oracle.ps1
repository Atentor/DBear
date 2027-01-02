# Disposable Oracle and PostgreSQL instances for the provider and desktop tests.
# No existing database, saved profile or credentials are used.
[CmdletBinding()]
param(
    [switch]$Desktop,
    [switch]$ReleaseChecks,
    [switch]$CatalogScale,
    [switch]$Tcps,
    [switch]$Xe,
    [string]$LegacyClient,
    [string]$OracleImage = 'gvenzl/oracle-free:23-slim-faststart',
    [string]$PgImage = 'postgres:18-bookworm'
)
$ErrorActionPreference = 'Stop'
function Invoke-DbearDocker {
    & docker @args
    if ($LASTEXITCODE -ne 0) { throw "Docker failed running $($args[0])." }
}
function Invoke-DbearCargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed running $($args[0])." }
}

$vars = @('PGHOST','PGPORT','PGDATABASE','PGUSER','PGPASSWORD','PGSSLMODE',
    'ORACLE_HOST','ORACLE_PORT','ORACLE_SERVICE','ORACLE_USER','ORACLE_PASSWORD',
    'APP_USER_PASSWORD','POSTGRES_PASSWORD','DBEAR_TEST_ORACLE','DBADMIN_SMALL',
    'DBEAR_TEST_OCI','ORACLE_SID','TNS_ADMIN','DBADMIN_PG_BIN')
$prior = @{}
foreach ($key in $vars) {
    $prior[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
$pg = $null
$ora = $null
$net = $null
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Remove-Item Env:DBEAR_TEST_OCI,Env:ORACLE_SID -ErrorAction SilentlyContinue
    if ($LegacyClient) {
        if ($Xe) { throw 'Use either -Xe (21c) or -LegacyClient (11g).' }
        $env:DBEAR_TEST_OCI = (Resolve-Path -LiteralPath $LegacyClient).Path
        $OracleImage = 'gvenzl/oracle-xe:11-full-faststart'
        # Docker Desktop port forwarding may not carry TCP urgent data.
        # Limit the Oracle Net override to this test process and instance.
        $net = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('dbear-net-' + [guid]::NewGuid().ToString('N')))
        Set-Content -Encoding ASCII -LiteralPath (Join-Path $net.FullName 'sqlnet.ora') -Value 'DISABLE_OOB=ON'
        $env:TNS_ADMIN = $net.FullName
    }
    if ($Xe) { $OracleImage = 'gvenzl/oracle-xe:21-slim-faststart' }
    $env:ORACLE_PASSWORD = 'Test7' + [guid]::NewGuid().ToString('N').Substring(0,20)
    $env:APP_USER_PASSWORD = 'User7' + [guid]::NewGuid().ToString('N').Substring(0,20)
    $env:POSTGRES_PASSWORD = 'Test8' + [guid]::NewGuid().ToString('N')
    $ora = Invoke-DbearDocker run --detach --rm --publish '127.0.0.1::1521' --env ORACLE_PASSWORD --env APP_USER=DBEAR --env APP_USER_PASSWORD $OracleImage
    $pg = Invoke-DbearDocker run --detach --rm --publish '127.0.0.1::5432' --env POSTGRES_PASSWORD $PgImage -c shared_preload_libraries=pg_stat_statements
    $env:PGHOST = '127.0.0.1'
    $env:PGPORT = (Invoke-DbearDocker port $pg 5432/tcp).Split(':')[-1]
    $env:PGUSER = 'postgres'
    $env:PGDATABASE = 'postgres'
    $env:PGPASSWORD = $env:POSTGRES_PASSWORD
    $env:PGSSLMODE = 'disable'
    $env:ORACLE_HOST = '127.0.0.1'
    $env:ORACLE_PORT = (Invoke-DbearDocker port $ora 1521/tcp).Split(':')[-1]
    $env:ORACLE_SERVICE = if ($LegacyClient) { 'XE' } elseif ($Xe) { 'XEPDB1' } else { 'FREEPDB1' }
    $env:ORACLE_USER = 'DBEAR'
    $env:ORACLE_PASSWORD = $env:APP_USER_PASSWORD
    $until = [DateTime]::UtcNow.AddMinutes(5)
    do {
        Start-Sleep -Seconds 2
        if ([DateTime]::UtcNow -gt $until) { throw 'Database startup timed out.' }
        $ready = docker logs $ora 2>&1 | Select-String -SimpleMatch 'DATABASE IS READY TO USE!'
    } until ($ready)
    Invoke-DbearDocker exec $pg pg_isready -h 127.0.0.1 -U postgres
    if ($ReleaseChecks) {
        Invoke-DbearDocker exec $pg psql -U postgres -d postgres -v ON_ERROR_STOP=1 -c 'CREATE EXTENSION IF NOT EXISTS pg_stat_statements'
        if (!$env:DBADMIN_PG_BIN) {
            $env:DBADMIN_PG_BIN = Split-Path -Parent (Get-Command -Name pg_dump -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
        }
        foreach ($tool in @('pg_dump','pg_restore')) {
            $version = & (Join-Path $env:DBADMIN_PG_BIN $tool) --version
            if ($LASTEXITCODE -ne 0) { throw "Could not verify $tool in DBADMIN_PG_BIN." }
            Write-Output $version
        }
    }
    # These privileges exist only inside the disposable database. The DBEAR_PUMP
    # account deliberately has no session monitoring or ALTER SYSTEM rights.
    $setup = if ($LegacyClient) {
        @'
alter user DBEAR default tablespace users quota 250m on users;
grant execute on sys.dbms_lock to DBEAR;
'@
    } else { "alter session set container=$env:ORACLE_SERVICE;" }
    if ($ReleaseChecks -and !$LegacyClient) { $setup += "`ngrant select_catalog_role, audit_viewer to DBEAR;" }
    $sql = @"
whenever sqlerror exit failure
$setup
grant create view, create materialized view, create synonym, create type, create sequence, create trigger, create procedure to DBEAR;
grant debug connect session to DBEAR;
grant select on sys.v_`$session to DBEAR;
grant select on sys.v_`$sesstat to DBEAR;
grant select on sys.v_`$statname to DBEAR;
grant select on sys.v_`$sql to DBEAR;
grant select on sys.v_`$sql_plan to DBEAR;
grant select on sys.v_`$sql_plan_statistics_all to DBEAR;
grant alter system to DBEAR;
create user DBEAR_WS_DBA identified by "$env:APP_USER_PASSWORD" default tablespace users quota 10m on users;
grant dba to DBEAR_WS_DBA;
create user DBEAR_PUMP identified by "$env:APP_USER_PASSWORD" default tablespace users quota 100m on users;
grant create session, create table, create procedure, create sequence to DBEAR_PUMP;
grant read,write on directory data_pump_dir to DBEAR_PUMP;
create user DBEAR_RESTORE identified by "$env:APP_USER_PASSWORD" default tablespace users quota 100m on users;
grant create session, create table to DBEAR_RESTORE;
grant datapump_exp_full_database, datapump_imp_full_database to DBEAR_WS_DBA;
grant read,write on directory data_pump_dir to DBEAR_WS_DBA;
exit
"@
    $sql | docker exec -i $ora sqlplus -s / as sysdba | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the disposable database.' }
    if ($LegacyClient) {
        Invoke-DbearCargo test --locked -p dbear-oracle --lib --test legacy '--' --include-ignored --test-threads=1 --show-output
        Invoke-DbearCargo test --locked -p dbear-oracle --test debugger '--' --ignored --test-threads=1
        Invoke-DbearCargo test --locked -p dbear-oracle --test admin export_and_restore_schema '--' --ignored --test-threads=1
    } else {
        Invoke-DbearCargo test --locked -p dbear-oracle --lib --test admin --test native --test debugger '--' --include-ignored --test-threads=1
    }
    Invoke-DbearCargo test --locked -p dbear --bin DBear oracle_debugger_desktop_roundtrip '--' --ignored
    Invoke-DbearCargo test --locked -p dbear-oracle --test invalid_objects '--' --ignored --test-threads=1
    Invoke-DbearCargo test --locked -p dbear --bin DBear oracle_invalid_objects_desktop_roundtrip '--' --ignored
    Invoke-DbearCargo test --locked -p dbear --bin DBear '--' --include-ignored 'designer::oracle::' 'model::provider_tests::' --test-threads=1
    Invoke-DbearCargo test --locked -p dbear --bin DBear oracle_reader_roundtrip '--' --ignored --test-threads=1 --show-output
    if ($ReleaseChecks) {
        # Reuse the loopback-only test cluster. These tests are opt-in locally.
        Invoke-DbearCargo test --locked -p dbear --bin DBear model::admin::tests::postgres_center '--' --ignored
        if (!$LegacyClient) {
            Invoke-DbearCargo test --locked -p dbear --bin DBear '--' --ignored model::admin::tests::oracle_center oracle_resume_composite_key --test-threads=1
        }
        Invoke-DbearCargo test --locked -p restgo-postgres --test native --test grid --test sessions --test workspace --test backup '--' --ignored --test-threads=1
        Invoke-DbearCargo test --locked -p explorer '--' --ignored --test-threads=1
        # The other designers run with their own database fixtures.
        Invoke-DbearCargo test --locked -p dbear --bin DBear '--' --ignored `
            'designer::' 'model::csv_export::tests::postgres_' `
            'model::transfer::tests::postgres_' 'model::catalog_reader::tests::postgres_' `
            --skip 'designer::oracle::' --skip 'designer::mssql::' --skip 'designer::mysql::' `
            --test-threads=1
        if ($env:GITHUB_STEP_SUMMARY) {
            $commit = git rev-parse HEAD
            $pgVersion = Invoke-DbearDocker exec $pg postgres --version
            $ociMode = if ($LegacyClient) { 'OCI' } else { 'nativo' }
            @(
                "### Validação de recuperação · $commit"
                "Bancos descartáveis em loopback com TCP sem TLS."
                ""
                "| Motor | Driver e acesso | Testes concluídos |"
                "| --- | --- | --- |"
                "| $pgVersion | tokio-postgres e libpq, administrador | Grade, sessões, workspace, dump por escopo, catálogo, restore, cancelamento e conexão encerrada |"
                "| $OracleImage | $ociMode, usuário restrito e administrador delegado | Data Pump, schema próprio, seleção de tabela e remapeamento de proprietário |"
                ""
                "Pendentes nesta execução · recuperação física, outros servidores, transporte com TLS e carga de produção."
            ) | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
        }
    }
    if ($Desktop) {
        $env:DBEAR_TEST_ORACLE = '1'
        Remove-Item Env:DBADMIN_SMALL -ErrorAction SilentlyContinue
        Invoke-DbearCargo run --release --locked --example smoke
        $env:DBADMIN_SMALL = '1'
        if ($LegacyClient) { $env:ORACLE_SID = '1' }
        Invoke-DbearCargo run --release --locked --example smoke
    }
    if ($CatalogScale) {
        # Keep the volume fixture out of the other tests. The container and
        # all DDL committed by Oracle are discarded in the finally block.
        $schema = if ($LegacyClient) { '' } else { "alter session set container=$env:ORACLE_SERVICE;" }
        $sql = @"
whenever sqlerror exit failure
$schema
alter user DBEAR quota 600m on users;
connect DBEAR_PUMP/"$env:APP_USER_PASSWORD"@//localhost:1521/$env:ORACLE_SERVICE
create table DBEAR_SCALE_PAIR (a number, b number, val number, primary key (a,b));
comment on column DBEAR_SCALE_PAIR.val is 'shared';
grant select on DBEAR_SCALE_PAIR to DBEAR;
connect DBEAR/"$env:APP_USER_PASSWORD"@//localhost:1521/$env:ORACLE_SERVICE
begin
    for n in 1..2000 loop
        execute immediate 'create table DBEAR_SCALE_T' || n ||
            ' (id number primary key, label varchar2(80 char), amount number(10,2) default 12, updated_at date)';
        execute immediate 'create procedure DBEAR_SCALE_P' || n || ' is begin null; end;';
        execute immediate 'create trigger DBEAR_SCALE_R' || n ||
            ' before insert on DBEAR_SCALE_T' || n ||
            ' for each row begin :new.updated_at := sysdate; end;';
    end loop;
end;
/
exit
"@
        $sql | docker exec -i $ora sqlplus -s / as sysdba | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the catalog scale fixture.' }
        Invoke-DbearCargo test --locked -p dbear-oracle --test catalog_scale '--' --ignored --test-threads=1 --show-output
    }
} finally {
    Pop-Location
    foreach ($key in $vars) { [Environment]::SetEnvironmentVariable($key,$prior[$key],'Process') }
    if ($pg) { docker rm --force $pg | Out-Null }
    if ($ora) { docker rm --force $ora | Out-Null }
    if ($net) {
        Remove-Item -LiteralPath (Join-Path $net.FullName 'sqlnet.ora') -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $net.FullName
    }
}
if ($Tcps) { & (Join-Path $PSScriptRoot 'test-oracle-tcps.ps1') }
