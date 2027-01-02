#!/usr/bin/env bash
# Linux / MIT Kerberos, run unprivileged. Debian/Ubuntu packages:
# krb5-kdc krb5-admin-server krb5-user python3-gssapi openssl
# Exercises the DBear TDS security provider against a local GSS acceptor.
# Requires neither a domain-joined SQL Server nor any existing credentials.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
export PATH="$PATH:/usr/sbin:/sbin"
for tool in kdb5_util kadmin.local krb5kdc kinit openssl cargo; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
/usr/bin/python3 -I -c 'import gssapi'
dir="$(mktemp -d /tmp/dbear-krb5.XXXXXXXX)"
cleanup() {
    if [[ -n ${kdc_pid:-} ]]; then
        kill "$kdc_pid" 2>/dev/null || true
        wait "$kdc_pid" 2>/dev/null || true
    fi
    rm -rf -- "$dir"
}
trap cleanup EXIT
export DBEAR_KRB5_TEST_ROOT="$dir"
export KRB5_CONFIG="$dir/krb5.conf" KRB5_KDC_PROFILE="$dir/kdc.conf"
export KRB5CCNAME="FILE:$dir/cache" KRB5_KTNAME="FILE:$dir/server.keytab"
export KRB5_CLIENT_KTNAME="FILE:$dir/unused.keytab"
unset KRB5_TRACE
port="$(/usr/bin/python3 -I -c 'import socket
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    print(s.getsockname()[1])')"
cat > "$KRB5_CONFIG" <<EOF
[libdefaults]
 default_realm = DBEAR.TEST
 dns_lookup_realm = false
 dns_lookup_kdc = false
 rdns = false
 forwardable = false
[realms]
 DBEAR.TEST = {
    kdc = 127.0.0.1:$port
 }
[logging]
 default = FILE:$dir/krb5.log
EOF
cat > "$KRB5_KDC_PROFILE" <<EOF
[kdcdefaults]
 kdc_listen = 127.0.0.1:$port
 kdc_tcp_listen = 127.0.0.1:$port
[realms]
 DBEAR.TEST = {
    database_name = $dir/principal
    key_stash_file = $dir/stash
    admin_keytab = FILE:$dir/admin.keytab
    acl_file = $dir/kadm5.acl
    default_principal_flags = +preauth
 }
EOF
# Avoid exposing the short-lived master secret in command lines.
master="$(openssl rand -hex 32)"
printf '%s\n%s\n' "$master" "$master" | kdb5_util create -s > /dev/null
unset master
kadmin.local -q 'addprinc -randkey dbearclient' >/dev/null
kadmin.local -q "ktadd -k $dir/client.keytab dbearclient" >/dev/null
kadmin.local -q 'addprinc -randkey MSSQLSvc/sql.dbear.test:15433' >/dev/null
kadmin.local -q "ktadd -k $dir/server.keytab MSSQLSvc/sql.dbear.test:15433" >/dev/null
krb5kdc -n -P "$dir/pid" > "$dir/kdc.log" 2>&1 &
kdc_pid=$!
for _ in {1..50}; do
    kill -0 "$kdc_pid" || { cat "$dir/kdc.log" >&2; exit 1; }
    if [[ -s "$dir/pid" ]]; then break; fi
    sleep 0.1
done
test_provider() {
    local test="kerberos::tests::sql_server_kerberos_$1"
    cargo test --locked -p dbear-mssql --lib --features kerberos-test -- \
        --ignored --exact "$test" --color never | tee "$dir/test.log"
    grep -Fq "test $test ... ok" "$dir/test.log"
}
KRB5CCNAME="FILE:$dir/empty" test_provider without_ticket
kinit -F -k -t "$dir/client.keytab" dbearclient@DBEAR.TEST
test_provider with_local_kdc
