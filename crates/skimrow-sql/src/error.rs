//! Where a server error points.

/// The byte span of `sql` to underline for a server error at 1-based
/// character `pos` (Postgres' error position): the token that starts there —
/// a word, a quoted name / string, or one symbol. An error at the very end
/// ("syntax error at end of input") marks the last token instead. Empty when
/// `sql` is blank.
pub fn error_span(sql: &str, pos: u32) -> std::ops::Range<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = sql
        .char_indices()
        .nth(pos.saturating_sub(1) as usize)
        .map_or(sql.len(), |(i, _)| i);
    if sql[at..].trim().is_empty() {
        let head = sql[..at].trim_end();
        let Some(last) = head.chars().next_back() else {
            return 0..0;
        };
        at = if word(last) {
            head.rfind(|c: char| !word(c)).map_or(0, |i| i + 1)
        } else {
            head.len() - last.len_utf8()
        };
    }
    let rest = &sql[at..];
    let first = rest.chars().next().unwrap_or(' ');
    let len = match first {
        c if word(c) => rest.find(|c: char| !word(c)).unwrap_or(rest.len()),
        '"' | '\'' => rest[1..].find(first).map_or(rest.len(), |i| i + 2),
        c => c.len_utf8(),
    };
    at..at + len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_the_token_postgres_points_at() {
        let sql = "SELECT nme FROM t";
        assert_eq!(&sql[error_span(sql, 8)], "nme");
        let sql = "SELECT * FROM \"Bad Name\"";
        assert_eq!(&sql[error_span(sql, 15)], "\"Bad Name\"");
        let sql = "SELECT 1 +* 2";
        assert_eq!(&sql[error_span(sql, 11)], "*");
        // "syntax error at end of input": the last token.
        let sql = "SELECT * FROM";
        assert_eq!(&sql[error_span(sql, 14)], "FROM");
        let sql = "SELECT (1 ";
        assert_eq!(&sql[error_span(sql, 11)], "1");
        assert_eq!(error_span("", 1), 0..0);
        // Positions count characters, not bytes.
        let sql = "SELECT 'ä' + nope";
        assert_eq!(&sql[error_span(sql, 14)], "nope");
    }
}
