//! Order only reviewed, supported changes. Ignore SQL text stored in an archive.
use super::{Delta, Engine, Row, Snapshot, ident};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Plan {
    // An explicit selection maps an addition to a compatible target-only column.
    rename: BTreeMap<usize, usize>,
    error: Option<String>,
}
fn compatible(src: &Row, dst: &Row, engine: Engine) -> bool {
    let positional = if engine == Engine::Oracle { 10 } else { 7 };
    src.len() == dst.len()
        && src.first() == dst.first()
        && src.get(1) != dst.get(1)
        && src
            .iter()
            .zip(dst)
            .enumerate()
            .all(|(n, (a, b))| n == 1 || n == positional || a == b)
}
impl Plan {
    pub(super) fn select(
        &mut self,
        ui: &mut egui::Ui,
        source: &Snapshot,
        target: &Snapshot,
        changes: &[Delta],
        n: usize,
    ) {
        let Some(index) = changes[n].source else {
            return;
        };
        let row = &source.rows[index];
        let possible = changes
            .iter()
            .filter_map(|d| d.only_target)
            .filter(|&i| compatible(row, &target.rows[i], target.engine))
            .collect::<Vec<_>>();
        if possible.is_empty() {
            return;
        }
        let mut choice = self.rename.get(&n).copied();
        let label = |item: Option<usize>| {
            item.and_then(|i| target.rows[i][1].as_ref())
                .map_or_else(|| "Adicionar".to_owned(), |name| format!("Renomear {name}"))
        };
        egui::ComboBox::from_id_salt(("explicit_rename", n))
            .selected_text(label(choice))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, None, "Adicionar");
                for i in possible {
                    ui.selectable_value(&mut choice, Some(i), label(Some(i)));
                }
            });
        if let Some(i) = choice {
            self.rename.insert(n, i);
        } else {
            self.rename.remove(&n);
        }
    }
    pub(super) fn review(
        &mut self,
        ui: &mut egui::Ui,
        source: &Snapshot,
        target: &Snapshot,
        changes: &[Delta],
        selected: &BTreeSet<usize>,
    ) -> Option<String> {
        ui.colored_label(ui::palette(ui).warning,"Revise as referências e o impacto. Renomear pode invalidar código. Excluir uma coluna com dados para desfazer um ADD causa perda de dados.");
        if ui.button("Gerar SQL no destino").clicked() {
            match self.script(source, target, changes, selected) {
                Ok(sql) => return Some(sql),
                Err(e) => self.error = Some(e.into()),
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(ui::palette(ui).warning, e);
        }
        None
    }

    fn script(
        &self,
        source: &Snapshot,
        target: &Snapshot,
        changes: &[Delta],
        selected: &BTreeSet<usize>,
    ) -> Result<String, &'static str> {
        const INVALID: &str = "Seleção incompatível. Compare novamente.";
        if target.offline
            || source.partial
            || target.partial
            || selected.is_empty()
            || source.engine != target.engine
            || source.report != Some(super::Report::Structure)
            || source.report != target.report
        {
            return Err(INVALID);
        }
        let mut used = BTreeSet::new();
        let mut steps = BTreeMap::<&str, Vec<(usize, String)>>::new();
        let mut parents = BTreeMap::<&str, BTreeSet<&str>>::new();
        let refs = if source.engine == Engine::Oracle {
            12
        } else {
            8
        };
        let ident = match source.engine {
            Engine::MySql => database::mysql_sql::quote_ident,
            Engine::SqlServer => database::mssql_sql::quote_ident,
            _ => ident,
        };
        for &n in selected {
            let delta = changes.get(n).ok_or(INVALID)?;
            let index = delta.source.ok_or(INVALID)?;
            let row = source.rows.get(index).ok_or(INVALID)?;
            let table = row.first().and_then(Option::as_deref).ok_or(INVALID)?;
            let mut sql = super::column(row, target).ok_or(INVALID)?;
            if let Some(&i) = self.rename.get(&n) {
                let dst = target.rows.get(i).ok_or(INVALID)?;
                if !compatible(row, dst, source.engine)
                    || !changes.iter().any(|d| d.only_target == Some(i))
                {
                    return Err(INVALID);
                }
                if !used.insert(i) {
                    return Err("Cada coluna no destino pode ser renomeada uma única vez.");
                }
                let before = dst[1].as_deref().ok_or(INVALID)?;
                let after = row[1].as_deref().ok_or(INVALID)?;
                sql = if source.engine == Engine::SqlServer {
                    use database::mssql_sql::literal;
                    if before.chars().any(char::is_control) || before.encode_utf16().count() > 128 {
                        return Err(INVALID);
                    }
                    let current = format!(
                        "{}.{}.{}",
                        ident(&target.context.schema),
                        ident(table),
                        ident(before)
                    );
                    format!(
                        "EXEC sys.sp_rename @objname = {}, @newname = {}, @objtype = N'COLUMN';",
                        literal(&current),
                        literal(after)
                    )
                } else {
                    format!(
                        "ALTER TABLE {}.{} RENAME COLUMN {} TO {};",
                        ident(&target.context.schema),
                        ident(table),
                        ident(before),
                        ident(after)
                    )
                };
            }
            steps.entry(table).or_default().push((index, sql));
            for definition in std::iter::once(row).chain(
                target
                    .rows
                    .iter()
                    .filter(|r| r[0].as_deref() == Some(table))
                    .take(1),
            ) {
                if let Some(Some(list)) = definition.get(refs) {
                    parents.entry(table).or_default().extend(
                        list.split('\u{1f}')
                            .filter(|p| !p.is_empty() && *p != table),
                    );
                }
            }
        }
        let mut output = Vec::new();
        while !steps.is_empty() {
            let Some(name) = steps.keys().copied().find(|name| {
                parents
                    .get(*name)
                    .is_none_or(|p| !p.iter().any(|dependency| steps.contains_key(dependency)))
            }) else {
                return Err(
                    "Há um ciclo de chaves estrangeiras entre as tabelas selecionadas. Revise o impacto e separe as etapas.",
                );
            };
            let mut group = steps.remove(name).ok_or(INVALID)?;
            group.sort_by_key(|(index, _)| *index);
            output.extend(group.into_iter().map(|(_, sql)| sql));
        }
        Ok(output.join("\n"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(entries: &[(&str, &str, Option<&str>)]) -> Snapshot {
        Snapshot {
            title: "test".into(),
            at: std::time::SystemTime::now(),
            engine: Engine::PostgreSql,
            context: database::WorkspaceContext {
                schema: "public".into(),
                ..Default::default()
            }
            .into(),
            id: 1,
            offline: false,
            report: Some(super::super::Report::Structure),
            partial: false,
            columns: (0..9).map(|i| i.to_string()).collect(),
            rows: entries
                .iter()
                .map(|&(t, c, p)| {
                    vec![
                        Some(t.into()),
                        Some(c.into()),
                        Some("text".into()),
                        Some("Y".into()),
                        None,
                        None,
                        None,
                        None,
                        p.map(str::to_owned),
                    ]
                })
                .collect(),
        }
    }
    #[test]
    fn mssql_migration_preserves_collation_and_refuses_untrusted_definitions() {
        let mut a = snapshot(&[("t]x", "n'ova", None)]);
        let mut b = snapshot(&[("t]x", "v]elha", None)]);
        for side in [&mut a, &mut b] {
            side.engine = Engine::SqlServer;
            side.context = database::WorkspaceContext {
                engine: Engine::SqlServer,
                schema: "d]bo".into(),
                ..Default::default()
            }
            .into();
            side.columns = (0..16).map(|i| i.to_string()).collect();
            side.rows[0][2] = Some("nvarchar(128)".into());
            side.rows[0].extend([
                Some("Latin1_General_100_CI_AS".into()),
                Some("false".into()),
                None,
                Some("0".into()),
                Some("0".into()),
                Some("0".into()),
                Some("0".into()),
            ]);
        }
        let changes = super::super::diff(&a, &b, &[0, 1].into()).unwrap();
        let mut plan = Plan::default();
        let target = [0].into();
        assert_eq!(
            plan.script(&a, &b, &changes, &target).unwrap(),
            "ALTER TABLE [d]]bo].[t]]x] ADD [n'ova] nvarchar(128) COLLATE Latin1_General_100_CI_AS NULL;"
        );
        plan.rename.insert(0, 0);
        assert_eq!(
            plan.script(&a, &b, &changes, &target).unwrap(),
            "EXEC sys.sp_rename @objname = N'[d]]bo].[t]]x].[v]]elha]', @newname = N'n''ova', @objtype = N'COLUMN';"
        );
        plan.rename.clear();
        for (column, value) in [
            (2, "nvarchar(4001)"),
            (9, "Latin1_General_CI_AS; SELECT 1"),
            (9, "DATABASE_DEFAULT"),
            (2, "nvarchar(10) NULL; DROP TABLE t; --"),
            (5, "IDENTITY(1,1)"),
            (10, "1"),
            (13, "1"),
            (15, "1"),
        ] {
            let mut changed = a.clone();
            changed.rows[0][column] = Some(value.into());
            assert!(
                plan.script(&changed, &b, &changes, &target).is_err(),
                "{value}"
            );
        }
        for ty in [
            "decimal(38,20)",
            "time(7)",
            "float(53)",
            "binary(1)",
            "varbinary(max)",
            "datetimeoffset(0)",
        ] {
            assert!(super::super::sql_server_type(ty, None).is_some(), "{ty}");
        }
        for ty in [
            "decimal(1,2)",
            "decimal(39,1)",
            "time(8)",
            "float(54)",
            "binary(0)",
            "varbinary(-1)",
            "datetime2(+1)",
            "varchar(max)",
        ] {
            assert!(super::super::sql_server_type(ty, None).is_none(), "{ty}");
        }
    }
    #[test]
    fn mysql_quotes_add_and_rename_and_refuses_expressions() {
        let mut a = snapshot(&[("t`x", "novo", None)]);
        let mut b = snapshot(&[("t`x", "antigo", None)]);
        for side in [&mut a, &mut b] {
            side.engine = Engine::MySql;
            side.context = database::WorkspaceContext {
                engine: Engine::MySql,
                schema: "app".into(),
                ..Default::default()
            }
            .into();
            side.rows[0][2] = Some("int".into());
        }
        let changes = super::super::diff(&a, &b, &[0, 1].into()).unwrap();
        let mut plan = Plan::default();
        let target = [0].into();
        assert_eq!(
            plan.script(&a, &b, &changes, &target).unwrap(),
            "ALTER TABLE `app`.`t``x` ADD COLUMN `novo` int NULL;"
        );
        plan.rename.insert(0, 0);
        assert_eq!(
            plan.script(&a, &b, &changes, &target).unwrap(),
            "ALTER TABLE `app`.`t``x` RENAME COLUMN `antigo` TO `novo`;"
        );
        a.rows[0][6] = Some("1+2".into());
        assert!(plan.script(&a, &b, &changes, &target).is_err());
    }
    #[test]
    fn parent_first_optional_rename_and_cycle() {
        let mut a = snapshot(&[("child", "new", Some("parent")), ("parent", "x", None)]);
        let b = snapshot(&[("child", "old", Some("parent")), ("parent", "y", None)]);
        let mut plan = Plan::default();
        let keys = [0, 1].into();
        let changes = super::super::diff(&a, &b, &keys).unwrap();
        let selection = [0, 1].into();
        let sql = plan.script(&a, &b, &changes, &selection).unwrap();
        assert!(sql.lines().next().unwrap().contains("parent"));
        assert!(!sql.contains("RENAME"));
        plan.rename.insert(0, 0);
        assert!(
            plan.script(&a, &b, &changes, &selection)
                .unwrap()
                .ends_with("RENAME COLUMN \"old\" TO \"new\";")
        );
        a.rows[1][8] = Some("child".into());
        assert!(plan.script(&a, &b, &changes, &selection).is_err());
    }
}
