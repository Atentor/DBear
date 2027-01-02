//! MySQL database and schema are synonyms. Every inspector query stays
//! qualified so an editor's USE cannot retarget the selected object.
use super::*;
use database::mysql_sql::{literal as value, quote_ident as ident};

const OBJECTS: &[&str] = &["TABLE", "VIEW", "PROCEDURE", "FUNCTION", "TRIGGER", "EVENT"];
const COMPONENTS: &[&str] = &["COLUMN", "INDEX", "CONSTRAINT", "FOREIGN KEY", "TRIGGER"];

fn full(schema: &str, name: &str) -> String {
    format!("{}.{}", ident(schema), ident(name))
}

pub(super) fn child(label: &str, table: bool) -> Option<&'static str> {
    let kind = match label {
        "Tabelas" => "TABLE",
        "Views" => "VIEW",
        "Procedures" => "PROCEDURE",
        "Funções" => "FUNCTION",
        "Eventos" => "EVENT",
        "Triggers" => "TRIGGER",
        "Colunas" => "COLUMN",
        "Índices" => "INDEX",
        "Restrições" => "CONSTRAINT",
        "Chaves estrangeiras" => "FOREIGN KEY",
        _ => return None,
    };
    (if table { COMPONENTS } else { OBJECTS })
        .contains(&kind)
        .then_some(kind)
}

fn properties(menu: &mut Menu, target: Target<'_>, dialect: Dialect) {
    let Some(Action::Inspect { spec, .. }) = target.inspect_for(dialect, None) else {
        return;
    };
    if spec.sections.is_empty() {
        return;
    }
    menu.add(
        Icon::Info,
        "Propriedades",
        Shortcut::Bound(Binding::ExplorerProperties),
        Action::Inspect {
            spec: spec.clone(),
            page: None,
        },
    );
    if spec.has_script() {
        menu.open_script();
        menu.add(
            Icon::FileCode,
            "Ver definição",
            Shortcut::None,
            Action::Inspect {
                spec: spec.clone(),
                page: Some("DDL"),
            },
        );
    }
    if spec.data.is_some() {
        menu.add(
            Icon::Rows3,
            "Visualizar 200 linhas",
            Shortcut::None,
            Action::Inspect {
                spec: spec.clone(),
                page: Some("Dados"),
            },
        );
    }
    if spec.diagram.is_some() {
        menu.add(
            Icon::Network,
            "Diagrama",
            Shortcut::None,
            Action::Inspect {
                spec,
                page: Some("Diagrama"),
            },
        );
    }
}

/// ALTER EVENT without a DEFINER silently changes its security context to
/// the caller. Only generate the action for an unambiguous user@host pair.
fn alter_event(obj: &DbObject, qualified: &str) -> Option<String> {
    let [account] = obj.sections.get("Definer")?.as_slice() else {
        return None;
    };
    let (user, host) = account.split_once('@')?;
    if host.is_empty() || host.contains('@') {
        return None;
    }
    Some(format!(
        "ALTER DEFINER = {}@{} EVENT {qualified}",
        ident(user),
        ident(host)
    ))
}

pub(super) fn build(target: Target<'_>, dialect: Dialect) -> Menu {
    let mut menu = Menu::default();
    menu.script(Icon::SquareTerminal, "Nova consulta SQL", "", false);
    if matches!(target, Target::Database(_) | Target::Schema(_)) {
        menu.add(
            Icon::FolderOpen,
            "Abrir arquivo SQL…",
            Shortcut::Bound(Binding::OpenFile),
            Action::OpenFile,
        );
    }
    properties(&mut menu, target, dialect);
    match target {
        Target::Database(name) | Target::Schema(name) => {
            if !name.is_empty() {
                menu.create(Group::schema("", name), OBJECTS);
            }
            let mut tools = Menu::default();
            tools.add(
                Icon::ChartColumn,
                "Central DBA…",
                Shortcut::None,
                Action::Admin,
            );
            tools.add(
                Icon::Users,
                "Gerenciador de sessões",
                Shortcut::None,
                Action::Sessions(None),
            );
            tools.query(Icon::Settings, "Variáveis globais", "SHOW GLOBAL VARIABLES");
            tools.query(
                Icon::Activity,
                "Status do InnoDB",
                "SHOW ENGINE INNODB STATUS",
            );
            if !name.is_empty() {
                tools.add(
                    Icon::DatabaseBackup,
                    "Gerar backup…",
                    Shortcut::None,
                    Action::Backup,
                );
                tools.add(
                    Icon::ArchiveRestore,
                    "Restaurar backup…",
                    Shortcut::None,
                    Action::Restore,
                );
            }
            menu.sub(Icon::Wrench, "Ferramentas", tools);
            menu.common(name, Some(&ident(name)), None);
        }
        Target::Object(schema, obj) => {
            let name = &obj.name;
            let q = full(schema, name);
            let kind = object_kind(obj);
            if readable(obj.kind) {
                menu.query(
                    Icon::Hash,
                    "Contar linhas",
                    format!("SELECT COUNT(*) AS Total FROM {q}"),
                );
                scripts(&mut menu, obj, &q);
            }
            match obj.kind {
                Kind::Table => {
                    menu.create(Group::table("", schema, obj), COMPONENTS);
                    menu.add(
                        Icon::Pencil,
                        "Editar tabela…",
                        Shortcut::None,
                        Action::Design(Box::new(Design::new(
                            "EDIT TABLE",
                            Some(schema),
                            Some(obj),
                        ))),
                    );
                    let mut tools = Menu::default();
                    tools.script(
                        Icon::Info,
                        "Verificar tabela",
                        format!("CHECK TABLE {q}"),
                        true,
                    );
                    tools.script(
                        Icon::Wrench,
                        "Analisar tabela",
                        format!("ANALYZE TABLE {q}"),
                        true,
                    );
                    tools.script(
                        Icon::Wrench,
                        "Otimizar tabela",
                        format!("OPTIMIZE TABLE {q}"),
                        true,
                    );
                    tools.script(
                        Icon::Trash2,
                        "Esvaziar tabela",
                        format!("TRUNCATE TABLE {q}"),
                        true,
                    );
                    menu.sub(Icon::Wrench, "Manutenção", tools);
                }
                Kind::Procedure => menu.script(
                    Icon::SquareTerminal,
                    "Chamar procedure",
                    invocation(obj, &q),
                    false,
                ),
                Kind::Function => menu.script(
                    Icon::SquareTerminal,
                    "Chamar função",
                    invocation(obj, &q),
                    false,
                ),
                Kind::Event if let Some(alter) = alter_event(obj, &q) => {
                    menu.script(
                        Icon::Clock,
                        "Habilitar evento",
                        format!("{alter} ENABLE"),
                        true,
                    );
                    menu.script(
                        Icon::Clock,
                        "Desabilitar evento",
                        format!("{alter} DISABLE"),
                        true,
                    );
                }
                _ => {}
            }
            menu.common(name, Some(&q), Some(format!("{kind} {q}")));
            let rename = match obj.kind {
                Kind::Table | Kind::View => Some(format!("RENAME TABLE {q} TO {}.", ident(schema))),
                Kind::Event => alter_event(obj, &q)
                    .map(|alter| format!("{alter} RENAME TO {}.", ident(schema))),
                _ => None,
            };
            menu.change_for(dialect, name, &q, rename, format!("DROP {kind} {q}"), false);
        }
        Target::Column(schema, obj, col) => {
            let table = full(schema, &obj.name);
            let column = ident(&col.name);
            let q = format!("{table}.{column}");
            if obj.kind == Kind::Table {
                let mut design = Design::new("EDIT COLUMN", Some(schema), Some(obj));
                design.column = Some(col.clone());
                menu.add(
                    Icon::Pencil,
                    "Editar coluna…",
                    Shortcut::None,
                    Action::Design(Box::new(design)),
                );
            }
            menu.common(
                &col.name,
                Some(&q),
                Some(format!("{column} {}", col.data_type)),
            );
            if obj.kind == Kind::Table {
                menu.change_for(
                    dialect,
                    &col.name,
                    &q,
                    (dialect.mysql_version >= 80000)
                        .then(|| format!("ALTER TABLE {table} RENAME COLUMN {column} TO ")),
                    format!("ALTER TABLE {table} DROP COLUMN {column}"),
                    false,
                );
            }
        }
        Target::Item(group, name) => {
            menu.common(name, None, None);
            if let (Some(schema), Some(parent)) = (group.schema, group.parent) {
                let q = full(schema, &parent.name);
                let n = ident(name);
                let drop = match group.label {
                    "Índices" | "Restrições" if name == "PRIMARY" => {
                        Some(format!("ALTER TABLE {q} DROP PRIMARY KEY"))
                    }
                    "Índices" => Some(format!("ALTER TABLE {q} DROP INDEX {n}")),
                    "Restrições" if dialect.mysql_version < 80016 => {
                        Some(format!("ALTER TABLE {q} DROP INDEX {n}"))
                    }
                    "Restrições"
                        if dialect.mysql_version < 80019
                            && parent
                                .sections
                                .get("Índices")
                                .is_some_and(|v| v.iter().any(|s| s == name)) =>
                    {
                        Some(format!("ALTER TABLE {q} DROP INDEX {n}"))
                    }
                    "Restrições" if dialect.mysql_version < 80019 => {
                        Some(format!("ALTER TABLE {q} DROP CHECK {n}"))
                    }
                    "Restrições" => Some(format!("ALTER TABLE {q} DROP CONSTRAINT {n}")),
                    "Chaves estrangeiras" => Some(format!("ALTER TABLE {q} DROP FOREIGN KEY {n}")),
                    "Triggers" => Some(format!("DROP TRIGGER {}", full(schema, name))),
                    _ => None,
                };
                let rename = (group.label == "Índices" && name != "PRIMARY")
                    .then(|| format!("ALTER TABLE {q} RENAME INDEX {n} TO "));
                if let Some(drop) = drop {
                    menu.change_for(dialect, name, &format!("{q}.{n}"), rename, drop, false)
                }
            }
        }
        Target::Folder(group) => {
            if let Some(kind) = child(group.label, group.parent.is_some()) {
                menu.create(group, &[kind]);
            } else if group.label == "Bancos de dados" {
                menu.create(group, &["DATABASE"]);
            }
            if group.label == "Sessões" {
                menu.add(
                    Icon::Users,
                    "Gerenciador de sessões",
                    Shortcut::None,
                    Action::Sessions(None),
                )
            }
            menu.common(group.label, None, None);
        }
    }
    menu.divider();
    menu.add(
        Icon::RefreshCw,
        "Atualizar",
        Shortcut::Bound(Binding::Refresh),
        Action::Refresh,
    );
    menu
}

fn invocation(obj: &DbObject, q: &str) -> String {
    let mut before = String::new();
    let mut args = vec![];
    let mut outputs = vec![];
    let mut names = std::collections::HashSet::new();
    for (i, param) in obj
        .sections
        .get("Parâmetros")
        .into_iter()
        .flatten()
        .enumerate()
    {
        let Some((mode, name)) = param.split_once(' ') else {
            continue;
        };
        let mut bind =
            if name.is_ascii() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                name.to_owned()
            } else {
                format!("valor{}", i + 1)
            };
        while !names.insert(bind.to_ascii_lowercase()) {
            bind.push('_')
        }
        if matches!(mode, "OUT" | "INOUT") {
            let var = format!("@dbear_saida_{}", i + 1);
            if mode == "INOUT" {
                before.push_str(&format!("SET {var} = :{bind};\n"))
            }
            outputs.push(format!("{var} AS {}", ident(name)));
            args.push(var);
        } else {
            args.push(format!(":{bind}"))
        }
    }
    let verb = if obj.kind == Kind::Function {
        "SELECT"
    } else {
        "CALL"
    };
    let mut sql = format!("{before}{verb} {q}({});", args.join(", "));
    if !outputs.is_empty() {
        sql.push_str(&format!("\nSELECT {};", outputs.join(", ")))
    }
    sql
}

fn scripts(menu: &mut Menu, obj: &DbObject, q: &str) {
    let mut scripts = Menu::default();
    let columns = obj
        .columns
        .iter()
        .map(|c| ident(&c.name))
        .collect::<Vec<_>>();
    let mut fields = obj
        .columns
        .iter()
        .filter(|c| {
            c.details.generated.is_empty() && !c.details.identity.contains("auto_increment")
        })
        .peekable();
    let projection = if columns.is_empty() {
        "*".into()
    } else {
        columns.join(", ")
    };
    scripts.script(
        Icon::SquareTerminal,
        "SELECT",
        format!("SELECT {projection}\nFROM {q};"),
        false,
    );
    if obj.kind == Kind::Table && fields.peek().is_some() {
        let fields = fields.map(|c| ident(&c.name)).collect::<Vec<_>>();
        let args = (1..=fields.len())
            .map(|i| format!(":valor{i}"))
            .collect::<Vec<_>>();
        scripts.script(
            Icon::SquareTerminal,
            "INSERT",
            format!(
                "INSERT INTO {q} ({})\nVALUES ({});",
                fields.join(", "),
                args.join(", ")
            ),
            false,
        );
        let assignments = fields
            .iter()
            .zip(args)
            .map(|(f, v)| format!("{f} = {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let key = obj
            .columns
            .iter()
            .filter(|c| c.primary_key)
            .enumerate()
            .map(|(i, c)| format!("{} = :chave{}", ident(&c.name), i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let filter = if key.is_empty() {
            "1 = 0".to_owned()
        } else {
            key
        };
        scripts.script(
            Icon::SquareTerminal,
            "UPDATE",
            format!("UPDATE {q}\nSET {assignments}\nWHERE {filter};"),
            false,
        );
        scripts.script(
            Icon::SquareTerminal,
            "DELETE",
            format!("DELETE FROM {q}\nWHERE {filter};"),
            false,
        );
    }
    menu.sub(Icon::FileCode, "Gerar SQL", scripts);
}

pub(super) fn populate(spec: &mut ObjectSpec, target: Target<'_>) {
    match target {
        Target::Database(schema) | Target::Schema(schema) => {
            let s = value(schema);
            if schema.is_empty() {
                spec.sections
                    .push(("Bancos de dados", "SHOW DATABASES".into()));
                return;
            }
            spec.sections.extend([
                ("Geral",format!("SELECT * FROM information_schema.schemata WHERE schema_name={s}")),
                ("Tabelas",format!("SELECT table_name AS Nome,engine,table_rows,data_length,index_length,table_collation,table_comment FROM information_schema.tables WHERE table_schema={s} AND table_type='BASE TABLE' ORDER BY 1")),
                ("Views",format!("SELECT table_name AS Nome,definer,security_type,is_updatable,check_option FROM information_schema.views WHERE table_schema={s} ORDER BY 1")),
                ("Procedures",format!("SELECT routine_name AS Nome,definer,security_type,created,last_altered,routine_comment FROM information_schema.routines WHERE routine_schema={s} AND routine_type='PROCEDURE' ORDER BY 1")),
                ("Funções",format!("SELECT routine_name AS Nome,dtd_identifier,definer,security_type,created,last_altered,routine_comment FROM information_schema.routines WHERE routine_schema={s} AND routine_type='FUNCTION' ORDER BY 1")),
                ("Triggers",format!("SELECT trigger_name AS Nome,event_object_table,action_timing,event_manipulation,definer FROM information_schema.triggers WHERE trigger_schema={s} ORDER BY 1")),
                ("Eventos",format!("SELECT event_name AS Nome,status,event_type,execute_at,interval_value,interval_field,last_executed FROM information_schema.events WHERE event_schema={s} ORDER BY 1")),
                ("Permissões",format!("SELECT * FROM information_schema.schema_privileges WHERE table_schema={s}")),
                ("DDL",format!("SHOW CREATE DATABASE {}",ident(schema)))
            ]);
        }
        Target::Object(schema, obj) => {
            let s = value(schema);
            let n = value(&obj.name);
            let q = full(schema, &obj.name);
            let kind = object_kind(obj);
            spec.can_drop = true;
            match obj.kind {
                Kind::Table|Kind::View=>{
                    spec.data_keys=inspect::primary_keys(obj);
                    let keys=spec.data_keys.iter().map(|s|ident(s)).collect::<Vec<_>>();
                    let projection=if obj.columns.is_empty(){"*".to_string()}else{obj.columns.iter().map(|c|ident(&c.name)).collect::<Vec<_>>().join(", ")};
                    let order=if keys.is_empty(){String::new()}else{format!("\nORDER BY {}",keys.join(", "))};
                    spec.data=Some(format!("SELECT {projection}\nFROM {q}{order}"));
                    if obj.kind==Kind::Table{
                        spec.diagram=Some(obj.oid);
                        spec.sections.push(("Geral",format!("SELECT * FROM information_schema.tables WHERE table_schema={s} AND table_name={n}")));
                    }else{
                        spec.sections.push(("Geral",format!("SELECT * FROM information_schema.views WHERE table_schema={s} AND table_name={n}")));
                    }
                    spec.sections.push(("Colunas",format!("SELECT column_name AS Nome,column_type AS Tipo,is_nullable,column_key,column_default,extra,generation_expression,collation_name,column_comment,ordinal_position FROM information_schema.columns WHERE table_schema={s} AND table_name={n} ORDER BY ordinal_position")));
                    if obj.kind==Kind::Table{
                        for page in ["Índices","Restrições","Chaves estrangeiras","Referências","Triggers"]{
                            spec.sections.push((page,component(page,&s,&n,None)));
                        }
                        spec.sections.push(("Partições",format!("SELECT partition_name AS Nome,subpartition_name,partition_method,partition_expression,partition_description,table_rows,data_length,index_length FROM information_schema.partitions WHERE table_schema={s} AND table_name={n} AND partition_name IS NOT NULL ORDER BY partition_ordinal_position,subpartition_ordinal_position")));
                    } else if spec.mysql_version()>=80013 {
                        spec.sections.push(("Dependências",format!("SELECT table_schema,table_name FROM information_schema.view_table_usage WHERE view_schema={s} AND view_name={n} ORDER BY 1,2")));
                    }
                    if spec.mysql_version()>=80013{
                        spec.sections.push(("Impacto",format!("SELECT view_schema AS Esquema,view_name AS Nome,'VIEW' AS Tipo FROM information_schema.view_table_usage WHERE table_schema={s} AND table_name={n} UNION ALL SELECT table_schema,table_name,'FOREIGN KEY' FROM information_schema.key_column_usage WHERE referenced_table_schema={s} AND referenced_table_name={n} ORDER BY 1,2")));
                    }
                    spec.sections.push(("Permissões",format!("SELECT grantee,privilege_type,is_grantable,NULL AS Coluna FROM information_schema.table_privileges WHERE table_schema={s} AND table_name={n} UNION ALL SELECT grantee,privilege_type,is_grantable,column_name FROM information_schema.column_privileges WHERE table_schema={s} AND table_name={n} ORDER BY 1,2")));
                }
                Kind::Function|Kind::Procedure=>{
                    spec.sections.push(("Geral",format!("SELECT * FROM information_schema.routines WHERE routine_schema={s} AND routine_name={n} AND routine_type='{kind}'")));
                    spec.sections.push(("Parâmetros",format!("SELECT parameter_name AS Nome,parameter_mode AS Modo,dtd_identifier AS Tipo,ordinal_position FROM information_schema.parameters WHERE specific_schema={s} AND specific_name={n} AND routine_type='{kind}' ORDER BY ordinal_position")));
                }
                Kind::Trigger=>spec.sections.push(("Geral",format!("SELECT * FROM information_schema.triggers WHERE trigger_schema={s} AND trigger_name={n}"))),
                Kind::Event=>spec.sections.push(("Geral",format!("SELECT * FROM information_schema.events WHERE event_schema={s} AND event_name={n}"))),
                _=>return
            }
            spec.sections
                .push(("DDL", format!("SHOW CREATE {kind} {q}")));
        }
        Target::Column(schema, obj, col) => {
            let s = value(schema);
            let t = value(&obj.name);
            let n = value(&col.name);
            spec.data = Some(format!(
                "SELECT {}\nFROM {}",
                ident(&col.name),
                full(schema, &obj.name)
            ));
            spec.can_drop = obj.kind == Kind::Table;
            spec.sections.push(("Geral",format!("SELECT * FROM information_schema.columns WHERE table_schema={s} AND table_name={t} AND column_name={n}")));
            spec.sections.push(("Restrições",format!("SELECT constraint_name AS Nome,ordinal_position,referenced_table_schema,referenced_table_name,referenced_column_name FROM information_schema.key_column_usage WHERE table_schema={s} AND table_name={t} AND column_name={n}")));
            spec.sections.push(("Índices",format!("SELECT index_name AS Nome,seq_in_index,non_unique,index_type,cardinality FROM information_schema.statistics WHERE table_schema={s} AND table_name={t} AND column_name={n} ORDER BY 1,2")));
        }
        Target::Item(g, name) => {
            if let (Some(schema), Some(obj)) = (g.schema, g.parent) {
                if g.label == "Definer" {
                    let (field, source) = if obj.kind == Kind::Event {
                        ("event", "events")
                    } else {
                        ("trigger", "triggers")
                    };
                    let s = value(schema);
                    let n = value(&obj.name);
                    spec.sections.push(("Geral",format!("SELECT definer FROM information_schema.{source} WHERE {field}_schema={s} AND {field}_name={n}")));
                    return;
                }
                if g.label == "Parâmetros" {
                    let s = value(schema);
                    let n = value(&obj.name);
                    let kind = object_kind(obj);
                    let parameter = value(name);
                    spec.sections.push((
                        "Geral",
                        format!(
                            "SELECT * FROM information_schema.parameters
                         WHERE specific_schema={s} AND specific_name={n} AND routine_type='{kind}'
                           AND CONCAT(parameter_mode, ' ', parameter_name)={parameter}"
                        ),
                    ));
                    return;
                }
                spec.can_drop = g.label != "Referências";
                spec.sections.push((
                    "Propriedades",
                    component(g.label, &value(schema), &value(&obj.name), Some(name)),
                ));
                if g.label == "Triggers" {
                    spec.sections
                        .push(("DDL", format!("SHOW CREATE TRIGGER {}", full(schema, name))))
                }
            } else {
                spec.sections
                    .push(("Propriedades", system(g.label, name, spec.mysql_version())));
            }
        }
        Target::Folder(_) => {}
    }
}

fn component(page: &str, s: &str, t: &str, item: Option<&str>) -> String {
    let filter = |field: &str| {
        item.map(|name| format!(" AND {field}={}", value(name)))
            .unwrap_or_default()
    };
    match page {
        "Índices" => format!(
            "SELECT index_name AS Nome,column_name,seq_in_index,non_unique,index_type,collation,sub_part,cardinality,index_comment FROM information_schema.statistics WHERE table_schema={s} AND table_name={t}{} ORDER BY 1,seq_in_index",
            filter("index_name")
        ),
        "Restrições" => format!(
            "SELECT c.constraint_name AS Nome,c.constraint_type,k.column_name,k.ordinal_position FROM information_schema.table_constraints c LEFT JOIN information_schema.key_column_usage k ON k.constraint_schema=c.constraint_schema AND k.table_name=c.table_name AND k.constraint_name=c.constraint_name WHERE c.table_schema={s} AND c.table_name={t} AND c.constraint_type<>'FOREIGN KEY'{} ORDER BY 1,k.ordinal_position",
            filter("c.constraint_name")
        ),
        "Chaves estrangeiras" | "Referências" => {
            let prefix = if page == "Referências" {
                "referenced_"
            } else {
                ""
            };
            format!(
                "SELECT k.constraint_name AS Nome,k.table_schema,k.table_name,k.column_name,k.referenced_table_schema,k.referenced_table_name,k.referenced_column_name,r.update_rule,r.delete_rule,k.ordinal_position FROM information_schema.key_column_usage k JOIN information_schema.referential_constraints r ON r.constraint_schema=k.constraint_schema AND r.constraint_name=k.constraint_name AND r.table_name=k.table_name WHERE k.{prefix}table_schema={s} AND k.{prefix}table_name={t}{} ORDER BY 1,k.ordinal_position",
                filter("k.constraint_name")
            )
        }
        "Triggers" => format!(
            "SELECT trigger_name AS Nome,action_timing,event_manipulation,action_statement,definer FROM information_schema.triggers WHERE trigger_schema={s} AND event_object_table={t}{} ORDER BY 1",
            filter("trigger_name")
        ),
        _ => String::new(),
    }
}

fn system(group: &str, name: &str, version: u32) -> String {
    match group {
        "Espaços de tabelas" => {
            return format!(
                "SELECT * FROM information_schema.files WHERE tablespace_name={}",
                value(name)
            );
        }
        "Usuários" => {
            return format!(
                "SELECT user,host,plugin,account_locked,password_expired,password_last_changed FROM mysql.user WHERE CONCAT(QUOTE(user),'@',QUOTE(host))={}",
                value(name)
            );
        }
        _ => {}
    }
    match name {
        "Versão"=>"SELECT VERSION() AS Versão,@@hostname AS Servidor,@@port AS Porta,USER() AS Login,CURRENT_USER() AS Conta,DATABASE() AS Banco",
        "Variáveis"=>"SHOW GLOBAL VARIABLES",
        "Status"=>"SHOW GLOBAL STATUS",
        "Engines"=>"SHOW ENGINES",
        "Plugins"=>"SHOW PLUGINS",
        "Charsets"=>"SHOW CHARACTER SET",
        "Collations"=>"SHOW COLLATION",
        "InnoDB"=>"SHOW ENGINE INNODB STATUS",
        "Privilégios"=>"SHOW GRANTS",
        "Tamanhos"=>"SELECT table_name AS Nome,engine,data_length,index_length FROM information_schema.tables WHERE table_schema=DATABASE() ORDER BY data_length+index_length DESC",
        "Partições"=>"SELECT * FROM information_schema.partitions WHERE table_schema=DATABASE() AND partition_name IS NOT NULL",
        "Locks de dados" if version<80000=>"SELECT * FROM information_schema.innodb_locks",
        "Espera" if version<80000=>"SELECT * FROM information_schema.innodb_lock_waits",
        "Locks de dados"=>"SELECT * FROM performance_schema.data_locks",
        "Espera"=>"SELECT * FROM performance_schema.data_lock_waits",
        "Locks de metadados"=>"SELECT * FROM performance_schema.metadata_locks",
        _=>"SHOW PROCESSLIST"
    }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{ColumnDetails, ResultSet, Schema};

    fn catalog() -> Catalog {
        Catalog {
            engine: Engine::MySql,
            default_schema: "lo`ja".into(),
            schemas: vec![Schema {
                name: "lo`ja".into(),
                objects: vec![DbObject {
                    oid: 123,
                    name: "a'`b".into(),
                    kind: Kind::Table,
                    routine_name: None,
                    routine_args: None,
                    return_type: None,
                    is_domain: false,
                    ordered_set: false,
                    table_options: None,
                    size: None,
                    columns: vec![Column {
                        name: "select".into(),
                        data_type: "int".into(),
                        nullable: false,
                        primary_key: true,
                        details: ColumnDetails::default(),
                    }],
                    sections: database::Sections::from([(
                        "Índices".into(),
                        vec!["PRIMARY".into()],
                    )]),
                }],
            }],
            ..Default::default()
        }
    }

    #[test]
    fn mysql_preview_ddl_and_changes_quote_source_and_destination() {
        let cat = catalog();
        let spec = ObjectSpec::relation(&cat, 123).unwrap();
        assert_eq!(
            spec.data_sql(Some((200, 400))),
            "SELECT `select`\nFROM `lo``ja`.`a'``b`\nORDER BY `select`\nLIMIT 200 OFFSET 400;"
        );
        for (_, sql) in &spec.sections {
            assert!(!sql.contains("pg_catalog") && !sql.contains("all_objects"));
        }
        assert_eq!(
            spec.script_query(),
            Some("SHOW CREATE TABLE `lo``ja`.`a'``b`")
        );
        assert!(!spec.inline_script());
        let Some(Action::Change(mut rename)) = spec.change(&cat, true) else {
            panic!()
        };
        rename.new_name = Some("new`name".into());
        assert_eq!(
            rename.sql().unwrap(),
            "RENAME TABLE `lo``ja`.`a'``b` TO `lo``ja`.`new``name`"
        );
        rename.new_name = Some("a".repeat(65));
        assert!(rename.sql().is_err());
        let primary = spec.selected_item(&cat, "Índices", "PRIMARY").unwrap();
        assert!(primary.change(&cat, true).is_none());
        let Some(Action::Change(drop)) = primary.change(&cat, false) else {
            panic!()
        };
        assert!(drop.sql().unwrap().ends_with(" DROP PRIMARY KEY"));
    }

    #[test]
    fn mysql_routine_uses_binds_for_inputs_and_session_variables_for_outputs() {
        let mut obj = catalog().schemas.remove(0).objects.remove(0);
        obj.kind = Kind::Procedure;
        obj.sections.insert(
            "Parâmetros".into(),
            vec![
                "IN cliente".into(),
                "INOUT total".into(),
                "OUT campo`final".into(),
            ],
        );
        assert_eq!(
            invocation(&obj, "`p`"),
            "SET @dbear_saida_2 = :total;\nCALL `p`(:cliente, @dbear_saida_2, @dbear_saida_3);\nSELECT @dbear_saida_2 AS `total`, @dbear_saida_3 AS `campo``final`;"
        );
    }

    #[test]
    fn mysql_supports_inline_views_and_ordered_grid_ddl() {
        let mut cat = catalog();
        cat.schemas[0].objects[0].kind = Kind::View;
        let spec = ObjectSpec::relation(&cat, 123).unwrap();
        assert!(spec.inline_script());
        assert_eq!(
            spec.editable_script_query(),
            Some((
                123,
                "/*dbear:edit-view*/ SHOW CREATE VIEW `lo``ja`.`a'``b`".into()
            ))
        );
        let Some(Action::Inspect { spec, .. }) = Target::Schema("lo`ja").open(&cat) else {
            panic!()
        };
        let set = ResultSet {
            columns: vec!["Nome".into()],
            rows: vec![vec![Some("a".into())], vec![Some("z`".into())]],
            ..Default::default()
        };
        assert_eq!(
            spec.section_row_ddl("Views", &set, &[1, 0]).unwrap(),
            "SHOW CREATE VIEW `lo``ja`.`z```;\nSHOW CREATE VIEW `lo``ja`.`a`;"
        );
    }
}
