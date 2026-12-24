//! Result data model shared between the data layer and the UI.

use crate::DbError;
use std::sync::Arc;
use std::time::Duration;

/// Opaque identifier for an open connection, handed back by `Connect`.
pub type ConnId = u64;

/// Description of one result column, from the simple-query row description.
/// (Its type and editability — the source table and column — come from a
/// separate describe, `DbHandle::describe`.)
#[derive(Debug, Clone)]
pub struct ColumnMeta {
    pub name: String,
}

impl ColumnMeta {
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

/// A single cell. Values arrive as text over the simple-query protocol, which
/// renders every Postgres type uniformly and distinguishes NULL from empty.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CellValue {
    Null,
    Text(String),
}

impl CellValue {
    pub fn from_opt(v: Option<&str>) -> Self {
        match v {
            Some(s) => CellValue::Text(s.to_string()),
            None => CellValue::Null,
        }
    }
}

pub type Row = Vec<CellValue>;

/// Streamed events for the execution of one SQL submission.
///
/// Ordering for a successful statement: `Columns` (once) → zero or more `Rows`
/// batches → `Done`. A submission may contain multiple statements (simple
/// protocol), so these can repeat. A failure ends the stream with `Failed`.
#[derive(Debug, Clone)]
pub enum QueryEvent {
    /// Column descriptions for the rows that follow.
    Columns(Arc<Vec<ColumnMeta>>),
    /// A batch of result rows.
    Rows(Vec<Row>),
    /// A statement finished. `affected` is the row count reported by
    /// `CommandComplete` (rows returned for SELECT, rows changed for DML);
    /// `dropped` the rows it returned past the run's row cap, which weren't
    /// sent (0 without a cap — see `DbHandle::query_capped`).
    Done {
        affected: u64,
        elapsed: Duration,
        dropped: u64,
    },
    /// Execution failed; no results follow.
    Failed(DbError),
    /// Sent last: whether the query's session is now inside a transaction
    /// block — one it opened and left open, or one that failed and awaits
    /// ROLLBACK. Its pooled connection stays reserved for it until then.
    Transaction(bool),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_from_opt() {
        assert_eq!(CellValue::from_opt(Some("x")), CellValue::Text("x".into()));
        assert_eq!(CellValue::from_opt(None), CellValue::Null);
    }

    #[test]
    fn column_named() {
        assert_eq!(ColumnMeta::named("id").name, "id");
    }
}
