//! SQL generated for review and one short-lived, read-only constraint lookup.
use super::{App, Engine, Id, SessionContext, Tab, heading};
use crate::model::{Command, Connection, Event, Session};
use database::{ResultSet, SessionPurpose};
use sql_editor::{JoinSite, JoinSource};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn literal(engine: Engine, raw: &str) -> String {
    let escaped = raw.replace('\'', "''");
    match engine {
        Engine::PostgreSql => format!("E'{}'", escaped.replace('\\', "\\\\")),
        Engine::Oracle => format!("'{escaped}'"),
        Engine::MySql => database::mysql_sql::literal(raw),
        Engine::SqlServer => database::mssql_sql::literal(raw),
    }
}

pub(super) fn search_sql(
    engine: Engine,
    legacy: bool,
    needle: &str,
    exact: bool,
) -> Result<String, String> {
    if needle.trim().is_empty() || needle.len() > 1024 || needle.contains(['\0', '\r', '\n']) {
        return Err("Informe um termo em uma linha, com até 1.024 bytes.".into());
    }
    let term = literal(engine, needle);
    let fold = |s: &str| {
        if exact {
            s.to_owned()
        } else {
            format!("LOWER({s})")
        }
    };
    let parameter = fold(&term);
    Ok(match engine {
        Engine::SqlServer => {
            // CHARINDEX treats %, _, and [ literally. A binary comparison
            // after optional case folding also works in a CI database.
            let body = fold("m.definition");
            format!(
                r#"SELECT s.name AS [schema], o.type_desc AS tipo, o.name AS objeto, m.definition AS fonte
FROM sys.sql_modules AS m
JOIN sys.objects AS o ON o.object_id=m.object_id
JOIN sys.schemas AS s ON s.schema_id=o.schema_id
WHERE o.is_ms_shipped=0 AND m.definition IS NOT NULL
  AND CHARINDEX({parameter} COLLATE Latin1_General_100_BIN2, {body} COLLATE Latin1_General_100_BIN2) > 0
ORDER BY 1,2,3;"#
            )
        }
        Engine::MySql => {
            let body = fold("source_text");
            format!(
                r#"SELECT DATABASE() AS banco, kind AS tipo, object_name AS objeto, source_text AS fonte
FROM (
    SELECT TABLE_NAME AS object_name, 'VIEW' AS kind, VIEW_DEFINITION AS source_text
    FROM information_schema.VIEWS WHERE TABLE_SCHEMA = DATABASE()
    UNION ALL
    SELECT ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION
    FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE()
    UNION ALL
    SELECT TRIGGER_NAME, 'TRIGGER', ACTION_STATEMENT
    FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE()
    UNION ALL
    SELECT EVENT_NAME, 'EVENT', EVENT_DEFINITION
    FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE()
) AS sources
WHERE LOCATE(CAST({parameter} AS BINARY), CAST({body} AS BINARY)) > 0
ORDER BY 2, 3;"#
            )
        }
        Engine::PostgreSql => {
            let expression = fold("l.code");
            format!(
                r#"-- Busca literal por linha, respeitando a visibilidade e os privilégios da sessão.
WITH sources(owner, kind, object_name, body) AS (
    SELECT n.nspname, 'ROUTINE', p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           CASE WHEN NOT EXISTS (SELECT 1 FROM pg_catalog.pg_aggregate a WHERE a.aggfnoid = p.oid)
                THEN pg_catalog.pg_get_functiondef(p.oid) END
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE pg_catalog.has_schema_privilege(n.oid,'USAGE')
      AND pg_catalog.has_function_privilege(p.oid,'EXECUTE')
    UNION ALL
    SELECT n.nspname, CASE c.relkind WHEN 'm' THEN 'MATERIALIZED VIEW' ELSE 'VIEW' END,
           c.relname::text, pg_catalog.pg_get_viewdef(c.oid, true)
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relkind IN ('v','m') AND pg_catalog.has_schema_privilege(n.oid,'USAGE')
      AND pg_catalog.has_any_column_privilege(c.oid,'SELECT')
    UNION ALL
    SELECT n.nspname, 'TRIGGER', c.relname::text || '.' || t.tgname::text,
           pg_catalog.pg_get_triggerdef(t.oid,true)
    FROM pg_catalog.pg_trigger t
    JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE NOT t.tgisinternal AND pg_catalog.has_schema_privilege(n.oid,'USAGE')
      AND (pg_catalog.has_any_column_privilege(c.oid,'SELECT')
           OR pg_catalog.has_table_privilege(c.oid,'TRIGGER'))
)
SELECT s.owner AS "Schema", s.kind AS "Tipo", s.object_name AS "Objeto",
       l.line_no AS "Linha", l.code AS "Fonte"
FROM sources s
CROSS JOIN LATERAL pg_catalog.unnest(pg_catalog.string_to_array(s.body, E'\n'))
    WITH ORDINALITY AS l(code, line_no)
WHERE pg_catalog.strpos({expression}, {parameter}) > 0
ORDER BY 1, 2, 3, 4;"#
            )
        }
        Engine::Oracle => {
            let expression = fold("s.text");
            let mut sql = format!(
                r#"-- Busca literal por linha nas fontes acessíveis à sessão.
SELECT s.owner AS "Schema", s.type AS "Tipo", s.name AS "Objeto",
       s.line AS "Linha", s.text AS "Fonte"
FROM SYS.ALL_SOURCE s
WHERE INSTR({expression}, {parameter}) > 0"#
            );
            if !legacy {
                let view = fold("v.text_vc");
                sql.push_str(&format!(
                    r#"
UNION ALL
-- TEXT_VC pode truncar a definição. A linha exata de views não é informada.
SELECT v.owner, 'VIEW', v.view_name, CAST(NULL AS NUMBER), v.text_vc
FROM SYS.ALL_VIEWS v
WHERE INSTR({view}, {parameter}) > 0"#
                ));
            }
            sql.push_str("\nORDER BY 1, 2, 3, 4;");
            sql
        }
    })
}

fn constraints(engine: Engine, source: &JoinSource) -> String {
    let schema = literal(engine, &source.schema);
    let table = literal(engine, &source.table);
    match engine {
        Engine::SqlServer => format!(
            r#"SELECT fk.object_id, fk.name, ps.name, p.name, pc.name, rs.name, r.name, rc.name,
       k.constraint_column_id, (SELECT COUNT(*) FROM sys.foreign_key_columns f
                               WHERE f.constraint_object_id = fk.object_id)
FROM sys.foreign_keys AS fk
JOIN sys.foreign_key_columns AS k ON k.constraint_object_id = fk.object_id
JOIN sys.tables AS p ON p.object_id = k.parent_object_id
JOIN sys.schemas AS ps ON ps.schema_id = p.schema_id
JOIN sys.columns AS pc ON pc.object_id = p.object_id AND pc.column_id = k.parent_column_id
JOIN sys.tables AS r ON r.object_id = k.referenced_object_id
JOIN sys.schemas AS rs ON rs.schema_id = r.schema_id
JOIN sys.columns AS rc ON rc.object_id = r.object_id AND rc.column_id = k.referenced_column_id
WHERE (ps.name={schema} AND p.name={table}) OR (rs.name={schema} AND r.name={table})
ORDER BY fk.object_id, k.constraint_column_id"#
        ),
        Engine::MySql => format!(
            r#"SELECT k.CONSTRAINT_SCHEMA, k.CONSTRAINT_NAME, k.TABLE_SCHEMA, k.TABLE_NAME,
       k.COLUMN_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME,
       k.REFERENCED_COLUMN_NAME, k.ORDINAL_POSITION,
       (SELECT COUNT(*) FROM information_schema.KEY_COLUMN_USAGE p
         WHERE p.CONSTRAINT_SCHEMA=k.CONSTRAINT_SCHEMA AND p.CONSTRAINT_NAME=k.CONSTRAINT_NAME
           AND p.TABLE_NAME=k.TABLE_NAME)
FROM information_schema.KEY_COLUMN_USAGE k
WHERE k.REFERENCED_TABLE_NAME IS NOT NULL
  AND ((k.TABLE_SCHEMA={schema} AND k.TABLE_NAME={table})
    OR (k.REFERENCED_TABLE_SCHEMA={schema} AND k.REFERENCED_TABLE_NAME={table}))
ORDER BY k.CONSTRAINT_SCHEMA, k.CONSTRAINT_NAME, k.ORDINAL_POSITION"#
        ),
        Engine::PostgreSql => format!(
            r#"SELECT k.oid::text, k.conname, ns.nspname, src.relname, a.attname,
       nr.nspname, dest.relname, b.attname, ord.i::text, array_length(k.conkey,1)::text
FROM pg_catalog.pg_constraint k
JOIN pg_catalog.pg_class src ON src.oid=k.conrelid
JOIN pg_catalog.pg_class dest ON dest.oid=k.confrelid
JOIN pg_catalog.pg_namespace ns ON ns.oid=src.relnamespace
JOIN pg_catalog.pg_namespace nr ON nr.oid=dest.relnamespace
CROSS JOIN LATERAL pg_catalog.generate_subscripts(k.conkey,1) AS ord(i)
JOIN pg_catalog.pg_attribute a ON a.attrelid=src.oid AND a.attnum=k.conkey[ord.i]
JOIN pg_catalog.pg_attribute b ON b.attrelid=dest.oid AND b.attnum=k.confkey[ord.i]
WHERE k.contype='f'
  AND ((ns.nspname={schema} AND src.relname={table}) OR (nr.nspname={schema} AND dest.relname={table}))
  AND pg_catalog.has_schema_privilege(ns.oid,'USAGE') AND pg_catalog.has_schema_privilege(nr.oid,'USAGE')
  AND pg_catalog.has_column_privilege(src.oid,a.attnum,'SELECT')
  AND pg_catalog.has_column_privilege(dest.oid,b.attnum,'SELECT')
ORDER BY k.oid, ord.i"#
        ),
        Engine::Oracle => format!(
            r#"SELECT k.owner, k.constraint_name, k.owner, k.table_name, a.column_name,
       p.owner, p.table_name, b.column_name, a.position,
       COUNT(*) OVER (PARTITION BY k.owner,k.constraint_name)
FROM SYS.ALL_CONSTRAINTS k
JOIN SYS.ALL_CONSTRAINTS p ON p.owner=k.r_owner AND p.constraint_name=k.r_constraint_name
JOIN SYS.ALL_CONS_COLUMNS a ON a.owner=k.owner AND a.constraint_name=k.constraint_name AND a.table_name=k.table_name
JOIN SYS.ALL_CONS_COLUMNS b ON b.owner=p.owner AND b.constraint_name=p.constraint_name AND b.table_name=p.table_name AND a.position=b.position
WHERE k.constraint_type='R' AND k.status='ENABLED'
  AND ((k.owner={schema} AND k.table_name={table}) OR (p.owner={schema} AND p.table_name={table}))
ORDER BY k.owner, k.constraint_name, a.position"#
        ),
    }
}

struct Suggestion {
    label: String,
    sql: String,
}

fn suggestions(site: &JoinSite, index: usize, set: ResultSet) -> Result<Vec<Suggestion>, String> {
    let mut choices = Vec::new();
    let rows = set.rows;
    if rows
        .iter()
        .any(|row| row.len() != 10 || row.iter().any(|v| v.as_deref().is_none_or(str::is_empty)))
    {
        return Err("A consulta de chaves retornou metadados incompletos.".into());
    }
    for group in rows.chunk_by(|a, b| a[0..2] == b[0..2]) {
        let first = &group[0];
        let v = |n: usize| first[n].as_deref().unwrap();
        if group.iter().enumerate().any(|(i, r)| {
            r[2..4] != first[2..4]
                || r[5..7] != first[5..7]
                || r[8].as_deref().unwrap().trim().parse::<usize>() != Ok(i + 1)
                || r[9].as_deref().unwrap().trim().parse::<usize>() != Ok(group.len())
        }) {
            // A grant for just one column of a composite key is insufficient.
            continue;
        }
        for (from, to, local, other, direction) in [
            (2, 5, 4usize, 7usize, "Referência"),
            (5, 2, 7, 4, "Dependente"),
        ] {
            if !site.matches_source(index, v(from), v(from + 1)) {
                continue;
            }
            let pairs = group
                .iter()
                .map(|r| (r[local].clone().unwrap(), r[other].clone().unwrap()))
                .collect::<Vec<_>>();
            if let Some(sql) = site.suggestion(index, v(to), v(to + 1), &pairs) {
                choices.push(Suggestion {
                    label: format!("{direction} · {} · {} par(es)", v(1), pairs.len()),
                    sql,
                });
            }
        }
    }
    Ok(choices)
}

struct Reader {
    session: Session,
    started: Instant,
    sent: bool,
}
impl Drop for Reader {
    fn drop(&mut self) {
        if self.sent {
            self.session.cancel();
        }
    }
}

pub(super) struct Join {
    session: SessionContext,
    source: Arc<String>,
    site: JoinSite,
    selected: usize,
    reader: Option<Reader>,
    choices: Result<Vec<Suggestion>, String>,
}

impl Join {
    pub(super) fn new(tab: &Tab, c: &Connection, ctx: &egui::Context) -> Result<Self, String> {
        let live = c.live.as_ref().ok_or("Conecte o perfil primeiro.")?;
        let mut panel = Self {
            session: live.info.context.clone(),
            source: tab.editor.text.snapshot(),
            site: tab.editor.join_site(&live.info.schema)?,
            selected: 0,
            reader: None,
            choices: Ok(Vec::new()),
        };
        panel.start(c, ctx)?;
        Ok(panel)
    }

    fn start(&mut self, c: &Connection, ctx: &egui::Context) -> Result<(), String> {
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint();
        let profile = c.worker_profile();
        let session = if profile.credential_id.is_some() {
            Session::saved(profile, SessionPurpose::Editor, wake)
        } else {
            Session::open(profile, c.utility_password()?, wake, SessionPurpose::Editor)
        };
        self.reader = Some(Reader {
            session,
            started: Instant::now(),
            sent: false,
        });
        Ok(())
    }

    fn poll(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let Some(reader) = &mut self.reader else {
            return Ok(());
        };
        let remaining = Duration::from_secs(20).saturating_sub(reader.started.elapsed());
        if remaining.is_zero() {
            return Err("Tempo esgotado ao consultar chaves estrangeiras.".into());
        }
        ctx.request_repaint_after(remaining);
        while let Some(event) = reader.session.try_recv() {
            match event {
                Event::Connected(info)
                    if !reader.sent && info.context.workspace() == self.session.workspace() =>
                {
                    let sql = constraints(reader.session.engine, &self.site.sources[self.selected]);
                    reader.session.send(Command::Execute(sql))?;
                    reader.sent = true;
                }
                Event::Finished(mut r) if reader.sent => {
                    reader.sent = false;
                    if r.truncated || r.cursor.is_some() || r.sets.len() != 1 {
                        return Err("Resposta incompleta. Nenhum JOIN foi sugerido.".into());
                    }
                    self.choices = suggestions(&self.site, self.selected, r.sets.pop().unwrap());
                    self.reader = None;
                    return Ok(());
                }
                Event::Error(e) | Event::Disconnected(e) => return Err(e),
                _ => return Err("O destino mudou ou a resposta de catálogo é inesperada.".into()),
            }
        }
        Ok(())
    }

    pub(super) fn show(
        &mut self,
        app: &mut App,
        ui: &mut egui::Ui,
        connection: Option<Id>,
        max: f32,
    ) -> bool {
        let Some(c) = app.connection(connection).filter(|c| {
            c.live
                .as_ref()
                .is_some_and(|l| self.session.same_session(&l.info.context))
        }) else {
            app.notice = Some("A sessão mudou. Solicite o JOIN novamente.".into());
            return true;
        };
        heading(ui, "Sugerir JOIN por chave estrangeira");
        ui.weak("Consulta o catálogo em sessão auxiliar. Confira o schema, o apelido e a condição antes de inserir no SQL.");
        let source_label = |s: &JoinSource| format!("{}.{} · {}", s.schema, s.table, s.qualifier);
        let old = self.selected;
        ui.add_enabled_ui(self.reader.is_none(), |ui| {
            egui::ComboBox::from_id_salt("join-source")
                .selected_text(source_label(&self.site.sources[self.selected]))
                .show_ui(ui, |ui| {
                    for (i, s) in self.site.sources.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, i, source_label(s));
                    }
                });
        });
        if old != self.selected
            && let Err(e) = self.start(c, ui.ctx())
        {
            self.choices = Err(e);
        }
        if let Err(e) = self.poll(ui.ctx()) {
            self.reader = None;
            self.choices = Err(e);
        }
        if self.reader.is_some() {
            ui.spinner();
            ui.weak("Consultando o catálogo. Feche para cancelar.");
            return false;
        }
        let mut close = false;
        match &self.choices {
            Ok(choices) if choices.is_empty() => {
                ui.weak("Nenhuma chave completa visível. Confira a tabela e as permissões.");
            }
            Ok(choices) => {
                egui::ScrollArea::vertical().max_height(max).show(ui, |ui| {
                    for (i, item) in choices.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            ui.separator();
                            ui.strong(&item.label);
                            ui.monospace(item.sql.trim());
                            if ui.button("Inserir no cursor").clicked() {
                                if let Some(tab) = app.tab_mut().filter(|t| {
                                    !t.running()
                                        && !t.grid.dirty()
                                        && t.editor.text == self.source.as_str()
                                }) {
                                    self.site.insert(&mut tab.editor, &item.sql);
                                    app.schedule_workspace();
                                } else {
                                    app.notice =
                                        Some("A aba mudou. Solicite o JOIN novamente.".into());
                                }
                                close = true;
                            }
                        });
                    }
                });
            }
            Err(e) => {
                ui.colored_label(ui::palette(ui).danger, e);
            }
        }
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sql_editor::SqlEditor;

    fn site(sql: &str) -> JoinSite {
        let mut editor = SqlEditor::new(sql.to_owned());
        editor.restore_selection([sql.chars().count(); 2]);
        editor.join_site("public").unwrap()
    }

    #[test]
    fn no_partial_pairs_and_distinct_forward_reverse_and_self_joins() {
        let rows = || {
            [
                [
                    "1", "fk", "public", "t", "tenant", "public", "t", "tenant", "1", "2",
                ],
                [
                    "1", "fk", "public", "t", "parent", "public", "t", "id", "2", "2",
                ],
                [
                    "2", "fk2", "sales", "lines", "item", "public", "t", "id", "1", "1",
                ],
            ]
            .into_iter()
            .map(|r| r.into_iter().map(|v| Some(v.into())).collect())
            .collect::<Vec<Vec<Option<String>>>>()
        };
        let target = site("select * from t a");
        let choices = suggestions(
            &target,
            0,
            ResultSet {
                rows: rows(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(choices.len(), 3);
        assert!(choices[0].sql.contains(" AND \"a\".\"parent\" = b.\"id\""));
        assert!(choices[1].sql.contains(" AND \"a\".\"id\" = b.\"parent\""));
        assert!(
            choices[2]
                .sql
                .contains("\"sales\".\"lines\" b ON \"a\".\"id\" = b.\"item\"")
        );
        let partial = rows().into_iter().take(1).collect();
        let choices = suggestions(
            &target,
            0,
            ResultSet {
                rows: partial,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(choices.is_empty());
    }

    #[test]
    fn catalog_queries_quote_terms_and_preserve_legacy_dialect() {
        let needle = "v'\\;--";
        let pg = search_sql(Engine::PostgreSql, false, needle, false).unwrap();
        assert!(pg.contains(r"LOWER(E'v''\\;--')"));
        assert_eq!(
            sql_editor::script_parts(Engine::PostgreSql, &pg)
                .unwrap()
                .len(),
            1
        );
        assert!(search_sql(Engine::PostgreSql, false, "x\n", true).is_err());
        let ora = search_sql(Engine::Oracle, true, needle, true).unwrap();
        assert!(ora.contains("SYS.ALL_SOURCE") && !ora.contains("ALL_VIEWS"));
        assert!(ora.contains(r"INSTR(s.text, 'v''\;--')"));
        assert_eq!(
            database::oracle_sql::checked_statements(&ora)
                .unwrap()
                .len(),
            1
        );
        assert!(
            search_sql(Engine::Oracle, false, needle, false)
                .unwrap()
                .contains("v.text_vc")
        );
        let src = JoinSource {
            schema: "X'Y".into(),
            table: "A'B".into(),
            qualifier: "x".into(),
        };
        let mssql = search_sql(Engine::SqlServer, false, needle, true).unwrap();
        assert!(mssql.contains(r"CHARINDEX(N'v''\;--' COLLATE Latin1_General_100_BIN2"));
        assert!(
            constraints(Engine::SqlServer, &src).contains("ps.name=N'X''Y' AND p.name=N'A''B'")
        );
        assert!(
            constraints(Engine::Oracle, &src).contains("k.owner='X''Y' AND k.table_name='A''B'")
        );
    }

    #[test]
    #[ignore = "Requires DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD on a disposable loopback SQL Server"]
    fn mssql_joins_catalog_search_go_and_parameter_delivery() {
        use crate::model::parameters::{Parameters, scope};
        use std::{env, sync::mpsc};
        let engine = Engine::SqlServer;
        let profile = database::Profile {
            engine,
            host: "127.0.0.1".into(),
            port: env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
            database: "dbear".into(),
            user: "sa".into(),
            tls: database::TlsMode::Require,
            ..Default::default()
        };
        let (wake, events) = mpsc::channel();
        let session = Session::connect(
            profile.clone(),
            env::var("DBEAR_MSSQL_PASSWORD").unwrap(),
            move || {
                let _ = wake.send(());
            },
        );
        let event = || {
            events.recv_timeout(Duration::from_secs(15)).unwrap();
            session.try_recv().unwrap()
        };
        assert!(matches!(event(), Event::Connected(_)));
        let run = |cmd| {
            session.send(cmd).unwrap();
            match event() {
                Event::Finished(result) => result,
                other => panic!("{other:?}"),
            }
        };
        let execute = |sql: &str| run(Command::Execute(sql.into()));
        let key = format!("dbear_fk_ts_{}", std::process::id());
        execute(&format!(
            "BEGIN TRANSACTION;
             CREATE TABLE dbo.{key}_p(a int,b int, PRIMARY KEY(a,b));
             CREATE TABLE dbo.{key}_c(x int,y int, FOREIGN KEY(x,y) REFERENCES dbo.{key}_p(a,b));
             INSERT INTO dbo.{key}_p VALUES(1,2); INSERT INTO dbo.{key}_c VALUES(1,2);
             GO
             CREATE VIEW dbo.{key}_v AS SELECT N'{key}_ação' AS note;"
        ));
        for side in ["p", "c"] {
            let sql = format!("SELECT * FROM [dbo].[{key}_{side}] a");
            let mut editor = SqlEditor::new(sql.clone());
            editor.set_engine(engine);
            editor.restore_selection([sql.chars().count(); 2]);
            let target = editor.join_site("dbo").unwrap();
            let data = execute(&constraints(engine, &target.sources[0]))
                .sets
                .remove(0);
            let choices = suggestions(&target, 0, data).unwrap();
            assert_eq!(choices.len(), 1);
            assert!(choices[0].sql.contains(" AND "));
            assert_eq!(
                execute(&format!("{sql}{}", choices[0].sql)).sets[0]
                    .rows
                    .len(),
                1
            );
        }
        for exact in [true, false] {
            let sql = search_sql(engine, false, &format!("{key}_AÇÃO"), exact).unwrap();
            assert_eq!(execute(&sql).sets[0].rows.len(), usize::from(!exact));
        }
        execute("ROLLBACK TRANSACTION");

        let mut saved = settings::ParameterValues::new();
        let values = saved.entry(scope(&profile)).or_default();
        for (name, text) in [
            (":N", "12.500"),
            ("?1", "D'Ávila"),
            (":V", "NULL"),
            (":LIMIT", "1"),
        ] {
            values.insert(name.into(), settings::ParameterValue::Legacy(text.into()));
        }
        values.insert(
            ":DAY".into(),
            settings::ParameterValue::Input {
                kind: settings::SqlType::Date,
                retention: settings::Retention::Remember,
                value: Some("2024-02-29".into()),
            },
        );
        let params = Parameters::new(
            &profile,
            1,
            0,
            false,
            "SELECT TOP :limit :n, ?, :v, :n, :day FROM (VALUES(1),(2)) AS t(id)",
            &saved,
        )
        .unwrap();
        let (sql, prepared) = params.prepare(engine).unwrap();
        assert_eq!(prepared.binds.len(), 6);
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
        delivery.binds = prepared.binds;
        let result = run(Command::Interactive {
            sql,
            script: false,
            delivery,
        });
        assert_eq!(result.sets[0].rows.len(), 1);
        let row = &result.sets[0].rows[0];
        assert_eq!(row[0].as_deref(), Some("12.500"));
        assert_eq!(row[1].as_deref(), Some("D'Ávila"));
        assert_eq!(row[2], None);
        assert_eq!(row[0], row[3]);
        assert_eq!(row[4].as_deref(), Some("2024-02-29"));

        // sp_executesql cannot own a #table needed by a subsequent batch.
        // Parameter expansion must keep the local table on this connection.
        for (sql, script) in [
            ("SELECT :n AS price INTO #dbear_param_scope", false),
            ("INSERT INTO #dbear_param_scope VALUES (:n)\nGO 2", true),
        ] {
            let params = Parameters::new(&profile, 1, 0, script, sql, &saved).unwrap();
            let (sql, prepared) = params.prepare(engine).unwrap();
            assert!(prepared.binds.is_empty());
            let (delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
            run(Command::Interactive {
                sql,
                script,
                delivery,
            });
        }
        session
            .send(Command::Execute(
                "DELETE FROM #dbear_param_scope\nGO\nSELECT N'unfinished".into(),
            ))
            .unwrap();
        assert!(matches!(event(), Event::Error(_)));
        let rows = execute("SELECT COUNT(*), SUM(price) FROM #dbear_param_scope")
            .sets
            .remove(0);
        assert_eq!(rows.rows[0][0].as_deref(), Some("3"));
        assert_eq!(rows.rows[0][1].as_deref(), Some("37.500"));
        execute("DROP TABLE #dbear_param_scope");
    }

    #[test]
    #[ignore = "Requires DBEAR_MYSQL_PORT and DBEAR_MYSQL_PASSWORD on loopback"]
    fn mysql_foreign_key_completion_and_catalog_search() {
        use std::{env, sync::mpsc};
        let profile = database::Profile {
            engine: Engine::MySql,
            host: "127.0.0.1".into(),
            port: env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap(),
            database: "dbear".into(),
            user: "root".into(),
            tls: database::TlsMode::Disable,
            ..Default::default()
        };
        let (wake, events) = mpsc::channel();
        let session = Session::connect(
            profile,
            env::var("DBEAR_MYSQL_PASSWORD").unwrap(),
            move || {
                let _ = wake.send(());
            },
        );
        let event = || {
            events.recv_timeout(Duration::from_secs(10)).unwrap();
            session.try_recv().unwrap()
        };
        assert!(matches!(event(), Event::Connected(_)));
        let execute = |sql: &str| {
            session.send(Command::Execute(sql.into())).unwrap();
            match event() {
                Event::Finished(result) => result,
                other => panic!("{other:?}"),
            }
        };
        let key = format!("dbr_join_{}", std::process::id());
        execute(&format!(
            "CREATE TABLE {key}_p(a INT,b INT, PRIMARY KEY(a,b));
            CREATE TABLE {key}_c(x INT,y INT, FOREIGN KEY(x,y) REFERENCES {key}_p(a,b));
            INSERT INTO {key}_p VALUES(1,2); INSERT INTO {key}_c VALUES(1,2);
            CREATE VIEW {key}_v AS SELECT '{key}_marker' AS note"
        ));
        for side in ["p", "c"] {
            let sql = format!("SELECT * FROM {key}_{side} a");
            let mut editor = SqlEditor::new(sql.clone());
            editor.set_engine(Engine::MySql);
            editor.restore_selection([sql.chars().count(); 2]);
            let target = editor.join_site("dbear").unwrap();
            let data = execute(&constraints(Engine::MySql, &target.sources[0]))
                .sets
                .remove(0);
            let choices = suggestions(&target, 0, data).unwrap();
            assert_eq!(choices.len(), 1);
            assert!(choices[0].sql.contains(" AND "));
            assert_eq!(
                execute(&format!("{sql}{}", choices[0].sql)).sets[0]
                    .rows
                    .len(),
                1
            );
        }
        for exact in [true, false] {
            let sql = search_sql(Engine::MySql, false, &format!("{key}_MARKER"), exact).unwrap();
            assert_eq!(execute(&sql).sets[0].rows.len(), usize::from(!exact));
        }
        execute(&format!("DROP VIEW {key}_v; DROP TABLE {key}_c,{key}_p"));
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
    fn postgres_fk_completion_and_catalog_source_search() {
        use std::{env, sync::mpsc};
        let var = |key| env::var(key).unwrap();
        assert_eq!(var("PGHOST"), "127.0.0.1");
        assert_eq!(var("PGSSLMODE"), "disable");
        let profile = database::Profile {
            host: var("PGHOST"),
            port: var("PGPORT").parse().unwrap(),
            database: var("PGDATABASE"),
            user: var("PGUSER"),
            tls: database::TlsMode::Disable,
            ..Default::default()
        };
        let (wake, events) = mpsc::channel();
        let session = Session::connect(profile, var("PGPASSWORD"), move || {
            let _ = wake.send(());
        });
        let event = || {
            events.recv_timeout(Duration::from_secs(20)).unwrap();
            session.try_recv().unwrap()
        };
        assert!(matches!(event(), Event::Connected(_)));
        let execute = |sql: &str| {
            session.send(Command::Execute(sql.into())).unwrap();
            match event() {
                Event::Finished(r) => r,
                e => panic!("unexpected event {e:?}"),
            }
        };
        execute(
            r#"BEGIN;
            CREATE SCHEMA dbear_join_test;
            CREATE TABLE dbear_join_test."Cliente" (tenant integer, id integer, PRIMARY KEY(tenant,id));
            CREATE TABLE dbear_join_test.invoice (tenant integer, client integer,
                FOREIGN KEY (tenant, client) REFERENCES dbear_join_test."Cliente"(tenant,id));
            INSERT INTO dbear_join_test."Cliente" VALUES(1,7),(2,7);
            INSERT INTO dbear_join_test.invoice VALUES(1,7);
            CREATE VIEW dbear_join_test.v AS SELECT 'dbear_fk_search_indicator'::text AS id;
            CREATE FUNCTION dbear_join_test.f() RETURNS text LANGUAGE SQL AS $$ SELECT 'dbear_fk_search_indicator'::text $$;"#,
        );
        for prefix in [
            "select * from dbear_join_test.invoice a",
            r#"select * from dbear_join_test."Cliente" a"#,
        ] {
            let target = site(prefix);
            let data = execute(&constraints(Engine::PostgreSql, &target.sources[0]))
                .sets
                .remove(0);
            let choices = suggestions(&target, 0, data).unwrap();
            assert_eq!(choices.len(), 1);
            assert!(choices[0].sql.contains(" AND "));
            let joined = execute(&format!("{prefix}{}", choices[0].sql));
            assert_eq!(joined.sets[0].rows.len(), 1);
        }
        let query = search_sql(
            Engine::PostgreSql,
            false,
            "DBEAR_FK_SEARCH_INDICATOR",
            false,
        )
        .unwrap();
        let results = execute(&query).sets.remove(0);
        assert_eq!(results.rows.len(), 2);
        let query =
            search_sql(Engine::PostgreSql, false, "DBEAR_FK_SEARCH_INDICATOR", true).unwrap();
        assert!(execute(&query).sets.remove(0).rows.is_empty());
        execute("ROLLBACK");
    }
}
