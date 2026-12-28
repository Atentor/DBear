//! GET_VALUE reads variables in a suspended frame. Arithmetic uses copies of
//! those values in the controller. Only generated binds and operators reach SQL.
use super::{driver::Db, invocation::decimal_literal};
use database::{
    debug::Variable,
    oracle_sql::{self, Kind},
};

pub(super) fn designator(text: &str) -> bool {
    use Kind::*;
    let mut tokens = oracle_sql::tokens(text).filter(|(k, _)| *k != Space);
    if !matches!(tokens.next(), Some((Word | Identifier, _))) {
        return false;
    }
    while let Some(token) = tokens.next() {
        match token {
            (Symbol, ".") if matches!(tokens.next(), Some((Word | Identifier, _))) => {}
            (Symbol, "(") => {
                let mut index = tokens.next();
                if index == Some((Symbol, "-")) {
                    index = tokens.next();
                }
                if !matches!(index, Some((Number | Literal, _)))
                    || tokens.next() != Some((Symbol, ")"))
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

const SYNTAX: &str =
    "Use variáveis NUMBER, números decimais, parênteses e os operadores +, -, * ou /.";

pub(super) fn numeric(data_type: &str) -> bool {
    matches!(
        data_type,
        "NUMBER"
            | "INTEGER"
            | "PLS_INTEGER"
            | "BINARY_INTEGER"
            | "SIMPLE_INTEGER"
            | "NATURAL"
            | "POSITIVE"
            | "FLOAT"
    )
}

struct Calculation {
    math: String,
    inputs: Vec<Option<String>>,
}

fn frame_number(kind: Kind, token: &str, variables: &[Variable]) -> Result<Option<String>, String> {
    let name = if kind == Kind::Identifier {
        token.to_string()
    } else {
        token.to_uppercase()
    };
    let var = variables
        .iter()
        .find(|v| v.name == name)
        .ok_or_else(|| format!("{name} indisponível neste frame."))?;
    if !numeric(&var.data_type) {
        return Err(format!(
            "{name} tem tipo {}. A expressão requer NUMBER.",
            var.data_type
        ));
    }
    // GET_VALUE uses the target's decimal separator, without
    // grouping. Only accept unambiguous dot/comma notation.
    let normalized = var.value.as_ref().map(|v| v.trim().replace(',', "."));
    if normalized.as_ref().is_some_and(|v| {
        !decimal_literal(v)
            || v.split_once(['E', 'e'])
                .is_some_and(|(_, e)| !e.starts_with(['+', '-']))
    }) {
        return Err(format!("Formato numérico de {name} incompatível."));
    }
    Ok(normalized)
}

fn calculation(text: &str, variables: &[Variable]) -> Result<Calculation, String> {
    let mut math = String::new();
    let mut inputs = Vec::new();
    let mut operand = true;
    let mut depth = 0;
    let mut tokens = oracle_sql::tokens(text)
        .filter(|(k, _)| *k != Kind::Space)
        .peekable();
    while let Some((kind, token)) = tokens.next() {
        match (kind, token) {
            (Kind::Symbol, "(") if operand => {
                depth += 1;
                math.push('(');
            }
            (Kind::Symbol, ")") if !operand && depth > 0 => {
                depth -= 1;
                math.push(')');
            }
            (Kind::Symbol, "+" | "-" | "*" | "/") if !operand || matches!(token, "+" | "-") => {
                math.push(' ');
                math.push_str(token);
                math.push(' ');
                operand = true;
            }
            (Kind::Number | Kind::Word | Kind::Identifier, _) if operand => {
                let value = if kind == Kind::Number {
                    if !decimal_literal(token) {
                        return Err(SYNTAX.into());
                    }
                    Some(token.to_owned())
                } else {
                    if tokens.peek() == Some(&(Kind::Symbol, "(")) {
                        return Err("O monitor aceita operações aritméticas sobre valores do frame. Chamadas de função são indisponíveis.".into());
                    }
                    frame_number(kind, token, variables)?
                };
                let i = inputs.len();
                inputs.push(value);
                math.push_str(&format!(
                    "TO_NUMBER(REPLACE(:n{i},'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1)))"
                ));
                operand = false;
            }
            _ => return Err(SYNTAX.into()),
        }
    }
    if operand || depth != 0 {
        return Err(SYNTAX.into());
    }
    Ok(Calculation { math, inputs })
}

pub(super) fn evaluate(db: &Db, name: String, variables: &[Variable]) -> Variable {
    let value = calculation(&name, variables).and_then(|c| {
        let args: Vec<_> = c.inputs.iter().map(Option::as_deref).collect();
        let sql = format!("BEGIN SELECT TO_CHAR(({}),'TM9','NLS_NUMERIC_CHARACTERS=''.,''') INTO :result FROM SYS.DUAL; END;", c.math);
        db.call(&sql, &args, 1).map(|mut result| result[0].take()).map_err(|e| e.to_string())
    });
    match value {
        Ok(value) => Variable {
            name,
            data_type: "NUMBER".into(),
            value,
        },
        Err(message) => Variable {
            name,
            data_type: "Indisponível".into(),
            value: Some(message),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_designators_and_only_emits_operators_and_binds_for_arithmetic() {
        for name in ["X", "T(-1).CAMPO", "R.\"Campo\"", "T('a+b')"] {
            assert!(designator(name));
        }
        let variable = Variable {
            name: "X".into(),
            data_type: "NUMBER".into(),
            value: Some("-120,125".into()),
        };
        let vars = [variable];
        let parsed = calculation("-(X + 20) / 0.5", &vars).unwrap();
        assert_eq!(
            parsed.inputs,
            [
                Some("-120.125".into()),
                Some("20".into()),
                Some("0.5".into())
            ]
        );
        assert!(!parsed.math.contains("120") && !parsed.math.contains("X"));
        for bad in [
            "X; COMMIT",
            "X --comment",
            "X * (",
            "X+()",
            "SELECT X",
            "X(2) + 1",
            "X * :p",
        ] {
            assert!(calculation(bad, &vars).is_err(), "{bad}");
        }
    }
}
