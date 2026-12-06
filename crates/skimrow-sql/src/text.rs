//! Words and display: the word at the cursor, the list item it's in, whether
//! SQL mentions a keyword, SQL on one line.

/// Byte offset of the start of the identifier (`[A-Za-z0-9_]`) ending at
/// `offset`. Returns `offset` when the char before the cursor isn't an
/// identifier char (empty word).
pub fn word_start(text: &str, offset: usize) -> usize {
    let b = text.as_bytes();
    let mut i = offset.min(b.len());
    while i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
        i -= 1;
    }
    i
}

/// Byte offset where the comma-separated item under `offset` starts: just past
/// the last top-level comma before it (none inside quotes or parentheses), else
/// 0. sqls loses track of the columns after `col DESC,`, so a clause box only
/// ever shows it the item being typed.
pub fn list_item_start(text: &str, offset: usize) -> usize {
    let mut start = 0;
    let mut depth = 0i32;
    let mut quote = None;
    for (i, &b) in text.as_bytes()[..offset.min(text.len())].iter().enumerate() {
        match (quote, b) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'(') => depth += 1,
            (None, b')') => depth -= 1,
            (None, b',') if depth <= 0 => start = i + 1,
            _ => {}
        }
    }
    start
}

/// Whether `sql` has one of `words` as a whole word (any case). A cheap,
/// conservative pre-check — a hit in a string or a comment only costs a
/// round trip.
pub fn mentions(sql: &str, words: &[&str]) -> bool {
    sql.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| words.iter().any(|k| w.eq_ignore_ascii_case(k)))
}

/// SQL that might open a transaction block.
pub fn may_begin(sql: &str) -> bool {
    mentions(sql, &["begin", "start"])
}

/// SQL that might leave state on its connection beyond a transaction.
pub fn may_change_session(sql: &str) -> bool {
    mentions(
        sql,
        &[
            "set",
            "set_config",
            "temp",
            "temporary",
            "prepare",
            "listen",
            "declare",
            "pg_advisory_lock",
            "pg_advisory_lock_shared",
        ],
    )
}

/// Collapse a (possibly multi-line) SQL string to a single trimmed line.
pub fn oneline(sql: &str) -> String {
    let s: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.len() > 120 {
        format!("{}…", &s[..120])
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_start_finds_identifier_start() {
        assert_eq!(word_start("SELECT * FROM skimrow_sel", 21), 14); // "skimrow_sel"
        assert_eq!(word_start("abc", 3), 0);
        assert_eq!(word_start("a.b", 3), 2); // '.' breaks the word
        assert_eq!(word_start("SELECT ", 7), 7); // trailing space -> empty word
        assert_eq!(word_start("", 0), 0);
        assert_eq!(word_start("id123", 5), 0);
    }

    #[test]
    fn oneline_collapses_and_truncates() {
        assert_eq!(oneline("SELECT\n  1"), "SELECT 1");
        assert_eq!(oneline(&"x ".repeat(200)).chars().last(), Some('…'));
    }
}
