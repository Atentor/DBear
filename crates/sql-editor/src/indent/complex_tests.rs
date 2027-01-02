use super::{Kind, Token, format_sql, sql};
use database::Engine::{self, Oracle, PostgreSql};

fn formatted(engine: Engine, source: &str) -> String {
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let result = format_sql(engine, source, eol);
    assert_ne!(
        result, source,
        "valid, unformatted input was left untouched"
    );
    assert_eq!(format_sql(engine, &result, eol), result, "second pass");
    result
}

fn code(engine: Engine, text: &str) -> Vec<Token<'_>> {
    sql::tokens(engine, text)
        .filter(|(kind, _)| *kind != Kind::Space)
        .collect()
}

fn column(text: &str, prefix: &str) -> usize {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with(prefix))
        .unwrap_or_else(|| panic!("{prefix:?} should start a line in:\n{text}"));
    line.len() - line.trim_start().len()
}

#[test]
fn merge_arms_have_their_own_depth_and_allow_nested_case() {
    let sql = "MERGE INTO clients c USING (SELECT id,name FROM stage WHERE valid=1) s \
               ON (c.id=s.id) WHEN MATCHED THEN UPDATE SET name=CASE WHEN s.name IS NULL \
               THEN c.name ELSE s.name END WHEN NOT MATCHED THEN INSERT (id,name) VALUES (s.id,s.name);";
    let expected = "MERGE INTO clients c
USING (
    SELECT id, name
      FROM stage
     WHERE valid = 1
) s
   ON (c.id = s.id)
 WHEN MATCHED THEN
    UPDATE
       SET name = CASE
        WHEN s.name IS NULL THEN c.name
        ELSE s.name
    END
 WHEN NOT MATCHED THEN
    INSERT (id, name)
    VALUES (s.id, s.name);";
    for engine in [PostgreSql, Oracle] {
        assert_eq!(formatted(engine, sql), expected);
    }
}

#[test]
fn merge_in_procedural_code_does_not_consume_the_outer_branch() {
    let sql = "BEGIN IF enabled THEN MERGE INTO clients c USING stage s ON (s.id=c.id) \
               WHEN MATCHED THEN UPDATE SET c.name=s.name WHERE s.name IS NOT NULL \
               DELETE WHERE c.archived=1 WHEN NOT MATCHED THEN INSERT (id) VALUES (s.id) \
               LOG ERRORS INTO err_clients REJECT LIMIT UNLIMITED; \
               COMMIT; ELSE NULL; END IF; END;\n/";
    let result = formatted(Oracle, sql);
    assert_eq!(code(Oracle, sql), code(Oracle, &result));
    assert_eq!(column(&result, "UPDATE"), 12);
    assert_eq!(column(&result, "DELETE"), 12);
    assert_eq!(column(&result, "INSERT"), 12);
    assert_eq!(column(&result, "LOG ERRORS"), 8);
    assert_eq!(column(&result, "COMMIT"), 8);
    assert_eq!(column(&result, "ELSE"), 4);
    assert_eq!(column(&result, "END IF"), 4);
}

#[test]
fn postgres_cte_write_and_merge_return_to_the_parent_query() {
    let sql = "WITH removed AS (DELETE FROM inbox WHERE created_at<now() RETURNING id) \
               INSERT INTO history SELECT id FROM removed ON CONFLICT (id) DO NOTHING;\
               MERGE INTO stock s USING events e ON s.id=e.id WHEN MATCHED AND e.n>0 THEN \
               UPDATE SET n=e.n WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN DO NOTHING RETURNING s.id;";
    let result = formatted(PostgreSql, sql);
    assert_eq!(code(PostgreSql, sql), code(PostgreSql, &result));
    assert!(
        result
            .contains("    DELETE FROM inbox\n     WHERE created_at < now()\n    RETURNING id\n)")
    );
    assert!(result.contains("INSERT INTO history\nSELECT id\n  FROM removed"));
    assert!(result.contains(" WHEN MATCHED\n  AND e.n > 0 THEN\n    UPDATE"));
    assert!(result.ends_with("    DO NOTHING\nRETURNING s.id;"));
}

#[test]
fn dialect_specific_clauses_and_ordered_aggregates() {
    let sql = "SELECT dept,percentile_cont(0.5) WITHIN GROUP (ORDER BY cost) \
               FILTER (WHERE active) AS median FROM products GROUP BY dept;";
    let pg = formatted(PostgreSql, sql);
    assert!(pg.contains("WITHIN GROUP (ORDER BY cost) FILTER (WHERE active)"));
    let oracle = formatted(
        Oracle,
        "SELECT name FROM employees START WITH parent_id IS NULL \
                             CONNECT BY PRIOR id=parent_id ORDER SIBLINGS BY name;",
    );
    assert!(oracle.contains(
        " START WITH parent_id IS NULL\nCONNECT BY PRIOR id = parent_id\n ORDER SIBLINGS BY name;"
    ));
}

#[test]
fn client_scripts_ambiguous_operators_and_excessive_depth_are_left_alone() {
    for (engine, script) in [
        (
            Oracle,
            "set serveroutput on\nprompt Relatório\nselect  a,b from t;",
        ),
        (
            Oracle,
            "select 1 from dual;\n@setup.sql\nselect 2 from dual;",
        ),
        (Oracle, "spool log.txt\nBEGIN NULL; END;\n/\nspool off"),
        (PostgreSql, "select  1;\n\\copy t FROM 'a  b.csv'"),
        (PostgreSql, "COPY t FROM STDIN;\n x  y\n\\.\n"),
        (PostgreSql, "begin x : = 4; end;"),
    ] {
        assert_eq!(format_sql(engine, script, "\n"), script);
    }
    let deep = format!("select {}a{} from t", "(".repeat(300), ")".repeat(300));
    assert_eq!(format_sql(PostgreSql, &deep, "\n"), deep);
    // Directives inside strings, comments or stored program units are data.
    let result = formatted(
        Oracle,
        "BEGIN /* @script */ EXECUTE IMMEDIATE 'SET ROLE app'; END;\n/",
    );
    assert!(result.contains("EXECUTE IMMEDIATE 'SET ROLE app';"));
}

#[test]
fn bounded_work_on_dense_and_pathologically_nested_input() {
    let repeated = "x ".repeat(super::MAX_TOKENS / 2 + 2);
    assert!(format_sql(PostgreSql, &repeated, "\n") == repeated);
    let margin = format!(
        "{}select a from t where a=1{}",
        " ".repeat(512),
        " and b=2".repeat(150)
    );
    assert_eq!(format_sql(PostgreSql, &margin, "\n"), margin);
    for sql in [
        format!("SELECT {}x FROM t;", "x+".repeat(509)),
        format!("SELECT {}x{} FROM t;", "f(".repeat(220), ")".repeat(220)),
        format!("SELECT {}a FROM t;", "NOT ".repeat(900)),
        format!("{}SELECT 0;", "SELECT 1 UNION ALL ".repeat(235)),
    ] {
        for engine in [Oracle, PostgreSql] {
            let result = format_sql(engine, &sql, "\n");
            assert_eq!(code(engine, &sql), code(engine, &result));
        }
    }
}

#[test]
fn incremental_prefixes_keep_every_token_of_incomplete_nested_sql() {
    let sql = "WITH x AS (SELECT 'próximo; --' AS txt FROM t WHERE n BETWEEN 1 AND 9) \
               SELECT x.txt, CASE WHEN EXISTS (SELECT 1 FROM y WHERE y.id=:id) THEN 'ok' \
               ELSE 'erro' END FROM x WHERE x.txt LIKE 'val%';";
    for engine in [PostgreSql, Oracle] {
        for (end, _) in sql.char_indices() {
            let prefix = &sql[..end];
            let result = super::format_prefix(engine, prefix, "\n", false).0;
            assert_eq!(code(engine, prefix), code(engine, &result), "{prefix}");
        }
    }
}

#[test]
fn analytic_ordering_and_range_stay_inside_their_cte() {
    let source = "WITH movements AS (SELECT acct,day_id,amount FROM live \
                  UNION ALL SELECT acct,day_id,amount FROM archive), \
                  totals AS (SELECT acct,day_id,SUM(amount) OVER (PARTITION BY acct \
                  ORDER BY day_id RANGE BETWEEN 6 PRECEDING AND CURRENT ROW) total FROM movements) \
                  SELECT t.acct,t.total FROM totals t WHERE EXISTS (SELECT 1 FROM accounts a \
                  WHERE a.id=t.acct AND a.status='active') AND t.total BETWEEN 1 AND 10 \
                  ORDER BY t.acct,t.day_id;";
    for engine in [PostgreSql, Oracle] {
        let result = formatted(engine, source);
        assert_eq!(code(engine, source), code(engine, &result));
        assert!(result.contains("ORDER BY day_id RANGE BETWEEN 6 PRECEDING AND CURRENT ROW"));
        assert!(result.contains("AND t.total BETWEEN 1 AND 10"));
        let outer = column(&result, "SELECT t.acct");
        assert!(column(&result, "SELECT 1") > outer);
        assert!(column(&result, "UNION ALL") > outer);
        assert_eq!(
            column(&result, "WHERE EXISTS"),
            column(&result, "ORDER BY t.acct")
        );
    }
}

#[test]
fn inline_comments_do_not_split_compound_clauses_or_hide_the_outer_query() {
    let source = "WITH recent AS (SELECT id FROM events WHERE stamp IS NOT NULL) /* últimos */ \
                  SELECT a.id FROM accounts a LEFT /* opcional */ JOIN recent r ON r.id=a.id \
                  WHERE a.id IS DISTINCT /* NULL */ FROM r.id;";
    let result = formatted(PostgreSql, source);
    assert_eq!(code(PostgreSql, source), code(PostgreSql, &result));
    assert_eq!(column(&result, "SELECT a.id"), 0);
    assert!(result.contains("LEFT /* opcional */ JOIN"), "{result}");
    assert!(result.contains("IS DISTINCT /* NULL */ FROM"), "{result}");
}

#[test]
fn postgres_dynamic_sql_and_nested_comments_are_data_inside_a_routine() {
    let source = r#"CREATE FUNCTION log_total(p_id int) RETURNS void LANGUAGE plpgsql AS $fn$DECLARE n int; BEGIN
/* guard /* END IF; */ SELECT  'x' */
IF p_id IS NOT NULL THEN EXECUTE $query$SELECT  count(*)
FROM events WHERE id=$1 AND note='END;  --  x'$query$ INTO n USING p_id;
RAISE NOTICE 'rows  %',n; END IF; END;$fn$;"#;
    let result = formatted(PostgreSql, source);
    // The outer dollar literal is intentionally reformatted as code. Its
    // inner literals, including the nested tagged SQL, must remain verbatim.
    fn parts(text: &str) -> Vec<Vec<Token<'_>>> {
        text.split("$fn$")
            .map(|part| code(PostgreSql, part))
            .collect()
    }
    assert_eq!(parts(source), parts(&result));
    assert!(column(&result, "EXECUTE") > column(&result, "IF p_id"));
    assert_eq!(column(&result, "END IF;"), column(&result, "IF p_id"));
}

#[test]
fn oracle_dynamic_sql_keeps_quotes_comments_binds_and_unit_terminator() {
    let source = "DECLARE n NUMBER; BEGIN IF :p_id IS NOT NULL THEN -- END; /\r\n\
                  EXECUTE IMMEDIATE q'[select /*+ index(t) */ count(*) from t\r\n\
                    where id=:1 and note='a  b']' INTO n USING :p_id; \
                  END IF; EXCEPTION WHEN OTHERS THEN RAISE; END;\r\n/\r\n\
                  SELECT /*+ FIRST_ROWS(1) */ \"ORDER\" FROM reports WHERE id=:p_id;";
    let result = formatted(Oracle, source);
    assert_eq!(code(Oracle, source), code(Oracle, &result));
    assert!(result.contains("\r\n/\r\nSELECT /*+ FIRST_ROWS(1) */"));
    assert!(!result.replace("\r\n", "").contains('\n'));
    assert!(column(&result, "EXECUTE IMMEDIATE") > column(&result, "IF :p_id"));
    assert_eq!(column(&result, "EXCEPTION"), column(&result, "BEGIN"));
}
