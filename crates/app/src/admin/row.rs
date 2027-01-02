//! Compare one edited record to the committed version visible to a second
//! session. Never mutate the edit buffer or bypass the provider's save checks.
use super::{App, Engine, Id, Reader, ident, literal};
use crate::model::{Dialog, Output};
use data_grid::DataGrid;
use database::{GridTarget, ResultSet};

type Row = Vec<Option<String>>;
pub(crate) struct RowReview {
    tab: Id,
    reader: Reader,
    sql: String,
    target: GridTarget,
    before: Row,
    local: Row,
    deleted: bool,
    display: Option<Result<ResultSet, String>>,
    grid: DataGrid,
}

fn lookup(target: &GridTarget, before: &Row, engine: Engine) -> Result<String, String> {
    let ident = match engine {
        Engine::MySql => database::mysql_sql::quote_ident,
        Engine::SqlServer => database::mssql_sql::quote_ident,
        _ => ident,
    };
    let mut key = vec![];
    let mut columns = vec![];
    for (i, col) in target.columns.iter().enumerate() {
        let name = ident(&col.name);
        if col.key {
            let v = before
                .get(i)
                .and_then(Option::as_deref)
                .ok_or("Chave original incompleta.")?;
            if v.len() > 2048 || v.contains('\0') {
                return Err("Chave incompatível com a conferência rápida.".into());
            }
            key.push(format!(
                "{name} = {}",
                if engine == Engine::SqlServer {
                    let ty = col
                        .data_type
                        .split('(')
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if matches!(
                        ty.as_str(),
                        "binary" | "varbinary" | "rowversion" | "timestamp"
                    ) {
                        v.strip_prefix("0x")
                            .filter(|hex| {
                                hex.len().is_multiple_of(2)
                                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                            })
                            .ok_or("Chave binária inválida.")?;
                        v.to_owned()
                    } else {
                        database::mssql_sql::literal(v)
                    }
                } else if engine == Engine::MySql {
                    let ty = col.data_type.split('(').next().unwrap_or_default();
                    if matches!(ty, "binary" | "varbinary" | "bit") {
                        let hex = v
                            .strip_prefix("0x")
                            .filter(|hex| {
                                hex.len().is_multiple_of(2)
                                    && hex.bytes().all(|b| b.is_ascii_hexdigit())
                            })
                            .ok_or("Chave binária inválida.")?;
                        format!("X'{hex}'")
                    } else {
                        database::mysql_sql::literal(v)
                    }
                } else {
                    literal(v, engine == Engine::PostgreSql)
                }
            ));
        }
        columns.push(name);
    }
    if key.is_empty() {
        return Err("A conferência exige uma chave da tabela.".into());
    }
    let top = if engine == Engine::SqlServer {
        "TOP (2) "
    } else {
        ""
    };
    let limit = if engine == Engine::SqlServer {
        ""
    } else if engine == Engine::Oracle {
        "AND ROWNUM <= 2"
    } else {
        "LIMIT 2"
    };
    Ok(format!(
        "SELECT {top}{} FROM {}.{} WHERE {} {limit}",
        columns.join(", "),
        ident(&target.schema),
        ident(&target.table),
        key.join(" AND ")
    ))
}

#[test]
fn lookup_uses_only_the_original_key_and_quotes_both_dialects() {
    let mut target = GridTarget {
        schema: "A\"B".into(),
        table: "t".into(),
        oid: 1,
        columns: vec![database::GridColumn {
            name: "x".into(),
            attnum: 1,
            key: true,
            generated: false,
            defaulted: false,
            data_type: "text".into(),
            nullable: false,
        }],
    };
    let key = vec![Some("A'B".into())];
    for engine in [Engine::PostgreSql, Engine::Oracle] {
        let sql = lookup(&target, &key, engine).unwrap();
        assert!(sql.contains("\"A\"\"B\".\"t\" WHERE \"x\" = 'A''B'"));
        assert!(lookup(&target, &vec![None], engine).is_err());
    }
    target.schema = "a`b".into();
    let mysql = lookup(&target, &key, Engine::MySql).unwrap();
    assert_eq!(
        mysql,
        "SELECT `x` FROM `a``b`.`t` WHERE `x` = 'A''B' LIMIT 2"
    );
    target.columns[0].data_type = "binary(4)".into();
    assert!(
        lookup(&target, &vec![Some("0xBEEF".into())], Engine::MySql)
            .unwrap()
            .ends_with("= X'BEEF' LIMIT 2")
    );
    assert!(lookup(&target, &key, Engine::MySql).is_err());
    target.columns[0].key = false;
    assert!(lookup(&target, &key, Engine::PostgreSql).is_err());
}

impl RowReview {
    fn build(app: &App, row: usize) -> Result<Self, String> {
        let tab = app.tab().ok_or("Selecione a grade.")?;
        if tab.private_query || tab.grid.masked_count() > 0 {
            return Err("Conferência desativada para resultados sensíveis ou mascarados.".into());
        }
        let c = app.connection(tab.connection).ok_or("Conecte o perfil.")?;
        let Output::Finished(r) = &tab.output else {
            return Err("Resultado indisponível.".into());
        };
        let target = r
            .grid
            .as_ref()
            .and_then(|v| v.as_ref().ok())
            .ok_or("Recarregue a tabela antes de conferir.")?
            .clone();
        let set = &r.sets[tab.set];
        let (before, deleted) = tab.grid.original_row(set, row).ok_or("A edição mudou.")?;
        let sql = lookup(&target, &before, c.profile.engine)?;
        let reader = Reader::open(c, &app.ctx, None)?;
        Ok(Self {
            tab: tab.id,
            reader,
            sql,
            target,
            before,
            local: set.rows[row].clone(),
            deleted,
            display: None,
            grid: Default::default(),
        })
    }
    fn result(&self, mut now: ResultSet) -> Result<ResultSet, String> {
        if self.reader.partial
            || now.rows.len() > 1
            || now
                .columns
                .iter()
                .ne(self.target.columns.iter().map(|c| &c.name))
        {
            return Err(
                "Resultado incompleto ou identidade ambígua. Confira a estrutura e as permissões."
                    .into(),
            );
        }
        let current=now.rows.pop().ok_or("A chave original não está visível para a sessão auxiliar. A linha pode ter sido excluída, alterada ou filtrada pelo servidor.")?;
        let mut result = ResultSet {
            columns: ["Coluna", "Situação", "Original", "Edição", "Banco"]
                .map(String::from)
                .to_vec(),
            ..Default::default()
        };
        for (i, value) in current.into_iter().enumerate() {
            let col = &self.target.columns[i];
            let state = if value != self.before[i] {
                "Banco mudou"
            } else if self.deleted {
                "Excluir"
            } else if self.before[i] != self.local[i] {
                "Editado"
            } else {
                "Igual"
            };
            result.rows.push(vec![
                Some(col.name.clone()),
                Some(state.into()),
                self.before[i].clone(),
                if self.deleted {
                    None
                } else {
                    self.local[i].clone()
                },
                value,
            ]);
        }
        Ok(result)
    }
}
impl App {
    pub(crate) fn check_row(&mut self, row: usize) {
        match RowReview::build(self, row) {
            Ok(review) => self.dialog = Some(Dialog::RowReview(Box::new(review))),
            Err(e) => self.notice = Some(e),
        }
    }
    pub(crate) fn row_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::RowReview(mut review)) = self.dialog.take() else {
            return;
        };
        let valid = self.tab().is_some_and(|t| {
            t.id == review.tab
                && self
                    .connection(t.connection)
                    .and_then(|c| c.live.as_ref())
                    .is_some_and(|l| l.info.context.same_session(&review.reader.owner))
        });
        if !valid {
            review.reader.session.cancel();
            self.notice = Some("A sessão da grade mudou.".into());
            return;
        }
        if review.display.is_none() {
            review.display = match review.reader.poll(&review.sql, ctx) {
                Ok(None) => None,
                Ok(Some(set)) => Some(review.result(set)),
                Err(e) => Some(Err(e)),
            }
        }
        let modal = ui::dialog(ctx, egui::Id::unique("grid-row-compare"), 810., |ui| {
            ui.heading(format!(
                "Conferir · {}.{}",
                review.target.schema, review.target.table
            ));
            ui.weak("Outra sessão mostra apenas o que já pode ler. Transações abertas, políticas e formatos de sessão podem mudar a comparação.");
            if review.deleted {
                ui.colored_label(
                    ui::palette(ui).warning,
                    "Exclusão pendente. A coluna Edição fica vazia.",
                );
            }
            match &review.display {
                Some(Ok(set)) => {
                    ui.allocate_ui(
                        egui::vec2(
                            ui.available_width(),
                            (ui::dialog_body_height(ctx) - 172.).clamp(100., 296.),
                        ),
                        |ui| {
                            review.grid.show(ui, set);
                        },
                    );
                }
                Some(Err(e)) => {
                    ui.colored_label(ui::palette(ui).warning, e);
                }
                None => {
                    ui::busy(ui);
                }
            }
            if ui.button("Voltar à revisão").clicked() {
                ui.close();
            }
        });
        if modal.should_close() {
            if review.display.is_none() {
                review.reader.session.cancel();
            }
            self.tab_mut().unwrap().grid.review();
        } else {
            self.dialog = Some(Dialog::RowReview(review));
        }
    }
}
