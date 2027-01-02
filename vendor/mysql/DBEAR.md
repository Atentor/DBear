# MySQL driver in DBear

Source package [mysql 28.0.4](https://crates.io/crates/mysql/28.0.4), [upstream repository](https://github.com/blackbeam/rust-mysql-simple). SHA-256 of the original crate archive is `ca3de8a73b7c70f76dbcdd4b6abc9b53bbb6c4f7bd6c79d8e8a7ea2157c02487`. This directory contains the build sources, Cargo manifest, README and license files. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).

DBear uses this path dependency to keep the following behavior local to the desktop client.

- Do not negotiate client multi-statements or local file transfer. The editor splits the script, including client-side `DELIMITER` directives. Multiple procedure results remain enabled.
- Parse the OK packet from `COM_PING` and expose the transaction and autocommit flags. This works without a grant on Performance Schema. Allow the session worker to change the socket read timeout after login and for connection checks.
- Select the rustls ring crypto provider explicitly when other workspace dependencies enable a different provider. Keep handshake signature verification in encryption-only mode.

When updating, compare `src/conn/mod.rs`, `src/conn/opts/mod.rs` and `src/io/tls/rustls_io.rs` with the upstream package. Remove local changes as equivalent upstream APIs become available. Run `scripts/test-mysql.ps1` and the opt-in mutual TLS test before distributing a new driver.
