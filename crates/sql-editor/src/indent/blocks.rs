//! PL/SQL, PL/pgSQL, MySQL and SQL CASE layout. A frame remembers the indentation
//! of its opener independently of how deeply its current arm is indented.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Declarations,
    PackageSpec,
    InlineDeclaration,
    Begin,
    If,
    LoopHeader,
    Loop,
    Handlers,
    CaseStatement,
    CaseExpression,
}

/// A package member may be only a forward declaration. Open its frame
/// after IS/AS, never just because we saw PROCEDURE or FUNCTION.
#[derive(Clone, Copy, PartialEq)]
enum Header {
    Package,
    PackageSpec,
    Subprogram,
    Cursor,
    Trigger,
}

#[derive(Clone, Copy)]
struct Frame {
    kind: Kind,
    base: usize,
    parens: usize,
}

#[derive(Default)]
pub(crate) struct Blocks {
    frames: Vec<Frame>,
    header: Option<Header>,
    label: bool,
    started: bool,
    head: bool,
    end_suffix: bool,
    pub next_level: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Layout {
    pub before: Option<usize>,
    pub after: bool,
    pub skip_clause: bool,
}

impl Layout {
    fn line(&mut self, level: usize, after: bool) {
        self.before = Some(level);
        self.after = after;
    }
}

impl Blocks {
    pub(crate) fn open(&self) -> bool {
        !self.frames.is_empty()
    }

    /// The formatter also sees SQL expressions, cursor declarations and
    /// package specifications. None of those can contain a statement template.
    pub(crate) fn allows_template(&self, word: &str, previous: &str) -> bool {
        use Kind::*;
        if self.header == Some(Header::Trigger) {
            return matches!(word, "BEGIN" | "DECLARE")
                && !matches!(previous, "BEFORE" | "AFTER" | "OR" | "ON" | "FOR");
        }
        if self.header.is_some() || self.label || self.end_suffix {
            return false;
        }
        match self.frames.last().map(|frame| frame.kind) {
            Some(PackageSpec | InlineDeclaration | LoopHeader | CaseExpression) => false,
            Some(Declarations) => self.head && word == "BEGIN",
            _ => !self.started || self.head,
        }
    }

    /// Only an enclosing block of a compatible kind can own a less-indented
    /// closer. Otherwise a poorly indented END still belongs to this opener.
    pub(crate) fn shares_closer(&self, opener: &str) -> bool {
        use Kind::*;
        let mut frames = self.frames.iter().rev().map(|frame| frame.kind);
        let mut parent = frames.next();
        if opener == "BEGIN" && parent == Some(Declarations) {
            // BEGIN replaces its own declaration frame, e.g. in a package.
            parent = frames.next();
        }
        matches!(
            (opener, parent),
            ("IF", Some(If))
                | ("CASE", Some(CaseStatement | Handlers))
                | ("FOR" | "FOREACH" | "WHILE" | "LOOP", Some(Loop))
                | ("BEGIN" | "DECLARE", Some(Begin | Handlers | Declarations))
        )
    }

    pub fn layout(
        &mut self,
        level: &mut usize,
        word: &str,
        next: &str,
        parens: usize,
        engine: database::Engine,
    ) -> Layout {
        use Kind::*;
        let oracle = engine == database::Engine::Oracle;
        let mysql = engine == database::Engine::MySql;
        let mssql = engine == database::Engine::SqlServer;
        let mut layout = Layout::default();
        // An unmatched CASE in an unfinished parenthesized expression must
        // not own an END or ELSE belonging to the containing block.
        while self.frames.last().is_some_and(|f| f.parens > parens) {
            self.frames.pop();
        }
        let frame = self.frames.last().filter(|f| f.parens == parens);
        let base = frame.map_or(*level, |f| f.base);
        let enclosing = frame.map(|f| f.kind);
        let head = !self.started || self.head;
        self.started = true;
        let was_end = self.end_suffix;
        self.end_suffix = word == "END";
        let mut closed = false;
        let open = |kind, base| Frame { kind, base, parens };
        match (word, enclosing) {
            // Suffixes are part of a previous END, never fresh openers.
            ("IF" | "LOOP" | "CASE", _) if was_end => (),
            ("WHILE" | "REPEAT", _) if mysql && was_end => (),
            ("CASE", _) => {
                let kind = if head && parens == 0 {
                    CaseStatement
                } else {
                    CaseExpression
                };
                self.frames.push(open(kind, *level));
                *level += 1;
            }
            ("END", Some(_)) => {
                self.frames.pop();
                *level = base;
                layout.line(base, false);
                closed = true;
            }
            ("WHEN", Some(CaseExpression | CaseStatement | Handlers))
                if head || enclosing != Some(Handlers) =>
            {
                *level = base + 1;
                layout.line(*level, false);
            }
            // A handler's list of exception names is not a WHERE condition.
            ("OR", Some(Handlers)) if *level == base + 1 => layout.skip_clause = true,
            ("THEN" | "ELSE", Some(CaseExpression | CaseStatement)) => {
                if word == "ELSE" {
                    layout.before = Some(base + 1);
                }
                *level = base + 2;
                layout.after = enclosing == Some(CaseStatement);
            }
            _ if parens > 0 => (),
            (";", _) => {
                self.header = None;
                self.label = false;
                if enclosing == Some(InlineDeclaration) {
                    self.frames.pop();
                    *level = base;
                    closed = true;
                }
            }
            // Labels only start at the head of a statement. A shift
            // operator in an expression must never start a fresh block.
            ("<", _) if head && next == "<" => self.label = true,
            (">", _) if self.label && next != ">" => {
                self.label = false;
                layout.after = true;
            }
            // IF and WHILE have no END suffix. A compound body has its own
            // BEGIN/END, and DECLARE is an ordinary statement.
            ("IF" | "WHILE" | "DECLARE" | "LOOP" | "FOR" | "FOREACH", _) if mssql => {}
            ("BEGIN", _)
                if mssql
                    && ["tran", "distributed", "dialog", "conversation"]
                        .iter()
                        .any(|word| next.eq_ignore_ascii_case(word)) => {}
            ("TRY" | "CATCH", Some(Begin)) if mssql && !was_end => layout.after = true,
            ("TRIGGER", _) if oracle => self.header = Some(Header::Trigger),
            ("BEFORE" | "AFTER" | "INSTEAD" | "FOR", _) if self.header == Some(Header::Trigger) => {
                layout.line(*level, false)
            }
            ("OR", _) if self.header == Some(Header::Trigger) => layout.skip_clause = true,
            ("PACKAGE", _) if oracle => {
                self.header = Some(if next.eq_ignore_ascii_case("body") {
                    Header::Package
                } else {
                    Header::PackageSpec
                });
            }
            ("FUNCTION" | "PROCEDURE", _) if oracle => self.header = Some(Header::Subprogram),
            ("CURSOR", _) if oracle && head => self.header = Some(Header::Cursor),
            ("IS" | "AS", _)
                if matches!(
                    self.header,
                    Some(
                        Header::Package | Header::PackageSpec | Header::Subprogram | Header::Cursor
                    )
                ) =>
            {
                let kind = match self.header.take() {
                    // Neither a cursor query nor an external call spec has
                    // its own BEGIN/END. Both terminate at the semicolon.
                    Some(Header::Cursor) => InlineDeclaration,
                    Some(Header::PackageSpec) => PackageSpec,
                    Some(Header::Subprogram)
                        if next.eq_ignore_ascii_case("language")
                            || next.eq_ignore_ascii_case("external") =>
                    {
                        InlineDeclaration
                    }
                    _ => Declarations,
                };
                self.frames.push(open(kind, *level));
                *level += 1;
                layout.after = true;
            }
            ("DECLARE", _) if !mysql && (head || self.header == Some(Header::Trigger)) => {
                self.header = None;
                self.frames.push(open(Declarations, *level));
                layout.line(*level, true);
                *level += 1;
            }
            ("BEGIN", _) if oracle || !is_transaction(next) => {
                self.header = None;
                if enclosing == Some(Declarations) {
                    self.frames.pop();
                    *level = base;
                }
                self.frames.push(open(Begin, *level));
                let continued = next.eq_ignore_ascii_case("atomic")
                    || mssql
                        && (next.eq_ignore_ascii_case("try") || next.eq_ignore_ascii_case("catch"));
                layout.line(*level, !continued);
                *level += 1;
            }
            ("ATOMIC", Some(Begin)) => layout.after = true,
            ("IF", _) if head => self.frames.push(open(If, *level)),
            ("ELSIF" | "ELSEIF" | "ELSE", Some(If)) => {
                let otherwise = word == "ELSE";
                *level = base + usize::from(otherwise);
                layout.line(base, otherwise);
            }
            ("THEN", Some(If)) if *level == base => {
                *level = base + 1;
                layout.after = true;
            }
            ("THEN", Some(Handlers)) if *level == base + 1 => {
                *level = base + 2;
                layout.after = true;
            }
            ("FOR" | "FOREACH" | "WHILE", _) if head => self.frames.push(open(LoopHeader, *level)),
            ("DO", Some(LoopHeader)) if mysql => {
                self.frames.pop();
                self.frames.push(open(Loop, base));
                *level = base + 1;
                layout.after = true;
            }
            ("REPEAT", _) if mysql && head => {
                self.frames.push(open(Loop, *level));
                *level += 1;
                layout.after = true;
            }
            ("UNTIL", Some(Loop)) if mysql => layout.before = Some(base),
            ("IN", Some(LoopHeader))
                if next.eq_ignore_ascii_case("select") || next.eq_ignore_ascii_case("with") =>
            {
                *level += 1;
                layout.after = true;
            }
            ("LOOP", _) if head || enclosing == Some(LoopHeader) => {
                if enclosing == Some(LoopHeader) {
                    self.frames.pop();
                    if base != *level {
                        layout.before = Some(base);
                    }
                    *level = base;
                }
                self.frames.push(open(Loop, *level));
                *level += 1;
                layout.after = true;
            }
            ("EXCEPTION", _) if head => {
                if enclosing == Some(Begin) {
                    self.frames.pop();
                    *level = base;
                }
                self.frames.push(open(Handlers, *level));
                layout.line(*level, true);
                *level += 1;
            }
            _ => (),
        }
        self.head = layout.after || word == ";";
        let continuation = matches!(word, "IF" | "ELSIF" | "ELSEIF" | "WHILE" | "WHEN") && !was_end;
        self.next_level = if !self.frames.is_empty() {
            Some(*level + usize::from(continuation))
        } else if closed || was_end || word == ";" && self.next_level.is_some() {
            Some(*level)
        } else {
            None
        };
        layout
    }
}

// PostgreSQL also uses BEGIN for transactions. BEGIN without a following
// token remains an open block for Enter until a transaction marker appears.
fn is_transaction(next: &str) -> bool {
    [
        ";",
        "work",
        "transaction",
        "isolation",
        "read",
        "deferrable",
        "not",
    ]
    .iter()
    .any(|s| next.eq_ignore_ascii_case(s))
}

#[cfg(test)]
mod tests {
    use super::super::{format_prefix, format_sql};
    use database::Engine::{self, Oracle, PostgreSql};

    fn check(engine: Engine, source: &str, expected: &str) {
        let result = format_sql(engine, source, "\n");
        assert_eq!(result, expected);
        assert_eq!(format_sql(engine, &result, "\n"), result, "formatted twice");
    }

    #[test]
    fn nested_loops_branches_and_handlers() {
        for db in [Oracle, PostgreSql] {
            check(
                db,
                "declare n int:=0; begin for i in 1..10 loop if i=1 then n:=n+1; elsif n=10 then exit; else while n>0 loop n:=n-1; end loop; end if; end loop; exception when others then begin null; end; end;",
                "declare
    n int := 0;
begin
    for i in 1 .. 10 loop
        if i = 1 then
            n := n + 1;
        elsif n = 10 then
            exit;
        else
            while n > 0 loop
                n := n - 1;
            end loop;
        end if;
    end loop;
exception
    when others then
        begin
            null;
        end;
end;",
            );
            check(
                db,
                "begin -- comment\ndeclare x int; begin x:=1; exception when e then null; when others then raise; end; end;",
                "begin -- comment
    declare
        x int;
    begin
        x := 1;
    exception
        when e then
            null;
        when others then
            raise;
    end;
end;",
            );
        }
    }

    #[test]
    fn case_statements_and_case_expressions_have_distinct_bodies() {
        for db in [PostgreSql, Oracle] {
            check(
                db,
                "begin case x when 1 then x:=case when n=0 then 3 else 4 end; when 2 then null; else raise; end case; end;",
                "begin
    case x
        when 1 then
            x := case
                when n = 0 then 3
                else 4
            end;
        when 2 then
            null;
        else
            raise;
    end case;
end;",
            );
            check(
                db,
                "select sum(case when x=2 then 5 else 0 end) total,case status when 1 then 'ok' else 'err' end as txt from t",
                "select sum(case
    when x = 2 then 5
    else 0
end) total, case status
    when 1 then 'ok'
    else 'err'
end as txt
  from t",
            );
        }
    }

    #[test]
    fn package_members_and_trigger_do_not_leak_depth() {
        check(
            Oracle,
            "CREATE OR REPLACE PACKAGE BODY pkg IS PROCEDURE p IS BEGIN loop exit; end loop; END p; FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END f; BEGIN p; END pkg;\n/\nCREATE TRIGGER tg BEFORE INSERT OR UPDATE ON t FOR EACH ROW BEGIN IF :NEW.n IS NULL THEN :NEW.n:=0; END IF; END;\n/",
            "CREATE OR REPLACE PACKAGE BODY pkg IS
    PROCEDURE p IS
    BEGIN
        loop
            exit;
        end loop;
    END p;
    FUNCTION f RETURN NUMBER IS
    BEGIN
        RETURN 1;
    END f;
BEGIN
    p;
END pkg;
/
CREATE TRIGGER tg
BEFORE INSERT OR UPDATE ON t
FOR EACH ROW
BEGIN
    IF :NEW.n IS NULL THEN
        :NEW.n := 0;
    END IF;
END;
/",
        );
        check(
            PostgreSql,
            "BEGIN TRANSACTION; select 1 from a; COMMIT; BEGIN; select 2; COMMIT;",
            "BEGIN TRANSACTION;\nselect 1\n  from a;\nCOMMIT;\nBEGIN;\nselect 2;\nCOMMIT;",
        );
        check(
            PostgreSql,
            "DO $$BEGIN FOR rec IN SELECT a FROM t WHERE ok LOOP RAISE NOTICE '%',rec.a; END LOOP; END;$$;",
            "DO $$
BEGIN
    FOR rec IN
        SELECT a
          FROM t
         WHERE ok
    LOOP
        RAISE NOTICE '%', rec.a;
    END LOOP;
END;
$$;",
        );
    }

    #[test]
    fn package_members_with_forward_declarations_local_functions_and_exception_handlers() {
        check(
            Oracle,
            "CREATE OR REPLACE PACKAGE BODY pkg AS PROCEDURE load_all; \
             FUNCTION normalise(v NUMBER) RETURN NUMBER IS \
             FUNCTION fallback RETURN NUMBER IS BEGIN RETURN 0; END fallback; \
             BEGIN IF v IS NULL THEN RETURN fallback; ELSE RETURN v; END IF; END normalise; \
             PROCEDURE load_all IS CURSOR c IS SELECT id FROM t WHERE active=1; \
             BEGIN FOR r IN c LOOP BEGIN save_row(normalise(r.id)); \
             EXCEPTION WHEN no_data_found OR too_many_rows THEN NULL; WHEN OTHERS THEN RAISE; \
             END; END LOOP; END load_all; BEGIN load_all; EXCEPTION WHEN OTHERS THEN RAISE; END pkg;\n/",
            "CREATE OR REPLACE PACKAGE BODY pkg AS
    PROCEDURE load_all;
    FUNCTION normalise(v NUMBER) RETURN NUMBER IS
        FUNCTION fallback RETURN NUMBER IS
        BEGIN
            RETURN 0;
        END fallback;
    BEGIN
        IF v IS NULL THEN
            RETURN fallback;
        ELSE
            RETURN v;
        END IF;
    END normalise;
    PROCEDURE load_all IS
        CURSOR c IS
            SELECT id
              FROM t
             WHERE active = 1;
    BEGIN
        FOR r IN c LOOP
            BEGIN
                save_row(normalise(r.id));
            EXCEPTION
                WHEN no_data_found OR too_many_rows THEN
                    NULL;
                WHEN OTHERS THEN
                    RAISE;
            END;
        END LOOP;
    END load_all;
BEGIN
    load_all;
EXCEPTION
    WHEN OTHERS THEN
        RAISE;
END pkg;
/",
        );
    }

    #[test]
    fn call_specs_and_package_specs_end_without_begin() {
        check(
            Oracle,
            "CREATE PACKAGE pkg AS PROCEDURE p; FUNCTION f RETURN NUMBER; END pkg;\n/\n\
             CREATE PACKAGE BODY pkg AS PROCEDURE p AS LANGUAGE JAVA NAME 'Example.save()'; \
             FUNCTION f RETURN NUMBER IS BEGIN RETURN 1; END f; END pkg;\n/",
            "CREATE PACKAGE pkg AS
    PROCEDURE p;
    FUNCTION f RETURN NUMBER;
END pkg;
/
CREATE PACKAGE BODY pkg AS
    PROCEDURE p AS
        LANGUAGE JAVA NAME 'Example.save()';
    FUNCTION f RETURN NUMBER IS
    BEGIN
        RETURN 1;
    END f;
END pkg;
/",
        );
    }

    #[test]
    fn labelled_loops_and_exception_arms_in_postgres_body() {
        check(
            PostgreSql,
            "DO $$<<outer_block>> DECLARE n int:=2; BEGIN <<scan_rows>> WHILE n>0 LOOP \
             BEGIN n:=n-1; EXECUTE 'select a from b where c=1'; \
             EXCEPTION WHEN no_data_found OR too_many_rows THEN CONTINUE scan_rows; \
             WHEN OTHERS THEN RAISE; END; END LOOP scan_rows; END outer_block;$$;",
            "DO $$
<< outer_block >>
DECLARE
    n int := 2;
BEGIN
    << scan_rows >>
    WHILE n > 0 LOOP
        BEGIN
            n := n - 1;
            EXECUTE 'select a from b where c=1';
        EXCEPTION
            WHEN no_data_found OR too_many_rows THEN
                CONTINUE scan_rows;
            WHEN OTHERS THEN
                RAISE;
        END;
    END LOOP scan_rows;
END outer_block;
$$;",
        );
    }

    #[test]
    fn query_alignment_ends_before_the_loop_body() {
        check(
            PostgreSql,
            "FOR r IN SELECT id FROM t WHERE ok LOOP IF a AND b THEN NULL; END IF; END LOOP;",
            "FOR r IN
    SELECT id
      FROM t
     WHERE ok
LOOP
    IF a
        AND b THEN
        NULL;
    END IF;
END LOOP;",
        );
    }

    #[test]
    fn enter_depth_is_known_before_the_next_token_exists() {
        for engine in [PostgreSql, Oracle] {
            for (prefix, depth) in [
                ("DECLARE", 1),
                ("BEGIN", 1),
                ("BEGIN -- note", 1),
                ("BEGIN IF ok THEN", 2),
                ("BEGIN IF ok THEN x:=1; ELSIF", 2),
                ("BEGIN IF ok THEN x:=1; ELSE", 2),
                ("BEGIN IF ok THEN x:=1; END IF;", 1),
                ("BEGIN LOOP", 2),
                ("BEGIN LOOP EXIT; END LOOP; -- note", 1),
                ("BEGIN FOR r IN 1..10 LOOP", 2),
                ("BEGIN x:=1; EXCEPTION", 1),
                ("BEGIN x:=1; EXCEPTION WHEN OTHERS THEN", 2),
                ("BEGIN CASE", 2),
                ("SELECT CASE", 1),
                ("SELECT SUM(CASE WHEN p THEN", 2),
                ("BEGIN CASE n WHEN 2 THEN", 3),
                ("BEGIN CASE n WHEN 2 THEN NULL; ELSE", 3),
                ("BEGIN NULL; END;", 0),
            ] {
                let (_, level) = format_prefix(engine, prefix, "\n", engine == PostgreSql);
                assert_eq!(level, Some(depth), "{prefix}");
            }
        }
        assert_eq!(format_prefix(PostgreSql, "BEGIN;", "\n", false).1, None);
        assert_eq!(
            format_prefix(PostgreSql, "  BEGIN IF ok THEN ", "\r\n", true),
            ("  BEGIN\r\n    IF ok THEN ".into(), Some(2))
        );
    }
}
