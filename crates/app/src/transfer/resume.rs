//! Compare a bounded local batch with committed rows in a separate session.
//! Never issue writes here. Only missing keys reach grid review.
use super::*;
use database::{Engine, GridColumn, PageDelivery, ResultSet, SessionPurpose};
use std::{collections::HashMap, sync::atomic::AtomicUsize, thread};

const INCOMPLETE: &str = "Leitura parcial ou estrutura alterada. Nenhum registro foi preparado.";
const COLLATION: &str =
    "O banco reconheceu uma chave com representação diferente. Confira tipos e collation.";
const KEY: &str =
    "A retomada exige todas as colunas da chave primária declarada e mapeada, sem valores NULL.";

pub(super) fn primary(target: &GridTarget, set: &ResultSet) -> Vec<usize> {
    if set.column_keys.len() != target.columns.len()
        || target
            .columns
            .iter()
            .zip(&set.column_keys)
            .any(|(c, k)| c.key != k.primary || c.key && (c.generated || c.nullable))
    {
        return Vec::new();
    }
    (0..target.columns.len())
        .filter(|&i| target.columns[i].key)
        .collect()
}

#[derive(Default)]
pub(super) struct Report {
    pub present: usize,
    pub divergent: usize,
    pub duplicate: usize,
    details: Vec<String>,
    read: usize,
}

impl Report {
    pub fn show(&self, ui: &mut Ui) {
        ui.label(format!(
            "Destino · {} linhas lidas · {} já conferidas · {} divergentes · {} registros com chave repetida na origem",
            self.read, self.present, self.divergent, self.duplicate
        ));
        ui.label("Comparação textual das colunas mapeadas. A consulta considera apenas dados confirmados e visíveis ao login. Não há atualização ou exclusão. Se o destino mudar, confira novamente antes de salvar.");
        if !self.details.is_empty() {
            ui.collapsing("Registros que não serão inseridos", |ui| {
                ScrollArea::vertical()
                    .max_height(145.)
                    .id_salt("reconciled")
                    .show_rows(ui, 18., self.details.len(), |ui, range| {
                        for i in range {
                            ui.add(egui::Label::new(&self.details[i]).truncate())
                                .on_hover_text(&self.details[i]);
                        }
                    });
                if ui.button("Copiar relatório sem valores").clicked() {
                    ui.ctx().copy_text(self.details.join("\n"));
                }
            });
        }
    }
}

pub(super) struct Job {
    stop: Arc<AtomicBool>,
    read: Arc<AtomicUsize>,
    result: mpsc::Receiver<Result<Checked, String>>,
}

impl Job {
    pub fn start(
        conn: &Connection,
        ctx: &egui::Context,
        form: &Transfer,
        checked: Checked,
    ) -> Result<Self, String> {
        let live = conn.live.as_ref().ok_or("Conexão encerrada.")?;
        if live.busy() || live.activity.transaction != Transaction::Idle {
            return Err(
                "Conclua a transação e aguarde a sessão ficar livre antes de conferir o destino."
                    .into(),
            );
        }
        if form.primary.is_empty() || form.primary.iter().any(|&i| form.mapping[i].is_none()) {
            return Err(KEY.into());
        }
        let profile = conn.worker_profile();
        let password = conn.password_source()?;
        let plan = Plan {
            target: form.target.clone(),
            mapped: form
                .mapping
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.map(|_| i))
                .collect(),
            keys: form.primary.clone(),
            engine: profile.engine,
        };
        let (tx, result) = mpsc::channel();
        let stop = Arc::<AtomicBool>::default();
        let read = Arc::<AtomicUsize>::default();
        let count = read.clone();
        let cancel = stop.clone();
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("dbear-transfer-check".into())
            .spawn(move || {
                let outcome = password().and_then(|pw| {
                    let worker = thread::current();
                    let session = Session::open(
                        profile,
                        pw.to_string(),
                        move || worker.unpark(),
                        SessionPurpose::Editor,
                    );
                    plan.reconcile(checked, &session, &cancel, &count)
                });
                if tx.send(outcome).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop, read, result })
    }
    pub fn read(&self) -> usize {
        self.read.load(Ordering::Relaxed)
    }
    pub fn poll(&self) -> Option<Result<Checked, String>> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err("Conferência interrompida.".into())),
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn event(session: &Session, cancel: &AtomicBool) -> Result<Event, String> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            session.cancel();
            return Err("Conferência cancelada.".into());
        }
        match session.try_recv() {
            Some(Event::Error(_) | Event::Disconnected(_)) => {
                // Driver errors can contain a key. Do not add them to reports.
                return Err("Falha ao consultar o destino. Confira a sessão, as permissões e os tipos da chave.".into());
            }
            Some(Event::TransactionOpen(_) | Event::Catalog(_)) => continue,
            Some(e) => return Ok(e),
            None => thread::park_timeout(Duration::from_millis(80)),
        }
    }
}

fn page(session: &Session, cancel: &AtomicBool, command: Command) -> Result<QueryResult, String> {
    session.send(command)?;
    let Event::Finished(result) = event(session, cancel)? else {
        return Err(INCOMPLETE.into());
    };
    if result.truncated || result.pending_lobs.is_some() || result.sets.len() != 1 {
        return Err(INCOMPLETE.into());
    }
    Ok(result)
}

fn ident(engine: Engine, name: &str) -> String {
    if engine == Engine::SqlServer {
        return database::mssql_sql::quote_ident(name);
    }
    if engine == Engine::MySql {
        return database::mysql_sql::quote_ident(name);
    }
    format!("\"{}\"", name.replace('"', "\"\""))
}

struct Plan {
    target: GridTarget,
    mapped: Vec<usize>,
    keys: Vec<usize>,
    engine: Engine,
}

type Key = Vec<String>;
type Record = Vec<(usize, Option<String>)>;

#[derive(Default)]
enum State {
    #[default]
    Missing,
    Duplicate,
    Present,
    Divergent(String),
}

// Keep free text byte-for-byte and refuse approximate or session-dependent
// representations (floats, dates, etc).
fn key_value(col: &GridColumn, value: Option<&str>, engine: Engine) -> Result<String, String> {
    let text = value.ok_or(KEY)?;
    if engine == Engine::SqlServer {
        database::mssql_sql::validate_cell(&col.data_type, text)?;
    }
    if text.is_empty() && engine == Engine::Oracle {
        return Err(KEY.into());
    }
    let ty = col
        .data_type
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match ty.as_str() {
        "text" | "varchar" | "varchar2" | "nvarchar" | "nvarchar2" | "character varying" => {
            Ok(text.to_owned())
        }
        "bit" if engine == Engine::SqlServer => {
            Ok(if text == "1" || text.eq_ignore_ascii_case("true") {
                "1"
            } else {
                "0"
            }
            .to_owned())
        }
        "uuid" | "uniqueidentifier" => {
            let digits = text.replace('-', "");
            if digits.len() != 32 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("A chave UUID contém um valor inválido.".into());
            }
            Ok(digits.to_ascii_lowercase())
        }
        "int" | "tinyint" | "mediumint" | "int unsigned" | "bigint unsigned"
        | "tinyint unsigned" | "smallint unsigned" | "mediumint unsigned" | "int2" | "int4"
        | "int8" | "smallint" | "integer" | "bigint" | "number" | "numeric" | "decimal"
        | "money" | "smallmoney" => {
            let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
            let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
            if whole.is_empty() && fraction.is_empty()
                || !whole
                    .bytes()
                    .chain(fraction.bytes())
                    .all(|b| b.is_ascii_digit())
            {
                return Err("Use números decimais sem expoente nas colunas da chave.".into());
            }
            let whole = whole.trim_start_matches('0');
            let fraction = fraction.trim_end_matches('0');
            let sign = if text.starts_with('-') && !(whole.is_empty() && fraction.is_empty()) {
                "-"
            } else {
                ""
            };
            Ok(format!("{sign}{whole}.{fraction}"))
        }
        _ => Err(format!(
            "A retomada não aceita a chave {} do tipo {}.",
            col.name, col.data_type
        )),
    }
}

impl Plan {
    fn table(&self) -> String {
        format!(
            "{}.{}",
            ident(self.engine, &self.target.schema),
            ident(self.engine, &self.target.table)
        )
    }

    // A UNIQUE index can make a partial projection editable. Re-describe the
    // whole table to prove that no component of its physical PK was omitted.
    fn verify(&self, result: &QueryResult, all: bool) -> Result<(), String> {
        let Some(Ok(target)) = &result.grid else {
            return Err(INCOMPLETE.into());
        };
        if target.oid != self.target.oid
            || target.schema != self.target.schema
            || target.table != self.target.table
        {
            return Err(INCOMPLETE.into());
        }
        let ids = primary(target, &result.sets[0]);
        if ids.len() != self.keys.len()
            || ids.is_empty()
            || !self.keys.iter().all(|&i| {
                ids.iter()
                    .any(|&j| target.columns[j] == self.target.columns[i])
            })
        {
            return Err(KEY.into());
        }
        if !all
            && !self
                .mapped
                .iter()
                .map(|&i| &self.target.columns[i])
                .eq(&target.columns)
        {
            return Err(INCOMPLETE.into());
        }
        Ok(())
    }

    fn command<'a>(&self, rows: impl IntoIterator<Item = &'a Record>) -> Result<Command, String> {
        let projection = self
            .mapped
            .iter()
            .map(|&i| ident(self.engine, &self.target.columns[i].name))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("SELECT {projection} FROM {}", self.table());
        if self.engine == Engine::Oracle {
            // The Oracle SQL editor path does not expose positional binding.
            // Never interpolate values.
            return Ok(Command::GridQuery(sql));
        }
        let predicates = matches!(self.engine, Engine::MySql | Engine::SqlServer);
        let (mut delivery, _) = PageDelivery::new(Box::new(|| {}), false);
        let mut parts = Vec::new();
        for row in rows {
            let mut params = Vec::with_capacity(self.keys.len());
            for &k in &self.keys {
                let value = row.iter().find(|v| v.0 == k).ok_or(KEY)?;
                delivery.binds.push(value.1.clone());
                params.push(if predicates {
                    let marker = if self.engine == Engine::SqlServer {
                        format!("@P{}", delivery.binds.len())
                    } else {
                        "?".into()
                    };
                    format!(
                        "{}={marker}",
                        ident(self.engine, &self.target.columns[k].name)
                    )
                } else {
                    format!("${}", delivery.binds.len())
                });
            }
            parts.push(format!(
                "({})",
                params.join(if predicates { " AND " } else { "," })
            ));
        }
        // MySQL 5.7 can miss an existing composite key in a row-valued IN
        // when the connection is utf8mb4 and the key uses another charset.
        let sql = if predicates {
            format!("{sql} WHERE {}", parts.join(" OR "))
        } else {
            let keys = self
                .keys
                .iter()
                .map(|&k| ident(self.engine, &self.target.columns[k].name))
                .collect::<Vec<_>>()
                .join(",");
            format!("{sql} WHERE ({keys}) IN ({})", parts.join(","))
        };
        if self.engine == Engine::PostgreSql && !restgo_postgres::supports_binds(&sql, false) {
            return Err(
                "A consulta de conferência ficou muito extensa. Reduza as colunas mapeadas.".into(),
            );
        }
        Ok(Command::Interactive {
            sql,
            script: false,
            delivery,
        })
    }

    fn key(&self, row: &[Option<String>]) -> Result<Key, String> {
        if row.len() != self.mapped.len() {
            return Err(INCOMPLETE.into());
        }
        self.keys
            .iter()
            .map(|&i| {
                let j = self.mapped.binary_search(&i).map_err(|_| KEY)?;
                key_value(&self.target.columns[i], row[j].as_deref(), self.engine)
            })
            .collect()
    }

    fn index(&self, rows: &[Record], states: &mut [State]) -> Result<HashMap<Key, usize>, String> {
        let mut index = HashMap::new();
        for (i, row) in rows.iter().enumerate() {
            let key = self
                .keys
                .iter()
                .map(|&k| {
                    let j = self.mapped.binary_search(&k).map_err(|_| KEY)?;
                    key_value(&self.target.columns[k], row[j].1.as_deref(), self.engine)
                })
                .collect::<Result<Key, _>>()?;
            if let Some(first) = index.insert(key, i) {
                states[first] = State::Duplicate;
                states[i] = State::Duplicate;
            }
        }
        Ok(index)
    }

    fn compare(
        &self,
        source: &[Record],
        row: &[Option<String>],
        index: &HashMap<Key, usize>,
        states: &mut [State],
    ) -> Result<(), String> {
        let key = self.key(row)?;
        let Some(&i) = index.get(&key) else {
            // PostgreSQL's WHERE clause only returns matching keys. A match
            // under a different collation cannot be classified as missing.
            return if self.engine == Engine::Oracle {
                Ok(())
            } else {
                Err(COLLATION.into())
            };
        };
        match states[i] {
            State::Duplicate => return Ok(()),
            State::Missing => (),
            _ => return Err("O destino retornou mais de uma linha para a mesma chave.".into()),
        }
        let differences = source[i]
            .iter()
            .zip(row)
            .filter(|((col, value), actual)| !self.target.columns[*col].key && value != *actual)
            .map(|((col, _), _)| self.target.columns[*col].name.as_str())
            .collect::<Vec<_>>();
        states[i] = if differences.is_empty() {
            State::Present
        } else {
            State::Divergent(differences.join(", "))
        };
        Ok(())
    }

    fn reconcile(
        &self,
        mut checked: Checked,
        session: &Session,
        cancel: &AtomicBool,
        read: &AtomicUsize,
    ) -> Result<Checked, String> {
        let mut states: Vec<_> = checked.rows.iter().map(|_| State::Missing).collect();
        let index = self.index(&checked.rows, &mut states)?;
        let Event::Connected(_) = event(session, cancel)? else {
            return Err(INCOMPLETE.into());
        };
        // Keep PostgreSQL's bounded parameter lists within the SQL parser
        // budget. Every chunk must observe one snapshot. This short-lived
        // session is closed even on cancellation, rolling the snapshot back.
        let chunk = if self.engine != Engine::Oracle {
            session.send(Command::GridQuery(
                if self.engine == Engine::MySql {
                    "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY"
                } else if self.engine == Engine::SqlServer {
                    // Range locks also protect keys currently absent. SNAPSHOT
                    // isolation requires a database option the user may lack.
                    "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; BEGIN TRANSACTION"
                } else { "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY" }.into(),
            ))?;
            if !matches!(event(session, cancel)?, Event::Finished(_)) {
                return Err(INCOMPLETE.into());
            }
            (160 / self.keys.len()).max(1)
        } else {
            checked.rows.len()
        };
        let metadata = page(
            session,
            cancel,
            Command::GridQuery(format!("SELECT * FROM {} WHERE 1=0", self.table())),
        )?;
        self.verify(&metadata, true)?;
        drop(metadata);
        for (part, rows) in checked.rows.chunks(chunk).enumerate() {
            let mut command = self.command(rows)?;
            let mut first = true;
            let mut matched = false;
            loop {
                let result = page(session, cancel, command)?;
                if first {
                    self.verify(&result, false)?;
                    first = false;
                }
                let set = &result.sets[0];
                if !self
                    .mapped
                    .iter()
                    .map(|&i| &self.target.columns[i].name)
                    .eq(&set.columns)
                {
                    return Err(INCOMPLETE.into());
                }
                matched |= !set.rows.is_empty();
                for row in &set.rows {
                    self.compare(&checked.rows, row, &index, &mut states)?;
                }
                read.fetch_add(set.rows.len(), Ordering::Relaxed);
                let Some(cursor) = result.cursor else { break };
                command = Command::FetchExportBatch(cursor);
            }
            // One OR predicate can match two source spellings of a single
            // physical PK. A hit on the exact spelling must not hide another
            // hit under the server's collation or space padding rules.
            if self.engine == Engine::SqlServer && matched {
                let pending = rows
                    .iter()
                    .zip(&states[part * chunk..])
                    .filter_map(|(row, state)| matches!(state, State::Missing).then_some(row))
                    .collect::<Vec<_>>();
                if !pending.is_empty() {
                    let result = page(session, cancel, self.command(pending)?)?;
                    self.verify(&result, false)?;
                    if result.cursor.is_some() || !result.sets[0].rows.is_empty() {
                        return Err(COLLATION.into());
                    }
                }
            }
        }
        finish(&mut checked, states, read.load(Ordering::Relaxed));
        Ok(checked)
    }
}

fn finish(checked: &mut Checked, states: Vec<State>, read: usize) {
    let mut report = Report {
        read,
        ..Default::default()
    };
    let rows = std::mem::take(&mut checked.rows);
    let records = std::mem::take(&mut checked.records);
    for ((n, row), state) in records.into_iter().zip(rows).zip(states) {
        let detail = match state {
            State::Missing => {
                checked.rows.push(row);
                checked.records.push(n);
                continue;
            }
            State::Duplicate => {
                report.duplicate += 1;
                "chave repetida no lote".into()
            }
            State::Present => {
                report.present += 1;
                "já conferido".into()
            }
            State::Divergent(columns) => {
                report.divergent += 1;
                format!("valor diferente no destino em {columns}")
            }
        };
        report.details.push(format!("Registro {n} · {detail}"));
    }
    checked.skip = false;
    checked.reconciled = Some(report);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        let columns = ["a", "b", "note"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| GridColumn {
                name: name.into(),
                attnum: i as i16 + 1,
                key: i < 2,
                generated: false,
                defaulted: false,
                nullable: i == 2,
                data_type: if i == 0 { "numeric" } else { "text" }.into(),
            })
            .collect();
        Plan {
            target: GridTarget {
                oid: 42,
                schema: "s".into(),
                table: "t".into(),
                columns,
            },
            mapped: vec![0, 1, 2],
            keys: vec![0, 1],
            engine: Engine::PostgreSql,
        }
    }

    #[test]
    fn mssql_resume_compares_server_representations_without_rounding_keys() {
        let mut p = plan();
        p.engine = Engine::SqlServer;
        p.target.columns[0].data_type = "bit".into();
        p.target.columns[1].data_type = "money".into();
        let key = |a: &str, b: &str| p.key(&[Some(a.into()), Some(b.into()), None]);
        assert_eq!(key("TRUE", "00.10").unwrap(), key("1", "0.1000").unwrap());
        assert_eq!(
            key("False", "-.0001").unwrap(),
            key("0", "-0.00010").unwrap()
        );
        assert!(key("2", "0").is_err());
        assert!(key("0", "1.00001").is_err());
        p.target.columns[0].data_type = "uniqueidentifier".into();
        let guid = "00112233-4455-6677-8899-AABBCCDDEEFF";
        let key = |a: &str| p.key(&[Some(a.into()), Some("1".into()), None]);
        assert_eq!(key(guid).unwrap(), key(&guid.to_ascii_lowercase()).unwrap());
        assert!(key(&format!("{guid}X")).is_err());
    }

    #[test]
    fn mssql_resume_quotes_keys_and_binds_each_value_outside_the_sql() {
        let mut p = plan();
        p.engine = Engine::SqlServer;
        p.target.schema = "a]b".into();
        p.target.columns[1].data_type = "nvarchar(20)".into();
        let row = |a: &str| vec![(0, Some(a.into())), (1, Some("O'Neil".into())), (2, None)];
        let Command::Interactive { sql, delivery, .. } = p.command(&[row("1"), row("2")]).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            sql,
            "SELECT [a],[b],[note] FROM [a]]b].[t] WHERE ([a]=@P1 AND [b]=@P2) OR ([a]=@P3 AND [b]=@P4)"
        );
        assert_eq!(
            delivery.binds,
            ["1", "O'Neil", "2", "O'Neil"].map(|v| Some(v.to_owned()))
        );
        assert_eq!(
            p.key(&[Some("1".into()), Some("Preço".into()), None])
                .unwrap()[1],
            "Preço"
        );
    }

    #[test]
    fn requires_a_real_primary_key_and_complete_metadata() {
        let p = plan();
        let mut set = ResultSet::default();
        assert!(primary(&p.target, &set).is_empty());
        set.column_keys = (0..3).map(|_| database::ColumnKeys::default()).collect();
        assert!(primary(&p.target, &set).is_empty());
        set.column_keys[0].primary = true;
        assert!(primary(&p.target, &set).is_empty());
        set.column_keys[1].primary = true;
        assert_eq!(primary(&p.target, &set), [0, 1]);
    }

    #[test]
    fn exact_keys_and_conflicts_keep_source_values_out_of_sql_and_reports() {
        let p = plan();
        let secret = "sensitive,'log";
        let row = |id: &str| vec![(0, Some(id.into())), (1, Some(secret.into())), (2, None)];
        let mut checked = Checked {
            rows: vec![row("01.20"), row("1.2"), row("2"), row("3")],
            records: vec![3, 4, 5, 6],
            rejected: vec![],
            reconciled: None,
            skip: true,
        };
        let Command::Interactive { sql, delivery, .. } = p.command(&checked.rows).unwrap() else {
            panic!()
        };
        assert!(!sql.contains(secret));
        assert_eq!(delivery.binds.len(), 8);
        let mut states = (0..4).map(|_| State::Missing).collect::<Vec<_>>();
        let index = p.index(&checked.rows, &mut states).unwrap();
        p.compare(
            &checked.rows,
            &[
                Some("02.0".into()),
                Some(secret.into()),
                Some(String::new()),
            ],
            &index,
            &mut states,
        )
        .unwrap();
        finish(&mut checked, states, 1);
        assert_eq!(checked.records, [6]);
        assert!(!checked.can_stage());
        let report = checked.reconciled.unwrap();
        assert_eq!((report.divergent, report.duplicate), (1, 2));
        assert!(report.details.iter().all(|s| !s.contains(secret)));
    }

    #[test]
    fn oracle_does_not_interpolate_input_or_accept_null_keys() {
        let mut p = plan();
        p.engine = Engine::Oracle;
        let Command::GridQuery(sql) = p.command(&[]).unwrap() else {
            panic!()
        };
        assert_eq!(sql, r#"SELECT "a","b","note" FROM "s"."t""#);
        assert!(p.key(&[Some("1".into()), None, None]).is_err());
        assert!(
            p.key(&[Some("1".into()), Some(String::new()), None])
                .is_err()
        );
        assert!(
            p.key(&[Some("1e2".into()), Some("x".into()), None])
                .is_err()
        );
    }
}
