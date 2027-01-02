use crate::highlight;
use egui::Color32;

#[test]
fn sql_colors_remain_legible_on_both_editor_surfaces() {
    fn luminance(color: Color32) -> f32 {
        let [r, g, b, _] = egui::Rgba::from(color).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    let sql =
        "-- nota\nSELECT p.nome, sum(((p.valor + 12)::numeric)), $1, true, 'texto' FROM pedidos p";
    for dark in [false, true] {
        let bg = luminance(theme::Palette::new(dark).surface);
        for section in highlight(sql, dark).sections {
            let fg = luminance(section.format.color);
            let ratio = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
            assert!(ratio >= 4.5, "{:?}: {ratio}", section.format.color);
        }
    }
}

// Look up the color at the first byte of a distinctive snippet. The layout
// may split or coalesce runs of the same color without changing the result.
fn colors(sql: &str, dark: bool) -> impl Fn(&str) -> Color32 + '_ {
    let job = highlight(sql, dark);
    assert_eq!(job.text, sql);
    move |snippet| {
        let offset = sql
            .find(snippet)
            .unwrap_or_else(|| panic!("{snippet:?} in {sql}"));
        job.format_at_byte(egui::text::ByteIndex(offset)).color
    }
}

#[test]
fn mssql_colors_use_the_dialect_for_variables_unicode_and_bracketed_names() {
    let sql = "DECLARE @n nvarchar(64)=N'ação';\nGO\nSELECT TOP (1) @@VERSION, :nome, [order] FROM [dbo].[t]";
    for dark in [false, true] {
        let job = crate::highlight_for(database::Engine::SqlServer, sql, dark);
        let color = |s| {
            job.format_at_byte(egui::text::ByteIndex(sql.find(s).unwrap()))
                .color
        };
        assert_eq!(color("GO"), color("TOP"));
        assert_eq!(color("@n"), color("@@VERSION"));
        assert_eq!(color("@n"), color(":nome"));
        assert_ne!(color("nvarchar"), color("DECLARE"));
        assert_ne!(color("[order]"), color("TOP"));
        assert_ne!(color("N'ação'"), color("@n"));
    }
}

#[test]
fn aliases_match_earlier_references_and_quoted_names() {
    let sql = r#"SELECT "P"."Preço", c.nome FROM public."Pedidos" AS "P"
                 JOIN clientes C ON C.id = "P".cliente_id"#;
    for dark in [false, true] {
        let color = colors(sql, dark);
        let alias = color("C ON");
        let table = color("clientes");
        let column = color("nome");
        assert_ne!(alias, table);
        assert_ne!(alias, column);
        assert_ne!(table, column);
        assert_eq!(color("c.nome"), alias);
        assert_eq!(color(r#""P"."Preço""#), alias);
        assert_eq!(color("\"P\"\n"), alias);
        assert_eq!(color("\"Pedidos\""), table);
        assert_eq!(color("\"Preço\""), column);
    }
}

#[test]
fn aliases_do_not_escape_their_query_block_or_statement() {
    let sql = "SELECT dados.id, (SELECT dados.f FROM itens dados) FROM dados;
               SELECT dados.z FROM lista dados; SELECT dados.n FROM dados";
    for dark in [false, true] {
        let color = colors(sql, dark);
        assert_eq!(color("dados.id"), color("dados;"));
        assert_eq!(color("dados.f"), color("dados)"));
        assert_ne!(color("dados.id"), color("dados.f"));
        assert_eq!(color("dados.z"), color("dados.f"));
        assert_eq!(color("dados.n"), color("dados.id"));
    }
}

#[test]
fn correlated_references_respect_local_tables_and_blank_lines() {
    let sql = "SELECT (SELECT count(*) FROM pedidos p WHERE p.cliente = c.id),
                      (SELECT c.nome FROM c)
               FROM clientes c

               SELECT c.email FROM c;";
    for dark in [false, true] {
        let color = colors(sql, dark);
        assert_eq!(color("c.id"), color("c\n\n"));
        assert_eq!(color("c.nome"), color("c)"));
        assert_eq!(color("c.email"), color("c;"));
        assert_ne!(color("c.nome"), color("c.id"));
    }
}

#[test]
fn casts_parameters_constants_and_operators_have_distinct_colors() {
    let sql = "SELECT CAST($12 AS varchar(24)), $1::INTEGER, true, FALSE, NULL, n >= 0, sum(n)";
    for dark in [false, true] {
        let color = colors(sql, dark);
        let groups = ["SELECT", "varchar", "$12", "true", "24", ">=", "sum"];
        for (i, group) in groups.iter().enumerate() {
            for other in &groups[..i] {
                assert_ne!(color(group), color(other), "{group} and {other}");
            }
        }
        assert_eq!(color("varchar"), color("INTEGER"));
        assert_eq!(color("$12"), color("12 AS"));
        assert_eq!(color("$12"), color("$1::"));
        assert_eq!(color("true"), color("FALSE"));
        assert_eq!(color("true"), color("NULL"));
        assert_eq!(color(">="), color("= 0"));
        assert_eq!(color(">="), color("::"));
    }
}

#[test]
fn nesting_ignores_literals_and_comments_even_in_unfinished_sql() {
    let sql = "SELECT (1 + f('(', $q$($q$ /* ( */ -- (\n)) AS total, (3 + \"Área";
    for dark in [false, true] {
        let color = colors(sql, dark);
        assert_ne!(color("(1"), color("('"));
        assert_eq!(color("('"), color("))"));
        assert_eq!(color("(1"), color(") AS"));
        assert_eq!(color("(1"), color("(3"));
        assert_eq!(color("'('"), color("$q$"));
        assert_eq!(color("/*"), color("--"));
    }
}

#[test]
fn projection_aliases_match_sort_keys_but_not_input_columns() {
    let sql = r#"SELECT p.cidade AS localidade, SUM(p.valor) "Total"
                 FROM pedidos p WHERE p.valor IS DISTINCT FROM desconto
                 GROUP BY localidade ORDER BY "Total" DESC, p.localidade"#;
    for dark in [false, true] {
        let color = colors(sql, dark);
        let alias = color("p WHERE");
        assert_eq!(color("localidade,"), alias);
        assert_eq!(color("localidade ORDER"), alias);
        assert_eq!(color("\"Total\"\n"), alias);
        assert_eq!(color("\"Total\" DESC"), alias);
        assert_eq!(color("desconto"), color("cidade"));
        assert_ne!(color("cidade"), alias);
    }
}

#[test]
fn table_names_before_parentheses_and_type_modifiers_are_not_functions() {
    let sql = "CREATE TABLE IF NOT EXISTS arquivo (id INTEGER, ativo BOOLEAN, nome VARCHAR(80));
               INSERT INTO public.arquivo(id) VALUES ($1);
               SELECT a.text, a.id::int, length(a.nome) FROM arquivo a";
    for dark in [false, true] {
        let color = colors(sql, dark);
        let table = color("arquivo a");
        assert_eq!(color("arquivo ("), table);
        assert_eq!(color("arquivo(id"), table);
        assert_eq!(color("text"), color("id::"));
        for ty in ["BOOLEAN", "VARCHAR", "int,"] {
            assert_eq!(color(ty), color("INTEGER"));
        }
        assert_ne!(color("length"), color("VARCHAR"));
        assert_ne!(color("length"), table);
    }
}

#[test]
fn oracle_comments_literals_types_parameters_and_aliases() {
    let sql = "DECLARE n NUMBER := :arg1; v VARCHAR2(25); BEGIN SELECT nvl(p.nome, q'[a'; :ignore]') INTO v\n\nFROM dados P WHERE p.id = :1; END;";
    for dark in [true, false] {
        let job = crate::highlight_for(database::Engine::Oracle, sql, dark);
        assert_eq!(job.text, sql);
        let color = |s: &str| {
            job.format_at_byte(egui::text::ByteIndex(sql.find(s).unwrap()))
                .color
        };
        assert_eq!(color("DECLARE"), color("SELECT"));
        assert_eq!(color("p.nome"), color("P WHERE"));
        assert_eq!(color("NUMBER"), color("VARCHAR2"));
        assert_eq!(color(":arg1"), color(":1"));
        assert_eq!(color("q'"), color(":ignore"));
        let groups = [
            "DECLARE", "NUMBER", ":arg1", "q'", "p.nome", "dados", "nome", "nvl",
        ];
        for (i, group) in groups.iter().enumerate() {
            for other in &groups[..i] {
                assert_ne!(color(group), color(other), "{group} and {other}");
            }
        }
    }
}

#[test]
fn postgres_routine_colors_are_scoped_to_code() {
    let sql = "CREATE OR REPLACE FUNCTION public.f() RETURNS text LANGUAGE plpgsql AS $function$
DECLARE novo TEXT;
BEGIN
  LOOP
    -- comentário
    novo := md5(random()::text);
    EXIT;
  END LOOP;
  RETURN 'ação';
END;
$function$;
CREATE PROCEDURE p() AS $$ BEGIN SELECT 42; END $$ LANGUAGE plpgsql;
DO $block$ BEGIN RAISE NOTICE $msg$SELECT literal$msg$; END $block$;
SELECT $$BEGIN literal$$;
CREATE FUNCTION py() RETURNS void AS $$return None$$ LANGUAGE plpython3u;";
    for dark in [false, true] {
        let color = colors(sql, dark);
        for keyword in [
            "DECLARE",
            "BEGIN",
            "LOOP",
            "EXIT",
            "RETURN '",
            "SELECT 42",
            "RAISE",
        ] {
            assert_eq!(color(keyword), color("CREATE"), "{keyword}");
        }
        assert_eq!(color("TEXT"), color("text LANGUAGE"));
        assert_eq!(color("md5"), color("random"));
        for token in ["novo", "md5", "42", "-- comentário", "DECLARE", "TEXT"] {
            assert_ne!(color(token), color("'ação'"), "{token}");
        }
        for literal in [
            "SELECT literal",
            "BEGIN literal",
            "return None",
            "$function$",
        ] {
            assert_eq!(color(literal), color("'ação'"));
        }
        let unfinished = colors("DO $$ BEGIN SELECT 1;", dark);
        assert_eq!(unfinished("BEGIN"), color("CREATE"));
    }
}

#[test]
fn oracle_plsql_object_bodies_keep_their_syntax_colors() {
    let sql = "CREATE OR REPLACE PACKAGE BODY pkg AS
  FUNCTION f(x NUMBER) RETURN NUMBER IS BEGIN RETURN abs(x); END;
  PROCEDURE p IS BEGIN UPDATE t SET n = f(n);
    IF SQL%ROWCOUNT = 0 THEN dbms_output.put_line(q'[sem linhas]'); END IF;
    EXCEPTION WHEN OTHERS THEN dbms_output.put_line(SQLERRM);
  END;
END;
/
CREATE TRIGGER trg BEFORE INSERT OR UPDATE ON t FOR EACH ROW
BEGIN IF INSERTING THEN :NEW.n := 1; ELSE :NEW.n := :OLD.n; END IF; END;
/
CREATE TYPE BODY obj AS MEMBER FUNCTION val RETURN NUMBER IS BEGIN RETURN 1; END; END;";
    for dark in [false, true] {
        let job = crate::highlight_for(database::Engine::Oracle, sql, dark);
        assert_eq!(job.text, sql);
        let color = |s: &str| {
            job.format_at_byte(egui::text::ByteIndex(sql.find(s).unwrap()))
                .color
        };
        for keyword in [
            "PACKAGE",
            "BODY",
            "FUNCTION",
            "PROCEDURE",
            "BEGIN",
            "RETURN",
            "ROWCOUNT",
            "EXCEPTION",
            "TRIGGER",
            "BEFORE",
            "INSERTING",
            "TYPE",
            "MEMBER",
        ] {
            assert_eq!(color(keyword), color("CREATE"), "{keyword}");
        }
        assert_eq!(color("SQLERRM"), color("abs"));
        assert_eq!(color(":NEW"), color(":OLD"));
        assert_eq!(color("q'"), color("sem linhas"));
        let groups = ["CREATE", "NUMBER", "abs", ":NEW", "q'", "0"];
        for (i, group) in groups.iter().enumerate() {
            for other in &groups[..i] {
                assert_ne!(color(group), color(other), "{group} and {other}");
            }
        }
    }
}
