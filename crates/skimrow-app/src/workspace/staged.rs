//! A tab's result rows and the changes staged on them: the model behind the
//! grid's inline editing, with no gpui in it (its tests need no window).
//!
//! [`GridRows`] are the rows as the grid shows them: the rows as LOADED
//! (shared, never changed), the cells staged edits changed, and the rows
//! added after the loaded ones. Cloning one is three reference counts, so the
//! grid widget's delegate and every undo step keep their own copy; a change
//! copies only the small overlay (and only while a copy shares it) — never
//! the result.
//!
//! [`StagedEdits`] adds what Apply sends — `pending`, whose UPDATEs and
//! DELETEs address a loaded row by its key AS LOADED (`skimrow_db`'s batch
//! merges a row's UPDATEs into one) — the loaded rows staged for deletion,
//! and whether an unsaved new row is open. Its operations keep all of it in
//! step: the rows past the loaded ones are the staged INSERTs in staging
//! order (`insert_slot`), then — always last — the unsaved new row.

use skimrow_db::{CellValue, ColumnType, EditTarget, RowEdit};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(crate) type Row = Vec<CellValue>;

/// A primary key: (column, value) pairs.
type Key = Vec<(String, CellValue)>;

/// The rows as the grid shows them (see the module docs).
#[derive(Clone, Debug, Default)]
pub(crate) struct GridRows {
    loaded: Rc<Vec<Row>>,
    /// Cells of loaded rows whose value differs from the loaded one.
    changed: Rc<HashMap<(usize, usize), CellValue>>,
    /// The rows after the loaded ones.
    added: Rc<Vec<Row>>,
}

impl PartialEq for GridRows {
    /// The loaded rows by identity: comparing them by value would cost a pass
    /// over the whole result, and undo compares states after every action.
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.loaded, &other.loaded)
            && (Rc::ptr_eq(&self.changed, &other.changed) || self.changed == other.changed)
            && (Rc::ptr_eq(&self.added, &other.added) || self.added == other.added)
    }
}

impl GridRows {
    pub(crate) fn new(loaded: Vec<Row>) -> Self {
        Self {
            loaded: Rc::new(loaded),
            ..Self::default()
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.loaded.len() + self.added.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many rows were loaded (the rest were added in the grid).
    pub(crate) fn loaded_len(&self) -> usize {
        self.loaded.len()
    }

    /// Whether grid row `row` was added in the grid (a staged INSERT or the
    /// unsaved new row).
    pub(crate) fn is_added(&self, row: usize) -> bool {
        row >= self.loaded.len() && row < self.len()
    }

    /// Cell `(row, col)` as shown.
    pub(crate) fn cell(&self, row: usize, col: usize) -> Option<&CellValue> {
        match row.checked_sub(self.loaded.len()) {
            Some(i) => self.added.get(i)?.get(col),
            None => self
                .changed
                .get(&(row, col))
                .or_else(|| self.loaded.get(row)?.get(col)),
        }
    }

    /// Cell `(row, col)` of a loaded row as it was loaded.
    pub(crate) fn loaded_cell(&self, row: usize, col: usize) -> Option<&CellValue> {
        self.loaded.get(row)?.get(col)
    }

    /// Row `row` as shown, copied out.
    pub(crate) fn row(&self, row: usize) -> Option<Row> {
        match row.checked_sub(self.loaded.len()) {
            Some(i) => self.added.get(i).cloned(),
            None => {
                let loaded = self.loaded.get(row)?;
                Some(
                    (0..loaded.len())
                        .map(|col| self.cell(row, col).cloned().unwrap_or(CellValue::Null))
                        .collect(),
                )
            }
        }
    }

    /// Every row as shown, copied out (export).
    pub(crate) fn to_vec(&self) -> Vec<Row> {
        (0..self.len()).filter_map(|row| self.row(row)).collect()
    }

    /// Whether `other` holds the very same loaded rows (not a copy of them).
    #[cfg(test)]
    pub(crate) fn shares_loaded(&self, other: &GridRows) -> bool {
        Rc::ptr_eq(&self.loaded, &other.loaded)
    }

    /// Whether an edit changed loaded cell `(row, col)` (the grid marks it).
    pub(crate) fn is_changed(&self, row: usize, col: usize) -> bool {
        self.changed.contains_key(&(row, col))
    }

    /// The loaded cells an edit changed.
    #[cfg(test)]
    pub(crate) fn changed_cells(&self) -> HashSet<(usize, usize)> {
        self.changed.keys().copied().collect()
    }

    /// Show `value` in cell `(row, col)`. A loaded cell set back to its value
    /// as loaded is no longer changed.
    fn set(&mut self, row: usize, col: usize, value: CellValue) {
        match row.checked_sub(self.loaded.len()) {
            Some(i) => {
                if let Some(cell) = Rc::make_mut(&mut self.added)
                    .get_mut(i)
                    .and_then(|r| r.get_mut(col))
                {
                    *cell = value;
                }
            }
            None => match self.loaded_cell(row, col).map(|loaded| *loaded == value) {
                None => {}
                Some(true) => {
                    if self.changed.contains_key(&(row, col)) {
                        Rc::make_mut(&mut self.changed).remove(&(row, col));
                    }
                }
                Some(false) => {
                    Rc::make_mut(&mut self.changed).insert((row, col), value);
                }
            },
        }
    }

    /// Add `cells` as grid row `at` (past the loaded rows).
    fn insert_added(&mut self, at: usize, cells: Row) {
        let i = at.saturating_sub(self.loaded.len()).min(self.added.len());
        Rc::make_mut(&mut self.added).insert(i, cells);
    }

    /// Take added row `row` out.
    fn remove_added(&mut self, row: usize) -> Option<Row> {
        let i = row.checked_sub(self.loaded.len())?;
        (i < self.added.len()).then(|| Rc::make_mut(&mut self.added).remove(i))
    }

    /// The rows as shown become the loaded ones (an Apply went through).
    fn rebase(&mut self) {
        *self = Self::new(self.to_vec());
    }
}

/// What an edit needs to know about the result: the table it maps to, and
/// the table column behind each result column (`None` = computed).
#[derive(Clone, Copy)]
pub(crate) struct EditCtx<'a> {
    pub(crate) target: &'a EditTarget,
    pub(crate) cols: &'a [Option<String>],
}

impl<'a> EditCtx<'a> {
    /// The context of an editable result (one with a target).
    pub(crate) fn new(target: &'a Option<EditTarget>, cols: &'a [Option<String>]) -> Option<Self> {
        Some(Self {
            target: target.as_ref()?,
            cols,
        })
    }

    /// What an INSERT of `row` sets: every column backed by a table column an
    /// edit may write, once, except the empty ones — those are left out, so
    /// the server's default (or NULL) applies.
    fn insert_values(&self, row: &[CellValue]) -> Vec<(String, CellValue)> {
        let mut values: Vec<(String, CellValue)> = Vec::new();
        for (i, real) in self.cols.iter().enumerate() {
            let (Some(name), Some(CellValue::Text(s))) = (real, row.get(i)) else {
                continue;
            };
            if self.target.writable(name) && !values.iter().any(|(c, _)| c == name) {
                values.push((name.clone(), CellValue::Text(s.clone())));
            }
        }
        values
    }

    /// The result column showing table column `name`.
    fn col_of(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.as_deref() == Some(name))
    }
}

/// What setting a cell did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CellSet {
    /// The unsaved new row keeps it, until Save row stages the row.
    NewRow,
    /// An added row: its INSERT is rewritten.
    Added,
    /// A loaded row: an UPDATE of the cell is staged (replacing an earlier one).
    Staged,
    /// A loaded row, set back to its value as loaded: nothing staged for it.
    Reverted,
    /// Nothing: no table column behind the cell, or no key to find the row by.
    Refused,
}

/// What Save row did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveRow {
    NoNewRow,
    /// Every cell is empty: there's nothing to insert.
    Empty,
    Staged,
}

/// What − did to one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    /// The unsaved new row is gone.
    NewRowDiscarded,
    /// An added row is gone, with its INSERT.
    AddedRemoved,
    /// A loaded row's staged DELETE is taken back.
    Restored,
    /// A loaded row is staged for deletion.
    Marked,
    Nothing,
}

/// What − did to several rows: either every one of them was staged for
/// deletion already and is taken back (`restored`), or the loaded ones are
/// staged for deletion and the added ones removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Removals {
    pub(crate) restored: usize,
    pub(crate) marked: usize,
    pub(crate) removed: usize,
}

/// A result's rows and the changes staged on them (see the module docs).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StagedEdits {
    pub(crate) rows: GridRows,
    pending: Vec<RowEdit>,
    /// Loaded rows with a staged DELETE (tinted red).
    deleted: HashSet<usize>,
    /// The last added row is the unsaved new row (not staged yet).
    new_row: bool,
}

impl StagedEdits {
    /// A fresh result: nothing staged.
    pub(crate) fn new(loaded: Vec<Row>) -> Self {
        Self {
            rows: GridRows::new(loaded),
            ..Self::default()
        }
    }

    /// The staged changes, in staging order.
    pub(crate) fn pending(&self) -> &[RowEdit] {
        &self.pending
    }

    pub(crate) fn has_changes(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether anything would be lost with the rows: staged changes, or an
    /// unsaved new row.
    pub(crate) fn has_unapplied(&self) -> bool {
        self.has_changes() || self.new_row
    }

    /// Whether loaded row `row` is staged for deletion.
    pub(crate) fn is_deleted(&self, row: usize) -> bool {
        self.deleted.contains(&row)
    }

    /// The loaded rows staged for deletion.
    #[cfg(test)]
    pub(crate) fn deleted(&self) -> &HashSet<usize> {
        &self.deleted
    }

    /// The unsaved new row's grid row, while one is open.
    pub(crate) fn new_row(&self) -> Option<usize> {
        self.new_row.then(|| self.rows.len() - 1)
    }

    /// Which entry of `pending` is the staged INSERT drawn as grid row `row`.
    pub(crate) fn insert_slot(&self, row: usize) -> Option<usize> {
        let k = row.checked_sub(self.rows.loaded_len())?;
        if row >= self.rows.len() || self.new_row() == Some(row) {
            return None;
        }
        self.pending
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, RowEdit::Insert { .. }))
            .nth(k)
            .map(|(i, _)| i)
    }

    /// Loaded row `row`'s primary key, with the values as LOADED — what its
    /// staged UPDATE / DELETE address it by, whatever its key cells were
    /// edited to since. `None` past the loaded rows, or without a key.
    fn row_key(&self, ctx: EditCtx, row: usize) -> Option<Key> {
        if row >= self.rows.loaded_len() {
            return None;
        }
        let key: Option<Key> = ctx
            .target
            .pk_columns
            .iter()
            .map(|pk| {
                let col = ctx.col_of(pk)?;
                let value = self.rows.loaded_cell(row, col).cloned();
                Some((pk.clone(), value.unwrap_or(CellValue::Null)))
            })
            .collect();
        key.filter(|k| !k.is_empty())
    }

    /// A key column the INSERT of added row `row` leaves out although the
    /// server can't fill it in: (result column, column name).
    pub(crate) fn missing_key_at(&self, ctx: EditCtx, row: usize) -> Option<(usize, String)> {
        let RowEdit::Insert { values } = self.pending.get(self.insert_slot(row)?)? else {
            return None;
        };
        let pk = ctx
            .target
            .pk_columns
            .iter()
            .find(|pk| !ctx.target.has_default(pk) && !values.iter().any(|(c, _)| c == *pk))?;
        Some((ctx.col_of(pk)?, pk.clone()))
    }

    /// The first added row missing such a key: (grid row, result column, name).
    pub(crate) fn missing_key(&self, ctx: EditCtx) -> Option<(usize, usize, String)> {
        (self.rows.loaded_len()..self.rows.len()).find_map(|row| {
            self.missing_key_at(ctx, row)
                .map(|(col, key)| (row, col, key))
        })
    }

    /// Whether cell `(row, col)` holds a staged value its column's type (of
    /// `types`, by result column) can't take. Only what was changed or added
    /// here counts — not a loaded value, nor a row staged for deletion.
    pub(crate) fn is_invalid(&self, types: &[ColumnType], row: usize, col: usize) -> bool {
        (self.rows.is_changed(row, col) || self.rows.is_added(row))
            && !self.is_deleted(row)
            && match (types.get(col), self.rows.cell(row, col)) {
                (Some(ty), Some(CellValue::Text(text))) => !ty.accepts(text),
                _ => false,
            }
    }

    /// The first such cell, top to bottom: (grid row, result column).
    pub(crate) fn first_invalid(&self, types: &[ColumnType]) -> Option<(usize, usize)> {
        let changed = self.rows.changed.keys().copied();
        let added = (self.rows.loaded_len()..self.rows.len())
            .flat_map(|row| (0..types.len()).map(move |col| (row, col)));
        changed
            .chain(added)
            .filter(|&(row, col)| self.is_invalid(types, row, col))
            .min()
    }

    /// What − does to grid row `row`, as a menu / tooltip label.
    pub(crate) fn remove_label(&self, row: usize) -> &'static str {
        if self.new_row() == Some(row) {
            "Discard new row"
        } else if self.insert_slot(row).is_some() {
            "Remove added row"
        } else if self.is_deleted(row) {
            "Undo remove"
        } else {
            "Remove row"
        }
    }

    // ---- changes -------------------------------------------------------------

    /// Put `value` into cell `(row, col)` the way a finished edit does: the
    /// unsaved new row keeps it, an added row's INSERT is rewritten, a loaded
    /// row stages an UPDATE of the cell (replacing an earlier one), or drops
    /// it when the value is back to the loaded one.
    pub(crate) fn set_cell(
        &mut self,
        ctx: EditCtx,
        row: usize,
        col: usize,
        value: CellValue,
    ) -> CellSet {
        if self.new_row() == Some(row) {
            self.rows.set(row, col, value);
            return CellSet::NewRow;
        }
        if let Some(slot) = self.insert_slot(row) {
            self.rows.set(row, col, value);
            let cells = self.rows.row(row).unwrap_or_default();
            self.pending[slot] = RowEdit::Insert {
                values: ctx.insert_values(&cells),
            };
            return CellSet::Added;
        }
        let Some(real) = ctx.cols.get(col).cloned().flatten() else {
            return CellSet::Refused;
        };
        let Some(key) = self.row_key(ctx, row) else {
            return CellSet::Refused;
        };
        self.remove_update(&key, &real);
        let reverted = self.rows.loaded_cell(row, col) == Some(&value);
        if !reverted {
            self.pending.push(RowEdit::Update {
                pk: key,
                set: vec![(real, value.clone())],
            });
        }
        self.rows.set(row, col, value);
        if reverted {
            CellSet::Reverted
        } else {
            CellSet::Staged
        }
    }

    /// Drop the staged UPDATE of column `col` of the row with key `key`.
    fn remove_update(&mut self, key: &[(String, CellValue)], col: &str) {
        self.pending.retain_mut(|e| match e {
            RowEdit::Update { pk, set } if pk.as_slice() == key => {
                set.retain(|(c, _)| c != col);
                !set.is_empty()
            }
            _ => true,
        });
    }

    /// Open a blank new row of `columns` cells, last. With one open already,
    /// nothing changes. Returns its grid row.
    pub(crate) fn open_new_row(&mut self, columns: usize) -> usize {
        if let Some(row) = self.new_row() {
            return row;
        }
        let at = self.rows.len();
        self.rows.insert_added(at, vec![CellValue::Null; columns]);
        self.new_row = true;
        at
    }

    /// Save row: stage the unsaved new row's INSERT (its filled cells). From
    /// then on it's an added row like a duplicate: an edit rewrites its
    /// INSERT, − takes it out — and Save row can't stage it twice.
    pub(crate) fn save_new_row(&mut self, ctx: EditCtx) -> SaveRow {
        let Some(row) = self.new_row() else {
            return SaveRow::NoNewRow;
        };
        let values = ctx.insert_values(&self.rows.row(row).unwrap_or_default());
        if values.is_empty() {
            return SaveRow::Empty;
        }
        self.pending.push(RowEdit::Insert { values });
        self.new_row = false;
        SaveRow::Staged
    }

    /// Duplicate `rows` (in order) as staged INSERTs, added before the unsaved
    /// new row (which stays last). A copy leaves its key to the database: key
    /// columns — and the ones no edit may set — start empty; every other
    /// value is copied as shown, staged edits included. Returns the grid row
    /// of the first copy and how many were made.
    pub(crate) fn duplicate(&mut self, ctx: EditCtx, rows: &[usize]) -> Option<(usize, usize)> {
        let copies: Vec<Row> = rows
            .iter()
            .filter_map(|&row| {
                let cells = self.rows.row(row)?;
                Some(
                    cells
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| match ctx.cols.get(i).and_then(|c| c.as_deref()) {
                            Some(name) if ctx.target.pk_columns.iter().any(|p| p == name) => {
                                CellValue::Null
                            }
                            Some(name) if !ctx.target.writable(name) => CellValue::Null,
                            _ => v,
                        })
                        .collect(),
                )
            })
            .collect();
        if copies.is_empty() {
            return None;
        }
        let at = self.new_row().unwrap_or(self.rows.len());
        let n = copies.len();
        // In row order: the k-th added row is the k-th staged INSERT.
        for (k, copy) in copies.into_iter().enumerate() {
            self.pending.push(RowEdit::Insert {
                values: ctx.insert_values(&copy),
            });
            self.rows.insert_added(at + k, copy);
        }
        Some((at, n))
    }

    /// − on one row: discard the unsaved new row, remove an added row with
    /// its INSERT, take back a loaded row's staged DELETE, or stage one (a
    /// row can't be deleted twice).
    pub(crate) fn remove_row(&mut self, ctx: EditCtx, row: usize) -> Removal {
        if self.new_row() == Some(row) {
            self.rows.remove_added(row);
            self.new_row = false;
            return Removal::NewRowDiscarded;
        }
        if let Some(slot) = self.insert_slot(row) {
            self.pending.remove(slot);
            self.rows.remove_added(row);
            return Removal::AddedRemoved;
        }
        let Some(key) = self.row_key(ctx, row) else {
            return Removal::Nothing;
        };
        if self.deleted.remove(&row) {
            self.pending
                .retain(|e| !matches!(e, RowEdit::Delete { pk } if *pk == key));
            return Removal::Restored;
        }
        self.pending.push(RowEdit::Delete { pk: key });
        self.deleted.insert(row);
        Removal::Marked
    }

    /// − on several rows (`rows` in order). When every one is staged for
    /// deletion already, those DELETEs are taken back. Otherwise each loaded
    /// row not staged yet gets a DELETE, and the added rows go, with their
    /// INSERTs (and the unsaved new row).
    pub(crate) fn remove_rows(&mut self, ctx: EditCtx, rows: &[usize]) -> Removals {
        let mut out = Removals::default();
        if !rows.is_empty() && rows.iter().all(|r| self.deleted.contains(r)) {
            let keys: Vec<Key> = rows.iter().filter_map(|&r| self.row_key(ctx, r)).collect();
            self.pending
                .retain(|e| !matches!(e, RowEdit::Delete { pk } if keys.contains(pk)));
            for r in rows {
                self.deleted.remove(r);
            }
            out.restored = rows.len();
            return out;
        }
        let loaded = self.rows.loaded_len();
        // Loaded rows first: removing added rows doesn't move them.
        for &row in rows.iter().filter(|r| **r < loaded) {
            if self.deleted.contains(&row) {
                continue;
            }
            let Some(key) = self.row_key(ctx, row) else {
                continue;
            };
            self.pending.push(RowEdit::Delete { pk: key });
            self.deleted.insert(row);
            out.marked += 1;
        }
        // Then the added rows, bottom up so the ones above keep their places.
        for &row in rows.iter().rev().filter(|r| **r >= loaded) {
            if self.new_row() == Some(row) {
                self.new_row = false;
            } else if let Some(slot) = self.insert_slot(row) {
                self.pending.remove(slot);
            } else {
                continue;
            }
            self.rows.remove_added(row);
            out.removed += 1;
        }
        out
    }

    // ---- Apply ----------------------------------------------------------------

    /// Apply starts: the batch it sends (the rest stays as it is meanwhile).
    pub(crate) fn take_pending(&mut self) -> Vec<RowEdit> {
        std::mem::take(&mut self.pending)
    }

    /// Apply failed or was stopped: the batch is staged again.
    pub(crate) fn restore_pending(&mut self, edits: Vec<RowEdit>) {
        self.pending = edits;
    }

    /// Apply went through: the rows as shown are what the table holds now
    /// (until the reload replaces them), with nothing staged.
    pub(crate) fn commit(&mut self) {
        self.rows.rebase();
        self.pending.clear();
        self.deleted.clear();
        self.new_row = false;
    }

    /// Forget every staged change: the rows as loaded.
    pub(crate) fn discard(&mut self) {
        let loaded = std::mem::take(&mut self.rows.loaded);
        *self = Self {
            rows: GridRows {
                loaded,
                ..GridRows::default()
            },
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value the column can't take counts where it was changed or added —
    /// not as loaded, nor in a row staged for deletion; putting the value
    /// right clears it.
    #[test]
    fn invalid_values_are_the_changed_and_added_ones() {
        let types = [ColumnType::Int2, ColumnType::Int2];
        let target = target();
        let cols = ["id", "n"].map(|c| Some(c.to_string()));
        let ctx = EditCtx {
            target: &target,
            cols: &cols,
        };
        let text = |s: &str| CellValue::Text(s.into());
        let mut edits = StagedEdits::new(vec![
            vec![text("1"), text("loaded")],
            vec![text("2"), text("5")],
        ]);
        assert_eq!(edits.first_invalid(&types), None, "as loaded");

        edits.set_cell(ctx, 1, 1, text("99999"));
        assert!(edits.is_invalid(&types, 1, 1));
        assert_eq!(edits.first_invalid(&types), Some((1, 1)));
        assert_eq!(edits.first_invalid(&[]), None, "types not known");
        edits.remove_row(ctx, 1);
        assert_eq!(edits.first_invalid(&types), None, "the row goes");
        edits.remove_row(ctx, 1);
        assert_eq!(edits.first_invalid(&types), Some((1, 1)), "taken back");
        edits.set_cell(ctx, 1, 1, CellValue::Null);
        assert_eq!(edits.first_invalid(&types), None);

        // An added row, below: the first one is the topmost.
        let row = edits.open_new_row(2);
        assert_eq!(edits.first_invalid(&types), None, "an empty row");
        edits.set_cell(ctx, row, 1, text("abc"));
        assert_eq!(edits.first_invalid(&types), Some((2, 1)));
        edits.save_new_row(ctx);
        edits.set_cell(ctx, 0, 1, text("x"));
        assert_eq!(edits.first_invalid(&types), Some((0, 1)));
        edits.set_cell(ctx, 0, 1, text("7"));
        edits.remove_row(ctx, row);
        assert_eq!(edits.first_invalid(&types), None);
    }

    fn text(s: &str) -> CellValue {
        CellValue::Text(s.into())
    }

    fn target() -> EditTarget {
        EditTarget {
            schema: "public".into(),
            table: "widget".into(),
            pk_columns: vec!["id".into()],
            ..Default::default()
        }
    }

    /// `id`, `name` over two loaded rows (1, a) and (2, b).
    fn staged() -> (StagedEdits, EditTarget, Vec<Option<String>>) {
        let rows = vec![vec![text("1"), text("a")], vec![text("2"), text("b")]];
        (
            StagedEdits::new(rows),
            target(),
            vec![Some("id".into()), Some("name".into())],
        )
    }

    fn ctx<'a>(target: &'a EditTarget, cols: &'a [Option<String>]) -> EditCtx<'a> {
        EditCtx { target, cols }
    }

    fn update(id: &str, col: &str, value: &str) -> RowEdit {
        RowEdit::Update {
            pk: vec![("id".into(), text(id))],
            set: vec![(col.into(), text(value))],
        }
    }

    #[test]
    fn an_edit_shows_over_the_loaded_rows_without_copying_them() {
        let (mut s, t, cols) = staged();
        let before = s.rows.clone();
        assert_eq!(s.set_cell(ctx(&t, &cols), 0, 1, text("z")), CellSet::Staged);
        assert_eq!(s.rows.cell(0, 1), Some(&text("z")));
        assert_eq!(s.rows.loaded_cell(0, 1), Some(&text("a")));
        assert!(s.rows.is_changed(0, 1));
        // The copy taken before (the grid's, an undo step's) still shows the
        // old value, and both share the loaded rows.
        assert_eq!(before.cell(0, 1), Some(&text("a")));
        assert!(Rc::ptr_eq(&before.loaded, &s.rows.loaded));
        assert_eq!(s.pending(), &[update("1", "name", "z")]);
    }

    #[test]
    fn a_cell_edited_back_unstages_its_update() {
        let (mut s, t, cols) = staged();
        s.set_cell(ctx(&t, &cols), 0, 1, text("z"));
        s.set_cell(ctx(&t, &cols), 0, 1, text("y"));
        assert_eq!(
            s.pending(),
            &[update("1", "name", "y")],
            "replaced, not stacked"
        );
        assert_eq!(
            s.set_cell(ctx(&t, &cols), 0, 1, text("a")),
            CellSet::Reverted
        );
        assert!(s.pending().is_empty());
        assert!(!s.rows.is_changed(0, 1));
        assert_eq!(s.rows.cell(0, 1), Some(&text("a")));
    }

    /// Edits address the row by its key as loaded: a changed key cell and
    /// edited back finds its UPDATE.
    #[test]
    fn a_key_cell_edited_back_unstages_its_change() {
        let (mut s, t, cols) = staged();
        s.set_cell(ctx(&t, &cols), 0, 0, text("100"));
        s.set_cell(ctx(&t, &cols), 0, 1, text("z"));
        assert_eq!(
            s.pending(),
            &[update("1", "id", "100"), update("1", "name", "z")]
        );
        s.set_cell(ctx(&t, &cols), 0, 0, text("1"));
        assert_eq!(s.pending(), &[update("1", "name", "z")]);
        assert_eq!(s.rows.changed_cells(), HashSet::from([(0, 1)]));
    }

    #[test]
    fn a_cell_without_a_table_column_is_refused() {
        let (mut s, t, _) = staged();
        let cols = vec![Some("id".into()), None];
        assert_eq!(
            s.set_cell(ctx(&t, &cols), 0, 1, text("z")),
            CellSet::Refused
        );
        assert!(s.pending().is_empty());
        assert_eq!(s.rows.cell(0, 1), Some(&text("a")));
    }

    #[test]
    fn the_new_row_is_kept_until_saved_then_rewritten_by_edits() {
        let (mut s, t, cols) = staged();
        assert_eq!(s.open_new_row(2), 2);
        assert_eq!(s.open_new_row(2), 2, "one at a time");
        assert_eq!(s.new_row(), Some(2));
        assert_eq!(s.save_new_row(ctx(&t, &cols)), SaveRow::Empty);
        assert_eq!(s.set_cell(ctx(&t, &cols), 2, 1, text("c")), CellSet::NewRow);
        assert!(s.pending().is_empty(), "nothing staged before Save row");
        assert_eq!(s.save_new_row(ctx(&t, &cols)), SaveRow::Staged);
        assert_eq!(s.new_row(), None);
        assert_eq!(s.save_new_row(ctx(&t, &cols)), SaveRow::NoNewRow);
        assert_eq!(s.insert_slot(2), Some(0));
        assert_eq!(s.set_cell(ctx(&t, &cols), 2, 0, text("3")), CellSet::Added);
        assert_eq!(
            s.pending(),
            &[RowEdit::Insert {
                values: vec![("id".into(), text("3")), ("name".into(), text("c"))]
            }]
        );
    }

    /// Copies go before the unsaved new row, which stays last; the k-th added
    /// row is the k-th staged INSERT; keys are left to the database.
    #[test]
    fn duplicates_go_before_the_new_row() {
        let (mut s, t, cols) = staged();
        s.open_new_row(2);
        assert_eq!(s.duplicate(ctx(&t, &cols), &[0, 1]), Some((2, 2)));
        assert_eq!(s.rows.len(), 5);
        assert_eq!(s.new_row(), Some(4));
        assert_eq!(s.rows.row(2), Some(vec![CellValue::Null, text("a")]));
        assert_eq!(s.rows.row(3), Some(vec![CellValue::Null, text("b")]));
        assert_eq!((s.insert_slot(2), s.insert_slot(3)), (Some(0), Some(1)));
        assert_eq!(s.insert_slot(4), None);
        assert_eq!(
            s.missing_key(ctx(&t, &cols)),
            Some((2, 0, "id".into())),
            "no default for the key"
        );
    }

    #[test]
    fn minus_toggles_a_loaded_row_and_removes_added_ones() {
        let (mut s, t, cols) = staged();
        assert_eq!(s.remove_row(ctx(&t, &cols), 1), Removal::Marked);
        assert!(s.is_deleted(1));
        assert_eq!(s.remove_label(1), "Undo remove");
        assert_eq!(s.remove_row(ctx(&t, &cols), 1), Removal::Restored);
        assert!(s.pending().is_empty() && !s.is_deleted(1));

        s.duplicate(ctx(&t, &cols), &[0]);
        s.open_new_row(2);
        assert_eq!(s.remove_row(ctx(&t, &cols), 3), Removal::NewRowDiscarded);
        assert_eq!(s.remove_row(ctx(&t, &cols), 2), Removal::AddedRemoved);
        assert_eq!(s, staged().0.with_rows_of(&s));
    }

    #[test]
    fn minus_on_a_selection() {
        let (mut s, t, cols) = staged();
        s.duplicate(ctx(&t, &cols), &[0]);
        s.open_new_row(2);
        let all = [0, 1, 2, 3];
        assert_eq!(
            s.remove_rows(ctx(&t, &cols), &all),
            Removals {
                restored: 0,
                marked: 2,
                removed: 2
            }
        );
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.new_row(), None);
        assert_eq!(s.pending().len(), 2, "two DELETEs, the INSERT gone");
        assert_eq!(
            s.remove_rows(ctx(&t, &cols), &[0, 1]),
            Removals {
                restored: 2,
                ..Removals::default()
            }
        );
        assert!(s.pending().is_empty() && s.deleted().is_empty());
    }

    #[test]
    fn a_deleted_row_with_a_changed_key_is_deleted_by_its_loaded_key() {
        let (mut s, t, cols) = staged();
        s.set_cell(ctx(&t, &cols), 0, 0, text("100"));
        s.remove_row(ctx(&t, &cols), 0);
        assert!(s.pending().contains(&RowEdit::Delete {
            pk: vec![("id".into(), text("1"))]
        }));
        assert_eq!(s.remove_row(ctx(&t, &cols), 0), Removal::Restored);
        assert_eq!(s.pending(), &[update("1", "id", "100")]);
    }

    #[test]
    fn apply_takes_the_batch_and_commit_rebases_the_rows() {
        let (mut s, t, cols) = staged();
        s.set_cell(ctx(&t, &cols), 0, 1, text("z"));
        s.duplicate(ctx(&t, &cols), &[1]);
        let batch = s.take_pending();
        assert_eq!(batch.len(), 2);
        s.restore_pending(batch);
        assert_eq!(s.pending().len(), 2, "a failed Apply stages them again");
        s.commit();
        assert!(s.pending().is_empty());
        assert_eq!(s.rows.loaded_len(), 3, "the added row is in the table now");
        assert_eq!(s.rows.cell(0, 1), Some(&text("z")));
        assert!(!s.rows.is_changed(0, 1));
    }

    #[test]
    fn discard_goes_back_to_the_loaded_rows() {
        let (mut s, t, cols) = staged();
        let loaded = s.rows.clone();
        s.set_cell(ctx(&t, &cols), 0, 1, text("z"));
        s.remove_row(ctx(&t, &cols), 1);
        s.open_new_row(2);
        s.discard();
        assert_eq!(s.rows, loaded);
        assert_eq!(
            s,
            StagedEdits {
                rows: loaded,
                ..Default::default()
            }
        );
    }

    impl StagedEdits {
        /// `self`, sharing `other`'s loaded rows (states compare those by
        /// identity).
        fn with_rows_of(mut self, other: &StagedEdits) -> Self {
            self.rows.loaded = other.rows.loaded.clone();
            self
        }
    }
}
