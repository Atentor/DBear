# rust-oracledb para o DBear

Este fork local tem versão `26.0.0-beta.7+dbear.1`. A base é o pacote [oracledb 26.0.0-beta.7](https://crates.io/crates/oracledb/26.0.0-beta.7), [commit fca611c](https://github.com/oracle/rust-oracledb/tree/fca611c868ecf537ea686143fcea6242179830a0). O SHA-256 do arquivo `.crate` original é `4ecc27de77428684ccbe236394838a5caf93d8c60f5c96f9ac22570d3e4efddb`.

Foram preservados `src/`, os documentos incluídos por `src/lib.rs`, a configuração de formatação e os avisos da Oracle. O manifesto deriva de `Cargo.toml.orig`, desativa publicação e omite os exemplos e as dependências de desenvolvimento dos testes externos do projeto original. O [manifesto do provedor](../../crates/oracle/Cargo.toml) seleciona este diretório diretamente. O [lockfile do DBear](../../Cargo.lock) fixa as dependências. Não há etapa de patch no cache do Cargo.

## Mudanças locais

- `Config::set_allow_10g_verifier` começa desligado. O driver exige TCPS na resolução dos endereços e verifica o transporte final antes de enviar o login. Não aceita redirecionamento para TCP a partir de TCPS. Com a opção habilitada, também rejeita troca de host e desativa o despejo de pacotes.
- [AuthMessage](src/messages/auth.rs) valida o método recebido nos dois caminhos TTC. O [módulo de compatibilidade](src/messages/auth/legacy.rs) trata somente `0x939` com chave de sessão de 32 bytes e parâmetros explícitos de derivação. Usa RustCrypto para as operações criptográficas. A confirmação do servidor é obrigatória antes de criar a sessão. As chaves temporárias e o buffer de senha usam `Zeroizing`.
- `Connection::password_verifier_type()` expõe somente o código do método após autenticação. Os erros de permissão, redirecionamento, desafio e prova são distintos de erros ORA.

A comparação de interoperabilidade considerou o [PR 18 do projeto independente oracle-rs](https://github.com/stiang/oracle-rs/pull/18), a [implementação do go-ora](https://github.com/sijms/go-ora/blob/39e6916497725f4db5f4537bbd32f5af794a34bf/v2/auth_object.go) e a [validação da prova no driver Python da Oracle](https://github.com/oracle/python-oracledb/blob/main/src/oracledb/impl/thin/messages/auth.pyx). A Oracle [recusou incorporar 10G ao driver oficial](https://github.com/oracle/rust-oracledb/issues/87#issuecomment-6803258773).

## Manutenção

Para revisar uma atualização, compare o código deste diretório com o pacote original verificado. Preserve os testes negativos e confira as duas rotas TTC, o transporte final e as políticas do perfil. A partir da raiz do DBear, execute os testes do fork separadamente dos testes do workspace.

```powershell
cargo test --locked -p oracledb --lib messages::auth::legacy
cargo test --locked -p dbear-oracle --lib --test auth_negotiation
```

Consulte os [resultados e limites de validação](../../docs/oracle-autenticacao.md) antes de distribuir. Não há login real com 10G confirmado nesta revisão.
