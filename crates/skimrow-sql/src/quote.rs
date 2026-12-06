//! Quoting names and values into SQL text.

/// A SQL identifier: wrapped in double quotes, an inner one doubled.
pub fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

/// A string as a SQL literal, the way Postgres' own `quote_literal()` writes
/// it: single quotes doubled, and a string with a backslash as an `E'…'`
/// string with the backslashes doubled. A plain `'…'` would mean something
/// else with `standard_conforming_strings` off (a connection's setup may turn
/// it off): `\` escapes there, so a value ending in one would swallow its
/// closing quote and the statements after it.
pub fn quote_str(s: &str) -> String {
    if s.contains('\\') {
        format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', "''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals() {
        assert_eq!(quote_str(""), "''");
        assert_eq!(quote_str("o'brien"), "'o''brien'");
    }

    #[test]
    fn a_backslash_makes_an_escape_string() {
        assert_eq!(quote_str(r"a\"), r"E'a\\'");
        assert_eq!(quote_str(r"C:\it's"), r"E'C:\\it''s'");
    }

    #[test]
    fn identifiers() {
        assert_eq!(quote_ident("id"), r#""id""#);
        assert_eq!(quote_ident(r#"we"ird"#), r#""we""ird""#);
    }
}
