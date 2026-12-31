use super::routine::identifier;
use crate::{Result, grid::save::timestamp};
use database::{
    debug::{ArgumentValue, Launch, Parameter, Routine, Target},
    oracle_sql::{self, Kind},
};
use oracledb::OracleTimestamp;

// Unconstrained CHAR formals accept variable-length actuals. A CHAR(32767)
// local would pad a one-character value with 32766 blanks before the call.
pub(super) fn declaration(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "NUMBER" | "INTEGER" | "FLOAT" => "NUMBER",
        "PLS_INTEGER" | "BINARY_INTEGER" => "BINARY_INTEGER",
        "BINARY_DOUBLE" => "BINARY_DOUBLE",
        "BINARY_FLOAT" => "BINARY_FLOAT",
        "VARCHAR2" | "CHAR" => "VARCHAR2(32767)",
        "NVARCHAR2" | "NCHAR" => "NVARCHAR2(16383)",
        "RAW" => "RAW(32767)",
        "DATE" => "DATE",
        "TIMESTAMP" => "TIMESTAMP(9)",
        "BOOLEAN" | "PL/SQL BOOLEAN" => "BOOLEAN",
        _ => return None,
    })
}

pub(super) enum Bind {
    Integer(i64),
    Float(f32),
    Double(f64),
    Timestamp(OracleTimestamp),
    Text(String),
}

pub(super) struct Call {
    pub sql: String,
    pub binds: Vec<Bind>,
    pub columns: Vec<String>,
}

pub(super) fn cursor_output(sql: &str) -> Result<bool> {
    let mut cursor = false;
    for (kind, part) in oracle_sql::tokens(sql) {
        if kind != Kind::Parameter {
            continue;
        }
        if cursor || !part.eq_ignore_ascii_case(":dbear_cursor") {
            return Err(
                "O bloco personalizado aceita somente um bind de saída :dbear_cursor.".into(),
            );
        }
        cursor = true;
    }
    Ok(cursor)
}

// Enclose one authored scalar PL/SQL expression in parentheses. Check the
// closing delimiter as part of the input so an unfinished quoted token cannot
// consume the generated declarations or a subsequent argument.
fn expression(value: &str, var: &str) -> Result<String> {
    let value = value.trim();
    let invalid = "Informe uma única expressão escalar, sem comandos, comentários ou binds.";
    if value.is_empty() || value.contains('\0') {
        return Err(invalid.into());
    }
    let wrapped = format!("({value})");
    let mut depth = 0;
    let mut end = 0;
    let mut subquery = false;
    for (kind, token) in oracle_sql::tokens(&wrapped) {
        end += token.len();
        match (kind, token) {
            (Kind::Comment | Kind::Parameter, _) | (Kind::Symbol, ";" | ":") => {
                return Err(invalid.into());
            }
            // Exclude conditional compilation directives which can remove the
            // generated PL/SQL delimiters before Oracle's parser sees them.
            (Kind::Word, word) if word.starts_with('$') => return Err(invalid.into()),
            (Kind::Word, word) if word.eq_ignore_ascii_case("SELECT") => subquery = true,
            (Kind::Symbol, "(") => depth += 1,
            (Kind::Symbol, ")") => {
                depth -= 1;
                if depth == 0 && end != wrapped.len() {
                    return Err(invalid.into());
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(invalid.into());
    }
    // PL/SQL 11g accepts a scalar subquery in a SQL statement, but not on
    // the right of :=. Pure PL/SQL evaluations may return PL/SQL BOOLEAN.
    Ok(if subquery {
        format!("SELECT {wrapped} INTO {var} FROM SYS.DUAL")
    } else {
        format!("{var} := {wrapped}")
    })
}

pub(super) fn decimal_literal(text: &str) -> bool {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mantissa = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            let digits = exponent.strip_prefix(['-', '+']).unwrap_or(exponent);
            if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return false;
            }
            mantissa
        }
        None => unsigned,
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    !(whole.is_empty() && fraction.is_empty())
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
}

fn literal(
    param: &Parameter,
    datatype: &str,
    text: &str,
    bind: &str,
    binds: &mut Vec<Bind>,
) -> Result<String> {
    let mut sql = bind.to_owned();
    let number_error = || {
        format!(
            "Número inválido para {}. Use ponto como separador decimal.",
            param.name
        )
    };
    let value = match datatype {
        "NUMBER" | "BINARY_INTEGER" => {
            let text = text.trim();
            if let Ok(integer) = text.parse() {
                Bind::Integer(integer)
            } else if decimal_literal(text) {
                // Exact NUMBER, including scientific notation. rust-oracle's
                // text-to-NUMBER scanner accumulates digit runs in a u64.
                // Let Oracle parse the decimal without routing it through f64.
                // Normalize the one possible decimal point to the session's
                // own decimal character (user-supplied grouping is rejected).
                sql = format!("TO_NUMBER(REPLACE({bind},'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1)))");
                Bind::Text(text.to_owned())
            } else {
                return Err(number_error().into());
            }
        }
        "BINARY_FLOAT" => Bind::Float(text.trim().parse().map_err(|_| number_error())?),
        "BINARY_DOUBLE" => Bind::Double(text.trim().parse().map_err(|_| number_error())?),
        "DATE" | "TIMESTAMP(9)" => {
            let text = text.trim();
            if text.ends_with('Z')
                || (datatype == "DATE" && text.contains('.'))
                || text.ends_with('.')
            {
                return Err(format!(
                    "Data ou hora incompatível com {} ({}).",
                    param.name, param.data_type
                )
                .into());
            }
            Bind::Timestamp(timestamp(text)?)
        }
        // 11g cannot bind PL/SQL BOOLEAN over SQL. These are PL/SQL constants.
        "BOOLEAN" if text.trim().eq_ignore_ascii_case("true") => return Ok("TRUE".into()),
        "BOOLEAN" if text.trim().eq_ignore_ascii_case("false") => return Ok("FALSE".into()),
        "BOOLEAN" => return Err(format!("Use TRUE ou FALSE para {}.", param.name).into()),
        "RAW(32767)" => {
            if !text.len().is_multiple_of(2) || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("Use hexadecimal para {}.", param.name).into());
            }
            sql = format!("HEXTORAW({bind})");
            Bind::Text(text.to_owned())
        }
        _ => Bind::Text(text.to_owned()),
    };
    binds.push(value);
    Ok(sql)
}

fn output(datatype: &str, var: &str) -> String {
    match datatype {
        "BOOLEAN" => format!("CASE WHEN {var} THEN 'TRUE' WHEN NOT {var} THEN 'FALSE' END"),
        "DATE" => {
            format!("LTRIM(TO_CHAR({var},'SYYYY-MM-DD HH24:MI:SS','NLS_CALENDAR=Gregorian'))")
        }
        "TIMESTAMP(9)" => {
            format!("LTRIM(TO_CHAR({var},'SYYYY-MM-DD HH24:MI:SS.FF9','NLS_CALENDAR=Gregorian'))")
        }
        "NUMBER" | "BINARY_INTEGER" | "BINARY_FLOAT" | "BINARY_DOUBLE" => {
            format!("TO_CHAR({var},'TM9','NLS_NUMERIC_CHARACTERS=''.,''')")
        }
        "RAW(32767)" => format!("RAWTOHEX({var})"),
        _ => var.to_owned(),
    }
}

pub(super) fn call(target: &Target, routine: &Routine, launch: &Launch) -> Result<Call> {
    if launch.attach {
        return Err("A depuração externa não aceita uma chamada local.".into());
    }
    if routine.parameters.iter().filter(|p| p.input).count() != launch.arguments.len() {
        return Err("Confira os valores dos parâmetros da rotina.".into());
    }
    if routine.invocation.as_deref() != Some("") {
        let statements = oracle_sql::checked_statements(&launch.invocation)?;
        let [block] = statements.as_slice() else {
            return Err("Informe um único bloco PL/SQL.".into());
        };
        let first =
            oracle_sql::tokens(block).find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment));
        if !matches!(first,Some((Kind::Word,w)) if w.eq_ignore_ascii_case("BEGIN")||w.eq_ignore_ascii_case("DECLARE"))
        {
            return Err("Use um bloco PL/SQL iniciado por BEGIN ou DECLARE.".into());
        }
        return Ok(Call {
            sql: block.to_string(),
            columns: Vec::new(),
            binds: Vec::new(),
        });
    }
    let mut columns = Vec::new();
    let mut binds = Vec::new();
    let mut sql = String::new();
    let mut result = String::new();
    let mut out = String::new();
    let mut initialize = String::new();
    let mut args = Vec::new();
    let mut inputs = launch.arguments.iter();
    for (i, param) in routine.parameters.iter().enumerate() {
        let var = format!("v{i}");
        let datatype = declaration(&param.data_type).ok_or("Tipo Oracle não suportado.")?;
        let value = if param.input {
            Some(inputs.next().ok_or("Parâmetro de entrada ausente.")?)
        } else {
            None
        };
        let assignment = match value {
            Some(ArgumentValue::Default) if param.defaulted && param.mode == "IN" => continue,
            Some(ArgumentValue::Default) => {
                return Err(format!("{} não tem valor padrão.", param.name).into());
            }
            Some(ArgumentValue::Expression(value)) => Some(expression(value, &var)?),
            Some(ArgumentValue::Literal(text)) => {
                let rhs = literal(param, datatype, text, &format!(":arg{i}"), &mut binds)?;
                Some(format!("{var} := {rhs}"))
            }
            Some(ArgumentValue::Null) | None => None,
        };
        sql.push_str(&format!("  {var} {datatype};\n"));
        if let Some(assignment) = assignment {
            initialize.push_str(&format!("  {assignment};\n"));
        }
        if param.mode == "RETURN" {
            result = format!("{var} := ");
        } else {
            args.push(format!("{} => {var}", identifier(&param.name)));
        }
        if param.mode != "IN" {
            columns.push(param.name.clone());
            out.push_str(&format!("  :out{i} := {};\n", output(datatype, &var)));
        }
    }
    if !sql.is_empty() {
        sql.insert_str(0, "DECLARE\n");
    }
    sql.push_str(&format!(
        "BEGIN\n{initialize}  {result}{}.{}({});\n{out}END;",
        identifier(&target.schema),
        identifier(&target.name),
        args.join(", ")
    ));
    Ok(Call {
        sql,
        binds,
        columns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ArgumentValue::{Default as Omit, Expression, Literal, Null};
    use database::ObjectKind;

    fn param(name: &str, ty: &str, mode: &str, defaulted: bool) -> Parameter {
        Parameter {
            name: name.into(),
            data_type: ty.into(),
            mode: mode.into(),
            input: mode.starts_with("IN"),
            defaulted,
        }
    }

    fn generate(parameters: Vec<Parameter>, arguments: Vec<ArgumentValue>) -> Result<Call> {
        let target = Target {
            oid: 17,
            schema: "DBEAR_TEST".into(),
            name: "TEST_RTC".into(),
            kind: if parameters.first().is_some_and(|p| p.mode == "RETURN") {
                ObjectKind::Function
            } else {
                ObjectKind::Procedure
            },
        };
        let routine = Routine {
            parameters,
            invocation: Some(String::new()),
            ..Default::default()
        };
        call(
            &target,
            &routine,
            &Launch {
                arguments,
                ..Default::default()
            },
        )
    }

    #[test]
    fn omitted_defaults_never_generate_assignments_and_null_is_a_named_actual() {
        let params = vec![
            param("PCOD_EMPRESA", "NUMBER", "IN", true),
            param("PCOD_FILIAL", "NUMBER", "IN", true),
            param("PCOD_OPER", "VARCHAR2", "IN", true),
            param("PCOD_CLIENTE", "NUMBER", "IN", true),
            param("PUF_DESTINO", "VARCHAR2", "IN", true),
            param("PMUNICIPIO", "VARCHAR2", "IN", true),
            param("PDATA_REF", "DATE", "IN", true),
        ];
        let all = generate(params.clone(), vec![Omit; 7]).unwrap();
        assert_eq!(all.sql, "BEGIN\n  \"DBEAR_TEST\".\"TEST_RTC\"();\nEND;");
        assert!(all.binds.is_empty());
        let mixed = generate(
            params,
            vec![
                Omit,
                Literal("1".into()),
                Omit,
                Null,
                Omit,
                Literal("SYSDATE".into()),
                Expression("SYSDATE-1".into()),
            ],
        )
        .unwrap();
        assert_eq!(mixed.binds.len(), 2);
        assert!(matches!(&mixed.binds[0], Bind::Integer(1)));
        assert!(matches!(&mixed.binds[1], Bind::Text(s) if s == "SYSDATE"));
        assert!(mixed.sql.contains("v6 := (SYSDATE-1)"));
        assert!(mixed.sql.contains("v3 NUMBER;"));
        assert!(mixed.sql.contains("(\"PCOD_FILIAL\" => v1, \"PCOD_CLIENTE\" => v3, \"PMUNICIPIO\" => v5, \"PDATA_REF\" => v6)"));
        assert!(generate(vec![param("X", "NUMBER", "IN", false)], vec![Omit]).is_err());
    }

    #[test]
    fn return_out_and_inout_values_follow_catalogue_order() {
        let call = generate(
            vec![
                param("Retorno", "NUMBER", "RETURN", false),
                param("FLAG", "PL/SQL BOOLEAN", "IN/OUT", false),
                param("S", "CHAR", "OUT", false),
                param("T", "TIMESTAMP", "IN/OUT", false),
                param("D", "DATE", "IN", false),
            ],
            vec![
                Literal("false".into()),
                Literal("2024-02-29T06:01:02.000000001".into()),
                Literal("2025-12-20".into()),
            ],
        )
        .unwrap();
        assert_eq!(call.columns, ["Retorno", "FLAG", "S", "T"]);
        assert!(matches!(&call.binds[0], Bind::Timestamp(t) if t.nanoseconds() == 1));
        assert!(matches!(&call.binds[1], Bind::Timestamp(t) if t.hour() == 0 && t.day() == 20));
        assert!(call.sql.contains("v1 := FALSE"));
        assert!(call.sql.contains("v0 := \"DBEAR_TEST\".\"TEST_RTC\""));
        assert!(
            call.sql
                .contains("TO_CHAR(v0,'TM9','NLS_NUMERIC_CHARACTERS=''.,''')")
        );
        assert!(call.sql.contains("WHEN NOT v1 THEN 'FALSE' END"));
        assert!(
            call.sql
                .contains("TO_CHAR(v3,'SYYYY-MM-DD HH24:MI:SS.FF9','NLS_CALENDAR=Gregorian')")
        );
        for invalid in [
            "2025-02-29",
            "0000-01-01",
            "10000-01-01",
            "2025-12-01 24:00:00",
            "2025-12-01 00:00:02.1",
        ] {
            assert!(
                generate(
                    vec![param("D", "DATE", "IN", false)],
                    vec![Literal(invalid.into())]
                )
                .is_err(),
                "{invalid}"
            );
        }
        assert!(
            generate(
                vec![param("B", "BOOLEAN", "IN", false)],
                vec![Literal("yes".into())]
            )
            .is_err()
        );
    }

    #[test]
    fn expressions_cannot_end_the_assignment_and_literals_stay_bound() {
        let text = "x'); END; --";
        let call = generate(
            vec![param("A\"B", "VARCHAR2", "IN", false)],
            vec![Literal(text.into())],
        )
        .unwrap();
        assert!(call.sql.contains("\"A\"\"B\" => v0"));
        assert!(!call.sql.contains(text));
        assert!(matches!(&call.binds[0], Bind::Text(s) if s == text));
        for invalid in [
            "",
            "1); COMMIT; --",
            "'unterminated",
            "q'[foo'",
            "CURRENT_DATE --",
            "(:arg)",
            "x) + (y",
            "$IF TRUE $THEN 1",
        ] {
            assert!(expression(invalid, "v0").is_err(), "{invalid}");
        }
        assert!(expression("TO_DATE('2000-02-29','YYYY-MM-DD') + 1", "v0").is_ok());
        assert!(expression("q'[a;b]' || '';", "v0").is_err());
        assert!(expression("q'[a;b]' || 'b'", "v0").is_ok());
        assert_eq!(
            expression("'SELECT' = 'SELECT'", "v1").unwrap(),
            "v1 := ('SELECT' = 'SELECT')"
        );
        assert_eq!(
            expression("(SELECT 2 FROM dual) + 1", "v1").unwrap(),
            "SELECT ((SELECT 2 FROM dual) + 1) INTO v1 FROM SYS.DUAL"
        );
    }

    #[test]
    fn numbers_keep_exact_decimal_digits_and_reject_locale_separators() {
        for good in [
            "1",
            "-.5",
            "+1.3E-90",
            "12345678901234567890123456789012345678",
        ] {
            assert!(decimal_literal(good), "{good}");
        }
        for bad in [".", "1EE2", "5e-", "2,3", "1 000", "1;2", "Infinity", "NaN"] {
            assert!(!decimal_literal(bad), "{bad}");
        }
        let value = "-123456789012345678901234567890.01234567";
        let call = generate(
            vec![param("N", "NUMBER", "IN", false)],
            vec![Literal(value.into())],
        )
        .unwrap();
        assert!(matches!(&call.binds[0], Bind::Text(s) if s == value));
        assert!(call.sql.contains("TO_NUMBER(REPLACE(:arg0"));
        assert!(!call.sql.contains(value));
    }
}
