//! Inline data editing: generate and apply `UPDATE`/`INSERT`/`DELETE`.
//!
//! A result is only editable when it maps to a single table whose primary key
//! is known ([`EditTarget`]). Values are emitted as escaped SQL string literals;
//! Postgres types them as `unknown` and coerces to each column's type, matching
//! the text-everywhere model the rest of the data layer uses (no per-type binary
//! parameter handling). Changes are applied atomically: in a transaction of
//! their own, or as a savepoint inside the one the session already has open.
//!
//! Staged edits address a loaded row by its primary key AS LOADED, whatever
//! its cells were edited to. The statements merge each row's UPDATEs into one
//! (at the place of its first, so a changed key can't strand the others) and
//! leave out the UPDATEs of a row that is deleted too.

use crate::quote::{quote_ident, quote_literal};
use crate::{CellValue, ColumnType, DbError};
use std::collections::{HashMap, HashSet};

/// A single-table, known-PK target that result rows can be edited against.
#[derive(Debug, Clone, Default)]
pub struct EditTarget {
    pub schema: String,
    pub table: String,
    /// Primary-key column names (non-empty for an editable target).
    pub pk_columns: Vec<String>,
    /// Columns the server fills in when an `INSERT` leaves them out: a
    /// `DEFAULT`, an identity, a domain's default, or a generated column.
    pub defaulted: Vec<String>,
    /// Computed columns (`GENERATED ALWAYS AS (…)`): never written, and left
    /// out of an exported `COPY` / `INSERT` too.
    pub generated: Vec<String>,
    /// `GENERATED ALWAYS AS IDENTITY` columns: an `INSERT` / `UPDATE` may not
    /// set them (short of `OVERRIDING SYSTEM VALUE`).
    pub identity_always: Vec<String>,
}

/// What a query's result is made of: each column's type and, when its rows
/// can be edited, where they come from.
#[derive(Debug, Clone)]
pub struct DescribedResult {
    /// `types[i]` = the type of result column `i`.
    pub types: Vec<ColumnType>,
    /// `None` = read-only.
    pub source: Option<EditSource>,
}

/// Editability of a query's result: the single source table + PK, plus the
/// real table-column name behind each result column (`None` for computed
/// columns that can't be edited). Lets arbitrary `SELECT`s be edited when they
/// map to one table.
#[derive(Debug, Clone)]
pub struct EditSource {
    pub target: EditTarget,
    /// `columns[i]` = real table column name for result column `i`.
    pub columns: Vec<Option<String>>,
}

impl EditTarget {
    fn qualified(&self) -> String {
        format!("{}.{}", quote_ident(&self.schema), quote_ident(&self.table))
    }

    /// Whether the server fills `col` in when an `INSERT` leaves it out.
    pub fn has_default(&self, col: &str) -> bool {
        self.defaulted.iter().any(|c| c == col)
    }

    /// Whether an edit may set `col`: not computed, not an always-identity.
    pub fn writable(&self, col: &str) -> bool {
        !self.generated.iter().any(|c| c == col) && !self.identity_always.iter().any(|c| c == col)
    }
}

/// One staged row change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowEdit {
    /// Set `set` columns on the row identified by `pk`.
    Update {
        pk: Vec<(String, CellValue)>,
        set: Vec<(String, CellValue)>,
    },
    /// Insert a new row with the given column values (none = every column
    /// gets its default).
    Insert { values: Vec<(String, CellValue)> },
    /// Delete the row identified by `pk`.
    Delete { pk: Vec<(String, CellValue)> },
}

impl RowEdit {
    /// Render this change as a single SQL statement (no trailing semicolon).
    pub fn to_sql(&self, target: &EditTarget) -> Result<String, DbError> {
        let tbl = target.qualified();
        match self {
            RowEdit::Update { pk, set } => {
                if set.is_empty() {
                    return Err(DbError::Query("update has no columns to set".into()));
                }
                if pk.is_empty() {
                    return Err(DbError::Query("update has no primary key".into()));
                }
                let assignments = set
                    .iter()
                    .map(|(c, v)| format!("{} = {}", quote_ident(c), quote_literal(v)))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "UPDATE {tbl} SET {assignments} WHERE {}",
                    pk_where(pk)
                ))
            }
            RowEdit::Insert { values } => {
                if values.is_empty() {
                    return Ok(format!("INSERT INTO {tbl} DEFAULT VALUES"));
                }
                let cols = values
                    .iter()
                    .map(|(c, _)| quote_ident(c))
                    .collect::<Vec<_>>()
                    .join(", ");
                let vals = values
                    .iter()
                    .map(|(_, v)| quote_literal(v))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!("INSERT INTO {tbl} ({cols}) VALUES ({vals})"))
            }
            RowEdit::Delete { pk } => {
                if pk.is_empty() {
                    return Err(DbError::Query("delete has no primary key".into()));
                }
                Ok(format!("DELETE FROM {tbl} WHERE {}", pk_where(pk)))
            }
        }
    }
}

/// The statements a set of edits runs, in order (no semicolons, and none of
/// the wrapping [`build_batch`] adds): each row's UPDATEs merged into one,
/// and a row that is also deleted only deleted (see the module docs).
pub fn edit_statements(target: &EditTarget, edits: &[RowEdit]) -> Result<Vec<String>, DbError> {
    merged(edits)
        .iter()
        .map(|edit| edit.to_sql(target))
        .collect()
}

/// `edits` as they run: an UPDATE gathers the later UPDATEs of its row (by
/// key), a later value for a column replacing an earlier one; the UPDATEs of
/// a row that also has a DELETE are dropped.
fn merged(edits: &[RowEdit]) -> Vec<RowEdit> {
    type Key<'a> = &'a [(String, CellValue)];
    let deleted: HashSet<Key> = edits
        .iter()
        .filter_map(|e| match e {
            RowEdit::Delete { pk } => Some(pk.as_slice()),
            _ => None,
        })
        .collect();
    let mut out: Vec<RowEdit> = Vec::with_capacity(edits.len());
    let mut update_at: HashMap<Key, usize> = HashMap::new();
    for edit in edits {
        let RowEdit::Update { pk, set } = edit else {
            out.push(edit.clone());
            continue;
        };
        if deleted.contains(pk.as_slice()) {
            continue;
        }
        let Some(&at) = update_at.get(pk.as_slice()) else {
            update_at.insert(pk, out.len());
            out.push(edit.clone());
            continue;
        };
        if let RowEdit::Update { set: into, .. } = &mut out[at] {
            for (col, value) in set {
                match into.iter_mut().find(|(c, _)| c == col) {
                    Some(slot) => slot.1 = value.clone(),
                    None => into.push((col.clone(), value.clone())),
                }
            }
        }
    }
    out
}

/// Build the batch an Apply of `edits` sends, `None` if there is nothing to
/// apply: `BEGIN; … ; COMMIT;` — or, `in_transaction` (the session already
/// has one open), a savepoint inside that transaction, which stays the
/// user's to COMMIT or ROLLBACK.
pub fn build_batch(
    target: &EditTarget,
    edits: &[RowEdit],
    in_transaction: bool,
) -> Result<Option<String>, DbError> {
    if edits.is_empty() {
        return Ok(None);
    }
    Ok(Some(batch_sql(
        &edit_statements(target, edits)?,
        in_transaction,
    )))
}

/// The savepoint an Apply inside the user's transaction runs in.
const SAVEPOINT: &str = "skimrow_apply";

/// `statements` wrapped as [`build_batch`] does.
pub(crate) fn batch_sql(statements: &[String], in_transaction: bool) -> String {
    let (open, close) = if in_transaction {
        (
            format!("SAVEPOINT {SAVEPOINT}"),
            format!("RELEASE SAVEPOINT {SAVEPOINT}"),
        )
    } else {
        ("BEGIN".to_string(), "COMMIT".to_string())
    };
    let mut sql = format!("{open};\n");
    for stmt in statements {
        sql.push_str(stmt);
        sql.push_str(";\n");
    }
    sql.push_str(&close);
    sql.push_str(";\n");
    sql
}

/// What undoes a failed [`batch_sql`]: the whole transaction, or only the
/// savepoint (the user's transaction goes on, no longer aborted).
pub(crate) fn undo_sql(in_transaction: bool) -> String {
    if in_transaction {
        format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}")
    } else {
        "ROLLBACK".to_string()
    }
}

/// What an Apply did ([`crate::DbHandle::apply_edits`]).
#[derive(Debug)]
pub struct ApplyOutcome {
    /// The session had a transaction open, so the changes ran as a savepoint
    /// inside it: they're in the database only once that one is committed.
    pub in_transaction: bool,
    pub result: Result<(), DbError>,
}

/// PK match clause, e.g. `"id" = '5' AND "k" = 'x'`.
fn pk_where(pk: &[(String, CellValue)]) -> String {
    pk.iter()
        .map(|(c, v)| match v {
            CellValue::Null => format!("{} IS NULL", quote_ident(c)),
            _ => format!("{} = {}", quote_ident(c), quote_literal(v)),
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> EditTarget {
        EditTarget {
            schema: "public".into(),
            table: "widget".into(),
            pk_columns: vec!["id".into()],
            ..Default::default()
        }
    }

    fn text(s: &str) -> CellValue {
        CellValue::Text(s.into())
    }

    #[test]
    fn update_sql() {
        let e = RowEdit::Update {
            pk: vec![("id".into(), text("5"))],
            set: vec![
                ("name".into(), text("o'brien")),
                ("note".into(), CellValue::Null),
            ],
        };
        assert_eq!(
            e.to_sql(&target()).unwrap(),
            r#"UPDATE "public"."widget" SET "name" = 'o''brien', "note" = NULL WHERE "id" = '5'"#
        );
    }

    #[test]
    fn insert_sql() {
        let e = RowEdit::Insert {
            values: vec![("id".into(), text("1")), ("name".into(), text("a"))],
        };
        assert_eq!(
            e.to_sql(&target()).unwrap(),
            r#"INSERT INTO "public"."widget" ("id", "name") VALUES ('1', 'a')"#
        );
    }

    #[test]
    fn insert_without_values_takes_every_default() {
        let e = RowEdit::Insert { values: vec![] };
        assert_eq!(
            e.to_sql(&target()).unwrap(),
            r#"INSERT INTO "public"."widget" DEFAULT VALUES"#
        );
    }

    #[test]
    fn writable_leaves_out_generated_and_always_identity() {
        let t = EditTarget {
            generated: vec!["total".into()],
            identity_always: vec!["id".into()],
            ..target()
        };
        assert!(t.writable("name"));
        assert!(!t.writable("total"));
        assert!(!t.writable("id"));
    }

    #[test]
    fn delete_sql() {
        let e = RowEdit::Delete {
            pk: vec![("id".into(), text("5"))],
        };
        assert_eq!(
            e.to_sql(&target()).unwrap(),
            r#"DELETE FROM "public"."widget" WHERE "id" = '5'"#
        );
    }

    #[test]
    fn composite_pk_and_identifier_quoting() {
        let t = EditTarget {
            schema: "s".into(),
            table: "weird\"name".into(),
            pk_columns: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        let e = RowEdit::Delete {
            pk: vec![("a".into(), text("1")), ("b".into(), text("2"))],
        };
        assert_eq!(
            e.to_sql(&t).unwrap(),
            r#"DELETE FROM "s"."weird""name" WHERE "a" = '1' AND "b" = '2'"#
        );
    }

    #[test]
    fn batch_wraps_in_transaction() {
        let edits = vec![
            RowEdit::Insert {
                values: vec![("id".into(), text("1"))],
            },
            RowEdit::Delete {
                pk: vec![("id".into(), text("2"))],
            },
        ];
        let batch = build_batch(&target(), &edits, false).unwrap().unwrap();
        assert!(batch.starts_with("BEGIN;\n"));
        assert!(batch.trim_end().ends_with("COMMIT;"));
        assert_eq!(batch.matches(";\n").count(), 4); // begin + 2 stmts + commit
    }

    #[test]
    fn statements_are_the_batch_without_its_transaction() {
        let edits = vec![
            RowEdit::Insert {
                values: vec![("id".into(), text("1"))],
            },
            RowEdit::Delete {
                pk: vec![("id".into(), text("2"))],
            },
        ];
        let stmts = edit_statements(&target(), &edits).unwrap();
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].starts_with("INSERT INTO") && stmts[1].starts_with("DELETE FROM"));
        let batch = build_batch(&target(), &edits, false).unwrap().unwrap();
        assert_eq!(
            batch,
            format!("BEGIN;\n{};\n{};\nCOMMIT;\n", stmts[0], stmts[1])
        );
    }

    #[test]
    fn inside_a_transaction_the_batch_is_a_savepoint() {
        let edits = vec![RowEdit::Delete {
            pk: vec![("id".into(), text("2"))],
        }];
        let stmts = edit_statements(&target(), &edits).unwrap();
        let batch = build_batch(&target(), &edits, true).unwrap().unwrap();
        assert_eq!(
            batch,
            format!(
                "SAVEPOINT skimrow_apply;\n{};\nRELEASE SAVEPOINT skimrow_apply;\n",
                stmts[0]
            )
        );
        assert!(!batch.contains("BEGIN") && !batch.contains("COMMIT"));
        assert_eq!(undo_sql(false), "ROLLBACK");
        assert!(undo_sql(true).starts_with("ROLLBACK TO SAVEPOINT skimrow_apply"));
    }

    fn update(id: &str, col: &str, value: &str) -> RowEdit {
        RowEdit::Update {
            pk: vec![("id".into(), text(id))],
            set: vec![(col.into(), text(value))],
        }
    }

    /// A row's UPDATEs go out as one, keyed by the row's key as loaded and
    /// in the place of its first — a changed key can't strand the others.
    #[test]
    fn a_rows_updates_merge_into_one() {
        let edits = vec![
            update("1", "id", "100"),
            update("2", "name", "b"),
            update("1", "name", "a"),
        ];
        assert_eq!(
            edit_statements(&target(), &edits).unwrap(),
            vec![
                r#"UPDATE "public"."widget" SET "id" = '100', "name" = 'a' WHERE "id" = '1'"#,
                r#"UPDATE "public"."widget" SET "name" = 'b' WHERE "id" = '2'"#,
            ]
        );
    }

    #[test]
    fn a_later_value_for_a_column_wins() {
        let edits = vec![update("1", "name", "a"), update("1", "name", "b")];
        assert_eq!(
            edit_statements(&target(), &edits).unwrap(),
            vec![r#"UPDATE "public"."widget" SET "name" = 'b' WHERE "id" = '1'"#]
        );
    }

    /// Deleted is deleted: the row's edits don't run, whichever came first.
    #[test]
    fn a_deleted_row_is_not_updated() {
        let delete = RowEdit::Delete {
            pk: vec![("id".into(), text("1"))],
        };
        let edits = vec![
            update("1", "id", "100"),
            delete.clone(),
            update("1", "name", "late"),
            update("2", "name", "b"),
        ];
        assert_eq!(
            edit_statements(&target(), &edits).unwrap(),
            vec![
                r#"DELETE FROM "public"."widget" WHERE "id" = '1'"#.to_string(),
                r#"UPDATE "public"."widget" SET "name" = 'b' WHERE "id" = '2'"#.to_string(),
            ]
        );
    }

    #[test]
    fn values_with_a_backslash_are_escape_strings() {
        let e = update("1", "path", r"C:\tmp\");
        assert_eq!(
            e.to_sql(&target()).unwrap(),
            r#"UPDATE "public"."widget" SET "path" = E'C:\\tmp\\' WHERE "id" = '1'"#
        );
    }

    #[test]
    fn empty_batch_is_none() {
        assert!(build_batch(&target(), &[], false).unwrap().is_none());
    }

    #[test]
    fn update_without_set_errors() {
        let e = RowEdit::Update {
            pk: vec![("id".into(), text("5"))],
            set: vec![],
        };
        assert!(e.to_sql(&target()).is_err());
    }
}
