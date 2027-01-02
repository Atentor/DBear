use super::*;

const OBJECT_GROUPS: &[(&str, &str)] = &[
    ("Tabelas", "'U'"),
    ("Views", "'V'"),
    ("Procedures", "'P','PC'"),
    ("Funções", "'FN','TF','IF','FS','FT'"),
    ("Triggers", "'TR','TA'"),
    ("Sequências", "'SO'"),
    ("Sinônimos", "'SN'"),
    ("Funções agregadas", "'AF'"),
];

pub(in crate::menu) fn populate(spec: &mut ObjectSpec, target: Target<'_>) {
    match target {
        Target::Database(name) => {
            spec.sections.extend([
                ("Geral",format!("SELECT * FROM sys.databases WHERE name={}",literal(name))),
                ("Esquemas","SELECT name AS Nome,USER_NAME(principal_id) AS Proprietário FROM sys.schemas ORDER BY 1".into()),
                ("Arquivos",system("","Arquivos")),("Usuários",system("","Usuários")),("Permissões",system("","Permissões"))
            ]);
        }
        Target::Schema(schema) => {
            let s = literal(schema);
            spec.sections.push(("Geral",format!("SELECT name AS Nome,USER_NAME(principal_id) AS Proprietário,schema_id AS ID FROM sys.schemas WHERE name={s}")));
            for &(label, types) in OBJECT_GROUPS {
                spec.sections.push((label,format!("SELECT name AS Nome,object_id AS ID,type_desc AS Tipo,create_date,modify_date FROM sys.objects WHERE schema_id=SCHEMA_ID({s}) AND type IN ({types}) AND is_ms_shipped=0 ORDER BY 1")));
            }
            spec.sections.push(("Tipos de dados",format!("SELECT name AS Nome,user_type_id AS ID,is_table_type,max_length,precision,scale FROM sys.types WHERE schema_id=SCHEMA_ID({s}) AND is_user_defined=1 ORDER BY 1")));
            spec.sections.push(("Permissões",format!("SELECT USER_NAME(grantee_principal_id) AS Conta,state_desc,permission_name FROM sys.database_permissions WHERE class=3 AND major_id=SCHEMA_ID({s}) ORDER BY 1")));
            spec.sections.push(("DDL",format!("SELECT N'CREATE SCHEMA '+QUOTENAME(name)+N' AUTHORIZATION '+QUOTENAME(USER_NAME(principal_id))+N';' AS DDL FROM sys.schemas WHERE name={s}")));
        }
        Target::Object(schema, obj) => object(spec, schema, obj),
        Target::Column(schema, obj, col) => {
            let id = obj.oid;
            let column = ident(&col.name);
            let table = full(schema, &obj.name);
            let number = col.details.attnum;
            spec.can_drop = obj.kind == Kind::Table;
            spec.data = Some(format!(
                "SELECT {column}\nFROM {table}\nORDER BY (SELECT NULL)"
            ));
            spec.sections.extend([
                (
                    "Geral",
                    column_sql(id, &format!(" AND c.column_id={number}")),
                ),
                (
                    "Índices",
                    component("Índices", id, None, &format!(" AND ic.column_id={number}")),
                ),
                (
                    "Chaves estrangeiras",
                    component(
                        "Chaves estrangeiras",
                        id,
                        None,
                        &format!(" AND x.parent_column_id={number}"),
                    ),
                ),
                (
                    "Referências",
                    component(
                        "Referências",
                        id,
                        None,
                        &format!(" AND x.referenced_column_id={number}"),
                    ),
                ),
            ]);
            if obj.kind == Kind::Table {
                let fields = include_str!("fields.sql").replace("@id", &id.to_string());
                spec.sections.push(("DDL",format!("SELECT N'ALTER TABLE '+QUOTENAME(OBJECT_SCHEMA_NAME({id}))+N'.'+QUOTENAME(OBJECT_NAME({id}))+N' ADD '+LTRIM(line)+N';' AS DDL
                    FROM ({fields}) f WHERE f.column_id={number} AND COL_NAME({id},{number})={}",literal(&col.name))));
            }
        }
        Target::Item(group, name) => {
            if let Some(parent) = group.parent {
                let id = parent.oid;
                spec.sections
                    .push(("Geral", component(group.label, id, Some(name), "")));
                spec.can_drop = matches!(
                    group.label,
                    "Restrições" | "Triggers" | "Chaves estrangeiras"
                ) || group.label == "Índices"
                    && !parent
                        .sections
                        .get("Restrições")
                        .is_some_and(|v| v.iter().any(|i| i == name));
                if group.label == "Triggers" {
                    spec.sections.push((
                        "DDL",
                        format!(
                            "SELECT {MODULE_FIELDS}
                        FROM sys.objects o JOIN sys.sql_modules m ON m.object_id=o.object_id
                        WHERE o.parent_object_id={id} AND o.type='TR' AND o.name={}",
                            literal(name)
                        ),
                    ));
                }
                if group.label == "Índices" {
                    spec.sections.push(("DDL", index_ddl(id, Some(name))));
                }
                if matches!(group.label, "Restrições" | "Chaves estrangeiras") {
                    let ddl = if parent
                        .sections
                        .get("Índices")
                        .is_some_and(|names| names.iter().any(|n| n == name))
                        && group.label == "Restrições"
                    {
                        // A CHECK or DEFAULT may share its name with an unrelated index.
                        let index = index_ddl(id, Some(name));
                        format!(
                            "SELECT DDL FROM ({index}) idx WHERE EXISTS(SELECT 1 FROM sys.key_constraints WHERE parent_object_id={id} AND name={}) UNION ALL {}",
                            literal(name),
                            constraint_ddl(id, name)
                        )
                    } else {
                        constraint_ddl(id, name)
                    };
                    spec.sections.push(("DDL", ddl));
                }
            } else {
                spec.sections.push(("Geral", system(group.label, name)));
            }
        }
        Target::Folder(_) => {}
    }
}

fn object(spec: &mut ObjectSpec, schema: &str, obj: &DbObject) {
    let id = obj.oid;
    spec.can_drop = true;
    if obj.kind == Kind::DataType {
        spec.sections.push((
            "Geral",
            format!("SELECT * FROM sys.types WHERE user_type_id={id}"),
        ));
        spec.sections.push(("Colunas",format!("SELECT c.name AS Nome,TYPE_NAME(c.user_type_id) AS Tipo,c.max_length,c.precision,c.scale,c.is_nullable FROM sys.table_types t JOIN sys.columns c ON t.type_table_object_id=c.object_id WHERE t.user_type_id={id} ORDER BY c.column_id")));
        spec.sections.push(("Usos",format!("SELECT OBJECT_SCHEMA_NAME(object_id) AS Esquema,OBJECT_NAME(object_id) AS Nome,name AS Coluna FROM sys.columns WHERE user_type_id={id} ORDER BY 1,2")));
        if obj.return_type.is_some() {
            spec.sections.push(("DDL",format!("SELECT N'CREATE TYPE '+QUOTENAME(SCHEMA_NAME(a.schema_id))+N'.'+QUOTENAME(a.name)+N' FROM '
                +CASE WHEN t.name IN ('binary','varbinary','char','varchar','nchar','nvarchar') THEN
                    CONCAT(t.name,N'(',CASE WHEN a.max_length=-1 THEN 'max' ELSE CONVERT(varchar(10),a.max_length / CASE WHEN t.name IN ('nchar','nvarchar') THEN 2 ELSE 1 END) END,N')')
                WHEN t.name IN ('decimal','numeric') THEN CONCAT(t.name,'(',a.precision,',',a.scale,')')
                WHEN t.name IN ('time','datetime2','datetimeoffset') THEN CONCAT(t.name,'(',a.scale,')') ELSE t.name END
                +CASE WHEN a.is_nullable=1 THEN ' NULL;' ELSE ' NOT NULL;' END AS DDL
                FROM sys.types a JOIN sys.types t ON t.user_type_id=a.system_type_id
                WHERE a.user_type_id={id} AND a.is_table_type=0 AND a.is_assembly_type=0")));
        }
        return;
    }
    let source = match obj.kind {
        Kind::Table => "tables",
        Kind::View => "views",
        Kind::Sequence => "sequences",
        Kind::Synonym => "synonyms",
        Kind::Trigger => "triggers",
        Kind::Procedure => "procedures",
        _ => "objects",
    };
    let general = if obj.kind == Kind::Sequence {
        format!(
            "SELECT name AS Nome,TYPE_NAME(user_type_id) AS Tipo,CONVERT(nvarchar(100),start_value) AS Início,CONVERT(nvarchar(100),increment) AS Incremento,CONVERT(nvarchar(100),current_value) AS Atual,CONVERT(nvarchar(100),minimum_value) AS Mínimo,CONVERT(nvarchar(100),maximum_value) AS Máximo,is_cycling,is_exhausted,cache_size FROM sys.sequences WHERE object_id={id}"
        )
    } else {
        format!("SELECT * FROM sys.{source} WHERE object_id={id}")
    };
    spec.sections.push(("Geral", general));
    if readable(obj.kind) {
        spec.data_keys = inspect::primary_keys(obj);
        let projection = if obj.columns.is_empty() {
            "*".into()
        } else {
            obj.columns
                .iter()
                .map(|c| ident(&c.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let order = if spec.data_keys.is_empty() {
            "(SELECT NULL)".into()
        } else {
            spec.data_keys
                .iter()
                .map(|s| ident(s))
                .collect::<Vec<_>>()
                .join(", ")
        };
        spec.data = Some(format!(
            "SELECT {projection}\nFROM {}\nORDER BY {order}",
            full(schema, &obj.name)
        ));
        spec.sections.push(("Colunas", column_sql(id, "")));
        if obj.kind == Kind::Table {
            spec.diagram = Some(id);
            for page in ["Restrições", "Chaves estrangeiras", "Referências"] {
                spec.sections.push((page, component(page, id, None, "")));
            }
            spec.sections.push(("Partições",format!("SELECT i.name AS Índice,p.partition_number,p.rows,p.data_compression_desc,f.name AS Armazenamento FROM sys.partitions p JOIN sys.indexes i ON i.object_id=p.object_id AND i.index_id=p.index_id LEFT JOIN sys.data_spaces f ON f.data_space_id=i.data_space_id WHERE p.object_id={id} ORDER BY p.index_id,p.partition_number")));
        }
        for page in ["Índices", "Triggers"] {
            spec.sections.push((page, component(page, id, None, "")));
        }
        spec.sections.push(("Estatísticas",format!("SELECT name AS Nome,STATS_DATE(object_id,stats_id) AS Atualização,auto_created,user_created,no_recompute,filter_definition FROM sys.stats WHERE object_id={id} ORDER BY 1")));
    }
    if matches!(obj.kind, Kind::Function | Kind::Procedure | Kind::Aggregate) {
        spec.sections
            .push(("Parâmetros", component("Parâmetros", id, None, "")));
    }
    spec.sections.extend([
        ("Propriedades estendidas",format!("SELECT name AS Nome,COL_NAME(major_id,minor_id) AS Coluna,CONVERT(nvarchar(4000),value) AS Valor FROM sys.extended_properties WHERE class=1 AND major_id={id} ORDER BY minor_id,name")),
        ("Permissões",format!("SELECT USER_NAME(grantee_principal_id) AS Conta,permission_name,state_desc,COL_NAME(major_id,minor_id) AS Coluna FROM sys.database_permissions WHERE class=1 AND major_id={id} ORDER BY 1,2")),
        ("Dependências",format!("SELECT DISTINCT referenced_server_name AS Servidor,referenced_database_name AS Banco,COALESCE(referenced_schema_name,OBJECT_SCHEMA_NAME(referenced_id)) AS Esquema,referenced_entity_name AS Nome,referenced_class_desc AS Tipo FROM sys.sql_expression_dependencies WHERE referencing_id={id} ORDER BY 3,4")),
        ("Impacto",format!("SELECT DISTINCT OBJECT_SCHEMA_NAME(referencing_id) AS Esquema,OBJECT_NAME(referencing_id) AS Nome,referencing_class_desc AS Tipo FROM sys.sql_expression_dependencies WHERE referenced_id={id} AND referenced_class=1 UNION SELECT OBJECT_SCHEMA_NAME(parent_object_id),OBJECT_NAME(parent_object_id),'FOREIGN KEY' FROM sys.foreign_keys WHERE referenced_object_id={id} ORDER BY 1,2"))
    ]);
    let ddl = match obj.kind {
        Kind::Table => include_str!("table.sql")
            .replace("@fields", include_str!("fields.sql"))
            .replace("@constraints", include_str!("constraints.sql"))
            .replace("@id", &id.to_string())
            .replace("@indexes", &index_ddl(id, None)),
        Kind::View | Kind::Procedure | Kind::Function | Kind::Trigger => {
            format!("SELECT {MODULE_FIELDS} FROM sys.objects o JOIN sys.sql_modules m ON m.object_id=o.object_id
                WHERE o.object_id={id} AND o.name={} AND o.schema_id=SCHEMA_ID({})",literal(&obj.name),literal(schema))
        }
        Kind::Synonym => format!(
            "SELECT N'CREATE SYNONYM '+QUOTENAME(SCHEMA_NAME(schema_id))+N'.'+QUOTENAME(name)+N' FOR '+base_object_name+N';' AS DDL FROM sys.synonyms WHERE object_id={id}"
        ),
        Kind::Sequence => format!(
            "SELECT CONCAT(N'CREATE SEQUENCE ',QUOTENAME(SCHEMA_NAME(schema_id)),N'.',QUOTENAME(name),N' AS ',TYPE_NAME(user_type_id),CASE WHEN TYPE_NAME(user_type_id) IN ('numeric','decimal') THEN CONCAT('(',precision,',0)') ELSE '' END,N' START WITH ',CONVERT(nvarchar(100),start_value),N' INCREMENT BY ',CONVERT(nvarchar(100),increment),N' MINVALUE ',CONVERT(nvarchar(100),minimum_value),N' MAXVALUE ',CONVERT(nvarchar(100),maximum_value),CASE WHEN is_cycling=1 THEN ' CYCLE' ELSE ' NO CYCLE' END,CASE WHEN is_cached=0 THEN ' NO CACHE' WHEN cache_size IS NULL THEN ' CACHE' ELSE CONCAT(' CACHE ',cache_size) END,N';') AS DDL FROM sys.sequences WHERE object_id={id}"
        ),
        _ => return,
    };
    spec.sections.push(("DDL", ddl));
}

fn index_ddl(id: u32, name: Option<&str>) -> String {
    include_str!("index.sql")
        .replace("@id", &id.to_string())
        .replace(
            "@filter",
            &name
                .map(|s| format!(" AND i.name={}", literal(s)))
                .unwrap_or_default(),
        )
}

fn constraint_ddl(id: u32, name: &str) -> String {
    let constraints = include_str!("constraints.sql").replace("@id", &id.to_string());
    format!(
        "SELECT DDL FROM ({constraints}) d WHERE name={}",
        literal(name)
    )
}

fn column_sql(id: u32, filter: &str) -> String {
    format!("SELECT c.name AS Nome,t.name AS Tipo,c.max_length AS Bytes,c.precision,c.scale,c.is_nullable,c.collation_name,
        c.is_identity,CONVERT(nvarchar(100),ic.seed_value) AS Semente,CONVERT(nvarchar(100),ic.increment_value) AS Incremento,
        cc.definition AS Expressão,cc.is_persisted,d.definition AS Padrão,CONVERT(nvarchar(4000),ep.value) AS Comentário,c.column_id AS ID,
        c.is_hidden,c.is_sparse,c.is_rowguidcol,c.is_masked,mask.masking_function,c.encryption_type_desc,c.generated_always_type_desc
        FROM sys.columns c JOIN sys.types t ON c.user_type_id=t.user_type_id
        LEFT JOIN sys.identity_columns ic ON c.object_id=ic.object_id AND c.column_id=ic.column_id
        LEFT JOIN sys.computed_columns cc ON c.object_id=cc.object_id AND c.column_id=cc.column_id
        LEFT JOIN sys.default_constraints d ON c.default_object_id=d.object_id
        LEFT JOIN sys.masked_columns mask ON mask.object_id=c.object_id AND mask.column_id=c.column_id
        LEFT JOIN sys.extended_properties ep ON ep.class=1 AND ep.major_id=c.object_id AND ep.minor_id=c.column_id AND ep.name='MS_Description'
        WHERE c.object_id={id}{filter} ORDER BY c.column_id")
}

fn component(page: &str, id: u32, item: Option<&str>, other: &str) -> String {
    let filter = |field: &str| {
        item.map(|s| format!(" AND {field}={}", literal(s)))
            .unwrap_or_default()
    };
    match page{
        "Índices"=>format!("SELECT i.name AS Nome,c.name AS Coluna,i.type_desc,ic.key_ordinal,ic.is_descending_key,ic.is_included_column,i.is_primary_key,i.is_unique,i.is_disabled,i.filter_definition,f.name AS Armazenamento
           FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id=i.object_id AND ic.index_id=i.index_id
           LEFT JOIN sys.columns c ON c.object_id=i.object_id AND c.column_id=ic.column_id
           LEFT JOIN sys.data_spaces f ON f.data_space_id=i.data_space_id
           WHERE i.object_id={id} AND i.name IS NOT NULL AND i.is_hypothetical=0 {}{other} ORDER BY 1,ic.index_column_id",filter("i.name")),
        "Chaves estrangeiras"|"Referências"=>{
            let side=if page=="Referências"{"referenced"}else{"parent"};
            format!("SELECT f.name AS Nome,OBJECT_SCHEMA_NAME(f.parent_object_id) AS Esquema,OBJECT_NAME(f.parent_object_id) AS Tabela,
             COL_NAME(x.parent_object_id,x.parent_column_id) AS Coluna,OBJECT_SCHEMA_NAME(x.referenced_object_id) AS EsquemaDestino,OBJECT_NAME(x.referenced_object_id) AS Destino,
             COL_NAME(x.referenced_object_id,x.referenced_column_id) AS ColunaDestino,f.delete_referential_action_desc,f.update_referential_action_desc,f.is_disabled,f.is_not_trusted
             FROM sys.foreign_keys f JOIN sys.foreign_key_columns x ON f.object_id=x.constraint_object_id
             WHERE f.{side}_object_id={id} {}{other} ORDER BY 1,x.constraint_column_id",filter("f.name"))
        }
        "Restrições"=>format!("SELECT o.name AS Nome,o.type_desc AS Tipo,COL_NAME(o.parent_object_id,COALESCE(ic.column_id,d.parent_column_id,c.parent_column_id)) AS Coluna,
           COALESCE(d.definition,c.definition) AS Expressão,c.is_disabled,c.is_not_trusted
           FROM sys.objects o LEFT JOIN sys.key_constraints k ON k.object_id=o.object_id
           LEFT JOIN sys.index_columns ic ON ic.object_id=k.parent_object_id AND ic.index_id=k.unique_index_id AND ic.key_ordinal>0
           LEFT JOIN sys.check_constraints c ON c.object_id=o.object_id LEFT JOIN sys.default_constraints d ON d.object_id=o.object_id
           WHERE o.parent_object_id={id} AND o.type IN ('PK','C','UQ','D') {} ORDER BY 1,ic.key_ordinal",filter("o.name")),
        "Triggers"=>format!("SELECT name AS Nome,object_id AS ID,is_instead_of_trigger,is_disabled,is_not_for_replication,create_date,modify_date,OBJECT_DEFINITION(object_id) AS DDL FROM sys.triggers WHERE parent_id={id} {} ORDER BY 1",filter("name")),
        "Parâmetros"=>format!("SELECT name AS Nome,TYPE_NAME(user_type_id) AS Tipo,max_length,precision,scale,is_output,is_readonly,parameter_id FROM sys.parameters WHERE object_id={id} {} ORDER BY parameter_id",filter("CONCAT(CASE WHEN is_output=1 THEN 'OUT ' ELSE 'IN ' END,name)")),
        _=>String::new()
    }
}

fn system(group: &str, name: &str) -> String {
    match group {
        "Papéis" => {
            return format!(
                "SELECT r.name AS Papel,m.name AS Membro,m.type_desc FROM sys.database_principals r LEFT JOIN sys.database_role_members a ON a.role_principal_id=r.principal_id LEFT JOIN sys.database_principals m ON m.principal_id=a.member_principal_id WHERE r.name={} ORDER BY m.name",
                literal(name)
            );
        }
        "Grupos de arquivos" => {
            return format!(
                "SELECT g.name AS Grupo,g.is_default,g.is_read_only,f.name AS Arquivo,f.physical_name,f.size FROM sys.filegroups g LEFT JOIN sys.database_files f ON f.data_space_id=g.data_space_id WHERE g.name={}",
                literal(name)
            );
        }
        _ => {}
    }
    match name{
        "Versão"=>"SELECT @@VERSION AS Versão,@@SERVERNAME AS Servidor,DB_NAME() AS Banco,ORIGINAL_LOGIN() AS Login,USER_NAME() AS Usuário,SCHEMA_NAME() AS Esquema",
        "Configurações"=>"SELECT name,value_in_use,description FROM sys.configurations ORDER BY name",
        "Conexões"=>"SELECT session_id,connect_time,net_transport,protocol_type,encrypt_option,auth_scheme,client_net_address FROM sys.dm_exec_connections ORDER BY 1",
        "Bancos de dados"=>"SELECT name AS Nome,state_desc,compatibility_level,collation_name,recovery_model_desc FROM sys.databases ORDER BY 1",
        "Esperas"=>"SELECT TOP (200) wait_type,waiting_tasks_count,wait_time_ms,max_wait_time_ms FROM sys.dm_os_wait_stats ORDER BY wait_time_ms DESC",
        "Arquivos"=>"SELECT name AS Nome,physical_name,type_desc,state_desc,size,max_size,growth FROM sys.database_files ORDER BY 1",
        "Usuários"=>"SELECT name AS Nome,type_desc,default_schema_name,create_date,modify_date FROM sys.database_principals WHERE type<>'R' ORDER BY 1",
        "Permissões"=>"SELECT USER_NAME(grantee_principal_id) AS Conta,class_desc,state_desc,permission_name,major_id,minor_id FROM sys.database_permissions ORDER BY 1,2",
        "Partições"=>"SELECT OBJECT_SCHEMA_NAME(object_id) AS Esquema,OBJECT_NAME(object_id) AS Nome,index_id,partition_number,rows,data_compression_desc FROM sys.partitions WHERE partition_number>1 ORDER BY 1,2",
        "Estatísticas"=>"SELECT OBJECT_SCHEMA_NAME(object_id) AS Esquema,OBJECT_NAME(object_id) AS Nome,name AS Estatística,STATS_DATE(object_id,stats_id) AS Atualização FROM sys.stats ORDER BY 1,2",
        "Dependências"=>"SELECT OBJECT_NAME(referencing_id) AS Origem,referenced_schema_name,referenced_entity_name FROM sys.sql_expression_dependencies ORDER BY 1,2",
        "Locks"=>"SELECT * FROM sys.dm_tran_locks WHERE resource_database_id=DB_ID() ORDER BY request_session_id",
        _=>"SELECT session_id,blocking_session_id,status,wait_type,wait_time,wait_resource FROM sys.dm_exec_requests WHERE blocking_session_id<>0"
    }.into()
}
