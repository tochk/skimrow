//! The column types the grid treats specially — booleans and numbers — and
//! which text Postgres takes as a value of each.
//!
//! The checks run before an Apply, so they must never be stricter than the
//! server: a form only some versions take (`0xFF`, `1_000`) passes, and the
//! server has the last word. `tests/describe.rs` compares them with a real one.

use tokio_postgres::types::Type;

/// A result column's type, as far as editing it goes. A domain counts as the
/// type it is based on (Postgres describes it that way).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColumnType {
    Bool,
    Int2,
    Int4,
    Int8,
    Float4,
    Float8,
    Numeric,
    /// Any other type: its values aren't checked.
    #[default]
    Other,
}

impl ColumnType {
    pub(crate) fn from_pg(ty: &Type) -> Self {
        match *ty {
            Type::BOOL => Self::Bool,
            Type::INT2 => Self::Int2,
            Type::INT4 => Self::Int4,
            Type::INT8 => Self::Int8,
            Type::FLOAT4 => Self::Float4,
            Type::FLOAT8 => Self::Float8,
            Type::NUMERIC => Self::Numeric,
            _ => Self::Other,
        }
    }

    /// Whether `text` may be a value of this type; `false` = every server
    /// refuses it. A numeric's precision and scale aren't checked.
    pub fn accepts(self, text: &str) -> bool {
        let text = text.trim_matches(is_space);
        match self {
            Self::Bool => parse_bool(text).is_some(),
            Self::Int2 => is_int(text, i16::MIN.into(), i16::MAX.into()),
            Self::Int4 => is_int(text, i32::MIN.into(), i32::MAX.into()),
            Self::Int8 => is_int(text, i64::MIN.into(), i64::MAX.into()),
            // Too large reads as infinite, which only its own name may be.
            Self::Float4 => {
                is_special(text) || is_radix(text) || text.parse::<f32>().is_ok_and(f32::is_finite)
            }
            Self::Float8 => {
                is_special(text) || is_radix(text) || text.parse::<f64>().is_ok_and(f64::is_finite)
            }
            Self::Numeric => {
                is_special(text)
                    || is_radix(text)
                    || without_underscores(text).is_some_and(|t| {
                        // Finite or not: a numeric holds far more than an f64.
                        !t.contains(|c: char| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E'))
                            && t.parse::<f64>().is_ok()
                    })
            }
            Self::Other => true,
        }
    }

    /// What a value of this type is, for a message: `smallint (-32768 to 32767)`.
    pub fn expected(self) -> &'static str {
        match self {
            Self::Bool => "boolean",
            Self::Int2 => "smallint (-32768 to 32767)",
            Self::Int4 => "integer (-2147483648 to 2147483647)",
            Self::Int8 => "bigint",
            Self::Float4 => "real",
            Self::Float8 => "double precision",
            Self::Numeric => "numeric",
            Self::Other => "value",
        }
    }
}

/// `text` as Postgres reads a boolean: `true`, `yes`, `on`, `1` and their
/// opposites, in any case, shortened as long as they stay unambiguous.
pub fn parse_bool(text: &str) -> Option<bool> {
    let text = text.trim_matches(is_space).to_ascii_lowercase();
    let short_for = |word: &str, least: usize| text.len() >= least && word.starts_with(&text);
    if text == "1" || short_for("true", 1) || short_for("yes", 1) || short_for("on", 2) {
        Some(true)
    } else if text == "0" || short_for("false", 1) || short_for("no", 1) || short_for("off", 2) {
        Some(false)
    } else {
        None
    }
}

/// The white space Postgres skips around a value (C's `isspace`).
fn is_space(c: char) -> bool {
    c.is_ascii_whitespace() || c == '\x0b'
}

fn without_sign(text: &str) -> &str {
    text.strip_prefix(['+', '-']).unwrap_or(text)
}

fn is_int(text: &str, min: i128, max: i128) -> bool {
    if is_radix(text) {
        return true;
    }
    let Some(plain) = without_underscores(text) else {
        return false;
    };
    let digits = without_sign(&plain);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        // More digits than an i128 holds are out of every range too.
        && plain.parse::<i128>().is_ok_and(|n| (min..=max).contains(&n))
}

/// `NaN` and the infinities, as the floating-point types and numeric spell
/// them (an infinite numeric since Postgres 14).
fn is_special(text: &str) -> bool {
    let word = without_sign(text).to_ascii_lowercase();
    matches!(word.as_str(), "nan" | "inf" | "infinity")
}

/// A hexadecimal, octal or binary number (integers and numeric since
/// Postgres 16; the floating-point types read hexadecimal ones). Only its
/// shape: the server checks the rest.
fn is_radix(text: &str) -> bool {
    let bytes = without_sign(text).as_bytes();
    let [b'0', radix, digits @ ..] = bytes else {
        return false;
    };
    match radix.to_ascii_lowercase() {
        // `.` and `p` are a floating-point one's: `0x1.8p3`.
        b'x' => {
            digits.iter().any(u8::is_ascii_hexdigit)
                && digits.iter().all(|b| {
                    b.is_ascii_hexdigit() || matches!(b, b'_' | b'.' | b'p' | b'P' | b'+' | b'-')
                })
        }
        b'o' | b'b' => {
            digits.iter().any(u8::is_ascii_digit)
                && digits.iter().all(|b| b.is_ascii_digit() || *b == b'_')
        }
        _ => false,
    }
}

/// `text` without the `_` that may group digits (Postgres 16); `None` when one
/// isn't between two digits.
fn without_underscores(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let digit = |i: Option<usize>| i.and_then(|i| bytes.get(i)).is_some_and(u8::is_ascii_digit);
    let grouped = (0..bytes.len())
        .filter(|&i| bytes[i] == b'_')
        .all(|i| digit(i.checked_sub(1)) && digit(Some(i + 1)));
    grouped.then(|| text.replace('_', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(ty: ColumnType, good: &[&str], bad: &[&str]) {
        for text in good {
            assert!(ty.accepts(text), "{ty:?} takes {text:?}");
        }
        for text in bad {
            assert!(!ty.accepts(text), "{ty:?} refuses {text:?}");
        }
    }

    #[test]
    fn integers_by_range() {
        check(
            ColumnType::Int2,
            &["0", "-5", "+5", " 7 ", "0007", "32767", "-32768"],
            &[
                "abc", "", " ", "-", "1.5", "1e5", "32768", "-32769", "99999",
            ],
        );
        check(
            ColumnType::Int4,
            &["99999", "2147483647", "-2147483648"],
            &["2147483648", "1 2", "--1", "NaN", "٣"],
        );
        check(
            ColumnType::Int8,
            &["2147483648", "9223372036854775807", "-9223372036854775808"],
            &["9223372036854775808", &"9".repeat(60)],
        );
    }

    /// What only newer servers read as a number is theirs to judge.
    #[test]
    fn newer_number_forms_go_to_the_server() {
        for ty in [ColumnType::Int4, ColumnType::Numeric] {
            check(
                ty,
                &["0xFF", "-0x1f", "0x_FF", "0o17", "0b101", "1_000"],
                &["0xZZ", "0x", "_1", "1_", "1__0"],
            );
        }
        check(ColumnType::Int2, &["1_000"], &["99_999"]);
    }

    #[test]
    fn floats_and_numeric() {
        let good = [
            "1.5",
            "-5",
            "1e5",
            "1E-5",
            ".5",
            "5.",
            "+1.25e+3",
            "NaN",
            "Infinity",
            "-infinity",
            "inf",
            " 1 ",
        ];
        let bad = ["abc", "", "1,5", "1.2.3", "1e", "e5", ".", "infinit", "1 2"];
        for ty in [ColumnType::Float4, ColumnType::Float8, ColumnType::Numeric] {
            check(ty, &good, &bad);
        }
        check(ColumnType::Float4, &["3.4e38"], &["1e39"]);
        check(ColumnType::Float8, &["1e39"], &["1e400"]);
        check(ColumnType::Numeric, &["1e400"], &[]);
    }

    #[test]
    fn other_types_take_anything() {
        check(ColumnType::Other, &["", "abc", "1"], &[]);
    }

    #[test]
    fn booleans_as_postgres_spells_them() {
        for text in ["t", "TRUE", "tr", "y", "yes", "on", "1", " true "] {
            assert_eq!(parse_bool(text), Some(true), "{text:?}");
        }
        for text in ["f", "False", "n", "no", "of", "off", "0"] {
            assert_eq!(parse_bool(text), Some(false), "{text:?}");
        }
        for text in ["", "o", "2", "10", "truee", "maybe", "t f"] {
            assert_eq!(parse_bool(text), None, "{text:?}");
        }
    }
}
