//! One bounded graph per snapshot. Do not infer edges from SQL or wait text.
use super::*;
use database::Blocker;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Locks {
    entries: Vec<Entry>,
    pub blocked: usize,
    longest: Option<i64>,
}

struct Entry {
    id: Blocker,
    index: Option<usize>,
    children: usize,
    depth: usize,
    repeated: bool,
    cycle: bool,
}

fn id(row: &SessionActivity) -> Blocker {
    Blocker {
        pid: row.pid,
        instance: row.oracle.as_ref().map(|k| k.instance),
    }
}

pub(super) fn elapsed(value: Option<i64>) -> String {
    match value.map(|v| v.max(0)) {
        None => "—".into(),
        Some(n) if n < 1000 => format!("{n} ms"),
        Some(n) if n < 60000 => format!("{:.1} s", n as f64 / 1000.),
        Some(n) => format!(
            "{:02}:{:02}:{:02}",
            n / 3_600_000,
            n / 60_000 % 60,
            n / 1_000 % 60
        ),
    }
}

fn label(key: Blocker, engine: database::Engine) -> String {
    match key.instance {
        Some(i) => format!("SID {} @{}", key.pid, i),
        None if key.pid == 0 => "Transação preparada".into(),
        None if engine == database::Engine::SqlServer => format!("SPID {}", key.pid),
        None if engine == database::Engine::MySql => format!("Conexão {}", key.pid),
        None => format!("PID {}", key.pid),
    }
}

pub(super) fn blockers(row: &SessionActivity, engine: database::Engine) -> String {
    row.diagnostics
        .blockers
        .iter()
        .copied()
        .map(|key| label(key, engine))
        .collect::<Vec<_>>()
        .join(", ")
}

impl Locks {
    pub fn contains(&self, index: usize) -> bool {
        self.entries.iter().any(|e| e.index == Some(index))
    }
    pub fn build(rows: &[SessionActivity]) -> Self {
        let mut graph = Self::default();
        let mut indices = BTreeMap::new();
        let mut edges: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        let mut blocked = BTreeSet::new();
        for (i, row) in rows.iter().enumerate() {
            let key = id(row);
            indices.insert(key, i);
            if row.diagnostics.blockers.is_empty() {
                continue;
            }
            blocked.insert(key);
            graph.longest = graph.longest.max(row.diagnostics.wait_ms);
            for &parent in &row.diagnostics.blockers {
                edges.entry(parent).or_default().insert(key);
            }
        }
        graph.blocked = blocked.len();
        let mut shown = BTreeSet::new();
        let mut path = BTreeSet::new();
        // Rootless components (including deadlocks) follow the regular roots.
        // Visit every node once and display a cross-link for additional parents.
        for &start in edges
            .keys()
            .filter(|k| !blocked.contains(k))
            .chain(edges.keys())
        {
            if shown.contains(&start) {
                continue;
            }
            let mut stack = vec![(start, false)];
            while let Some((key, exit)) = stack.pop() {
                if exit {
                    path.remove(&key);
                    continue;
                }
                let children = edges.get(&key);
                let repeated = !shown.insert(key);
                graph.entries.push(Entry {
                    id: key,
                    index: indices.get(&key).copied(),
                    depth: path.len(),
                    repeated,
                    cycle: path.contains(&key),
                    children: children.map_or(0, BTreeSet::len),
                });
                if !repeated {
                    path.insert(key);
                    stack.push((key, true));
                    if let Some(children) = children {
                        stack.extend(children.iter().rev().map(|&child| (child, false)));
                    }
                }
            }
        }
        graph
    }

    // A whitelist prevents SQL, timestamps, object names, hosts, addresses,
    // identifiers and user-provided strings from leaking through the export.
    fn anonymous(&self, rows: &[SessionActivity]) -> String {
        let keys: BTreeMap<_, _> = self
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .enumerate()
            .map(|(i, key)| (key, format!("S{}", i + 1)))
            .collect();
        let items: Vec<_> = self
            .entries
            .iter()
            .filter(|e| !e.repeated)
            .map(|entry| {
                let row = entry.index.map(|i| &rows[i]);
                let parents: Vec<_> = row
                    .into_iter()
                    .flat_map(|r| &r.diagnostics.blockers)
                    .filter_map(|key| keys.get(key))
                    .collect();
                serde_json::json!({
                    "sessao":keys[&entry.id], "fora_da_lista":row.is_none(),
                    "bloqueadores":parents, "espera_ms":row.and_then(|r| r.diagnostics.wait_ms),
                    "transacao_ms":row.and_then(|r| r.diagnostics.transaction_ms)
                })
            })
            .collect();
        serde_json::json!({"sessoes_bloqueadas":self.blocked,"cadeia":items}).to_string()
    }

    pub fn show(
        &self,
        ui: &mut Ui,
        rows: &[SessionActivity],
        selected: &mut Option<usize>,
        engine: database::Engine,
    ) {
        let p = palette(ui);
        if self.entries.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.weak("Nenhum bloqueador identificado nesta leitura.")
            });
            return;
        }
        bar(ui, 29., 6., p.subtle, |ui| {
            ui.label(format!(
                "{} em espera  ·  Maior espera {}",
                self.blocked,
                elapsed(self.longest)
            ));
            if command_button(
                ui,
                Icon::Copy,
                "Copiar cadeia anonimizada",
                ui.available_width() < 215.,
                true,
            ) {
                ui.ctx().copy_text(self.anonymous(rows));
            }
        });
        ScrollArea::both().auto_shrink([false; 2]).show_rows(
            ui,
            26.,
            self.entries.len(),
            |ui, range| {
                for pos in range {
                    let e = &self.entries[pos];
                    let row = e.index.map(|i| &rows[i]);
                    let role = if e.cycle {
                        "Ciclo"
                    } else if e.repeated {
                        "Outra ligação"
                    } else if row.is_none() {
                        "Fora do escopo visível"
                    } else if e.depth == 0 {
                        "Origem"
                    } else if e.children > 0 {
                        "Aguarda e bloqueia"
                    } else {
                        "Aguarda"
                    };
                    let mut title = format!(
                        "{}{}  ·  {role}",
                        if e.depth > 0 { "└ " } else { "" },
                        label(e.id, engine)
                    );
                    if e.children > 0 {
                        title.push_str(&format!(" ({})", e.children));
                    }
                    if let Some(r) = row {
                        let d = &r.diagnostics;
                        title.push_str(&format!(
                            "   {}  ·  {}  ·  transação {}",
                            r.user.as_deref().unwrap_or("—"),
                            r.application.as_deref().unwrap_or("—"),
                            elapsed(d.transaction_ms)
                        ));
                        if !d.blockers.is_empty() {
                            title.push_str(&format!(
                                "  ·  espera {}  ·  {}  ·  {}",
                                elapsed(d.wait_ms),
                                r.wait_event.as_deref().unwrap_or("—"),
                                d.object.as_deref().unwrap_or("—")
                            ));
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(5. + 17. * e.depth.min(20) as f32);
                        let text = RichText::new(title).color(if e.cycle {
                            p.danger
                        } else if e.depth == 0 {
                            p.warning
                        } else {
                            p.text
                        });
                        if ui
                            .selectable_label(e.index.is_some() && e.index == *selected, text)
                            .clicked()
                        {
                            *selected = e.index;
                        }
                    });
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn session(pid: i32, parents: &[i32]) -> SessionActivity {
        let mut s = SessionActivity {
            pid,
            user: Some("confidencial".into()),
            query: Some("SELECT nome".into()),
            ..Default::default()
        };
        s.diagnostics.blockers = parents
            .iter()
            .map(|&pid| Blocker {
                pid,
                instance: None,
            })
            .collect();
        s.diagnostics.wait_ms = Some(2000);
        s
    }
    #[test]
    fn two_hops_multiple_blockers_and_no_sensitive_export() {
        let rows = [
            session(3211, &[]),
            session(3212, &[3211]),
            session(3213, &[3212, 3214]),
        ];
        let locks = Locks::build(&rows);
        assert_eq!(locks.blocked, 2);
        assert_eq!(
            locks.entries.iter().map(|v| v.depth).collect::<Vec<_>>(),
            [0, 1, 2, 0, 1]
        );
        assert!(locks.entries[3].index.is_none());
        assert!(locks.entries[4].repeated);
        let snapshot = locks.anonymous(&rows);
        for needle in ["3211", "3212", "3213", "3214", "confidencial", "SELECT"] {
            assert!(!snapshot.contains(needle));
        }
        assert!(snapshot.contains("S4"));
        assert_eq!(Locks::build(&[session(3211, &[])]).blocked, 0);
    }
    #[test]
    fn cycles_are_finite_and_foreign_instance_never_targets_local_sid() {
        let mut rows = [session(10, &[20]), session(20, &[10])];
        let cycle = Locks::build(&rows);
        assert_eq!(cycle.entries.len(), 3);
        assert!(cycle.entries.last().unwrap().cycle);
        rows[0].diagnostics.blockers[0].instance = Some(7);
        assert!(Locks::build(&rows).entries[0].index.is_none());
    }
}
