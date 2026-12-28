//! DBMS_DEBUG uses one-based frame levels, newest last. Print the backtrace
//! in one round trip and keep its original indices for GET_VALUE.
use super::{driver::Db, routine};
use crate::Result;
use database::{
    debug::{Breakpoint, Frame, Routine, Source, Target, Variable},
    oracle_sql::{self, Kind},
};
use std::collections::{BTreeMap, HashMap};

pub(super) const CONTINUE: i32 = 0;
pub(super) const OVER: i32 = 32; // break_next_line
pub(super) const INTO: i32 = 44; // break_next_line + break_any_call
pub(super) const ABORT: i32 = 8192; // abort_execution

pub(super) enum State {
    Running,
    Paused(usize),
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
        previous_timeout:=SYS.DBMS_DEBUG.SET_TIMEOUT(1);
        SYS.DBMS_DEBUG.ATTACH_SESSION(:id);
    END;",
        &[Some(id)],
        0,
    )
    .map_err(|_| {
        "O Oracle não aceitou a conexão de depuração. Confira a autorização, a instância e o identificador de teste."
    })?;
    Ok(Attachment(ctrl))
}

pub(super) fn advance(db: &Db, flags: Option<i32>) -> Result<State> {
    // A CONTINUE timeout means the previous call can still be running.
    // Wait for that event with SYNCHRONIZE, never send another CONTINUE.
    let value = flags.map(|n| n.to_string());
    let values = db.call(
        "DECLARE
        r SYS.DBMS_DEBUG.RUNTIME_INFO;
        flags BINARY_INTEGER:=TO_NUMBER(:flags);
        rc BINARY_INTEGER;
    BEGIN
        IF flags IS NULL THEN rc:=SYS.DBMS_DEBUG.SYNCHRONIZE(r,14);
        ELSE rc:=SYS.DBMS_DEBUG.CONTINUE(r,flags,14); END IF;
        :status:=rc; :finished:=r.terminated; :depth:=r.stackdepth;
    END;",
        &[value.as_deref()],
        3,
    )?;
    match values[0].as_deref() {
        Some("31") => Ok(State::Running),
        Some("0") if values[1].as_deref() == Some("1") => Ok(State::Complete),
        Some("0") => Ok(State::Paused(
            values[2].as_deref().unwrap_or("0").parse().unwrap_or(0),
        )),
        other => Err(format!(
            "Falha do Oracle ao sincronizar a sessão de depuração. Código {}.",
            other.unwrap_or("desconhecido")
        )
        .into()),
    }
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
    breakpoints: BTreeMap<Breakpoint, String>,
}

impl<'a> Probe<'a> {
    pub fn new(db: &'a Db, target: &Target, routine: &Routine) -> Self {
        let root = Unit {
            source: routine.source.clone(),
            names: candidates(&routine.source.text),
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
            let n = &self.breakpoints[&bp];
            let rc = self.db.call(
                "DECLARE id BINARY_INTEGER:=TO_NUMBER(:id);
                 BEGIN :rc:=SYS.DBMS_DEBUG.DELETE_BREAKPOINT(id); END;",
                &[Some(n)],
                1,
            )?;
            if rc[0].as_deref() != Some("0") {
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
        let out = self.db.call(
            "DECLARE
              p SYS.DBMS_DEBUG.PROGRAM_INFO;
              num BINARY_INTEGER;
              rc BINARY_INTEGER;
            BEGIN
              p.owner:=:o; p.name:=:n; p.namespace:=TO_NUMBER(:ns);
              rc:=SYS.DBMS_DEBUG.SET_BREAKPOINT(p,TO_NUMBER(:ln),num);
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
        if out[0].as_deref() != Some("0") {
            return Err(format!("O Oracle recusou o breakpoint na linha {} (código {}). Escolha uma instrução executável.",bp.line,out[0].as_deref().unwrap_or("?")).into());
        }
        self.breakpoints.insert(
            bp,
            out[1]
                .clone()
                .ok_or("O Oracle não identificou o breakpoint.")?,
        );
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
            match advance(self.db, paused.then_some(CONTINUE)).map_err(|_| ERROR)? {
                State::Complete => return Ok(()),
                State::Running if !started => return Ok(()),
                State::Running => paused = false,
                State::Paused(_) => paused = true,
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

    pub fn stack(&mut self, depth: usize) -> Result<Vec<Frame>> {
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
        let data = self.db.call(&sql, &[], count * 4)?;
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
        for raw in watches.iter().take(100) {
            let name = raw.trim().to_uppercase();
            if !name.is_empty() && name.len() <= 512 {
                names.entry(name).or_insert_with(|| "PL/SQL".to_string());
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
            for i in 0..group.len() {
                sql.push_str(&format!(
                    "rc:=SYS.DBMS_DEBUG.GET_VALUE(n{i},f,v); :r{i}:=rc;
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
        if names.len() == 96 {
            break;
        }
        if !matches!(kind, Kind::Word | Kind::Identifier) || raw.len() > 130 {
            continue;
        }
        let name = raw.to_uppercase();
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
            names.entry(name).or_insert(ty);
        }
    }
    names
}

#[test]
fn identifies_local_names_only_outside_strings_and_comments() {
    let names = candidates(
        "PROCEDURE x(p IN OUT NOCOPY NUMBER, a varchar2) IS x CONSTANT BOOLEAN := TRUE; -- b DATE\nBEGIN p:='e NUMBER'; END;",
    );
    assert_eq!(
        names.keys().map(String::as_str).collect::<Vec<_>>(),
        ["A", "P", "X"]
    );
}
