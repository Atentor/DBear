//! Order exact database decimal strings without converting them to floats.
use std::cmp::Ordering;

pub(super) fn supported(ty: &str) -> bool {
    matches!(
        ty.split('(')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "tinyint"
            | "smallint"
            | "int"
            | "money"
            | "smallmoney"
            | "integer"
            | "bigint"
            | "int2"
            | "int4"
            | "int8"
            | "oid"
            | "real"
            | "float"
            | "float4"
            | "float8"
            | "double precision"
            | "number"
            | "numeric"
            | "decimal"
            | "binary_float"
            | "binary_double"
    )
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Number<'a> {
    NegativeInfinity,
    Negative(std::cmp::Reverse<Digits<'a>>),
    Zero,
    Positive(Digits<'a>),
    Infinity,
    Nan,
}

/// Remove leading and trailing zeroes, then compare the position of the first
/// significant decimal digit before comparing the digits themselves.
#[derive(Debug)]
pub(super) struct Digits<'a>(i64, &'a str);

impl Ord for Digits<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0).then_with(|| {
            self.1
                .bytes()
                .filter(u8::is_ascii_digit)
                .cmp(other.1.bytes().filter(u8::is_ascii_digit))
        })
    }
}

impl PartialOrd for Digits<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Digits<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Digits<'_> {}

pub(super) fn parse(value: &str) -> Option<Number<'_>> {
    let negative = value.starts_with('-');
    let value = value.strip_prefix(['-', '+']).unwrap_or(value);
    if value.eq_ignore_ascii_case("NaN") {
        return Some(Number::Nan);
    }
    if value.eq_ignore_ascii_case("Infinity") || value.eq_ignore_ascii_case("inf") {
        return Some(if negative {
            Number::NegativeInfinity
        } else {
            Number::Infinity
        });
    }
    let (base, exponent) = match value.split_once(['e', 'E']) {
        Some((base, exponent)) => (base, exponent.parse::<i64>().ok()?),
        None => (value, 0),
    };
    let (whole, fraction) = base.split_once('.').unwrap_or((base, ""));
    if whole.len() + fraction.len() == 0
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let significant = base.trim_matches(['0', '.']);
    if significant.is_empty() {
        return Some(Number::Zero);
    }
    let shift = match whole.trim_start_matches('0').len() {
        0 => -(fraction.bytes().take_while(|&b| b == b'0').count() as i64),
        n => n as i64,
    };
    let digits = Digits(exponent.checked_add(shift)?, significant);
    Some(if negative {
        Number::Negative(std::cmp::Reverse(digits))
    } else {
        Number::Positive(digits)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_sign_scale_exponent_and_special_values() {
        for (lhs, rhs) in [
            ("-0.0", "+0"),
            ("0.0100", "1e-2"),
            ("0012.00", "1.2E1"),
            ("-12.50", "-125e-1"),
        ] {
            assert_eq!(parse(lhs), parse(rhs));
        }
        let ordered = [
            "-Infinity",
            "-100.0",
            "-0.02",
            "-.01",
            "-0",
            "1e-50",
            "0.0101",
            "1.00002",
            "110",
            "Infinity",
            "NaN",
        ];
        for pair in ordered.windows(2) {
            assert!(parse(pair[0]).unwrap() < parse(pair[1]).unwrap());
        }
        for invalid in ["", "+.", "1.2.3", "1,0", "1e", "1e9223372036854775807"] {
            assert!(parse(invalid).is_none());
        }
    }
}
