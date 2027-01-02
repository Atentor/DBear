//! Capture and comparison are local. Text pasted here has no execution path.
use super::*;
use database::{Engine, SessionContext};
use serde_json::Value;
use std::collections::BTreeMap;
#[path = "plans/mssql.rs"]
mod mssql;

#[derive(Default)]
struct Node {
    depth: usize,
    operation: String,
    object: String,
    cost: String,
    rows: String,
    actual: String,
    loops: String,
    time: String,
    reads: String,
    temp: String,
    predicate: String,
}

impl Node {
    fn mismatch(&self, engine: Engine) -> Option<String> {
        if engine == Engine::SqlServer && self.loops != "1" {
            // EstimateRows is per execution. Imported totals can cover multiple
            // workers and executions, so a direct comparison would be misleading.
            return None;
        }
        let mut estimated = self.rows.parse::<f64>().ok()?;
        let actual = self.actual.parse::<f64>().ok()?;
        // Oracle A-Rows sums all Starts, PostgreSQL Actual Rows is per loop.
        if self.time.contains(':') {
            estimated *= self.loops.parse::<f64>().ok()?;
        }
        if estimated == actual {
            return None;
        }
        if estimated == 0. || actual == 0. {
            return Some("estimativa divergente".into());
        }
        let factor = actual / estimated;
        (factor >= 2. || factor <= 0.5).then(|| format!("real/estimado {factor:.2}×"))
    }
    fn title(&self) -> String {
        let mut result = self.operation.clone();
        if !self.object.is_empty() {
            result.push_str("  ·  ");
            result.push_str(&self.object);
        }
        result
    }
}

fn field(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn postgres(node: &Value, depth: usize, out: &mut Vec<Node>) {
    let op = field(node, "Node Type");
    if op.is_empty() {
        return;
    }
    let text = |key: &str| field(node, key);
    let object = ["Schema", "Relation Name", "Index Name", "Alias"]
        .iter()
        .map(|key| text(key))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let predicate = [
        "Index Cond",
        "Filter",
        "Recheck Cond",
        "Join Filter",
        "Hash Cond",
        "Merge Cond",
        "Sort Key",
        "Group Key",
    ]
    .iter()
    .filter_map(|key| {
        node.get(*key).map(|v| {
            format!(
                "{key}  {}",
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            )
        })
    })
    .collect::<Vec<_>>()
    .join("\n");
    let metrics = |names: &[(&str, &str)]| {
        names
            .iter()
            .filter_map(|(key, label)| {
                let value = text(key);
                (!value.is_empty()).then(|| format!("{label} {value}"))
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    out.push(Node {
        depth,
        operation: op,
        object,
        predicate,
        cost: text("Total Cost"),
        rows: text("Plan Rows"),
        actual: text("Actual Rows"),
        loops: text("Actual Loops"),
        time: metrics(&[("Actual Total Time", "ms")]),
        reads: metrics(&[
            ("Shared Read Blocks", "lidos"),
            ("Shared Hit Blocks", "cache"),
            ("Local Read Blocks", "locais"),
        ]),
        temp: metrics(&[
            ("Temp Read Blocks", "lidos"),
            ("Temp Written Blocks", "gravados"),
        ]),
    });
    if let Some(children) = node["Plans"].as_array() {
        for child in children {
            postgres(child, depth + 1, out);
        }
    }
}

/// MySQL FORMAT=TREE makes indentation and estimates available both for
/// EXPLAIN FOR CONNECTION and EXPLAIN ANALYZE. Keep raw text for copying.
fn mysql_tree(text: &str) -> Vec<Node> {
    let mut result = Vec::new();
    let mut indents = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(step) = trimmed.strip_prefix("-> ") else {
            continue;
        };
        let indent = line.len() - trimmed.len();
        while indents.last().is_some_and(|last| *last >= indent) {
            indents.pop();
        }
        let mut node = Node {
            depth: indents.len(),
            ..Default::default()
        };
        indents.push(indent);
        let (step, actual) = step.rsplit_once(" (actual time=").unwrap_or((step, ""));
        let (step, estimates) = step.trim_end().rsplit_once(" (cost=").unwrap_or((step, ""));
        let (operation, predicate) = step.split_once(": ").unwrap_or((step, ""));
        node.operation = operation.trim().to_owned();
        node.predicate = predicate.trim_end().to_owned();
        if let Some((cost, rows)) = estimates.split_once(" rows=") {
            node.cost = cost.to_owned();
            node.rows = rows.trim_end_matches(')').to_owned();
        }
        if let Some((time, values)) = actual.split_once(" rows=")
            && let Some((rows, loops)) = values.split_once(" loops=")
        {
            node.time = format!("{time} ms");
            node.actual = rows.to_owned();
            node.loops = loops.trim_end_matches(')').to_owned();
        }
        result.push(node);
    }
    result
}

fn oracle(text: &str) -> Vec<Node> {
    let mut nodes = Vec::<Node>::new();
    let mut heads = Vec::<&str>::new();
    let mut ids = BTreeMap::new();
    let mut indents = Vec::<usize>::new();
    let mut predicates = false;
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("Predicate Information") {
            predicates = true;
            continue;
        }
        if predicates {
            if let Some((id, pred)) = line.split_once(" - ") {
                current = ids.get(id.trim()).copied();
                if let Some(index) = current {
                    nodes[index].predicate = pred.to_owned();
                }
            } else if line.is_empty() {
                current = None;
            } else if let Some(index) = current {
                nodes[index].predicate.push_str(line);
            }
            continue;
        }
        let Some(body) = line.strip_prefix('|').and_then(|s| s.strip_suffix('|')) else {
            continue;
        };
        let cells = body.split('|').collect::<Vec<_>>();
        if cells.first().is_some_and(|v| v.trim() == "Id") {
            heads = cells.iter().map(|s| s.trim()).collect();
            continue;
        }
        if heads.len() != cells.len() || heads.is_empty() {
            continue;
        }
        let get = |names: &[&str]| {
            heads
                .iter()
                .position(|h| names.contains(h))
                .map_or("", |i| cells[i])
        };
        let id = get(&["Id"]).trim_matches([' ', '*']);
        if id.parse::<usize>().is_err() {
            continue;
        }
        let operation = get(&["Operation"]);
        let indent = operation.len() - operation.trim_start().len();
        while indents.last().is_some_and(|i| *i >= indent) {
            indents.pop();
        }
        let depth = indents.len();
        indents.push(indent);
        ids.insert(id, nodes.len());
        let val = |names: &[&str]| get(names).trim().to_owned();
        nodes.push(Node {
            depth,
            operation: operation.trim().to_owned(),
            object: val(&["Name"]),
            cost: val(&["Cost (%CPU)", "Cost"]),
            rows: val(&["Rows", "E-Rows"]),
            actual: val(&["A-Rows"]),
            loops: val(&["Starts"]),
            time: val(&["A-Time"]),
            reads: val(&["Reads"]),
            temp: val(&["Used-Tmp", "TempSpc"]),
            predicate: String::new(),
        });
    }
    nodes
}

struct Capture {
    engine: Engine,
    context: String,
    origin: String,
    raw: String,
    nodes: Vec<Node>,
    settings: String,
}

impl Capture {
    fn parse(raw: String, context: String, origin: String) -> Result<Self, String> {
        if raw.len() > 8 * 1024 * 1024 {
            return Err("Plano acima do limite de 8 MiB.".into());
        }
        let (engine, nodes, settings) = if raw.trim_start().starts_with(['[', '{']) {
            let doc: Value =
                serde_json::from_str(&raw).map_err(|e| format!("JSON inválido. {e}"))?;
            let root = doc.get(0).unwrap_or(&doc);
            let mut nodes = Vec::new();
            postgres(&root["Plan"], 0, &mut nodes);
            let settings = root
                .get("Settings")
                .map(|v| v.to_string())
                .unwrap_or_default();
            (Engine::PostgreSql, nodes, settings)
        } else if raw.trim_start().starts_with("-> ") {
            (Engine::MySql, mysql_tree(&raw), String::new())
        } else if raw
            .trim_start_matches([' ', '\r', '\n', '\t', '\u{feff}'])
            .starts_with('<')
        {
            let (nodes, settings) = mssql::parse(&raw)?;
            (Engine::SqlServer, nodes, settings)
        } else {
            let settings = raw
                .lines()
                .find(|l| l.trim_start().starts_with("Plan hash value:"))
                .unwrap_or("")
                .to_owned();
            (Engine::Oracle, oracle(&raw), settings)
        };
        Ok(Self {
            engine,
            context,
            origin,
            raw,
            nodes,
            settings,
        })
    }

    fn summary(&self) -> String {
        format!(
            "{}  ·  {}  ·  {}  {}",
            self.engine, self.origin, self.context, self.settings
        )
    }
}

#[derive(Default)]
pub(super) struct Plans {
    selection: Option<(SessionContext, String)>,
    current: Option<Capture>,
    baseline: Option<Capture>,
    error: Option<String>,
    paste: Option<String>,
    filter: String,
    text: bool,
    confirm: bool,
    preview: bool,
    collapsed: std::collections::BTreeSet<usize>,
}

impl Plans {
    pub fn select(&mut self, context: SessionContext, sql: String) {
        self.selection = Some((context, sql));
        self.preview = true;
        self.confirm = false;
        self.error = None;
    }

    pub fn selection(&self) -> Option<(&SessionContext, &str)> {
        self.selection
            .as_ref()
            .map(|(ctx, sql)| (ctx, sql.as_str()))
    }

    pub fn capture(&mut self, text: String, context: String, origin: String) {
        self.error = None;
        match Capture::parse(text, context, origin) {
            Ok(capture) => {
                self.preview = false;
                self.filter.clear();
                self.collapsed.clear();
                self.text = capture.nodes.is_empty();
                self.current = Some(capture);
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn open_capture(&mut self, ui: &mut Ui) {
        let Some(paste) = &mut self.paste else { return };
        let mut import = false;
        let modal = ui::dialog(ui.ctx(), ui.scope_id().with("paste-plan"), 500., |ui| {
            ui.label(RichText::new("Abrir plano capturado").font(bold(17.)));
            ui.label("Cole EXPLAIN em JSON ou TREE, Showplan XML ou DBMS_XPLAN em texto. A leitura é local.");
            ui.add(
                egui::TextEdit::multiline(paste)
                    .code_editor()
                    .desired_rows(9)
                    .desired_width(f32::INFINITY)
                    .char_limit(8 * 1024 * 1024),
            );
            if ui.button("Abrir").clicked() {
                import = true;
            }
            if ui.button("Cancelar").clicked() {
                ui.close();
            }
        });
        if import {
            let input = self.paste.take().unwrap();
            match Capture::parse(
                input,
                "Contexto desconhecido".into(),
                "Captura local".into(),
            ) {
                Ok(c) if !c.nodes.is_empty() => {
                    self.filter.clear();
                    self.collapsed.clear();
                    self.preview = false;
                    self.text = false;
                    self.current = Some(c);
                    self.error = None;
                }
                Ok(_) => {
                    self.error =
                        Some("Nenhum operador reconhecido. Confira o formato da captura.".into())
                }
                Err(e) => self.error = Some(e),
            }
        } else if modal.should_close() {
            self.paste = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, ready: bool, read_only: bool) -> Option<SessionRequest> {
        let mut request = None;
        let p = palette(ui);
        ui.horizontal_wrapped(|ui| {
            if self.selection.is_some() && ui.selectable_label(self.preview, "Seleção").clicked()
            {
                self.preview = !self.preview;
            }
            if ui.button("Abrir captura…").clicked() {
                self.paste = Some(String::new());
            }
            if let Some(capture) = &self.current {
                if ui
                    .selectable_label(!self.preview && !self.text, "Árvore")
                    .clicked()
                {
                    self.text = false;
                    self.preview = false;
                }
                if ui
                    .selectable_label(!self.preview && self.text, "Original")
                    .clicked()
                {
                    self.text = true;
                    self.preview = false;
                }
                if ui.button("Copiar plano").clicked() {
                    ui.ctx().copy_text(capture.raw.clone());
                }
                if !capture.nodes.is_empty()
                    && ui
                        .button("Fixar como A")
                        .on_hover_text("Abra outra captura ou gere o plano B para comparar")
                        .clicked()
                {
                    self.baseline = self.current.take();
                    self.preview = self.selection.is_some();
                }
            }
            if self.baseline.is_some() && ui.button("Remover A").clicked() {
                self.baseline = None;
            }
        });
        self.open_capture(ui);
        if let Some(e) = &self.error {
            ui.colored_label(p.danger, e);
        }
        if let Some(a) = &self.baseline {
            ui.weak(format!("A   {}", a.summary()));
        }
        if self.preview
            && let Some((context, sql)) = &self.selection
        {
            ui.label(format!(
                "{}  ·  {}@{}:{}  ·  {}  ·  schema {}",
                context.engine,
                context.user,
                context.host,
                context.port,
                context.database,
                context.schema
            ));
            ui.weak("Sessão auxiliar com o contexto inicial do perfil. Dados não confirmados, tabelas temporárias e alterações de sessão do editor não são compartilhados.");
            if context.engine == Engine::SqlServer {
                ui.weak("SHOWPLAN_XML compila o SELECT sem executá-lo. Qualifique os objetos pelo schema. Exige a permissão SHOWPLAN.");
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Estimar"))
                    .clicked()
                {
                    request = Some(SessionRequest::Selection(false));
                }
                if matches!(
                    context.engine,
                    Engine::PostgreSql | Engine::MySql | Engine::SqlServer
                ) && ui
                    .add_enabled(ready && !read_only, egui::Button::new("Executar e medir…"))
                    .on_disabled_hover_text(
                        "Exige monitor disponível e perfil sem restrição de escrita.",
                    )
                    .clicked()
                {
                    self.confirm = true;
                }
            });
            if self.confirm {
                let modal = ui::dialog(ui.ctx(), ui.scope_id().with("measure-plan"), 480., |ui| {
                    ui.heading("Executar a consulta para medir?");
                    ui.label(format!(
                        "{}@{}:{}  ·  {}  ·  {}",
                        context.user, context.host, context.port, context.database, context.schema
                    ));
                    let warning = if context.engine == Engine::SqlServer {
                        "SET STATISTICS XML executa o SELECT na sessão do monitor e descarta os dados. A transação termina com rollback. A consulta pode consumir recursos, adquirir bloqueios e produzir efeitos externos que o rollback não desfaz."
                    } else if context.engine == Engine::MySql {
                        "EXPLAIN ANALYZE executa o SELECT em uma transação de leitura, seguida de rollback. Funções podem produzir efeitos externos."
                    } else {
                        "EXPLAIN ANALYZE executa o SELECT com limite de 30 s em transação de leitura, seguida de rollback. Funções podem produzir efeitos externos."
                    };
                    ui.colored_label(p.warning, warning);
                    ScrollArea::vertical().max_height(135.).show(ui, |ui| {
                        ui.monospace(sql);
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(ready && !read_only, egui::Button::new("Executar e medir"))
                            .clicked()
                        {
                            request = Some(SessionRequest::Selection(true));
                            ui.close();
                        }
                        if ui.button("Cancelar").clicked() {
                            ui.close();
                        }
                    });
                });
                if modal.should_close() {
                    self.confirm = false;
                }
            }
            ScrollArea::both().show(ui, |ui| {
                ui.monospace(sql);
            });
            return request;
        }
        let Some(capture) = self.current.as_ref().or(self.baseline.as_ref()) else {
            ui.weak("Selecione Plano da seleção no menu Consulta, consulte o plano de uma sessão ou abra uma captura.");
            return None;
        };
        let mut reference = self.baseline.as_ref().filter(|_| self.current.is_some());
        if reference.is_some_and(|a| a.engine != capture.engine) {
            ui.colored_label(
                p.warning,
                "As capturas são de motores distintos. Comparação indisponível.",
            );
            reference = None;
        }
        ui.label(capture.summary());
        if capture.engine == Engine::SqlServer && capture.nodes.iter().any(|n| !n.actual.is_empty())
        {
            ui.weak("Captura com execução. Linhas estimadas por execução, valores reais somados entre threads e maior tempo por operador.");
        }
        if let Some(a) = reference {
            if capture.context != a.context
                || capture.origin != a.origin
                || capture.settings != a.settings
            {
                ui.colored_label(
                    p.warning,
                    "Contexto, origem ou opções diferentes entre A e B. Confira antes de comparar.",
                );
            }
            ui.weak("A → B por posição na árvore. Reordenações podem deslocar operadores. A coleta de estatísticas pode variar.");
        }
        if self.text || capture.nodes.is_empty() {
            ScrollArea::both().show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&capture.raw).monospace())
                        .extend()
                        .selectable(true),
                );
            });
            return None;
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Operador, índice, predicado…")
                    .desired_width(208.),
            );
            if ui.button("Expandir tudo").clicked() {
                self.collapsed.clear();
            }
            ui.weak("—  dado indisponível");
        });
        let filter = self.filter.to_lowercase();
        let mut hidden = None;
        ScrollArea::both().auto_shrink([false;2]).show(ui,|ui| {
            let count=capture.nodes.len().max(reference.map_or(0,|a|a.nodes.len()));
            for i in 0..count {
                let before=reference.and_then(|a|a.nodes.get(i));
                let Some(node)=capture.nodes.get(i) else {
                    if let Some(a)=before{ui.colored_label(p.warning,format!("A  {}  →  ausente em B",a.title()));}
                    continue;
                };
                if filter.is_empty() && hidden.is_some_and(|depth|depth<node.depth){continue;}
                hidden=None;
                let child=capture.nodes.get(i+1).is_some_and(|n|n.depth>node.depth);
                if self.collapsed.contains(&i){hidden=Some(node.depth);}
                if !filter.is_empty() && !format!("{} {}",node.title(),node.predicate).to_lowercase().contains(&filter) {continue;}
                ui.horizontal(|ui|{
                    ui.add_space(5.+16.*node.depth.min(32) as f32);
                    if child {
                        if ui.small_button(if self.collapsed.contains(&i) {"+"} else {"−"}).clicked() && !self.collapsed.remove(&i) {self.collapsed.insert(i);}
                    } else {ui.add_space(18.);}
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if let Some(a)=before && (a.title()!=node.title() || a.depth!=node.depth) {
                                ui.colored_label(p.warning,format!("{}  →",a.title()));
                            } else if before.is_none() && reference.is_some(){ui.colored_label(p.accent,"Novo em B");}
                            ui.label(RichText::new(node.title()).font(bold(13.)));
                            if let Some(mismatch)=node.mismatch(capture.engine){ui.colored_label(p.warning,mismatch);}
                        });
                        let attr=|f:fn(&Node)->&str| {
                            let shown=|s:&str|if s.is_empty(){"—".to_owned()}else{s.to_owned()};
                            let b=f(node);
                            match before.map(f) {
                                Some(a) if a!=b=>format!("{} → {}",shown(a),shown(b)),
                                _=>shown(b),
                            }
                        };
                        ui.weak(format!("Custo {}   ·   Linhas estimadas {}   ·   Reais {}   ·   Repetições {}   ·   Tempo {}   ·   Leituras {}   ·   Temp {}",
                            attr(|n|&n.cost),attr(|n|&n.rows),attr(|n|&n.actual),attr(|n|&n.loops),attr(|n|&n.time),attr(|n|&n.reads),attr(|n|&n.temp)));
                        if !node.predicate.is_empty() || before.is_some_and(|a|!a.predicate.is_empty()){ui.monospace(attr(|n|&n.predicate));}
                        ui.separator();
                    });
                });
            }
        });
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mysql_plans_capture_estimates_measurements_and_indentation() {
        let raw = "-> Filter: (t.n > 5)  (cost=0.35 rows=3) (actual time=0.012..0.013 rows=1 loops=1)\n    -> Table scan on t  (cost=0.35 rows=9)\n";
        let plan = super::Capture::parse(raw.into(), String::new(), String::new()).unwrap();
        assert_eq!(plan.engine, database::Engine::MySql);
        assert_eq!(plan.nodes.len(), 2);
        assert_eq!(plan.nodes[0].actual, "1");
        assert_eq!(plan.nodes[0].predicate, "(t.n > 5)");
        assert!(plan.nodes[0].mismatch(plan.engine).is_some());
        assert_eq!(plan.nodes[1].depth, 1);
        assert_eq!(plan.nodes[1].rows, "9");
    }
    use super::*;
    #[test]
    fn parses_structured_pg_and_keeps_absent_values_absent() {
        let mut plans = Plans::default();
        plans.capture(r#"[{"Plan":{"Node Type":"Limit","Plans":[{"Node Type":"Index Scan","Index Name":"idx","Plan Rows":42,"Actual Rows":1,"Index Cond":"(id > 1)","Temp Written Blocks":0}]},"Settings":{"work_mem":"16MB"}}]"#.into(),"db".into(),"teste".into());
        let capture = plans.current.unwrap();
        let n = &capture.nodes[1];
        assert_eq!(n.depth, 1);
        assert!(n.title().contains("idx"));
        assert!(n.predicate.contains("id"));
        assert!(n.mismatch(Engine::PostgreSql).is_some());
        assert_eq!(n.temp, "gravados 0");
        assert!(n.time.is_empty());
    }
    #[test]
    fn reads_xplan_tree_and_predicates() {
        let text = "Plan hash value: 123\n| Id | Operation | Name | Starts | E-Rows | A-Rows | A-Time | Reads |\n| 0 | SELECT STATEMENT | | 1 | | 1 | 00:00:01 | 2 |\n|* 1 |  INDEX RANGE SCAN | IDX | 2 | 3 | 6 | 00:00:01 | 2 |\nPredicate Information (identified by operation id):\n  1 - access(ID=1)";
        let capture = Capture::parse(text.into(), String::new(), String::new()).unwrap();
        assert!(capture.settings.contains("123"));
        assert_eq!(capture.nodes[1].predicate, "access(ID=1)");
        assert_eq!(capture.nodes[1].depth, 1);
        assert!(capture.nodes[1].mismatch(capture.engine).is_none());
    }
}
