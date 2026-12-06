//! ORDER BY: wrapping a query in one, reversing one.

/// An `ORDER BY` list with every item's direction flipped (`a, b DESC NULLS
/// LAST` → `a DESC, b ASC NULLS FIRST`), so the end of the ordering can be read
/// from its start. Flipping only the direction also flips where NULLs go by
/// default, which is what reversing needs. `None` when it can't be done
/// safely: empty text or item, a `USING` operator, a comment, a `$$` string.
pub fn reverse_order(order: &str) -> Option<String> {
    if order.contains("--") || order.contains("/*") || order.contains("$$") {
        return None;
    }
    // Split on top-level commas (not inside parens or quotes).
    let mut items = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None, 0);
    for (i, ch) in order.char_indices() {
        match (quote, ch) {
            (Some(q), _) if ch == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(ch),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                items.push(&order[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if quote.is_some() || depth != 0 {
        return None;
    }
    items.push(&order[start..]);
    items
        .into_iter()
        .map(reverse_item)
        .collect::<Option<Vec<_>>>()
        .map(|v| v.join(", "))
}

/// One `ORDER BY` item, reversed (see `reverse_order`).
fn reverse_item(item: &str) -> Option<String> {
    let item = item.trim();
    // Each word with the byte offset it starts at, to cut the expression off
    // before its trailing keywords without touching its own spacing.
    let words: Vec<(usize, &str)> = item
        .split_whitespace()
        .map(|w| (w.as_ptr() as usize - item.as_ptr() as usize, w))
        .collect();
    let is = |w: &str, kw: &str| w.eq_ignore_ascii_case(kw);
    if words.iter().any(|(_, w)| is(w, "using")) {
        return None;
    }
    let mut end = words.len();
    let mut nulls = "";
    if end >= 3 && is(words[end - 2].1, "nulls") {
        nulls = match words[end - 1].1 {
            w if is(w, "first") => " NULLS LAST",
            w if is(w, "last") => " NULLS FIRST",
            _ => return None,
        };
        end -= 2;
    }
    let mut dir = " DESC";
    if end >= 2 && (is(words[end - 1].1, "asc") || is(words[end - 1].1, "desc")) {
        if is(words[end - 1].1, "desc") {
            dir = " ASC";
        }
        end -= 1;
    }
    let cut = words.get(end).map_or(item.len(), |&(at, _)| at);
    let expr = item[..cut].trim_end();
    (!expr.is_empty()).then(|| format!("{expr}{dir}{nulls}"))
}

/// `query` ordered by its result column `column` (`descending` or not): the
/// query wrapped as a subselect.
///
/// A trailing `LIMIT n` is hoisted OUTSIDE the wrapper: table-browse queries
/// end in `LIMIT 500`, and ordering inside the limit would sort only the
/// already-fetched page instead of the whole table (ORDER BY must run before
/// LIMIT to pick the top-n of all rows).
pub fn ordered_by(query: &str, column: &str, descending: bool) -> String {
    let q = query.trim().trim_end_matches(';').trim_end();
    let ident = column.replace('"', "\"\"");
    let dir = if descending { "DESC" } else { "ASC" };
    let (inner, limit) = split_trailing_limit(q);
    let tail = limit.map(|n| format!(" LIMIT {n}")).unwrap_or_default();
    format!("SELECT * FROM ({inner}) AS _skimrow ORDER BY \"{ident}\" {dir}{tail}")
}

/// Split a trailing `LIMIT <digits>` off a query, if present. Conservative: the
/// keyword must be preceded by whitespace and followed only by digits, so a
/// `limit` inside an identifier or string literal never matches.
fn split_trailing_limit(q: &str) -> (&str, Option<&str>) {
    let lower = q.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("limit") {
        let count = q[pos + 5..].trim();
        let preceded_by_space = q[..pos].ends_with(|ch: char| ch.is_whitespace());
        if preceded_by_space && !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) {
            return (q[..pos].trim_end(), Some(count));
        }
    }
    (q, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverses_order_by_lists() {
        assert_eq!(reverse_order("\"id\"").as_deref(), Some("\"id\" DESC"));
        assert_eq!(
            reverse_order("name, id desc").as_deref(),
            Some("name DESC, id ASC")
        );
        assert_eq!(
            reverse_order("a ASC NULLS FIRST, b nulls last").as_deref(),
            Some("a DESC NULLS LAST, b DESC NULLS FIRST")
        );
        // Commas / keywords inside calls, quotes and collations stay put.
        assert_eq!(
            reverse_order("coalesce(a, b)  DESC, \"x desc\", lower(n) COLLATE \"C\"").as_deref(),
            Some("coalesce(a, b) ASC, \"x desc\" DESC, lower(n) COLLATE \"C\" DESC")
        );
        assert_eq!(
            reverse_order("'a,b' || c").as_deref(),
            Some("'a,b' || c DESC")
        );
        for unsafe_or_bad in [
            "",
            "a,",
            "a using <",
            "a -- note",
            "f(a",
            "a nulls sometimes",
        ] {
            assert_eq!(reverse_order(unsafe_or_bad), None, "{unsafe_or_bad}");
        }
    }

    #[test]
    fn order_by_wraps_query() {
        assert_eq!(
            ordered_by("SELECT * FROM t", "qty", true),
            r#"SELECT * FROM (SELECT * FROM t) AS _skimrow ORDER BY "qty" DESC"#
        );
        // A trailing `;` goes; the column name is quoted.
        assert_eq!(
            ordered_by("SELECT 1;", "a\"b", false),
            r#"SELECT * FROM (SELECT 1) AS _skimrow ORDER BY "a""b" ASC"#
        );
    }

    #[test]
    fn order_by_hoists_trailing_limit() {
        // The LIMIT moves outside the ORDER BY so the whole table is sorted,
        // not just the previously fetched page.
        assert_eq!(
            ordered_by("SELECT * FROM \"public\".\"t\" LIMIT 500", "qty", false),
            r#"SELECT * FROM (SELECT * FROM "public"."t") AS _skimrow ORDER BY "qty" ASC LIMIT 500"#
        );
        // WHERE filter stays inside; LIMIT still hoisted.
        assert_eq!(
            ordered_by("SELECT * FROM t WHERE id > 5 LIMIT 500", "id", true),
            r#"SELECT * FROM (SELECT * FROM t WHERE id > 5) AS _skimrow ORDER BY "id" DESC LIMIT 500"#
        );
        // A non-numeric or embedded "limit" is left alone.
        assert_eq!(
            ordered_by("SELECT 'limit 5'", "a", false),
            r#"SELECT * FROM (SELECT 'limit 5') AS _skimrow ORDER BY "a" ASC"#
        );
        assert_eq!(
            ordered_by("SELECT * FROM t LIMIT all", "a", false),
            r#"SELECT * FROM (SELECT * FROM t LIMIT all) AS _skimrow ORDER BY "a" ASC"#
        );
    }
}
