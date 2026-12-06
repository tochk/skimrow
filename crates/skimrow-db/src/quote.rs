//! Quoting identifiers and values into SQL text: the inline-edit statements
//! (`edit.rs`) and the SQL exports (`export.rs`) build theirs the same way
//! (`skimrow_sql`'s quoting, for a cell value).

use crate::CellValue;
pub(crate) use skimrow_sql::quote_ident;

/// A value as a SQL literal (`skimrow_sql::quote_str`), NULL as `NULL`.
pub(crate) fn quote_literal(value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".to_string(),
        CellValue::Text(s) => skimrow_sql::quote_str(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_text() {
        assert_eq!(quote_literal(&CellValue::Null), "NULL");
        assert_eq!(quote_literal(&CellValue::Text("it's".into())), "'it''s'");
        assert_eq!(quote_literal(&CellValue::Text(r"a\".into())), r"E'a\\'");
    }
}
