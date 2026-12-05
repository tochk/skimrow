//! Quoting identifiers and values into SQL text: the inline-edit statements
//! (`edit.rs`) and the SQL exports (`export.rs`) build theirs the same way.

use crate::CellValue;

/// A SQL identifier: wrapped in double quotes, an inner one doubled.
pub(crate) fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// A value as a SQL literal, the way Postgres' own `quote_literal()` writes
/// it: single quotes doubled, and a value with a backslash as an `E'…'`
/// string with the backslashes doubled. A plain `'…'` would mean something
/// else with `standard_conforming_strings` off (a connection's setup may turn
/// it off): `\` escapes there, so a value ending in one would swallow its
/// closing quote and the statements after it.
pub(crate) fn quote_literal(value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Text(s) if s.contains('\\') => {
            format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
        }
        CellValue::Text(s) => format!("'{}'", s.replace('\'', "''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> CellValue {
        CellValue::Text(s.into())
    }

    #[test]
    fn literals() {
        assert_eq!(quote_literal(&CellValue::Null), "NULL");
        assert_eq!(quote_literal(&text("")), "''");
        assert_eq!(quote_literal(&text("o'brien")), "'o''brien'");
    }

    #[test]
    fn a_backslash_makes_an_escape_string() {
        assert_eq!(quote_literal(&text(r"a\")), r"E'a\\'");
        assert_eq!(quote_literal(&text(r"C:\it's")), r"E'C:\\it''s'");
    }

    #[test]
    fn identifiers() {
        assert_eq!(quote_ident("id"), r#""id""#);
        assert_eq!(quote_ident(r#"we"ird"#), r#""we""ird""#);
    }
}
