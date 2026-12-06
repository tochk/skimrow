//! Statements: where one ends (`;` outside strings, comments and
//! dollar-quoted bodies), which one the cursor is in, what a selection runs.

/// The statements of `sql` as byte spans, split on top-level `;` (each span
/// stops before its `;`; the last runs to the end). Honors single/double
/// quotes, line (`--`) and block (`/* */`) comments, and dollar-quoted bodies
/// (`$$ … $$`, `$tag$ … $tag$`).
pub fn statement_spans(sql: &str) -> Vec<(usize, usize)> {
    let b = sql.as_bytes();
    let n = b.len();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < n {
        match b[i] {
            b'\'' | b'"' => {
                let q = b[i];
                i += 1;
                while i < n {
                    if b[i] == q {
                        // doubled quote = escaped, stays inside the string
                        if i + 1 < n && b[i + 1] == q {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'-' if i + 1 < n && b[i + 1] == b'-' => {
                i += 2;
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && b[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b'$' => match dollar_tag(&b[i..]) {
                Some(taglen) => {
                    let tag = &b[i..i + taglen];
                    i += taglen;
                    while i < n {
                        if b[i] == b'$' && b[i..].starts_with(tag) {
                            i += taglen;
                            break;
                        }
                        i += 1;
                    }
                }
                None => i += 1,
            },
            b';' => {
                ranges.push((start, i));
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    ranges.push((start, n));
    ranges
}

/// Byte range of the single SQL statement containing byte offset `cursor`,
/// trimmed (split as `statement_spans` does). Falls back to the whole
/// (trimmed) input when the picked statement is empty. A range rather than the text, so an error the server
/// reports in it can be put back on the editor text.
pub fn statement_range(sql: &str, cursor: usize) -> std::ops::Range<usize> {
    let n = sql.len();
    let ranges = statement_spans(sql);
    let cur = cursor.min(n);
    let (s, e) = ranges
        .iter()
        .find(|(s, e)| cur >= *s && cur <= *e)
        .copied()
        .unwrap_or((0, n));
    let trimmed = |s: usize, e: usize| {
        let part = &sql[s..e];
        let start = s + (part.len() - part.trim_start().len());
        start..start + part.trim().len()
    };
    let stmt = trimmed(s, e);
    if stmt.is_empty() {
        trimmed(0, n)
    } else {
        stmt
    }
}

/// What Run (and Explain) take from an editor: the selection when one holds
/// any SQL (trimmed, a final `;` too, as `statement_range` leaves it out — it
/// may span several statements, which run as one submission), else the
/// statement under the cursor.
pub fn run_range(
    sql: &str,
    selected: std::ops::Range<usize>,
    cursor: usize,
) -> std::ops::Range<usize> {
    if let Some(part) = sql.get(selected.clone()) {
        let start = selected.start + (part.len() - part.trim_start().len());
        let len = part
            .trim()
            .trim_end_matches(|c: char| c == ';' || c.is_whitespace())
            .len();
        if len > 0 {
            return start..start + len;
        }
    }
    statement_range(sql, cursor)
}

/// `stmt` from its first token on: leading whitespace and comments dropped
/// (empty for a blank / comment-only statement, which the server skips).
pub fn skip_comments(stmt: &str) -> &str {
    let mut rest = stmt;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.find('\n').map_or("", |i| &r[i..]);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |i| &r[i + 2..]);
        } else {
            return rest;
        }
    }
}

/// The statements of a submission as the server runs them, in order:
/// `statement_spans` minus the blank / comment-only ones (it skips those, so
/// they get no result of their own).
pub fn statements(sql: &str) -> Vec<&str> {
    statement_spans(sql)
        .into_iter()
        .map(|(s, e)| &sql[s..e])
        .filter(|stmt| !skip_comments(stmt).is_empty())
        .collect()
}

/// If `b` begins a dollar-quote opening tag (`$`, optional `[A-Za-z0-9_]*`, `$`),
/// return the tag's byte length; else `None`.
fn dollar_tag(b: &[u8]) -> Option<usize> {
    if b.first() != Some(&b'$') {
        return None;
    }
    let mut j = 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    (j < b.len() && b[j] == b'$').then_some(j + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement_at(sql: &str, cursor: usize) -> &str {
        &sql[statement_range(sql, cursor)]
    }

    #[test]
    fn statement_range_points_into_the_text() {
        let sql = "select 1;\n  select 2 ;\n";
        let r = statement_range(sql, 13);
        assert_eq!(&sql[r.clone()], "select 2");
        assert_eq!(r.start, 12);
        assert_eq!(statement_range("  x  ", 0), 2..3);
    }

    /// A selection runs as it is (trimmed, several statements and all); an
    /// empty or blank one falls back to the statement under the cursor.
    #[test]
    fn run_range_prefers_the_selection() {
        let sql = "select 1;\nupdate t set a = 1;\nselect 2;";
        let whole = 0..sql.len();
        assert_eq!(
            &sql[run_range(sql, whole.clone(), 3)],
            "select 1;\nupdate t set a = 1;\nselect 2"
        );
        let r = run_range(sql, 7..9, 0);
        assert_eq!(&sql[r], "1");
        // Whitespace around the selection is dropped, not run.
        let r = run_range(sql, 9..29, 0);
        assert_eq!(r.start, 10);
        assert_eq!(&sql[r], "update t set a = 1");
        // Nothing (or only whitespace) selected: the cursor's statement.
        assert_eq!(&sql[run_range(sql, 12..12, 12)], "update t set a = 1");
        assert_eq!(&sql[run_range(sql, 9..10, 25)], "update t set a = 1");
        assert_eq!(&sql[run_range(sql, 8..9, 25)], "update t set a = 1");
    }

    #[test]
    fn statements_skip_blank_and_comment_only_ones() {
        let sql = "-- head\nselect 1; ;\n/* c */ ;update t set a = ';';\n-- tail";
        assert_eq!(
            statements(sql),
            vec!["-- head\nselect 1", "update t set a = ';'"]
        );
    }

    #[test]
    fn single_statement_returned_whole() {
        assert_eq!(statement_at("select 1", 3), "select 1");
        assert_eq!(statement_at("select 1", 0), "select 1");
    }

    #[test]
    fn picks_statement_by_cursor() {
        let sql = "select 1; select 2; select 3";
        assert_eq!(statement_at(sql, 2), "select 1"); // in first
        assert_eq!(statement_at(sql, 12), "select 2"); // in second
        assert_eq!(statement_at(sql, 28), "select 3"); // in third
    }

    #[test]
    fn semicolon_in_string_is_not_a_split() {
        let sql = "select ';' as a; select 2";
        assert_eq!(statement_at(sql, 3), "select ';' as a");
        assert_eq!(statement_at(sql, 20), "select 2");
    }

    #[test]
    fn semicolon_in_comment_is_not_a_split() {
        let sql = "select 1 -- ; not a split\n; select 2";
        assert_eq!(statement_at(sql, 3), "select 1 -- ; not a split");
        assert_eq!(statement_at(sql, 30), "select 2");
    }

    #[test]
    fn block_comment_semicolon_ignored() {
        let sql = "select 1 /* ; */ + 2; select 9";
        assert_eq!(statement_at(sql, 3), "select 1 /* ; */ + 2");
    }

    #[test]
    fn dollar_quoted_body_not_split() {
        let sql = "create function f() returns int as $$ begin; return 1; end; $$ language plpgsql; select 2";
        assert!(statement_at(sql, 10).starts_with("create function"));
        assert!(statement_at(sql, 10).contains("$$ language plpgsql"));
        assert_eq!(statement_at(sql, sql.len() - 1), "select 2");
    }
}
