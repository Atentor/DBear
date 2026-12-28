use crate::{Operation, Result, catalog, dictionary::Dictionary};
use database::{Catalog, Engine};
use oracle::Connection;

pub(super) fn load(
    conn: &Connection,
    op: &Operation,
    scope: database::CatalogScope,
) -> Result<Catalog> {
    let (version, _) = conn.server_version()?;
    let info = conn.query_row("SELECT SYS_CONTEXT('USERENV','CURRENT_SCHEMA'), SYS_CONTEXT('USERENV','SESSION_USER'), SYS_CONTEXT('USERENV','SERVICE_NAME'), SESSIONTIMEZONE FROM sys.dual", &[])?;
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        oracle_legacy: true,
        default_schema: info.get(0)?,
        server_version_num: (version.major() * 10000 + version.minor() * 100 + version.update())
            as u32,
        ..Default::default()
    };
    catalog.sections.insert(
        "Banco".into(),
        vec![
            format!(
                "Serviço · {}",
                info.get::<_, Option<String>>(2)?.unwrap_or_default()
            ),
            format!("Esquema · {}", catalog.default_schema),
        ],
    );
    catalog.sections.insert(
        "Servidor".into(),
        vec![
            format!("Oracle · {version}"),
            format!("Instant Client · {}", oracle::Version::client()?),
            format!("Usuário · {}", info.get::<_, String>(1)?),
            format!("Fuso horário · {}", info.get::<_, String>(3)?),
        ],
    );
    catalog::populate(Dictionary::Oci(conn), op, &mut catalog, &scope)?;
    if matches!(
        scope,
        database::CatalogScope::Full | database::CatalogScope::Sections
    ) {
        super::sessions::sections(conn, &mut catalog);
    }
    op.check()?;
    Ok(catalog)
}
