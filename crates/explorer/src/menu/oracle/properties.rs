//! Use ALL_* views for objects visible to this session. Administrative views
//! that require additional grants are only queried by explicit tool actions.
use super::*;

pub(super) fn sizes(delegated: bool) -> &'static str {
    if delegated {
        r#"SELECT segment_name AS "Segmento", segment_type AS "Tipo", tablespace_name AS "Tablespace", bytes AS "Bytes", blocks AS "Blocos" FROM sys.dba_segments WHERE owner = SYS_CONTEXT('USERENV','CURRENT_SCHEMA') ORDER BY bytes DESC"#
    } else {
        r#"SELECT segment_name AS "Segmento", segment_type AS "Tipo", tablespace_name AS "Tablespace", bytes AS "Bytes", blocks AS "Blocos" FROM sys.user_segments WHERE USER = SYS_CONTEXT('USERENV','CURRENT_SCHEMA') ORDER BY bytes DESC"#
    }
}
pub(super) const PLAN: &str = "SELECT plan_table_output FROM TABLE(DBMS_XPLAN.DISPLAY())";
fn session(legacy: bool) -> String {
    let container = if legacy {
        ""
    } else {
        r#"SYS_CONTEXT('USERENV', 'CON_NAME') AS "Contêiner", "#
    };
    format!(
        r#"SELECT SYS_CONTEXT('USERENV', 'DB_NAME') AS "Banco", {container}SYS_CONTEXT('USERENV', 'SERVICE_NAME') AS "Serviço", SYS_CONTEXT('USERENV', 'INSTANCE_NAME') AS "Instância", SYS_CONTEXT('USERENV', 'SERVER_HOST') AS "Servidor", SYS_CONTEXT('USERENV', 'SESSION_USER') AS "Usuário", SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') AS "Esquema" FROM dual"#
    )
}

fn users(label: &str, legacy: bool) -> String {
    let maintained = if legacy {
        ""
    } else {
        r#", oracle_maintained AS "Mantido pelo Oracle""#
    };
    format!(
        r#"SELECT username AS "{label}", user_id AS "ID", created AS "Criação"{maintained} FROM all_users"#
    )
}

fn procedure_list(legacy: bool) -> &'static str {
    if legacy {
        r#"SELECT DISTINCT procedure_name AS "Nome", pipelined AS "Pipelined", parallel AS "Paralela" FROM all_procedures"#
    } else {
        r#"SELECT procedure_name AS "Nome", overload AS "Sobrecarga", subprogram_id AS "ID", authid AS "Direitos" FROM all_procedures"#
    }
}

fn argument_order(legacy: bool) -> &'static str {
    if legacy {
        "object_name, overload, sequence"
    } else {
        "subprogram_id, sequence"
    }
}

fn ddl(kind: &str, owner: &str, name: &str) -> String {
    let value = format!("SYS.DBMS_METADATA.GET_DDL('{kind}', {name}, {owner})");
    // Oracle appends ALTER TRIGGER ... ENABLE/DISABLE without a delimiter.
    // Preserve its state while keeping the PL/SQL unit intact when reopened.
    let value = if kind == "TRIGGER" {
        format!(
            r#"REGEXP_REPLACE({value}, CHR(10) || '(ALTER TRIGGER [^[:cntrl:]]+ (ENABLE|DISABLE))[[:space:]]*$', CHR(10) || '/' || CHR(10) || '\1')"#
        )
    } else {
        value
    };
    format!(r#"SELECT {value} AS "DDL" FROM SYS.dual"#)
}

fn schema_pages(spec: &mut ObjectSpec, schema: &str) {
    let owner = literal(schema);
    spec.sections.push((
        "Geral",
        format!(
            "{} WHERE username = {owner}",
            users("Nome", spec.oracle_legacy())
        ),
    ));
    let sql = format!(
        r#"SELECT object_name AS "Nome", object_type AS "Tipo", status AS "Status", created AS "Criação", last_ddl_time AS "Último DDL", object_id AS "ID" FROM all_objects WHERE owner = {owner} AND subobject_name IS NULL"#
    );
    spec.sections
        .push(("Objetos", format!("{sql} ORDER BY 1, 2")));
    for (page, kind) in [
        ("Tabelas", "TABLE"),
        ("Views", "VIEW"),
        ("Views materializadas", "MATERIALIZED VIEW"),
        ("Índices", "INDEX"),
        ("Sequências", "SEQUENCE"),
        ("Funções", "FUNCTION"),
        ("Procedures", "PROCEDURE"),
        ("Packages", "PACKAGE"),
        ("Corpos de packages", "PACKAGE BODY"),
        ("Tipos de dados", "TYPE"),
        ("Sinônimos", "SYNONYM"),
        ("Triggers", "TRIGGER"),
    ] {
        let extra = if kind == "TABLE" {
            " AND NOT EXISTS (SELECT 1 FROM all_mviews m WHERE m.owner = all_objects.owner AND m.mview_name = all_objects.object_name)"
        } else {
            ""
        };
        spec.sections.push((
            page,
            format!("{sql} AND object_type = '{kind}'{extra} ORDER BY 1"),
        ));
    }
}

fn columns(owner: &str, name: &str, legacy: bool) -> String {
    let identity = if legacy {
        ""
    } else {
        r#"c.identity_column AS "Identidade", "#
    };
    format!(
        r#"SELECT c.column_name AS "Nome", c.data_type AS "Tipo", c.char_length AS "Caracteres", c.data_length AS "Bytes",
       c.data_precision AS "Precisão", c.data_scale AS "Escala", c.nullable AS "Permite NULL",
       {identity}c.virtual_column AS "Virtual", m.comments AS "Comentário", c.column_id AS "Posição"
FROM all_tab_cols c LEFT JOIN all_col_comments m ON m.owner = c.owner AND m.table_name = c.table_name AND m.column_name = c.column_name
WHERE c.owner = {owner} AND c.table_name = {name} AND c.hidden_column = 'NO'"#
    )
}

fn constraints(owner: &str, name: &str, legacy: bool) -> String {
    // 10g/11g expose the check expression as LONG. Keep it last for OCI.
    let condition = if legacy {
        "c.search_condition"
    } else {
        "c.search_condition_vc"
    };
    format!(
        r#"SELECT c.constraint_name AS "Nome", c.constraint_type AS "Tipo", c.status AS "Status", c.validated AS "Validada",
       c.r_owner AS "Esquema de destino", p.table_name AS "Tabela de destino",
       c.delete_rule AS "Ao excluir", c.deferrable AS "Adiável", c.deferred AS "Adiada", {condition} AS "Condição"
FROM all_constraints c LEFT JOIN all_constraints p ON p.owner = c.r_owner AND p.constraint_name = c.r_constraint_name
WHERE c.owner = {owner} AND c.table_name = {name}"#
    )
}

fn references(owner: &str, name: &str) -> String {
    format!(
        r#"SELECT c.owner || '.' || c.table_name || ' · ' || c.constraint_name AS "Nome",
       c.status AS "Status", c.delete_rule AS "Ao excluir", p.constraint_name AS "Chave referenciada"
FROM all_constraints c JOIN all_constraints p ON p.owner = c.r_owner AND p.constraint_name = c.r_constraint_name
WHERE c.owner = p.owner AND p.owner = {owner} AND p.table_name = {name} AND c.constraint_type = 'R'"#
    )
}

fn visibility(legacy: bool) -> &'static str {
    if legacy {
        ""
    } else {
        r#"visibility AS "Visibilidade", "#
    }
}

fn indexes(owner: &str, name: &str, legacy: bool) -> String {
    let visibility = visibility(legacy);
    format!(
        r#"SELECT index_name AS "Nome", index_type AS "Tipo", uniqueness AS "Unicidade", status AS "Status",
       {visibility}tablespace_name AS "Tablespace", table_owner AS "Esquema", table_name AS "Tabela",
       num_rows AS "Linhas", last_analyzed AS "Última análise"
FROM all_indexes WHERE owner = {owner} AND index_name = {name}"#
    )
}

fn triggers(owner: &str, name: &str) -> String {
    format!(
        r#"SELECT trigger_name AS "Nome", trigger_type AS "Tipo", triggering_event AS "Evento",
       table_owner AS "Esquema", table_name AS "Tabela", status AS "Status", when_clause AS "Condição"
FROM all_triggers WHERE owner = {owner} AND trigger_name = {name}"#
    )
}

fn relation_pages(spec: &mut ObjectSpec, schema: &str, obj: &DbObject, owner: &str, name: &str) {
    let legacy = spec.oracle_legacy();
    let visibility = visibility(legacy);
    spec.data = Some(data_select(schema, obj, legacy));
    spec.data_keys = inspect::primary_keys(obj);
    spec.diagram = Some(obj.oid);
    let fk = constraints(owner, name, legacy);
    spec.sections.extend([
        ("Colunas", format!("{} ORDER BY c.column_id", columns(owner, name, legacy))),
        ("Restrições", format!("{fk} AND c.constraint_type <> 'R' ORDER BY 1")),
        ("Chaves estrangeiras", format!("{fk} AND c.constraint_type = 'R' ORDER BY 1")),
        ("Referências", format!("{} ORDER BY 1", references(owner, name))),
        ("Índices", format!(r#"SELECT index_name AS "Nome", index_type AS "Tipo", uniqueness AS "Unicidade", status AS "Status", {visibility}owner AS "Esquema" FROM all_indexes WHERE owner = table_owner AND table_owner = {owner} AND table_name = {name} ORDER BY 1"#)),
        ("Triggers", format!(r#"SELECT trigger_name AS "Nome", trigger_type AS "Tipo", triggering_event AS "Evento", status AS "Status", owner AS "Esquema" FROM all_triggers WHERE owner = table_owner AND table_owner = {owner} AND table_name = {name} ORDER BY 1"#)),
        ("Comentários", format!(r#"SELECT comments AS "Comentário" FROM all_tab_comments WHERE owner = {owner} AND table_name = {name}"#)),
    ]);
    match obj.kind {
        Kind::Table => {
            spec.sections.push(("Estatísticas", format!(r#"SELECT num_rows AS "Linhas estimadas", blocks AS "Blocos", avg_row_len AS "Tamanho médio", last_analyzed AS "Última análise", partitioned AS "Particionada", tablespace_name AS "Tablespace", temporary AS "Temporária" FROM all_tables WHERE owner = {owner} AND table_name = {name}"#)));
            spec.sections.push(("Partições", format!(r#"SELECT partition_name AS "Nome", partition_position AS "Posição", tablespace_name AS "Tablespace", num_rows AS "Linhas estimadas", last_analyzed AS "Última análise" FROM all_tab_partitions WHERE table_owner = {owner} AND table_name = {name} ORDER BY partition_position"#)));
        }
        Kind::MaterializedView => {
            spec.sections.push(("Atualização", format!(r#"SELECT refresh_mode AS "Modo", refresh_method AS "Método", last_refresh_date AS "Última atualização", staleness AS "Estado", compile_state AS "Compilação" FROM all_mviews WHERE owner = {owner} AND mview_name = {name}"#)));
            spec.sections.push(("Fonte", format!(r#"SELECT query AS "Consulta" FROM all_mviews WHERE owner = {owner} AND mview_name = {name}"#)));
        }
        Kind::View => spec.sections.push(("Fonte", format!(r#"SELECT text AS "Consulta" FROM all_views WHERE owner = {owner} AND view_name = {name}"#))),
        _ => {}
    }
}

fn object_pages(spec: &mut ObjectSpec, schema: &str, obj: &DbObject) {
    let owner = literal(schema);
    let name = literal(&obj.name);
    let kind = object_kind(obj);
    let legacy = spec.oracle_legacy();
    spec.can_drop = schema != "PUBLIC";
    spec.sections.push(("Geral", format!(r#"SELECT object_name AS "Nome", owner AS "Esquema", object_type AS "Tipo", status AS "Status",
       object_id AS "ID", created AS "Criação", last_ddl_time AS "Último DDL", temporary AS "Temporário", generated AS "Gerado"
FROM all_objects WHERE object_id = {} AND owner = {owner} AND object_name = {name} AND object_type = '{kind}'"#, obj.oid)));
    let metadata = match obj.kind {
        Kind::Package => "PACKAGE_SPEC",
        Kind::PackageBody => "PACKAGE_BODY",
        Kind::MaterializedView => "MATERIALIZED_VIEW",
        Kind::DataType => "TYPE_SPEC",
        _ => kind,
    };
    spec.sections.push(("DDL", ddl(metadata, &owner, &name)));
    if readable(obj.kind) {
        relation_pages(spec, schema, obj, &owner, &name);
    }
    match obj.kind {
        Kind::Index => {
            spec.sections.push(("Índice", indexes(&owner, &name, legacy)));
            spec.sections.push(("Colunas", format!(r#"SELECT column_name AS "Nome", column_position AS "Posição", descend AS "Ordem", column_length AS "Tamanho" FROM all_ind_columns WHERE index_owner = {owner} AND index_name = {name} ORDER BY column_position"#)));
        }
        Kind::Trigger => spec.sections.push(("Evento", triggers(&owner, &name))),
        Kind::Synonym => spec.sections.push(("Destino", format!(r#"SELECT table_owner AS "Esquema", table_name AS "Objeto", db_link AS "Link" FROM all_synonyms WHERE owner = {owner} AND synonym_name = {name}"#))),
        Kind::Sequence => spec.sections.push(("Sequência", format!(r#"SELECT min_value AS "Mínimo", max_value AS "Máximo", increment_by AS "Incremento", cycle_flag AS "Cíclica", order_flag AS "Ordenada", cache_size AS "Cache", last_number AS "Último número gravado" FROM all_sequences WHERE sequence_owner = {owner} AND sequence_name = {name}"#))),
        Kind::DataType => spec.sections.push(("Atributos", format!(r#"SELECT attr_name AS "Nome", attr_type_owner AS "Esquema", attr_type_name AS "Tipo", attr_no AS "Posição" FROM all_type_attrs WHERE owner = {owner} AND type_name = {name} ORDER BY attr_no"#))),
        Kind::Procedure | Kind::Function | Kind::Package | Kind::PackageBody => {
            let filter = if matches!(obj.kind, Kind::Package | Kind::PackageBody) {
                spec.sections.push(("Procedimentos", format!("{} WHERE owner = {owner} AND object_name = {name} AND procedure_name IS NOT NULL ORDER BY 1, 2", procedure_list(legacy))));
                format!("package_name = {name}")
            } else {
                format!("package_name IS NULL AND object_name = {name}")
            };
            let defaulted = if legacy { "" } else { r#", defaulted AS "Padrão""# };
            spec.sections.push(("Parâmetros", format!(r#"SELECT object_name AS "Rotina", overload AS "Sobrecarga", argument_name AS "Nome", position AS "Posição", in_out AS "Modo", data_type AS "Tipo", type_owner AS "Esquema", type_name AS "Tipo definido"{defaulted} FROM all_arguments WHERE owner = {owner} AND {filter} ORDER BY {}"#, argument_order(legacy))));
        }
        _ => {}
    }
    if matches!(
        obj.kind,
        Kind::Procedure
            | Kind::Function
            | Kind::Package
            | Kind::PackageBody
            | Kind::Trigger
            | Kind::DataType
    ) {
        spec.sections.push(("Fonte", format!(r#"SELECT line AS "Linha", text AS "Código" FROM all_source WHERE owner = {owner} AND name = {name} AND type = '{kind}' ORDER BY line"#)));
    }
    if matches!(
        obj.kind,
        Kind::Procedure
            | Kind::Function
            | Kind::Package
            | Kind::PackageBody
            | Kind::Trigger
            | Kind::DataType
            | Kind::View
    ) {
        spec.sections.push(("Erros", format!(r#"SELECT line AS "Linha", position AS "Posição", attribute AS "Tipo", text AS "Mensagem" FROM all_errors WHERE owner = {owner} AND name = {name} AND type = '{kind}' ORDER BY sequence"#)));
    }
    spec.sections.extend([
        ("Dependências", format!(r#"SELECT referenced_owner AS "Esquema", referenced_name AS "Objeto", referenced_type AS "Tipo", dependency_type AS "Dependência" FROM all_dependencies WHERE owner = {owner} AND name = {name} AND type = '{kind}' ORDER BY 1,2"#)),
        ("Dependentes", format!(r#"SELECT owner AS "Esquema", name AS "Objeto", type AS "Tipo", dependency_type AS "Dependência" FROM all_dependencies WHERE owner = {owner} AND referenced_owner = {owner} AND referenced_name = {name} AND referenced_type = '{kind}' ORDER BY 1,2"#)),
        ("Permissões", format!(r#"SELECT grantee AS "Beneficiário", privilege AS "Privilégio", grantor AS "Concedido por", grantable AS "Delegável" FROM all_tab_privs WHERE table_schema = {owner} AND table_name = {name} ORDER BY 1,2"#)),
    ]);
}

fn item_pages(spec: &mut ObjectSpec, group: Group<'_>, item: &str) {
    let legacy = spec.oracle_legacy();
    let name = literal(item);
    let (Some(schema), Some(obj)) = (group.schema, group.parent) else {
        let sql = match group.label {
            "Bloqueios" => format!(
                "SELECT sid, serial#, username, blocking_instance, blocking_session, event, seconds_in_wait FROM v$session WHERE sid || ' · ' || username || ' · ' || status = {name} AND blocking_session IS NOT NULL"
            ),
            "Papéis" => format!(
                r#"SELECT role AS "Papel", privilege AS "Privilégio", admin_option AS "Administração" FROM role_sys_privs WHERE role = {name} ORDER BY privilege"#
            ),
            "Espaços de tabelas" => format!(
                r#"SELECT tablespace_name AS "Tablespace", block_size AS "Bloco", status AS "Status", contents AS "Conteúdo", extent_management AS "Extensões" FROM user_tablespaces WHERE tablespace_name = {name}"#
            ),
            _ => session(legacy),
        };
        spec.sections.push(("Geral", sql));
        return;
    };
    let owner = literal(schema);
    let table = literal(&obj.name);
    let (sql, metadata) = match group.label {
        "Procedimentos" => {
            spec.sections.push(("Geral", format!("{} WHERE owner = {owner} AND object_name = {table} AND procedure_name = {name} ORDER BY 2", procedure_list(legacy))));
            spec.sections.push(("Parâmetros", format!(r#"SELECT argument_name AS "Nome", position AS "Posição", overload AS "Sobrecarga", in_out AS "Modo", data_type AS "Tipo" FROM all_arguments WHERE owner = {owner} AND package_name = {table} AND object_name = {name} ORDER BY {}"#, argument_order(legacy))));
            spec.sections
                .push(("DDL", ddl("PACKAGE_SPEC", &owner, &table)));
            return;
        }
        "Índices" => (indexes(&owner, &name, legacy), "INDEX"),
        "Triggers" => (triggers(&owner, &name), "TRIGGER"),
        "Referências" => {
            spec.sections.push((
                "Geral",
                format!(
                    "{} AND c.owner || '.' || c.table_name || ' · ' || c.constraint_name = {name}",
                    references(&owner, &table)
                ),
            ));
            return;
        }
        _ => (
            format!(
                "{} AND c.constraint_name = {name}",
                constraints(&owner, &table, legacy)
            ),
            if group.label == "Chaves estrangeiras" {
                "REF_CONSTRAINT"
            } else {
                "CONSTRAINT"
            },
        ),
    };
    spec.can_drop = true;
    spec.sections.push(("Geral", sql));
    spec.sections.push(("DDL", ddl(metadata, &owner, &name)));
    if matches!(group.label, "Restrições" | "Chaves estrangeiras") {
        spec.sections.push(("Colunas", format!(r#"SELECT column_name AS "Nome", position AS "Posição" FROM all_cons_columns WHERE owner = {owner} AND table_name = {table} AND constraint_name = {name} ORDER BY position"#)));
    }
}

pub(in crate::menu) fn populate(spec: &mut ObjectSpec, target: Target<'_>) {
    let legacy = spec.oracle_legacy();
    match target {
        Target::Database(_) => spec.sections.extend([
            ("Geral", session(legacy)),
            ("Esquemas", format!("{} WHERE username = SYS_CONTEXT('USERENV','CURRENT_SCHEMA') ORDER BY username", users("Esquema", legacy))),
            ("Tamanho dos segmentos", sizes(spec.dialect.delegated_schema).into()),
            ("Papéis", r#"SELECT role AS "Papel" FROM session_roles ORDER BY role"#.into()),
            ("Privilégios", r#"SELECT privilege AS "Privilégio" FROM session_privs ORDER BY privilege"#.into()),
            ("Parâmetros", r#"SELECT parameter AS "Parâmetro", value AS "Valor" FROM nls_session_parameters ORDER BY parameter"#.into()),
            ("Versão", r#"SELECT product AS "Produto", version AS "Versão", status AS "Estado" FROM product_component_version"#.into()),
        ]),
        Target::Schema(schema) => schema_pages(spec, schema),
        Target::Object(schema, obj) => object_pages(spec, schema, obj),
        Target::Column(schema, obj, col) => {
            let owner = literal(schema);
            let name = literal(&obj.name);
            let field = literal(&col.name);
            spec.can_drop = obj.kind == Kind::Table;
            spec.data = Some(inspect::select(schema, obj, &quote(&col.name)));
            spec.sections.extend([
                ("Geral", format!("{} AND c.column_name = {field}", columns(&owner, &name, legacy))),
                ("Padrão", format!(r#"SELECT data_default AS "Valor padrão" FROM all_tab_columns WHERE owner = {owner} AND table_name = {name} AND column_name = {field}"#)),
                ("Restrições", format!(r#"SELECT constraint_name AS "Nome", position AS "Posição" FROM all_cons_columns WHERE owner = {owner} AND table_name = {name} AND column_name = {field} ORDER BY 1"#)),
                ("DDL", ddl(if obj.kind == Kind::MaterializedView { "MATERIALIZED_VIEW" } else { object_kind(obj) }, &owner, &name)),
            ]);
        }
        Target::Item(group, item) => item_pages(spec, group, item),
        Target::Folder(_) => unreachable!("the inspector follows a folder to its parent"),
    }
}
