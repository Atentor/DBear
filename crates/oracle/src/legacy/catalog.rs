use crate::catalog::trace::{CatalogReader, catalog_log};
use crate::{Operation, Result, catalog, dictionary::Dictionary};
use database::{Catalog, Engine};
use oracle::Connection;

pub(super) fn load(
    conn: &Connection,
    op: &Operation,
    scope: database::CatalogScope,
    active_schema: &str,
) -> Result<Catalog> {
    let (version, _) = conn.server_version()?;
    let log = catalog_log();
    let mut reader = CatalogReader {
        conn: Dictionary::Oci(conn),
        op,
        user: "",
        log: log.as_ref(),
    };
    let info = reader.context("SELECT SYS_CONTEXT('USERENV','CURRENT_SCHEMA'), SYS_CONTEXT('USERENV','SESSION_USER'), SYS_CONTEXT('USERENV','SERVICE_NAME'), SESSIONTIMEZONE FROM sys.dual")?;
    let user = info.get::<String>(1)?;
    reader.user = &user;
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        oracle_legacy: version.major() < 12,
        default_schema: active_schema.into(),
        oracle_delegated_schema: active_schema != user,
        server_version_num: (version.major() * 10000 + version.minor() * 100 + version.update())
            as u32,
        ..Default::default()
    };
    catalog.sections.insert(
        "Banco".into(),
        vec![
            format!(
                "Serviço · {}",
                info.get::<Option<String>>(2)?.unwrap_or_default()
            ),
            format!("Esquema · {}", catalog.default_schema),
        ],
    );
    catalog.sections.insert(
        "Servidor".into(),
        vec![
            format!("Oracle · {version}"),
            format!("Instant Client · {}", oracle::Version::client()?),
            format!("Usuário · {user}"),
            format!("Fuso horário · {}", info.get::<String>(3)?),
        ],
    );
    catalog::populate(reader, &mut catalog, &scope)?;
    op.check()?;
    Ok(catalog)
}
