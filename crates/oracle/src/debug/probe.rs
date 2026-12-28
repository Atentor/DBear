//! DBMS_DEBUG uses one-based frame levels, newest last. Print the backtrace
//! in one round trip and keep its original indices for GET_VALUE.
use super::{driver::Db, routine};
use crate::Result;
use database::{
    debug::{Breakpoint, Frame, Routine, Source, Target, Variable},
    oracle_sql::{self, Kind},
};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Continue,
    StepOver,
    StepInto,
    Abort,
    RunToBreakpoint(i32),
    AwaitBreakpoint(i32),
}

pub(super) enum State {
    Running,
    Paused(Option<i32>), // RUNTIME_INFO.reason, supplied by the event itself
    Checkpoint,
    IncompletePause,
    Complete,
}

pub(super) struct Attachment<'a>(&'a Db);

impl Drop for Attachment<'_> {
    fn drop(&mut self) {
        let _ = self
            .0
            .call("BEGIN SYS.DBMS_DEBUG.DETACH_SESSION; END;", &[], 0);
    }
}

pub(super) fn attach<'a>(ctrl: &'a Db, exec: &Db) -> Result<Attachment<'a>> {
    // Let Oracle generate the private session id. If the debugger vanishes
    // while paused, abort instead of continuing unattended.
    let mut id = exec.call(
        "DECLARE previous_timeout BINARY_INTEGER; BEGIN
        SYS.DBMS_OUTPUT.ENABLE(1000000);
        :id:=SYS.DBMS_DEBUG.INITIALIZE;
        previous_timeout:=SYS.DBMS_DEBUG.SET_TIMEOUT(300);
        SYS.DBMS_DEBUG.SET_TIMEOUT_BEHAVIOUR(SYS.DBMS_DEBUG.ABORT_ON_TIMEOUT);
    END;",
        &[],
        1,
    ).map_err(|e| format!(
        "Não foi possível iniciar o depurador Oracle. Confira DEBUG CONNECT SESSION e DEBUG no objeto. {e}"
    ))?;
    let id = zeroize::Zeroizing::new(
        id[0]
            .take()
            .ok_or("O Oracle não retornou um identificador.")?,
    );
    bind(ctrl, &id)
}

pub(super) fn bind<'a>(ctrl: &'a Db, id: &str) -> Result<Attachment<'a>> {
    ctrl.call(
        "DECLARE previous_timeout BINARY_INTEGER; BEGIN
        previous_timeout:=SYS.DBMS_DEBUG.SET_TIMEOUT(10);
        SYS.DBMS_DEBUG.ATTACH_SESSION(:id);
    END;",
        &[Some(id)],
        0,
    )
    .map_err(|e| {
        format!("O Oracle não aceitou DBMS_DEBUG.ATTACH_SESSION. Confira a autorização, a instância e o identificador de teste. {e}")
    })?;
    Ok(Attachment(ctrl))
}

pub(super) fn advance(db: &Db, action: Option<Action>) -> Result<State> {
    // A CONTINUE timeout means the previous call can still be running.
    // Wait for that event with SYNCHRONIZE, never send another CONTINUE.
    let flags = match action {
        Some(Action::RunToBreakpoint(level)) => return cooperative_advance(db, level, false),
        Some(Action::AwaitBreakpoint(level)) => return cooperative_advance(db, level, true),
        None => None,
        Some(Action::Continue) => Some("0"),
        Some(Action::StepOver) => Some("SYS.DBMS_DEBUG.BREAK_NEXT_LINE"),
        Some(Action::StepInto) => {
            Some("SYS.DBMS_DEBUG.BREAK_NEXT_LINE + SYS.DBMS_DEBUG.BREAK_ANY_CALL")
        }
        Some(Action::Abort) => Some("SYS.DBMS_DEBUG.ABORT_EXECUTION"),
    };
    let operation = match flags {
        Some(f) => format!("SYS.DBMS_DEBUG.CONTINUE(r,{f},0)"),
        None => "SYS.DBMS_DEBUG.SYNCHRONIZE(r,0)".into(),
    };
    let sql = format!(
        "DECLARE
        r SYS.DBMS_DEBUG.RUNTIME_INFO;
        rc BINARY_INTEGER;
        timeout_value BINARY_INTEGER;
    BEGIN
        timeout_value := SYS.DBMS_DEBUG.SET_TIMEOUT(1);
        rc := {operation};
        -- The event poll is interruptible. Commands exchanged with a stopped
        -- target (PRINT_BACKTRACE, GET_VALUE and breakpoints) need time for
        -- their complete request/reply; losing a reply desynchronizes Probe.
        timeout_value := SYS.DBMS_DEBUG.SET_TIMEOUT(10);
        :status := rc;
        :finished := r.terminated;
        :checkpoint := 0;
        :reason := r.reason;
    END;"
    );
    let values = db
        .call_numbers(&sql, &[], 4)
        .map_err(|e| format!("Falha no bloco de controle {operation}. {e}"))?;
    state(&values)
}

// OCIBreak inside Probe's recursive PL/SQL can terminate the server process
// on XE 11.2 (ORA-00600 [kgantc_1]). Cooperate at real interpreter events.
// Once the routine returns, let its anonymous wrapper finish DEBUG_OFF with
// normal Continue flags. Stepping into DBMS_DEBUG can disrupt its own pipe.
fn cooperative_advance(db: &Db, level: i32, waiting: bool) -> Result<State> {
    let sql = "DECLARE
        root_level BINARY_INTEGER := TO_NUMBER(:root_level);
        waiting BINARY_INTEGER := TO_NUMBER(:waiting);
        r SYS.DBMS_DEBUG.RUNTIME_INFO;
        m SYS.DBMS_DEBUG.RUNTIME_INFO;
        rc BINARY_INTEGER := 0;
        meta_rc BINARY_INTEGER;
        timeout_value BINARY_INTEGER;
        flags BINARY_INTEGER;
        checkpoint BINARY_INTEGER := 0;
        deadline TIMESTAMP WITH TIME ZONE := SYSTIMESTAMP + INTERVAL '0.2' SECOND;
    BEGIN
        IF waiting = 1 THEN
            timeout_value := SYS.DBMS_DEBUG.SET_TIMEOUT(1);
            rc := SYS.DBMS_DEBUG.SYNCHRONIZE(r,0);
        END IF;
        timeout_value := SYS.DBMS_DEBUG.SET_TIMEOUT(10);
        FOR i IN 1..64 LOOP
            EXIT WHEN rc <> 0 OR NVL(r.terminated,0) <> 0 OR r.reason = SYS.DBMS_DEBUG.REASON_BREAKPOINT;
            meta_rc := SYS.DBMS_DEBUG.GET_RUNTIME_INFO(SYS.DBMS_DEBUG.INFO_GETSTACKDEPTH,m);
            IF meta_rc <> 0 OR m.stackdepth IS NULL OR
               (m.stackdepth <= 0 AND NVL(r.reason,0) NOT IN
                (SYS.DBMS_DEBUG.REASON_FINISH,SYS.DBMS_DEBUG.REASON_EXIT,SYS.DBMS_DEBUG.REASON_KNL_EXIT)) THEN
                checkpoint := 2;
                EXIT;
            END IF;
            IF m.stackdepth < root_level OR
               (m.stackdepth = root_level AND r.reason = SYS.DBMS_DEBUG.REASON_RETURN) THEN
                rc := SYS.DBMS_DEBUG.CONTINUE(r,0,0);
                EXIT;
            END IF;
            IF i > 1 AND (i = 64 OR SYSTIMESTAMP >= deadline) THEN
                checkpoint := 1;
                EXIT;
            END IF;
            flags := SYS.DBMS_DEBUG.BREAK_NEXT_LINE + SYS.DBMS_DEBUG.BREAK_ANY_CALL + SYS.DBMS_DEBUG.BREAK_RETURN;
            rc := SYS.DBMS_DEBUG.CONTINUE(r,flags,0);
        END LOOP;
        :status := rc;
        :finished := r.terminated;
        :checkpoint := checkpoint;
        :reason := r.reason;
    END;";
    let values = db.call_numbers(
        sql,
        &[
            Some(&level.to_string()),
            Some(if waiting { "1" } else { "0" }),
        ],
        4,
    )?;
    state(&values)
}

fn state(values: &[Option<i32>]) -> Result<State> {
    match values[0] {
        Some(31) => Ok(State::Running), // error_timeout
        Some(0) if values[1].is_some_and(|v| v != 0) => Ok(State::Complete),
        Some(0) if values[2] == Some(1) => Ok(State::Checkpoint),
        Some(0) if values[2] == Some(2) => Ok(State::IncompletePause),
        Some(0) => Ok(State::Paused(values[3])),
        other => Err(format!(
            "Falha do Oracle ao sincronizar a sessão de depuração. Código {}.",
            other.map_or_else(|| "desconhecido".into(), |n| n.to_string())
        )
        .into()),
    }
}

fn checked_depth(status: Option<i32>, depth: Option<i32>, reason: Option<i32>) -> Result<usize> {
    if status != Some(0) {
        return Err(format!("Falha em DBMS_DEBUG.GET_RUNTIME_INFO (código {status:?}).").into());
    }
    match depth {
        Some(n) if n > 0 => Ok(n as usize),
        // An interpreter entry or exit can legitimately have an empty stack.
        Some(0) if matches!(reason, Some(2 | 8 | 15 | 21 | 25)) => Ok(0),
        _ => Err(format!(
            "O Oracle não forneceu a profundidade da pilha na pausa (evento {reason:?})."
        )
        .into()),
    }
}

#[test]
fn missing_stack_after_a_line_event_does_not_become_an_empty_stack() {
    let line = Some(9);
    assert!(checked_depth(Some(31), Some(0), line).is_err());
    assert!(checked_depth(Some(0), None, line).is_err());
    assert!(checked_depth(Some(0), Some(0), line).is_err());
    assert_eq!(checked_depth(Some(0), Some(2), line).unwrap(), 2);
    assert_eq!(checked_depth(Some(0), Some(0), Some(2)).unwrap(), 0);
}

struct Unit {
    source: Source,
    names: BTreeMap<String, String>,
    owner: String,
    name: String,
    namespace: i32,
}

pub(super) struct Probe<'a> {
    db: &'a Db,
    units: HashMap<u32, Unit>,
    breakpoints: BTreeMap<Breakpoint, i32>,
}

impl<'a> Probe<'a> {
    pub fn new(db: &'a Db, target: &Target, routine: &Routine) -> Self {
        let mut names = candidates(&routine.source.text);
        for p in routine.parameters.iter().filter(|p| p.mode != "RETURN") {
            // Dictionary metadata also resolves anchored %TYPE formals, which
            // cannot be discovered from a scalar declaration in ALL_SOURCE.
            let quoted = routine::identifier(&p.name);
            let name = if names.contains_key(&quoted) || p.name != p.name.to_uppercase() {
                quoted
            } else {
                p.name.clone()
            };
            if super::watch::numeric(&p.data_type)
                && names.get(&name).is_some_and(|t| !super::watch::numeric(t))
            {
                names.insert(name, "PL/SQL".into());
            } else {
                names.insert(name, p.data_type.clone());
            }
        }
        let root = Unit {
            source: routine.source.clone(),
            names,
            owner: target.schema.clone(),
            name: target.name.clone(),
            namespace: match target.kind {
                database::ObjectKind::PackageBody => 2,
                database::ObjectKind::Trigger => 3,
                _ => 1,
            },
        };
        Self {
            db,
            units: HashMap::from([(target.oid, root)]),
            breakpoints: BTreeMap::new(),
        }
    }

    pub fn source(&self, oid: u32) -> &Source {
        &self.units[&oid].source
    }

    pub fn breakpoint(&mut self, bp: Breakpoint, enable: bool) -> Result<()> {
        if self.breakpoints.contains_key(&bp) == enable {
            return Ok(());
        }
        if !enable {
            let n = self.breakpoints[&bp].to_string();
            let rc = self.db.call_numbers(
                "DECLARE id BINARY_INTEGER:=TO_NUMBER(:id);
                 BEGIN :rc:=SYS.DBMS_DEBUG.DELETE_BREAKPOINT(id); END;",
                &[Some(&n)],
                1,
            )?;
            if rc[0] != Some(0) {
                return Err("O Oracle não removeu o breakpoint.".into());
            }
            self.breakpoints.remove(&bp);
            return Ok(());
        }
        let unit = self
            .units
            .get(&bp.oid)
            .ok_or("Abra o código da rotina antes de marcar a linha.")?;
        if bp.line == 0 || bp.line > unit.source.text.lines().count() {
            return Err("Linha fora do código da rotina.".into());
        }
        let out = self.db.call_numbers(
            "DECLARE
              p SYS.DBMS_DEBUG.PROGRAM_INFO;
              num BINARY_INTEGER;
              rc BINARY_INTEGER;
            BEGIN
              p.owner:=:o; p.name:=:n; p.namespace:=TO_NUMBER(:ns);
              rc:=SYS.DBMS_DEBUG.SET_BREAKPOINT(p,TO_NUMBER(:ln),num,0);
              :rc:=rc; :id:=num;
            END;",
            &[
                Some(&unit.owner),
                Some(&unit.name),
                Some(&unit.namespace.to_string()),
                Some(&bp.line.to_string()),
            ],
            2,
        )?;
        if out[0] != Some(0) {
            return Err(format!("O Oracle recusou o breakpoint na linha {} (código {}). Escolha uma instrução executável.",bp.line,out[0].map_or_else(|| "?".into(), |n| n.to_string())).into());
        }
        self.breakpoints
            .insert(bp, out[1].ok_or("O Oracle não identificou o breakpoint.")?);
        Ok(())
    }
    pub fn has(&self, bp: Breakpoint) -> bool {
        self.breakpoints.contains_key(&bp)
    }

    // DETACH_SESSION alone cannot release a pause. Drop our own breakpoints
    // and send only CONTINUE. The external client retains its transaction.
    pub fn release(&mut self, mut paused: bool, started: bool) -> Result<()> {
        const ERROR: &str = "A liberação da sessão externa não foi confirmada. Confira a chamada e o timeout no cliente de teste.";
        let since = std::time::Instant::now();
        while since.elapsed() < std::time::Duration::from_secs(8) {
            if paused {
                for bp in self.breakpoints.keys().copied().collect::<Vec<_>>() {
                    let _ = self.breakpoint(bp, false);
                }
            }
            match advance(self.db, paused.then_some(Action::Continue))
                .map_err(|e| format!("{ERROR} {e}"))?
            {
                State::Complete => return Ok(()),
                State::Running if !started => return Ok(()),
                State::Running => paused = false,
                State::Paused(_) | State::Checkpoint | State::IncompletePause => paused = true,
            }
        }
        Err(ERROR.into())
    }

    fn lookup(&mut self, owner: &str, name: &str, code: &str) -> Result<u32> {
        let (kind, namespace) = match code {
            "7" => ("PROCEDURE", 1),
            "8" => ("FUNCTION", 1),
            "9" => ("PACKAGE", 1),
            "11" => ("PACKAGE BODY", 2),
            "12" => ("TRIGGER", 3),
            _ => return Err("Tipo de frame Oracle desconhecido.".into()),
        };
        if let Some(unit) = self
            .units
            .values()
            .find(|u| u.owner == owner && u.name == name && u.namespace == namespace)
        {
            return Ok(unit.source.oid);
        }
        let source = routine::source(self.db.dictionary(), owner, name, kind, false)?;
        let oid = source.oid;
        if self.units.len() >= 128 {
            return Err("Pilha Oracle extensa demais.".into());
        }
        self.units.insert(
            oid,
            Unit {
                owner: owner.to_owned(),
                name: name.to_owned(),
                namespace,
                names: candidates(&source.text),
                source,
            },
        );
        Ok(oid)
    }

    pub fn stack(&mut self, reason: Option<i32>) -> Result<Vec<Frame>> {
        // CONTINUE/SYNCHRONIZE may report success while the secondary request
        // for stack metadata times out. Keep the event and ask separately
        // with the paused-command deadline. An incomplete step must not resume.
        let info = self.db.call_numbers(
            "DECLARE r SYS.DBMS_DEBUG.RUNTIME_INFO; BEGIN
             :status := SYS.DBMS_DEBUG.GET_RUNTIME_INFO(SYS.DBMS_DEBUG.INFO_GETSTACKDEPTH,r);
             :depth := r.stackdepth; END;",
            &[],
            2,
        )?;
        let depth = checked_depth(info[0], info[1], reason)?;
        let mut sql = String::from(
            "DECLARE t SYS.DBMS_DEBUG.BACKTRACE_TABLE; BEGIN SYS.DBMS_DEBUG.PRINT_BACKTRACE(t);",
        );
        let count = depth.min(32);
        if count == 0 {
            return Ok(Vec::new());
        }
        for i in (depth + 1 - count..=depth).rev() {
            sql.push_str(&format!(" :o{i}:=t({i}).owner; :n{i}:=t({i}).name; :l{i}:=t({i}).line#; :t{i}:=t({i}).libunittype;"));
        }
        sql.push_str(" END;");
        let data = self.db.call(&sql, &[], count * 4).map_err(|e| {
            format!("Falha em DBMS_DEBUG.PRINT_BACKTRACE (profundidade {depth}). {e}")
        })?;
        let mut frames = Vec::new();
        for (i, f) in data.as_chunks::<4>().0.iter().enumerate() {
            let [Some(owner), Some(name), Some(line), Some(code)] = f else {
                continue;
            };
            let line = line.parse().unwrap_or(0);
            if line == 0 {
                continue;
            }
            // The anonymous invocation and Oracle internals may have no
            // visible source. Keep the original frame index for the rest.
            if let Ok(oid) = self.lookup(owner, name, code) {
                frames.push(Frame {
                    level: (depth - i) as i32,
                    oid,
                    title: self.source(oid).title.clone(),
                    line,
                });
            }
        }
        Ok(frames)
    }

    pub fn variables(&self, frame: &Frame, watches: &[String]) -> Result<Vec<Variable>> {
        let mut names = self.units[&frame.oid].names.clone();
        let mut expressions = Vec::new();
        for raw in watches.iter().take(100) {
            let name = if raw.contains(['"', '\'']) {
                raw.trim().to_string()
            } else {
                raw.trim().to_uppercase()
            };
            if !name.is_empty() && name.len() <= 512 {
                if super::watch::designator(&name) {
                    names.entry(name).or_insert_with(|| "PL/SQL".to_string());
                } else {
                    expressions.push(name);
                }
            }
        }
        let names: Vec<_> = names.into_iter().collect();
        let level = frame.level.to_string();
        let mut variables = Vec::new();
        for group in names.chunks(16) {
            let mut args = vec![Some(level.as_str())];
            let mut sql = String::from(
                "DECLARE f BINARY_INTEGER:=TO_NUMBER(:lvl); rc BINARY_INTEGER; v VARCHAR2(32767);",
            );
            for (i, (name, _)) in group.iter().enumerate() {
                sql.push_str(&format!(" n{i} VARCHAR2(512):=:n{i};"));
                args.push(Some(name.as_str()));
            }
            sql.push_str(" BEGIN ");
            for (i, (_, data_type)) in group.iter().enumerate() {
                let format = match data_type.as_str() {
                    "DATE" => ",'YYYY-MM-DD HH24:MI:SS'",
                    "TIMESTAMP" => ",'YYYY-MM-DD HH24:MI:SS.FF9'",
                    _ => "",
                };
                sql.push_str(&format!(
                    "rc:=SYS.DBMS_DEBUG.GET_VALUE(n{i},f,v{format}); :r{i}:=rc;
                    :v{i}:=CASE WHEN rc=0 AND LENGTHB(v)>4000 THEN SUBSTRB(v,1,3997)||'...'
                                WHEN rc=0 THEN v END;"
                ));
            }
            sql.push_str(" END;");
            let data = self.db.call(&sql, &args, group.len() * 2)?;
            for ((name, data_type), pair) in group.iter().zip(data.as_chunks::<2>().0) {
                if matches!(pair[0].as_deref(), Some("0" | "32")) {
                    variables.push(Variable {
                        name: name.clone(),
                        data_type: data_type.clone(),
                        value: pair[1].clone(),
                    });
                }
            }
        }
        let calculated: Vec<_> = expressions
            .into_iter()
            .map(|expression| super::watch::evaluate(self.db, expression, &variables))
            .collect();
        variables.extend(calculated);
        Ok(variables)
    }
}

// Probe exposes GET_VALUE but no list of local symbols. Discover potential
// scalar declarations, then let Oracle decide visibility in this exact frame.
// No expression is evaluated locally or injected into the PL/SQL text.
fn candidates(text: &str) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    let mut tokens = oracle_sql::tokens(text)
        .filter(|(k, _)| !matches!(k, Kind::Comment | Kind::Space))
        .peekable();
    while let Some((kind, raw)) = tokens.next() {
        if !matches!(kind, Kind::Word | Kind::Identifier) || raw.len() > 130 {
            continue;
        }
        let name = if kind == Kind::Identifier {
            raw.to_owned()
        } else {
            raw.to_uppercase()
        };
        if matches!(
            name.as_str(),
            "CONSTANT" | "IN" | "OUT" | "RETURN" | "AS" | "IS" | "NOCOPY" | "TYPE" | "SUBTYPE"
        ) {
            continue;
        }
        while tokens.peek().is_some_and(|(kind, s)| {
            *kind == Kind::Word
                && matches!(
                    s.to_ascii_uppercase().as_str(),
                    "IN" | "OUT" | "NOCOPY" | "CONSTANT"
                )
        }) {
            tokens.next();
        }
        let Some(&(Kind::Word, ty)) = tokens.peek() else {
            continue;
        };
        let ty = ty.to_ascii_uppercase();
        if matches!(
            ty.as_str(),
            "VARCHAR2"
                | "VARCHAR"
                | "CHAR"
                | "NVARCHAR2"
                | "NCHAR"
                | "NUMBER"
                | "INTEGER"
                | "NATURAL"
                | "POSITIVE"
                | "PLS_INTEGER"
                | "SIMPLE_INTEGER"
                | "BINARY_INTEGER"
                | "FLOAT"
                | "DOUBLE"
                | "BINARY_DOUBLE"
                | "BINARY_FLOAT"
                | "BOOLEAN"
                | "DATE"
                | "TIMESTAMP"
                | "RAW"
                | "ROWID"
                | "CLOB"
                | "BLOB"
        ) {
            if let Some(existing) = names.get_mut(&name) {
                if existing != &ty {
                    // Different declarations can shadow each other in a frame.
                    // GET_VALUE gives the active value but does not return a type.
                    *existing = "PL/SQL".into();
                }
            } else if names.len() < 96 {
                names.insert(name, ty);
            }
        }
    }
    names
}

#[test]
fn identifies_local_names_only_outside_strings_and_comments() {
    let names = candidates(
        "PROCEDURE x(p IN OUT NOCOPY NUMBER, a varchar2) IS x CONSTANT BOOLEAN := TRUE; \"Mixed Case\" DATE; -- b DATE\nBEGIN p:='e NUMBER'; END;",
    );
    assert_eq!(
        names.keys().map(String::as_str).collect::<Vec<_>>(),
        ["\"Mixed Case\"", "A", "P", "X"]
    );
    let shadowed =
        candidates("PROCEDURE p(x NUMBER) IS BEGIN DECLARE x VARCHAR2(8); BEGIN NULL; END; END;");
    assert!(!super::watch::numeric(&shadowed["X"]));
}
