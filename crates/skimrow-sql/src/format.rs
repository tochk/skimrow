//! Formatting SQL, and finding a spot of the old text in the formatted one.

use crate::statement_spans;

/// Pretty-print SQL: 2-space indent, uppercased keywords. Statements are
/// formatted one at a time and keep the blank lines that were between them —
/// at least one — and a `--` comment on the line a statement ends on stays
/// there. Best-effort — `sqlformat` returns SQL it cannot parse unchanged.
pub fn format_sql(sql: &str) -> String {
    let opts = sqlformat::FormatOptions {
        uppercase: Some(true),
        // Array syntax (`a[1]`, `ARRAY[…]`) and Postgres operators.
        dialect: sqlformat::Dialect::PostgreSql,
        ..Default::default()
    };
    let format = |stmt: &str| {
        sqlformat::format(stmt, &sqlformat::QueryParams::None, &opts)
            .trim()
            .to_string()
    };
    let mut out = String::new();
    for (start, end) in statement_spans(sql) {
        // The span stops before its `;`; format the statement with it.
        let end = if sql[end..].starts_with(';') {
            end + 1
        } else {
            end
        };
        let mut part = &sql[start..end];
        if !out.is_empty() {
            let rest = part.trim_start_matches([' ', '\t']);
            if rest.starts_with("--") {
                let eol = rest.find('\n').unwrap_or(rest.len());
                out.push(' ');
                out.push_str(rest[..eol].trim_end());
                part = &rest[eol..];
            }
        }
        let body = part.trim();
        if body.is_empty() || body == ";" {
            continue;
        }
        if !out.is_empty() {
            // The first line break ends the previous statement's line; any
            // more are blank lines.
            let lead = &part[..part.len() - part.trim_start().len()];
            let blank = lead.matches('\n').count().saturating_sub(1).max(1);
            out.push_str(&"\n".repeat(blank + 1));
        }
        out.push_str(&format(body));
    }
    if sql.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Where byte offset `at` of `old` lands in `new`, a reformatting of it (the
/// same tokens, other whitespace and keyword case — `format_sql`): right after
/// the same character it followed, or — when it stood before a token or in
/// whitespace — right before that token. The two texts are lined up by their
/// non-whitespace characters, skipping a few that one side dropped (an empty
/// statement's `;`) so the rest still lines up.
pub fn map_offset(old: &str, new: &str, at: usize) -> usize {
    let solid = |s: &str| -> Vec<(usize, char)> {
        s.char_indices()
            .filter(|(_, ch)| !ch.is_whitespace())
            .collect()
    };
    let (o, n) = (solid(old), solid(new));
    let same = |a: char, b: char| a.eq_ignore_ascii_case(&b);
    // `to[i]`: the character of `new` that `old`'s i-th one became.
    let mut to = vec![None; o.len()];
    let (mut i, mut j) = (0, 0);
    while i < o.len() && j < n.len() {
        if same(o[i].1, n[j].1) {
            to[i] = Some(j);
            i += 1;
            j += 1;
        } else if let Some(k) = (1..=4).find(|&k| o.get(i + k).is_some_and(|c| same(c.1, n[j].1))) {
            i += k;
        } else if let Some(k) = (1..=4).find(|&k| n.get(j + k).is_some_and(|c| same(o[i].1, c.1))) {
            j += k;
        } else {
            to[i] = Some(j);
            i += 1;
            j += 1;
        }
    }
    let at = at.min(old.len());
    // How many of `old`'s characters come before `at`.
    let before = o.partition_point(|&(b, _)| b < at);
    let after_token = old[..at]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace());
    if after_token {
        // Right after the last character before it that has a counterpart.
        (0..before)
            .rev()
            .find_map(|k| to[k])
            .map_or(0, |j| n[j].0 + n[j].1.len_utf8())
    } else {
        // Right before the next one that has.
        (before..o.len())
            .find_map(|k| to[k])
            .map_or(new.len(), |j| n[j].0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Format keeps the cursor by the same token, wherever the formatter moved it.
    #[test]
    fn format_keeps_the_cursor_on_its_token() {
        let old = "select a, b from t where x = 1;\n\nupdate t set a = 2 where id = 3;\n";
        let new = format_sql(old);
        let at = |s: &str, pat: &str| s.find(pat).unwrap();
        // Inside a word: the same spot in it.
        let o = at(old, "where x") + 3;
        let n = map_offset(old, &new, o);
        assert_eq!(n, at(&new, "WHERE") + 3, "{new}");
        // Before a token (in the whitespace before it): before that token.
        let o = at(old, "update") - 1;
        assert!(new[map_offset(old, &new, o)..].starts_with("UPDATE"));
        // After a token: right after it.
        let o = at(old, "id = 3") + 2;
        assert!(new[..map_offset(old, &new, o)].ends_with("id"));
        // The ends stay the ends.
        assert_eq!(map_offset(old, &new, 0), 0);
        assert_eq!(map_offset(old, &new, old.len()), new.len());
    }

    /// A character one side dropped (an empty statement's `;`) doesn't throw
    /// off where everything after it lands.
    #[test]
    fn map_offset_survives_dropped_characters() {
        let old = "select 1;;\nselect 22";
        let new = "SELECT\n  1;\n\nSELECT\n  22";
        let o = old.rfind("22").unwrap() + 1;
        let n = map_offset(old, new, o);
        assert_eq!(&new[n - 1..=n], "22");
    }

    #[test]
    fn format_keeps_the_blank_lines_between_statements() {
        assert_eq!(format_sql("select 1"), "SELECT\n  1");
        // Same line or the next one: still a blank line between them.
        assert_eq!(
            format_sql("select 1; select 2;"),
            "SELECT\n  1;\n\nSELECT\n  2;"
        );
        assert_eq!(
            format_sql("select 1;\nselect 2;"),
            "SELECT\n  1;\n\nSELECT\n  2;"
        );
        // More blank lines than that stay as they were.
        assert_eq!(
            format_sql("select 1;\n\n\n\nselect 2;\n"),
            "SELECT\n  1;\n\n\n\nSELECT\n  2;\n"
        );
        // A comment ending a statement's line stays on it; one above the
        // next statement stays above it.
        assert_eq!(
            format_sql("select 1; -- one\n\n-- two\nselect 2"),
            "SELECT\n  1; -- one\n\n-- two\nSELECT\n  2"
        );
        // A `;` inside a string or a function body doesn't split.
        let f = format_sql(
            "select ';'; create function f() returns int as $$ select 1; $$ language sql;",
        );
        assert!(f.starts_with("SELECT\n  ';';\n\nCREATE FUNCTION"), "{f}");
        assert_eq!(f.matches("\n\n").count(), 1, "{f}");
        assert_eq!(format_sql("  \n "), "");
    }
}
