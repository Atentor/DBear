//! Check literals without changing their spelling. PostgreSQL handles array
//! elements, type modifiers, domains and locale-dependent input.

pub(super) fn validate(ty: &str, array: bool, value: &str) -> Result<(), String> {
    if value.contains('\0') {
        return Err("O valor padrão contém um caractere nulo.".into());
    }
    let s = value.trim();
    if array {
        // Explicit dimensions, as in [0:1]={a,b}, are optional.
        let items = if s.starts_with('[') {
            s.split_once('=')
                .map_or("", |(_, items)| items.trim_start())
        } else {
            s
        };
        return if items.starts_with('{') && items.ends_with('}') {
            Ok(())
        } else {
            Err(
                "Use chaves no valor fixo do array. Exemplo {1,2} ou {} para um array vazio."
                    .into(),
            )
        };
    }
    let bounds = match ty {
        "smallint" | "int2" => Some((i16::MIN as i64, i16::MAX as i64)),
        "integer" | "int" | "int4" => Some((i32::MIN as i64, i32::MAX as i64)),
        "bigint" | "int8" => Some((i64::MIN, i64::MAX)),
        _ => None,
    };
    if let Some((min, max)) = bounds {
        if s.is_empty() {
            return Err(format!(
                "Informe um inteiro para {ty} ou escolha Sem padrão. Para gerar números, use Identidade."
            ));
        }
        let (radix, digits) = base(unsigned(s));
        if valid_digits(digits, radix)
            && let Ok(n) = i128::from_str_radix(&digits.replace('_', ""), radix)
        {
            let n = if s.starts_with('-') { -n } else { n };
            if (min as i128..=max as i128).contains(&n) {
                return Ok(());
            }
        }
        return Err(format!("Informe um inteiro entre {min} e {max} para {ty}."));
    }
    match ty {
        // An explicit empty string is distinct from removing a default.
        "" | "text" | "varchar" | "char" | "bpchar" | "character" | "character varying"
        | "bytea" | "name" | "xml" | "tsquery" | "tsvector" => Ok(()),
        "varbit" | "bit varying" | "bit" => {
            let (digits, radix) = match value.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (value.strip_prefix(['b', 'B']).unwrap_or(value), 2),
            };
            if digits.is_empty() && ty == "bit" || !digits.chars().all(|c| c.is_digit(radix)) {
                return Err("Informe bits com 0 e 1 ou um hexadecimal iniciado por X.".into());
            }
            Ok(())
        }
        _ if s.is_empty() => Err(format!("Informe um valor para {ty} ou escolha Sem padrão.")),
        "boolean" | "bool" => {
            let lower = s.to_ascii_lowercase();
            if matches!(s, "0" | "1")
                || lower != "o"
                    && ["true", "false", "yes", "no", "on", "off"]
                        .iter()
                        .any(|word| word.starts_with(&lower))
            {
                Ok(())
            } else {
                Err("Escolha Verdadeiro ou Falso ou informe true ou false.".into())
            }
        }
        "uuid" if !valid_uuid(value) => {
            Err("Informe um UUID com 32 dígitos hexadecimais ou escolha um gerador de UUID.".into())
        }
        "json" | "jsonb" => serde_json::from_str::<serde::de::IgnoredAny>(value)
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "JSON inválido na linha {} e coluna {}.",
                    e.line(),
                    e.column()
                )
            }),
        "numeric" | "decimal" if !numeric(s) => {
            Err("Informe um número válido. Use ponto para separar a parte decimal.".into())
        }
        "real" | "float4" | "double precision" | "float8" | "float" if !float(s, ty) => Err(
            format!("Informe um número válido para {ty}. Use ponto para separar a parte decimal."),
        ),
        _ => Ok(()),
    }
}

fn unsigned(s: &str) -> &str {
    s.strip_prefix(['+', '-']).unwrap_or(s)
}

fn base(s: &str) -> (u32, &str) {
    let radix = match s.as_bytes() {
        [b'0', b'x' | b'X', ..] => 16,
        [b'0', b'o' | b'O', ..] => 8,
        [b'0', b'b' | b'B', ..] => 2,
        _ => return (10, s),
    };
    let digits = &s[2..];
    (radix, digits.strip_prefix('_').unwrap_or(digits))
}

fn valid_digits(s: &str, radix: u32) -> bool {
    s.split('_')
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_digit(radix)))
}

fn numeric(s: &str) -> bool {
    let (radix, digits) = base(unsigned(s));
    if radix != 10 {
        return valid_digits(digits, radix);
    }
    if s.eq_ignore_ascii_case("nan")
        || digits.eq_ignore_ascii_case("inf")
        || digits.eq_ignore_ascii_case("infinity")
    {
        return true;
    }
    // Do not parse exact decimals as f64. PostgreSQL supports much larger exponents.
    let (mantissa, exponent) = digits.split_once(['e', 'E']).unwrap_or((digits, "0"));
    let (a, b) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    valid_digits(unsigned(exponent), 10)
        && (!a.is_empty() || !b.is_empty())
        && (a.is_empty() || valid_digits(a, 10))
        && (b.is_empty() || valid_digits(b, 10))
}

fn float(s: &str, ty: &str) -> bool {
    let digits = unsigned(s);
    if digits.eq_ignore_ascii_case("inf")
        || digits.eq_ignore_ascii_case("infinity")
        || digits.eq_ignore_ascii_case("nan")
    {
        return true;
    }
    if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        let (mantissa, exp) = hex.split_once(['p', 'P']).unwrap_or((hex, "0"));
        let (a, b) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        return (!a.is_empty() || !b.is_empty())
            && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_hexdigit())
            && !unsigned(exp).is_empty()
            && unsigned(exp).bytes().all(|c| c.is_ascii_digit());
    }
    if matches!(ty, "real" | "float4") {
        s.parse::<f32>().is_ok_and(f32::is_finite)
    } else {
        s.parse::<f64>().is_ok_and(f64::is_finite)
    }
}

fn valid_uuid(value: &str) -> bool {
    let mut s = value
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(value);
    for group in 0..8 {
        if group > 0 {
            s = s.strip_prefix('-').unwrap_or(s);
        }
        let Some((digits, rest)) = s.split_at_checked(4) else {
            return false;
        };
        if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        s = rest;
    }
    s.is_empty()
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn fixed_integer_is_required_and_bounded() {
        let msg = validate("bigint", false, "").unwrap_err();
        assert!(msg.contains("Sem padrão") && msg.contains("Identidade"));
        for (ty, min, max) in [
            ("smallint", i16::MIN as i128, i16::MAX as i128),
            ("integer", i32::MIN as i128, i32::MAX as i128),
            ("bigint", i64::MIN as i128, i64::MAX as i128),
        ] {
            for (n, ok) in [
                (min - 1, false),
                (min, true),
                (0, true),
                (max, true),
                (max + 1, false),
            ] {
                assert_eq!(validate(ty, false, &n.to_string()).is_ok(), ok);
            }
        }
        for text in ["1_000", " -0X_7f ", "+0o10", "0b101"] {
            validate("bigint", false, text).unwrap();
        }
        for text in [" ", "1__2", "0X_", "1.0", "NULL", "1,5", "1e2", "1;"] {
            assert!(validate("bigint", false, text).is_err(), "{text}");
        }
    }

    #[test]
    fn preserve_text_and_validate_non_text_literals() {
        for ty in ["text", "varchar", "char", ""] {
            validate(ty, false, "").unwrap();
            validate(ty, false, "NULL").unwrap();
            assert!(validate(ty, false, "a\0b").is_err());
        }
        for (ty, good, bad) in [
            (
                "uuid",
                "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}",
                "a0eebc99-9c0b-4ef8-bb6d",
            ),
            ("uuid", "a0eebc999c0b4ef8bb6d6bb9bd380a11", "a0eeéb"),
            ("boolean", "of", "o"),
            ("boolean", "TRUE", "2"),
            ("json", "1e3000", "undefined"),
            ("jsonb", r#"{"a":[1,2]}"#, "{]"),
            ("bit", "B101", "102"),
            ("varbit", "xABC", "XG"),
            ("numeric", "-.5e1_2", "1.2.3"),
            ("numeric", "1e2000", "12,5"),
            ("real", "0x1p2", "1e49"),
            ("double precision", "-Infinity", "1.5f"),
            ("timestamp", "now", ""),
        ] {
            validate(ty, false, good).unwrap();
            assert!(validate(ty, false, bad).is_err(), "{ty} {bad}");
        }
    }

    #[test]
    fn arrays_accept_postgres_literals_including_an_empty_array() {
        for value in ["{}", "{1,2}", " [0:1]={1,2} "] {
            validate("bigint", true, value).unwrap();
        }
        for value in ["", "[]", "array[1,2]", "{1,2"] {
            assert!(validate("bigint", true, value).is_err());
        }
    }
}
