//! Inline editing: cell edits, row add/delete, and the staged-edit batch
//! (review, apply-in-one-transaction, cancel).

use super::select::{RowSel, Select};
use super::*;

/// A value the grid's one-line editor can't hold (a line break) or show in any
/// useful way (longer than the grid displays): it's edited in the value pane.
fn wants_value_pane(text: &str) -> bool {
    text.contains('\n') || text.len() > super::grid::CELL_MAX_CHARS
}

/// Which entry of the tab's `pending` is the staged INSERT drawn as grid row
/// `row`. The rows past the loaded ones are the staged INSERTs, in the order
/// they were staged — then, last, the unsaved new row if one is open.
pub(super) fn insert_slot(tab: &Tab, row: usize) -> Option<usize> {
    let mut k = row.checked_sub(tab.orig_rows.len())?;
    if row >= tab.rows.len() || tab.new_row_idx == Some(row) {
        return None;
    }
    if tab.new_row_idx.is_some_and(|n| n < row) {
        k -= 1;
    }
    tab.pending
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, RowEdit::Insert { .. }))
        .nth(k)
        .map(|(i, _)| i)
}

/// What an INSERT of the grid row `row` sets: every column backed by a table
/// column an edit may write, once, except the empty ones — those are left out,
/// so the server's default (or NULL) applies.
fn insert_values(tab: &Tab, row: &[CellValue], target: &EditTarget) -> Vec<(String, CellValue)> {
    let mut values: Vec<(String, CellValue)> = Vec::new();
    for (i, real) in tab.edit_cols.iter().enumerate() {
        let (Some(name), Some(CellValue::Text(s))) = (real, row.get(i)) else {
            continue;
        };
        if target.writable(name) && !values.iter().any(|(c, _)| c == name) {
            values.push((name.clone(), CellValue::Text(s.clone())));
        }
    }
    values
}

/// A key column the INSERT of added row `row` leaves out although the server
/// can't fill it in: (result column, column name).
fn missing_key_at(tab: &Tab, row: usize) -> Option<(usize, String)> {
    let target = tab.edit_target.as_ref()?;
    let RowEdit::Insert { values } = tab.pending.get(insert_slot(tab, row)?)? else {
        return None;
    };
    let pk = target
        .pk_columns
        .iter()
        .find(|pk| !target.has_default(pk) && !values.iter().any(|(c, _)| c == *pk))?;
    let col = tab
        .edit_cols
        .iter()
        .position(|c| c.as_deref() == Some(pk.as_str()))?;
    Some((col, pk.clone()))
}

/// The first added row missing such a key: (grid row, result column, name).
pub(super) fn missing_key(tab: &Tab) -> Option<(usize, usize, String)> {
    (tab.orig_rows.len()..tab.rows.len())
        .find_map(|row| missing_key_at(tab, row).map(|(col, key)| (row, col, key)))
}

/// Whether cell `(row, col)` can take a value from an edit or a paste: a row
/// of an editable result, a column backed by a table column edits may write,
/// and no run on the tab.
pub(super) fn cell_writable(tab: &Tab, row: usize, col: usize) -> bool {
    !tab.running
        && row < tab.rows.len()
        && tab.edit_target.as_ref().is_some_and(|target| {
            tab.edit_cols
                .get(col)
                .and_then(|c| c.as_deref())
                .is_some_and(|name| target.writable(name))
        })
}

/// The clipboard's text as one cell value: a spreadsheet ends one copied cell
/// with a line break, which isn't part of the value. Text of several lines
/// is kept as it is.
fn pasted_value(text: String) -> CellValue {
    let one_line = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .filter(|t| !t.contains('\n'));
    let text = one_line.map_or(text.clone(), str::to_string);
    if text.is_empty() {
        CellValue::Null
    } else {
        CellValue::Text(text)
    }
}

/// What removing grid row `row` does, as a menu / tooltip label: discard the
/// unsaved new row, drop an added row's INSERT, undo a staged DELETE, or
/// stage one.
pub(super) fn remove_label(tab: &Tab, row: usize) -> &'static str {
    if tab.new_row_idx == Some(row) {
        "Discard new row"
    } else if insert_slot(tab, row).is_some() {
        "Remove added row"
    } else if tab.deleted_rows.contains(&row) {
        "Undo remove"
    } else {
        "Remove row"
    }
}

/// The selected rows, in order (`Tab.sel`: the range from the anchor to the
/// cursor's row, plus the rows Ctrl+click picked). Empty without a cursor.
pub(super) fn selected_rows(tab: &Tab) -> Vec<usize> {
    tab.cursor
        .map_or_else(Vec::new, |(cur, _)| tab.sel.rows(cur, tab.rows.len()))
}

/// Whether grid row `row` is selected.
pub(super) fn row_selected(tab: &Tab, row: usize) -> bool {
    tab.cursor
        .is_some_and(|(cur, _)| tab.sel.contains(cur, tab.rows.len(), row))
}

/// How many rows are selected.
fn selected_count(tab: &Tab) -> usize {
    tab.cursor
        .map_or(0, |(cur, _)| tab.sel.count(cur, tab.rows.len()))
}

/// Whether `row` is part of a selection of SEVERAL rows (a lone cursor row
/// doesn't count: there's nothing to keep).
pub(super) fn in_multi_selection(tab: &Tab, row: usize) -> bool {
    row_selected(tab, row) && selected_count(tab) > 1
}

/// What − does to the selected rows, as a menu / tooltip label.
pub(super) fn remove_rows_label(tab: &Tab) -> String {
    let rows = selected_rows(tab);
    match rows.as_slice() {
        [] => return "Remove row".into(),
        [row] => return remove_label(tab, *row).into(),
        _ => {}
    }
    let n = rows.len();
    if rows.iter().all(|r| tab.deleted_rows.contains(r)) {
        format!("Undo remove of {n} rows")
    } else if rows.iter().all(|&r| r >= tab.orig_rows.len()) {
        format!("Remove {n} added rows")
    } else {
        format!("Remove {n} rows")
    }
}

/// "Duplicate row" / "Duplicate 3 rows", for the selection.
pub(super) fn duplicate_label(tab: &Tab) -> String {
    match selected_count(tab) {
        0 | 1 => "Duplicate row".into(),
        n => format!("Duplicate {n} rows"),
    }
}

/// An undo step's name for a change to result column `col`: `edit of "name"`.
fn cell_step(tab: &Tab, what: &str, col: usize) -> String {
    match tab.headers.get(col) {
        Some(name) => format!("{what} \"{name}\""),
        None => what.to_string(),
    }
}

/// An undo step's name for − on the selection: what it does to those rows.
fn removal_step(tab: &Tab) -> String {
    let rows = selected_rows(tab);
    if !rows.is_empty() && rows.iter().all(|r| tab.deleted_rows.contains(r)) {
        match rows.len() {
            1 => "restore row".into(),
            n => format!("restore {n} rows"),
        }
    } else {
        remove_rows_label(tab).to_lowercase()
    }
}

/// "1 row" / "3 rows".
fn rows_n(n: usize) -> String {
    format!("{n} row{}", if n == 1 { "" } else { "s" })
}

/// "1 change" / "3 changes".
pub(super) fn changes(n: usize) -> String {
    format!("{n} change{}", if n == 1 { "" } else { "s" })
}

impl Workspace {
    /// Put the cell cursor on `(row, col)` (result-column space, clamped to the
    /// result), selecting just its row.
    pub(super) fn set_cursor(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        self.place_cursor(tab_id, row, col, Select::Only, cx);
    }

    /// Shift+click / Shift+arrow: move the cursor to `(row, col)` and select
    /// every row from where the selection started (the cursor's row, unless one
    /// is already under way) to there — only those.
    pub(super) fn extend_cursor(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        self.place_cursor(tab_id, row, col, Select::Extend, cx);
    }

    /// The one place the cursor moves: it keeps `current_row` on the cursor's
    /// row, changes the selection as `how` says (see `select.rs`), puts the
    /// widget's row highlight on the cursor's row — off it when Ctrl+click took
    /// that row out — and scrolls the cell into view.
    pub(super) fn place_cursor(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        how: Select,
        cx: &mut Context<Self>,
    ) {
        // Moving to any other cell stages the edit in progress (same as Enter).
        self.commit_cell_edit(cx);
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        let len = tab.rows.len();
        let cursor = keynav::clamp_cursor(Some((row, col)), len, tab.headers.len());
        let from = tab.cursor.map(|(r, _)| r);
        tab.sel = match cursor {
            Some((r, _)) => tab.sel.moved(from, r, len, how),
            None => RowSel::default(),
        };
        tab.cursor = cursor;
        tab.current_row = cursor.map(|(r, _)| r);
        let lit = cursor.is_some_and(|(r, _)| tab.sel.contains(r, len, r));
        let table = tab.table.clone();
        table.update(cx, |ts, cx| match cursor {
            Some((r, c)) => {
                if !lit {
                    if ts.selected_row().is_some() {
                        ts.clear_selection(cx);
                    }
                } else if ts.selected_row() != Some(r) {
                    ts.set_selected_row(r, cx);
                }
                // Not the widget's `scroll_to_col`: that scroll is deferred to the
                // body's prepaint, a frame after the header was laid out, which
                // leaves the header showing the old columns until something
                // else repaints. Setting the shared offset now moves both.
                if let Some((left, width)) = ts.delegate().col_span(c) {
                    let h = ts.horizontal_scroll_handle.clone();
                    let off = h.offset();
                    let x = keynav::reveal_offset(off.x, left, width, h.bounds().size.width);
                    if x != off.x {
                        h.set_offset(gpui::point(x, off.y));
                    }
                }
            }
            None => ts.clear_selection(cx),
        });
        cx.notify();
    }

    /// Move the cursor to `row`, keeping its column (row-number gutter click,
    /// row add).
    pub(super) fn set_cursor_row(&mut self, tab_id: u64, row: usize, cx: &mut Context<Self>) {
        let col = self.cursor_col(tab_id);
        self.set_cursor(tab_id, row, col, cx);
    }

    pub(super) fn cursor_col(&self, tab_id: u64) -> usize {
        self.tab(tab_id)
            .and_then(|t| t.cursor)
            .map_or(0, |(_, c)| c)
    }

    // ---- inline editing --------------------------------------------------

    pub(super) fn begin_edit(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_edit_with(tab_id, row, col, None, window, cx);
    }

    /// Open the editor on a cell. `typed` replaces the cell's value as the
    /// starting text (type-to-edit); `None` loads the current value.
    pub(super) fn begin_edit_with(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        typed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `cell_input` is ONE shared entity, so moving from cell to cell never
        // changes the focus handle and no Blur fires — the previous cell has to be
        // committed here explicitly, before `editing` is repointed.
        if self.tab(tab_id).and_then(|t| t.editing) == Some((row, col)) {
            return;
        }
        // The grid takes no input while a run is reloading it.
        if self.tab(tab_id).is_some_and(|t| t.running) {
            return;
        }
        self.commit_cell_edit(cx);
        if self
            .tab(tab_id)
            .is_none_or(|t| t.edit_cols.get(col).is_none_or(|o| o.is_none()) || row >= t.rows.len())
        {
            return;
        }
        // Computed and always-identity columns take no value from an edit:
        // the server refuses it at Apply.
        let computed = self.tab(tab_id).and_then(|t| {
            let name = t.edit_cols.get(col)?.as_deref()?;
            let target = t.edit_target.as_ref()?;
            (!target.writable(name)).then(|| name.to_string())
        });
        if let Some(name) = computed {
            self.set_cursor(tab_id, row, col, cx);
            self.status = format!("\"{name}\" is filled in by the database");
            cx.notify();
            return;
        }
        self.set_cursor(tab_id, row, col, cx);

        let text = {
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            let text = typed.unwrap_or_else(|| match tab.rows.get(row).and_then(|r| r.get(col)) {
                Some(CellValue::Text(s)) => s.clone(),
                _ => String::new(),
            });
            tab.editing = Some((row, col));
            tab.editing_multi = wants_value_pane(&text);
            text
        };
        // A multi-line value goes to the pane under the grid: the inline input is
        // single-line, and gpui's text shaper PANICS on a newline ("text argument
        // should not contain newlines"). Either way the editor gets the value in
        // full — nothing is truncated for editing.
        let handle = if self.tab(tab_id).is_some_and(|t| t.editing_multi) {
            self.cell_multi
                .update(cx, |inp, cx| inp.set_value(text, window, cx));
            self.cell_multi.read(cx).focus_handle(cx)
        } else {
            self.cell_input
                .update(cx, |inp, cx| inp.set_value(text, window, cx));
            self.cell_input.read(cx).focus_handle(cx)
        };
        handle.focus(window, cx);
        self.reveal_value_row(tab_id, cx);
        cx.notify();
    }

    /// Keep the row being edited in the value pane in view: the pane takes its
    /// height from the grid, which could leave the row hidden behind it. The
    /// widget applies the scroll at its next layout, so against the new height.
    pub(super) fn reveal_value_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(tab_id).filter(|t| t.editing_multi) else {
            return;
        };
        if let Some((row, _)) = tab.editing {
            tab.table.update(cx, |ts, cx| ts.scroll_to_row(row, cx));
        }
    }

    /// Move the cell being edited inline to the value pane, with what's typed
    /// so far — the way to give a value its first line break.
    pub(super) fn expand_cell_edit(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        if tab.editing.is_none() || std::mem::replace(&mut tab.editing_multi, true) {
            return;
        }
        let inline = self.cell_input.read(cx);
        let (text, cursor) = (inline.value().to_string(), inline.cursor_position());
        self.cell_multi.update(cx, |inp, cx| {
            inp.set_value(text, window, cx);
            inp.set_cursor_position(cursor, window, cx);
        });
        self.reveal_value_row(tab_id, cx);
        cx.notify();
    }

    pub(super) fn cancel_cell_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            tab.editing_multi = false;
            if tab.editing.take().is_some() {
                cx.notify();
            }
        }
    }

    /// Stage the active tab's cell edit (build the UPDATE and show it for review).
    pub(super) fn commit_cell_edit(&mut self, cx: &mut Context<Self>) {
        let Some(tab_id) = self.active_id() else {
            return;
        };
        let multi = self.tab(tab_id).is_some_and(|t| t.editing_multi);
        let Some((row, col)) = self.tab_mut(tab_id).and_then(|t| {
            t.editing_multi = false;
            t.editing.take()
        }) else {
            return;
        };
        let text = if multi {
            self.cell_multi.read(cx).value().to_string()
        } else {
            self.cell_input.read(cx).value().to_string()
        };
        let value = if text.is_empty() {
            CellValue::Null
        } else {
            CellValue::Text(text)
        };
        let step = self
            .tab(tab_id)
            .map_or_else(String::new, |t| cell_step(t, "edit of", col));
        self.undoable(tab_id, step, cx, |this, cx| {
            this.set_cell_value(tab_id, row, col, value, cx)
        });
    }

    /// Put `value` into cell `(row, col)` the way a finished edit does: the
    /// unsaved new row keeps it in memory, an added row's INSERT is rewritten,
    /// a loaded row stages an UPDATE (or drops it, back at the original).
    pub(super) fn set_cell_value(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        value: CellValue,
        cx: &mut Context<Self>,
    ) {
        // The unsaved new row accumulates in memory until "Save row".
        if Some(row) == self.tab(tab_id).and_then(|t| t.new_row_idx) {
            if let Some(tab) = self.tab_mut(tab_id) {
                if let Some(c) = tab.rows.get_mut(row).and_then(|r| r.get_mut(col)) {
                    *c = value;
                }
            }
            self.refresh_table(tab_id, cx);
            cx.notify();
            return;
        }

        let Some(target) = self.tab(tab_id).and_then(|t| t.edit_target.clone()) else {
            return;
        };
        // An added row (Save row / duplicate): the edit rewrites its INSERT.
        if let Some(tab) = self.tab_mut(tab_id) {
            if let Some(slot) = insert_slot(tab, row) {
                if let Some(c) = tab.rows.get_mut(row).and_then(|r| r.get_mut(col)) {
                    *c = value;
                }
                let values = insert_values(tab, &tab.rows[row], &target);
                tab.pending[slot] = RowEdit::Insert { values };
                self.refresh_table(tab_id, cx);
                cx.notify();
                return;
            }
        }
        let Some(real_col) = self
            .tab(tab_id)
            .and_then(|t| t.edit_cols.get(col).and_then(|o| o.clone()))
        else {
            return;
        };
        // The row's key as loaded, not as edited (see `row_pk`).
        let Some(pk) = self.row_pk(tab_id, row, &target) else {
            return;
        };

        // Drop any earlier staged change for this same cell, so re-editing a cell
        // replaces (not stacks) its UPDATE and reverting clears it cleanly.
        self.remove_pending_update(tab_id, &pk, &real_col);

        let reverted = self
            .tab(tab_id)
            .and_then(|t| t.orig_rows.get(row).and_then(|r| r.get(col)))
            == Some(&value);
        if reverted {
            // Edited back to the original value: nothing to save. Drop the marker
            // and the staged edit (already removed above).
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.edited_cells.remove(&(row, col));
            }
            self.status = "Reverted to original".into();
        } else {
            self.stage(
                tab_id,
                RowEdit::Update {
                    pk,
                    set: vec![(real_col, value.clone())],
                },
                &target,
                cx,
            );
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.edited_cells.insert((row, col));
            }
        }
        // Reflect the value in the grid immediately. Cancel/Apply both reload the
        // authoritative rows.
        if let Some(tab) = self.tab_mut(tab_id) {
            if let Some(c) = tab.rows.get_mut(row).and_then(|r| r.get_mut(col)) {
                *c = value;
            }
        }
        self.refresh_table(tab_id, cx);
        cx.notify();
    }

    /// Remove any staged `Update` for the given PK that sets `col` (used to
    /// dedup re-edits and to drop an edit reverted to its original value).
    pub(super) fn remove_pending_update(
        &mut self,
        tab_id: u64,
        pk: &[(String, CellValue)],
        col: &str,
    ) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.pending.retain_mut(|e| match e {
            RowEdit::Update { pk: p, set } if p.as_slice() == pk => {
                set.retain(|(c, _)| c != col);
                !set.is_empty()
            }
            _ => true,
        });
    }

    /// Append a blank editable row; cells are filled by double-clicking. One at
    /// a time: with a new row still open, this goes back to it.
    pub(super) fn add_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.undoable(tab_id, "new row", cx, |this, cx| {
            this.add_blank_row(tab_id, cx)
        });
    }

    fn add_blank_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(idx) = self.tab(tab_id).and_then(|t| t.new_row_idx) {
            self.status = "Fill the new row, then Save row (or discard it with −)".into();
            self.set_cursor_row(tab_id, idx, cx);
            return;
        }
        {
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            if tab.edit_target.is_none() {
                return;
            }
            let blank = vec![CellValue::Null; tab.headers.len()];
            tab.rows.push(blank);
            tab.new_row_idx = Some(tab.rows.len() - 1);
        }
        self.status = "New row — double-click cells to fill, then Save row.".into();
        self.refresh_table(tab_id, cx);
        // After the refresh, so the widget knows the row it is asked to select.
        if let Some(idx) = self.tab(tab_id).and_then(|t| t.new_row_idx) {
            self.set_cursor_row(tab_id, idx, cx);
        }
        cx.notify();
    }

    /// Stage an INSERT from the new row's filled (non-null) columns.
    pub(super) fn save_new_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.undoable(tab_id, "save row", cx, |this, cx| {
            this.stage_new_row(tab_id, cx)
        });
    }

    fn stage_new_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let (target, values) = {
            let Some(tab) = self.tab(tab_id) else { return };
            let (Some(idx), Some(target)) = (tab.new_row_idx, tab.edit_target.clone()) else {
                return;
            };
            let Some(row) = tab.rows.get(idx) else {
                return;
            };
            (target.clone(), insert_values(tab, row, &target))
        };
        if values.is_empty() {
            self.status = "Fill at least one column".into();
            cx.notify();
            return;
        }
        // Staged, it's an added row like a duplicate: editing it rewrites its
        // INSERT, − unstages it — and Save row can't stage it twice.
        if self.stage(tab_id, RowEdit::Insert { values }, &target, cx) {
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.new_row_idx = None;
            }
            cx.notify();
        }
    }

    /// Duplicate the selected rows (the cursor's row, or every row of a Shift
    /// selection) as staged INSERTs, drawn at once as added rows after the
    /// loaded ones, in order (Ctrl+D). A copy leaves its key to the database:
    /// key columns — and the ones no edit may set — start empty, so a default
    /// / identity fills them in; a key with no default has to be typed before
    /// Apply. Every other value is copied as shown, staged edits included.
    /// The copies end up selected.
    pub(super) fn duplicate_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx) {
            return;
        }
        let step = self
            .tab(tab_id)
            .map_or_else(String::new, |t| duplicate_label(t).to_lowercase());
        self.undoable(tab_id, step, cx, |this, cx| this.duplicate_rows(tab_id, cx));
    }

    fn duplicate_rows(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let prepared = self.tab(tab_id).and_then(|tab| {
            let target = tab.edit_target.clone()?;
            let (_, col) = tab.cursor?;
            let copies = selected_rows(tab)
                .into_iter()
                .filter_map(|row| {
                    let copy: Vec<CellValue> = tab
                        .rows
                        .get(row)?
                        .iter()
                        .enumerate()
                        .map(
                            |(i, v)| match tab.edit_cols.get(i).and_then(|c| c.as_deref()) {
                                Some(name) if target.pk_columns.iter().any(|p| p == name) => {
                                    CellValue::Null
                                }
                                Some(name) if !target.writable(name) => CellValue::Null,
                                _ => v.clone(),
                            },
                        )
                        .collect();
                    let values = insert_values(tab, &copy, &target);
                    Some((copy, values))
                })
                .collect::<Vec<_>>();
            // Before the unsaved new row, which stays last.
            let at = tab.new_row_idx.unwrap_or(tab.rows.len());
            (!copies.is_empty()).then_some((target, copies, at, col))
        });
        let Some((target, copies, at, col)) = prepared else {
            self.status = "Select a row of an editable result to duplicate".into();
            cx.notify();
            return;
        };
        // Staged in row order: the k-th added row is the k-th staged INSERT.
        let mut added = 0;
        for (copy, values) in copies {
            if !self.stage(tab_id, RowEdit::Insert { values }, &target, cx) {
                break;
            }
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            tab.rows.insert(at + added, copy);
            if let Some(idx) = tab.new_row_idx.as_mut() {
                *idx += 1;
            }
            added += 1;
        }
        if added == 0 {
            return;
        }
        let n = self.tab(tab_id).map_or(0, |t| t.pending.len());
        self.refresh_table(tab_id, cx);
        self.set_cursor(tab_id, at, col, cx);
        if added > 1 {
            self.extend_cursor(tab_id, at + added - 1, col, cx);
        }
        let unfilled = self
            .tab(tab_id)
            .and_then(|t| (at..at + added).find_map(|row| missing_key_at(t, row)));
        let what = match added {
            1 => "Row duplicated".to_string(),
            n => format!("{n} rows duplicated"),
        };
        self.status = match unfilled {
            Some((_, key)) => format!("{what} — fill \"{key}\" before Apply (no default)"),
            None => format!("{what} — {} staged", changes(n)),
        };
        cx.notify();
    }

    /// Copy the value of cell `(row, col)` to the clipboard (NULL = empty).
    pub(super) fn copy_cell(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.tab(tab_id).and_then(|t| {
            Some(match t.rows.get(row)?.get(col)? {
                CellValue::Text(s) => s.clone(),
                CellValue::Null => String::new(),
            })
        }) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status = "Cell copied".into();
        cx.notify();
    }

    /// Paste the clipboard's text into cell `(row, col)`, staged like a typed
    /// edit (empty = NULL). The cursor goes to the cell first, which stages an
    /// edit still open elsewhere.
    pub(super) fn paste_cell(
        &mut self,
        tab_id: u64,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_if_running(tab_id, cx) {
            return;
        }
        self.set_cursor(tab_id, row, col, cx);
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            self.status = "Nothing to paste — the clipboard holds no text".into();
            cx.notify();
            return;
        };
        if !self.tab(tab_id).is_some_and(|t| cell_writable(t, row, col)) {
            self.status = "This cell can't be edited".into();
            cx.notify();
            return;
        }
        let step = self
            .tab(tab_id)
            .map_or_else(String::new, |t| cell_step(t, "paste into", col));
        self.undoable(tab_id, step, cx, |this, cx| {
            this.set_cell_value(tab_id, row, col, pasted_value(text), cx)
        });
    }

    /// − on the selection: the cursor's row (`delete_row`), or every selected
    /// row of several (`delete_rows`).
    pub(super) fn delete_current_row(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((rows, step)) = self
            .tab(tab_id)
            .map(|t| (selected_rows(t), removal_step(t)))
        else {
            return;
        };
        self.undoable(tab_id, step, cx, |this, cx| match rows.as_slice() {
            [] => {}
            [row] => this.delete_row(tab_id, *row, cx),
            _ => this.delete_rows(tab_id, &rows, cx),
        });
    }

    /// Several rows at once. When every one of them is staged for deletion,
    /// those DELETEs are unstaged (like − on one such row). Otherwise each
    /// loaded row not deleted yet gets a DELETE, and the added rows go, with
    /// their INSERTs (and the unsaved new row).
    /// `rows` are in order.
    fn delete_rows(&mut self, tab_id: u64, rows: &[usize], cx: &mut Context<Self>) {
        let Some(target) = self.tab(tab_id).and_then(|t| t.edit_target.clone()) else {
            return;
        };
        let (Some(&lo), col) = (rows.first(), self.cursor_col(tab_id)) else {
            return;
        };
        let undo = self
            .tab(tab_id)
            .is_some_and(|t| rows.iter().all(|r| t.deleted_rows.contains(r)));
        if undo {
            let pks: Vec<_> = rows
                .iter()
                .filter_map(|&r| self.row_pk(tab_id, r, &target))
                .collect();
            let n = {
                let Some(tab) = self.tab_mut(tab_id) else {
                    return;
                };
                tab.pending
                    .retain(|e| !matches!(e, RowEdit::Delete { pk } if pks.contains(pk)));
                for r in rows {
                    tab.deleted_rows.remove(r);
                }
                tab.pending.len()
            };
            let what = format!("Deletion of {} undone", rows_n(rows.len()));
            self.status = match n {
                0 => format!("{what} — nothing staged"),
                n => format!("{what} — {} staged", changes(n)),
            };
            self.refresh_table(tab_id, cx);
            cx.notify();
            return;
        }
        let loaded = self.tab(tab_id).map_or(0, |t| t.orig_rows.len());
        // Loaded rows first: removing added rows doesn't move them.
        let mut deleted = 0;
        for &r in rows.iter().filter(|r| **r < loaded) {
            if self.tab(tab_id).is_none_or(|t| t.deleted_rows.contains(&r)) {
                continue;
            }
            let Some(pk) = self.row_pk(tab_id, r, &target) else {
                continue;
            };
            if !self.stage(tab_id, RowEdit::Delete { pk }, &target, cx) {
                break;
            }
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.deleted_rows.insert(r);
            }
            deleted += 1;
        }
        // Then the added rows, bottom up so the ones above keep their places.
        let mut removed = 0;
        for &r in rows.iter().rev().filter(|r| **r >= loaded) {
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            if r >= tab.rows.len() {
                continue;
            }
            if tab.new_row_idx == Some(r) {
                tab.new_row_idx = None;
            } else if let Some(slot) = insert_slot(tab, r) {
                tab.pending.remove(slot);
                if let Some(idx) = tab.new_row_idx.as_mut().filter(|idx| **idx > r) {
                    *idx -= 1;
                }
            } else {
                continue;
            }
            tab.rows.remove(r);
            removed += 1;
        }
        self.refresh_table(tab_id, cx);
        if removed > 0 {
            // The rows below moved up: the selection no longer covers the
            // same rows, so it's back to the cursor alone.
            self.set_cursor(tab_id, lo, col, cx);
        }
        let n = self.tab(tab_id).map_or(0, |t| t.pending.len());
        let mut what = Vec::new();
        if deleted > 0 {
            what.push(format!("{} marked for deletion", rows_n(deleted)));
        }
        if removed > 0 {
            what.push(format!("{} added removed", rows_n(removed)));
        }
        if !what.is_empty() {
            self.status = match n {
                0 => format!("{} — nothing staged", what.join(", ")),
                n => format!("{} — {} staged", what.join(", "), changes(n)),
            };
        }
        cx.notify();
    }

    /// Stage a DELETE for `row`, or discard the unsaved new row. On a row
    /// already staged for deletion it unstages that DELETE instead (a row
    /// can't be deleted twice).
    fn delete_row(&mut self, tab_id: u64, row: usize, cx: &mut Context<Self>) {
        if Some(row) == self.tab(tab_id).and_then(|t| t.new_row_idx) {
            if let Some(tab) = self.tab_mut(tab_id) {
                if row < tab.rows.len() {
                    tab.rows.remove(row);
                }
                tab.new_row_idx = None;
                tab.current_row = None;
                tab.cursor = None;
                tab.sel = RowSel::default();
            }
            self.status = "New row discarded".into();
            self.refresh_table(tab_id, cx);
            if let Some(table) = self.tab(tab_id).map(|t| t.table.clone()) {
                table.update(cx, |ts, cx| ts.clear_selection(cx));
            }
            cx.notify();
            return;
        }
        // An added row: drop its INSERT and the row with it.
        let removed = self.tab_mut(tab_id).and_then(|tab| {
            let slot = insert_slot(tab, row)?;
            tab.pending.remove(slot);
            tab.rows.remove(row);
            if let Some(idx) = tab.new_row_idx.as_mut().filter(|idx| **idx > row) {
                *idx -= 1;
            }
            Some((tab.pending.len(), tab.cursor.map_or(0, |(_, c)| c)))
        });
        if let Some((n, col)) = removed {
            self.refresh_table(tab_id, cx);
            // The row that took its place (or the one above, at the end).
            self.set_cursor(tab_id, row, col, cx);
            self.status = match n {
                0 => "Added row removed — nothing staged".into(),
                n => format!("Added row removed — {} staged", changes(n)),
            };
            cx.notify();
            return;
        }
        let Some(target) = self.tab(tab_id).and_then(|t| t.edit_target.clone()) else {
            return;
        };
        let Some(pk) = self.row_pk(tab_id, row, &target) else {
            return;
        };
        if self
            .tab(tab_id)
            .is_some_and(|t| t.deleted_rows.contains(&row))
        {
            let n = {
                let Some(tab) = self.tab_mut(tab_id) else {
                    return;
                };
                tab.pending
                    .retain(|e| !matches!(e, RowEdit::Delete { pk: p } if *p == pk));
                tab.deleted_rows.remove(&row);
                tab.pending.len()
            };
            self.status = match n {
                0 => "Deletion undone — nothing staged".into(),
                n => format!("Deletion undone — {} staged", changes(n)),
            };
            self.refresh_table(tab_id, cx);
            cx.notify();
            return;
        }
        if self.stage(tab_id, RowEdit::Delete { pk }, &target, cx) {
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.deleted_rows.insert(row);
            }
            self.refresh_table(tab_id, cx);
        }
    }

    pub(super) fn refresh_table(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((headers, rows, table)) = self
            .tab(tab_id)
            .map(|t| (t.headers.clone(), t.rows.clone(), t.table.clone()))
        else {
            return;
        };
        table.update(cx, |ts, cx| {
            ts.delegate_mut().set(&headers, rows);
            ts.refresh(cx);
        });
    }

    /// Add an edit to the tab's staged batch. Edits accumulate across the table
    /// and are all applied in one transaction on Apply. False = not staged.
    pub(super) fn stage(
        &mut self,
        tab_id: u64,
        edit: RowEdit,
        target: &EditTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        // Validate the statement builds before queueing it.
        if let Err(e) = edit.to_sql(target) {
            self.status = format!("Cannot build statement: {e}");
            cx.notify();
            return false;
        }
        let n = {
            let Some(tab) = self.tab_mut(tab_id) else {
                return false;
            };
            tab.pending.push(edit);
            tab.pending.len()
        };
        self.status = format!("{} staged — review, then Apply.", changes(n));
        cx.notify();
        true
    }

    /// The statements a tab's staged changes run, as shown for review before
    /// Apply. Just the changes: they still run inside one transaction
    /// (`skimrow_db::build_batch`), but its `BEGIN` / `COMMIT` aren't shown.
    pub(super) fn pending_statements(&self, tab_id: u64) -> Vec<String> {
        self.tab(tab_id)
            .and_then(|tab| {
                let target = tab.edit_target.as_ref()?;
                skimrow_db::edit_statements(target, &tab.pending).ok()
            })
            .unwrap_or_default()
    }

    /// The Apply button / Ctrl+S: stage the cell being edited (so it's part of
    /// the batch), then show the statements for review — or apply them at
    /// once when that's turned off in Settings.
    pub(super) fn request_apply(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.active_id() == Some(tab_id) {
            self.commit_cell_edit(cx);
        }
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        if tab.running {
            return;
        }
        if tab.pending.is_empty() {
            self.status = "No changes to apply".into();
            cx.notify();
            return;
        }
        // An added row without its key would only fail at the server.
        if let Some((row, col, key)) = missing_key(tab) {
            self.set_cursor(tab_id, row, col, cx);
            self.status = format!("Fill \"{key}\" of the added row first — it has no default");
            cx.notify();
            return;
        }
        if !self.settings.confirm_apply {
            return self.apply_pending(tab_id, cx);
        }
        self.apply_dont_ask = false;
        self.modal = Some(Modal::ConfirmApply(tab_id));
        cx.notify();
    }

    /// The review dialog's Apply: run the changes, and stop asking if "Don't
    /// ask again" is ticked. (Cancel / Esc leave the setting alone, ticked or
    /// not — and the changes staged.)
    pub(super) fn confirm_apply(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.apply_dont_ask) {
            self.set_confirm_apply(false, cx);
        }
        self.close_modal(cx);
        self.apply_pending(tab_id, cx);
    }

    /// Execute a tab's staged edits in a single transaction, then reload it:
    /// the same query again, so its filter, sort and page stay. The tab is
    /// locked like a run meanwhile (loader over the grid, no editing); Stop
    /// rolls the batch back and stages it again.
    pub(super) fn apply_pending(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let (target, edits, reload) = {
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            if tab.pending.is_empty() || tab.running {
                return;
            }
            let Some(target) = tab.edit_target.clone() else {
                return;
            };
            let edits = std::mem::take(&mut tab.pending);
            (target, edits, tab.last_sql.clone())
        };
        let Some(session) = self.tab_session(tab_id) else {
            // No connection: put the edits back so they aren't lost.
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.pending = edits;
            }
            return;
        };
        let Some(gen) = self.begin_run(tab_id, Busy::Applying(edits.len())) else {
            return;
        };
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.applying = Some(edits.clone());
        }
        self.status = "Applying…".into();
        let db = self.db.clone();
        let fut = async move {
            let out = db.apply_edits(session, &target, &edits).await;
            (out, target, edits)
        };
        self.spawn_db(cx, fut, move |this, (out, target, edits), cx| {
            // What ran: its own transaction, or a savepoint in the session's.
            let sql = skimrow_db::build_batch(&target, &edits, out.in_transaction)
                .ok()
                .flatten()
                .unwrap_or_default();
            let current = this.current_run(tab_id, gen).is_some();
            let Some(tab) = this.tab_mut(tab_id) else {
                return;
            };
            if current {
                tab.running = false;
            }
            let since = tab.busy_since;
            let status = match out.result {
                Ok(()) => {
                    this.log.push(&sql, true);
                    if let Some(tab) = this.tab_mut(tab_id) {
                        // Even after a Stop (the COMMIT beat the cancel): they're
                        // in, so they must not stay staged to be sent twice.
                        tab.applying = None;
                        if !current {
                            tab.pending.clear();
                        }
                        tab.edited_cells.clear();
                        tab.deleted_rows.clear();
                        tab.history.clear();
                        // Rows came or went: the pager's count is stale.
                        if edits.iter().any(|e| !matches!(e, RowEdit::Update { .. })) {
                            tab.total_rows = None;
                        }
                    }
                    if let Some(s) = reload {
                        this.chain_run(tab_id, since, cx, |this, cx| this.run_sql(tab_id, s, cx));
                    }
                    if out.in_transaction {
                        format!(
                            "Applied {} in the open transaction (not committed yet)",
                            changes(edits.len())
                        )
                    } else {
                        format!("Applied {} change(s)", edits.len())
                    }
                }
                // Stopped: Stop has staged them again already.
                Err(_) if !current => return,
                Err(e) => {
                    // Keep the edits staged so the user can fix and retry.
                    if let Some(tab) = this.tab_mut(tab_id) {
                        tab.applying = None;
                        tab.pending = edits;
                    }
                    this.log.push(&sql, false);
                    format!("Apply failed: {e}")
                }
            };
            this.status = status;
        });
        cx.notify();
    }

    /// Primary-key (name, value AS LOADED) pairs for loaded row `row` of
    /// `tab_id`: what its staged UPDATE / DELETE address it by, whatever its
    /// key cells were edited to since (the statements merge a row's UPDATEs
    /// into one, so the loaded key is right for all of them — and editing a
    /// key cell back finds the UPDATE it staged). `None` past the loaded rows.
    pub(super) fn row_pk(
        &self,
        tab_id: u64,
        row: usize,
        target: &EditTarget,
    ) -> Option<Vec<(String, CellValue)>> {
        let tab = self.tab(tab_id)?;
        let r = tab.orig_rows.get(row)?;
        target
            .pk_columns
            .iter()
            .map(|pk| {
                let idx = tab
                    .edit_cols
                    .iter()
                    .position(|c| c.as_deref() == Some(pk.as_str()))?;
                Some((pk.clone(), r.get(idx).cloned().unwrap_or(CellValue::Null)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn single_click_selects_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 5, cx);
                ws.set_cursor(id, 3, 1, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.current_row, Some(3));
                assert_eq!(tab.cursor, Some((3, 1)));
            })
            .unwrap();
    }

    #[gpui::test]
    fn add_row_then_save_stages_insert(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                ws.add_row(id, cx);
                let idx = ws.tab(id).unwrap().new_row_idx.expect("new row");

                // Editing the new row updates memory, not a staged statement.
                ws.begin_edit(id, idx, 0, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("7", window, cx));
                ws.commit_cell_edit(cx);
                assert!(ws.tab(id).unwrap().pending.is_empty());

                ws.begin_edit(id, idx, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("zed", window, cx));
                ws.commit_cell_edit(cx);

                ws.save_new_row(id, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                let target = ws.tab(id).unwrap().edit_target.clone().unwrap();
                let sql = ws.tab(id).unwrap().pending[0].to_sql(&target).unwrap();
                assert_eq!(
                    sql,
                    r#"INSERT INTO "public"."widget" ("id", "name") VALUES ('7', 'zed')"#
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn discard_unsaved_new_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id"]);
                load_rows(ws, id, vec![vec![CellValue::Text("1".into())]]);
                ws.add_row(id, cx);
                assert_eq!(ws.tab(id).unwrap().rows.len(), 2);
                ws.delete_current_row(id, cx); // current row is the new one → discard
                assert_eq!(ws.tab(id).unwrap().rows.len(), 1);
                assert!(ws.tab(id).unwrap().new_row_idx.is_none());
                assert!(ws.tab(id).unwrap().pending.is_empty());
            })
            .unwrap();
    }

    /// Staged statements address a row by its key AS LOADED: a key cell's
    /// change and another cell of the row go out as one UPDATE, and editing
    /// the key back finds — and drops — the change it staged.
    #[gpui::test]
    fn a_key_cell_edited_back_unstages_its_change(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 1, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                let text = |s: &str| CellValue::Text(s.into());
                ws.set_cell_value(id, 0, 0, text("100"), cx);
                ws.set_cell_value(id, 0, 1, text("b"), cx);
                assert_eq!(
                    ws.pending_statements(id),
                    vec![r#"UPDATE "public"."widget" SET "id" = '100', "name" = 'b' WHERE "id" = 'r0c0'"#]
                );

                ws.set_cell_value(id, 0, 0, text("r0c0"), cx);
                assert_eq!(
                    ws.pending_statements(id),
                    vec![r#"UPDATE "public"."widget" SET "name" = 'b' WHERE "id" = 'r0c0'"#]
                );
                assert_eq!(
                    ws.tab(id).unwrap().edited_cells,
                    HashSet::from([(0, 1)])
                );

                ws.set_cell_value(id, 0, 1, text("r0c1"), cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty(), "{:?}", tab.pending);
                assert!(tab.edited_cells.is_empty());
            })
            .unwrap();
    }

    /// A row whose key cell was changed is deleted by its loaded key (the
    /// change doesn't run), and taking the deletion back brings the change
    /// back.
    #[gpui::test]
    fn deleting_a_row_with_a_changed_key(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 2, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                ws.set_cell_value(id, 0, 0, CellValue::Text("100".into()), cx);
                let update =
                    r#"UPDATE "public"."widget" SET "id" = '100' WHERE "id" = 'r0c0'"#.to_string();

                ws.set_cursor(id, 0, 1, cx);
                ws.delete_current_row(id, cx);
                assert_eq!(
                    ws.pending_statements(id),
                    vec![r#"DELETE FROM "public"."widget" WHERE "id" = 'r0c0'"#]
                );

                ws.delete_current_row(id, cx);
                assert_eq!(ws.pending_statements(id), vec![update]);
                assert!(ws.tab(id).unwrap().deleted_rows.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn second_delete_unstages_it(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 3, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                ws.set_cursor(id, 1, 0, cx);
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.pending.len(), 1);
                assert!(tab.deleted_rows.contains(&1));
                assert!(crate::workspace::grid::row_tint(tab, 1).is_some());
                assert!(crate::workspace::grid::row_tint(tab, 0).is_none());

                // Pressed again on the same row: no second DELETE, the first goes.
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty());
                assert!(tab.deleted_rows.is_empty());
                assert!(crate::workspace::grid::row_tint(tab, 1).is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn added_row_is_tinted(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id"], 2, cx);
                editable_tab(ws, id, vec!["id"]);
                ws.add_row(id, cx);
                ws.tab_mut(id).unwrap().deleted_rows.insert(0);
                let tab = ws.tab(id).unwrap();
                let tint = crate::workspace::grid::row_tint;
                assert!(tint(tab, 2).is_some(), "the new row");
                assert!(tint(tab, 1).is_none(), "a loaded row");
                assert_ne!(tint(tab, 2), tint(tab, 0), "added ≠ deleted color");
            })
            .unwrap();
    }

    /// A 3-row editable `widget(id, name)` with the cursor on row 1; `id_default`
    /// = the key has a default (serial / identity / DEFAULT).
    fn dup_tab(
        ws: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
        id_default: bool,
    ) -> u64 {
        let id = seed_query_tab(ws, window, cx);
        seed_rows(ws, id, vec!["id", "name"], 3, cx);
        editable_tab(ws, id, vec!["id", "name"]);
        if id_default {
            ws.tab_mut(id)
                .unwrap()
                .edit_target
                .as_mut()
                .unwrap()
                .defaulted = vec!["id".into()];
        }
        ws.set_cursor(id, 1, 1, cx);
        id
    }

    fn insert_sql(ws: &Workspace, id: u64, ix: usize) -> String {
        let tab = ws.tab(id).unwrap();
        tab.pending[ix]
            .to_sql(tab.edit_target.as_ref().unwrap())
            .unwrap()
    }

    /// Shift extends the selection from where it started; a plain move
    /// collapses it to the cursor's row.
    #[gpui::test]
    fn shift_selects_a_range_of_rows(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 6, cx);
                ws.set_cursor(id, 3, 1, cx);
                ws.extend_cursor(id, 1, 0, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(selected_rows(tab), vec![1, 2, 3]);
                assert_eq!(tab.cursor, Some((1, 0)));
                assert!(in_multi_selection(tab, 2));
                assert!(!in_multi_selection(tab, 4));

                // Extending again keeps the first anchor.
                ws.extend_cursor(id, 5, 0, cx);
                assert_eq!(selected_rows(ws.tab(id).unwrap()), vec![3, 4, 5]);

                ws.set_cursor(id, 2, 0, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(selected_rows(tab), vec![2]);
                assert!(!in_multi_selection(tab, 2));
            })
            .unwrap();
    }

    /// − on several loaded rows stages a DELETE for each; again unstages them.
    #[gpui::test]
    fn minus_on_a_selection_deletes_every_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 5, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                ws.set_cursor(id, 2, 0, cx);
                ws.delete_current_row(id, cx); // row 2 alone first
                ws.set_cursor(id, 1, 0, cx);
                ws.extend_cursor(id, 3, 0, cx);
                assert_eq!(remove_rows_label(ws.tab(id).unwrap()), "Remove 3 rows");
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.pending.len(), 3, "row 2 isn't deleted twice");
                assert_eq!(tab.deleted_rows, [1, 2, 3].into_iter().collect());
                assert_eq!(selected_rows(tab), vec![1, 2, 3], "the selection stays");
                assert!(ws.status.starts_with("2 rows marked"), "{}", ws.status);

                assert_eq!(
                    remove_rows_label(ws.tab(id).unwrap()),
                    "Undo remove of 3 rows"
                );
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty());
                assert!(tab.deleted_rows.is_empty());
            })
            .unwrap();
    }

    /// A selection over loaded and added rows: DELETEs for the loaded ones,
    /// the added ones (and the unsaved new row) go with their INSERTs.
    #[gpui::test]
    fn minus_on_a_mixed_selection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.set_cursor(id, 0, 1, cx);
                ws.duplicate_row(id, cx); // row 3
                ws.set_cursor(id, 1, 1, cx);
                ws.duplicate_row(id, cx); // row 4
                ws.add_row(id, cx); // row 5, the new row
                assert_eq!(ws.tab(id).unwrap().pending.len(), 2);

                ws.set_cursor(id, 2, 1, cx);
                ws.extend_cursor(id, 5, 1, cx);
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 3);
                assert_eq!(tab.new_row_idx, None);
                assert_eq!(tab.pending.len(), 1, "one DELETE, no INSERT left");
                assert!(matches!(tab.pending[0], RowEdit::Delete { .. }));
                assert!(tab.deleted_rows.contains(&2));
                assert_eq!(tab.cursor, Some((2, 1)));
                assert_eq!(selected_rows(tab), vec![2]);
            })
            .unwrap();
    }

    /// Ctrl+D on several rows: one INSERT per row, in order, and the copies
    /// end up selected.
    #[gpui::test]
    fn duplicate_a_selection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.add_row(id, cx); // row 3, stays last
                ws.set_cursor(id, 0, 1, cx);
                ws.extend_cursor(id, 1, 1, cx);
                assert_eq!(duplicate_label(ws.tab(id).unwrap()), "Duplicate 2 rows");
                ws.duplicate_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 6);
                assert_eq!(tab.rows[3][1], CellValue::Text("r0c1".into()));
                assert_eq!(tab.rows[4][1], CellValue::Text("r1c1".into()));
                assert_eq!(tab.new_row_idx, Some(5));
                assert_eq!(insert_slot(tab, 3), Some(0));
                assert_eq!(insert_slot(tab, 4), Some(1));
                assert_eq!(selected_rows(tab), vec![3, 4]);
                assert!(ws.status.starts_with("2 rows duplicated"), "{}", ws.status);
                assert_eq!(
                    insert_sql(ws, id, 1),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('r1c1')"#
                );
            })
            .unwrap();
    }

    /// Duplicate = a staged INSERT at once, drawn as an added row after the
    /// loaded ones; the key is left to its default, the rest copied.
    #[gpui::test]
    fn duplicate_stages_an_insert_without_the_key(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.duplicate_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 4);
                assert_eq!(
                    tab.rows[3],
                    [CellValue::Null, CellValue::Text("r1c1".into())]
                );
                assert_eq!(tab.cursor, Some((3, 1)), "the cursor goes to the copy");
                assert!(crate::workspace::grid::row_tint(tab, 3).is_some());
                assert_eq!(
                    insert_sql(ws, id, 0),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('r1c1')"#
                );
                assert!(ws.status.starts_with("Row duplicated"), "{}", ws.status);

                // Apply goes ahead: the server fills the key in.
                ws.request_apply(id, cx);
                assert_eq!(ws.modal, Some(Modal::ConfirmApply(id)));
            })
            .unwrap();
    }

    /// A key with no default starts empty too, and Apply refuses (pointing at
    /// the cell) until it's typed; typing it rewrites the staged INSERT.
    #[gpui::test]
    fn duplicate_key_without_default_must_be_filled(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, false);
                ws.duplicate_row(id, cx);
                assert!(ws.status.contains(r#"fill "id""#), "{}", ws.status);
                ws.set_cursor(id, 0, 1, cx);

                ws.request_apply(id, cx);
                assert_ne!(ws.modal, Some(Modal::ConfirmApply(id)));
                assert!(ws.status.starts_with(r#"Fill "id""#), "{}", ws.status);
                assert_eq!(ws.tab(id).unwrap().cursor, Some((3, 0)));

                ws.begin_edit(id, 3, 0, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("9", window, cx));
                ws.commit_cell_edit(cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.pending.len(), 1, "rewritten, not a second change");
                assert!(tab.edited_cells.is_empty());
                assert_eq!(
                    insert_sql(ws, id, 0),
                    r#"INSERT INTO "public"."widget" ("id", "name") VALUES ('9', 'r1c1')"#
                );
                ws.request_apply(id, cx);
                assert_eq!(ws.modal, Some(Modal::ConfirmApply(id)));
            })
            .unwrap();
    }

    /// Emptying a cell of an added row leaves that column out of its INSERT.
    #[gpui::test]
    fn emptying_a_cell_of_an_added_row_leaves_it_out(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.duplicate_row(id, cx);
                ws.begin_edit(id, 3, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                ws.commit_cell_edit(cx);
                assert_eq!(ws.tab(id).unwrap().rows[3][1], CellValue::Null);
                assert_eq!(
                    insert_sql(ws, id, 0),
                    r#"INSERT INTO "public"."widget" DEFAULT VALUES"#
                );
            })
            .unwrap();
    }

    /// − on an added row drops it and its INSERT — and only those: the other
    /// added rows still map to their own INSERTs.
    #[gpui::test]
    fn minus_on_an_added_row_unstages_it(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.duplicate_row(id, cx); // row 3, copy of row 1
                ws.set_cursor(id, 2, 1, cx);
                ws.duplicate_row(id, cx); // row 4, copy of row 2
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("x", window, cx));
                ws.commit_cell_edit(cx); // an UPDATE of row 0
                assert_eq!(ws.tab(id).unwrap().pending.len(), 3);

                ws.set_cursor(id, 3, 1, cx);
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 4);
                assert_eq!(tab.pending.len(), 2);
                assert!(tab.deleted_rows.is_empty(), "no DELETE for an added row");
                assert_eq!(tab.cursor, Some((3, 1)), "on the row that moved up");
                let slot = insert_slot(tab, 3).expect("the second copy");
                assert_eq!(
                    insert_sql(ws, id, slot),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('r2c1')"#
                );
                assert!(ws.status.starts_with("Added row removed"), "{}", ws.status);
            })
            .unwrap();
    }

    /// Save row stages the new row once and turns it into an added row.
    #[gpui::test]
    fn save_row_stages_once(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.add_row(id, cx);
                ws.add_row(id, cx); // goes back to the open one
                assert_eq!(ws.tab(id).unwrap().rows.len(), 4);
                ws.begin_edit(id, 3, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("n", window, cx));
                ws.commit_cell_edit(cx);
                ws.save_new_row(id, cx);
                ws.save_new_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.pending.len(), 1);
                assert_eq!(tab.new_row_idx, None);
                assert_eq!(insert_slot(tab, 3), Some(0));
            })
            .unwrap();
    }

    /// With a new row open, a copy goes in before it (the new row stays last),
    /// so each added row still maps to its own INSERT once that is saved.
    #[gpui::test]
    fn duplicate_goes_before_an_open_new_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.add_row(id, cx); // row 3
                ws.set_cursor(id, 0, 1, cx);
                ws.duplicate_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.new_row_idx, Some(4));
                assert_eq!(tab.rows[3][1], CellValue::Text("r0c1".into()));
                assert_eq!(insert_slot(tab, 3), Some(0));
                assert_eq!(insert_slot(tab, 4), None, "the new row isn't staged");

                ws.begin_edit(id, 4, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("n", window, cx));
                ws.commit_cell_edit(cx);
                ws.save_new_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(insert_slot(tab, 4), Some(1));
                assert_eq!(
                    insert_sql(ws, id, 1),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('n')"#
                );
            })
            .unwrap();
    }

    /// Computed and always-identity columns are never written: a copy leaves
    /// them out, and they can't be edited.
    #[gpui::test]
    fn generated_columns_are_left_to_the_database(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name", "total"], 2, cx);
                editable_tab(ws, id, vec!["id", "name", "total"]);
                {
                    let t = ws.tab_mut(id).unwrap().edit_target.as_mut().unwrap();
                    t.defaulted = vec!["id".into(), "total".into()];
                    t.generated = vec!["total".into()];
                    t.identity_always = vec!["id".into()];
                }
                ws.set_cursor(id, 0, 0, cx);
                ws.duplicate_row(id, cx);
                assert_eq!(
                    ws.tab(id).unwrap().rows[2],
                    [
                        CellValue::Null,
                        CellValue::Text("r0c1".into()),
                        CellValue::Null
                    ]
                );
                assert_eq!(
                    insert_sql(ws, id, 0),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('r0c1')"#
                );
                for col in [0, 2] {
                    ws.begin_edit(id, 0, col, window, cx);
                    assert_eq!(ws.tab(id).unwrap().editing, None);
                    assert!(ws.status.contains("filled in by the database"));
                }
            })
            .unwrap();
    }

    /// Nothing to copy from: no editable result, or no row selected.
    #[gpui::test]
    fn duplicate_needs_a_row_of_an_editable_result(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id"], 2, cx);
                ws.set_cursor(id, 0, 0, cx);
                ws.duplicate_row(id, cx); // not editable
                assert!(ws.tab(id).unwrap().pending.is_empty());
                assert_eq!(ws.tab(id).unwrap().rows.len(), 2);
            })
            .unwrap();
    }

    /// Copy puts the cell's value on the clipboard (NULL = empty); paste stages
    /// it into another cell like a typed edit.
    #[gpui::test]
    fn copy_and_paste_a_cell(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.copy_cell(id, 2, 1, cx);
                assert_eq!(
                    cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
                    Some("r2c1")
                );
                ws.paste_cell(id, 0, 1, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.cursor, Some((0, 1)));
                assert_eq!(tab.rows[0][1], CellValue::Text("r2c1".into()));
                assert!(tab.edited_cells.contains(&(0, 1)));
                assert_eq!(
                    ws.pending_statements(id),
                    [r#"UPDATE "public"."widget" SET "name" = 'r2c1' WHERE "id" = 'r0c0'"#]
                );

                ws.tab_mut(id).unwrap().rows[1][1] = CellValue::Null;
                ws.copy_cell(id, 1, 1, cx);
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|c| c.text())
                        .unwrap_or_default(),
                    ""
                );
            })
            .unwrap();
    }

    /// One spreadsheet cell comes with a trailing line break, which isn't part
    /// of the value; text of several lines is pasted as it is; empty = NULL.
    #[test]
    fn pasted_text_as_a_value() {
        let text = |s: &str| CellValue::Text(s.into());
        assert_eq!(pasted_value("abc\r\n".into()), text("abc"));
        assert_eq!(pasted_value("abc\n".into()), text("abc"));
        assert_eq!(pasted_value("a\nb\n".into()), text("a\nb\n"));
        assert_eq!(pasted_value("".into()), CellValue::Null);
        assert_eq!(pasted_value("\n".into()), CellValue::Null);
    }

    /// Paste into an added row rewrites its INSERT; a cell no edit may write
    /// (here: not editable at all) takes nothing.
    #[gpui::test]
    fn paste_into_added_row_and_refusals(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.duplicate_row(id, cx);
                cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
                ws.paste_cell(id, 3, 1, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                assert_eq!(
                    insert_sql(ws, id, 0),
                    r#"INSERT INTO "public"."widget" ("name") VALUES ('pasted')"#
                );

                ws.tab_mut(id).unwrap().edit_cols[1] = None;
                ws.paste_cell(id, 0, 1, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                assert_eq!(ws.status, "This cell can't be edited");
            })
            .unwrap();
    }

    /// The remove item says what it will do to that row.
    #[gpui::test]
    fn remove_label_follows_the_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = dup_tab(ws, window, cx, true);
                ws.duplicate_row(id, cx); // row 3
                ws.add_row(id, cx); // row 4
                ws.set_cursor(id, 0, 0, cx);
                ws.delete_current_row(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(remove_label(tab, 0), "Undo remove");
                assert_eq!(remove_label(tab, 1), "Remove row");
                assert_eq!(remove_label(tab, 3), "Remove added row");
                assert_eq!(remove_label(tab, 4), "Discard new row");
            })
            .unwrap();
    }

    #[gpui::test]
    fn inline_edit_stages_update_sql(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                load_rows(
                    ws,
                    id,
                    vec![vec![
                        CellValue::Text("1".into()),
                        CellValue::Text("alpha".into()),
                    ]],
                );

                ws.begin_edit(id, 0, 1, window, cx);
                assert_eq!(ws.tab(id).unwrap().editing, Some((0, 1)));
                ws.cell_input
                    .update(cx, |inp, cx| inp.set_value("beta", window, cx));
                ws.commit_cell_edit(cx);

                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                let target = ws.tab(id).unwrap().edit_target.clone().unwrap();
                let sql = ws.tab(id).unwrap().pending[0].to_sql(&target).unwrap();
                assert_eq!(
                    sql,
                    r#"UPDATE "public"."widget" SET "name" = 'beta' WHERE "id" = '1'"#
                );
                // Optimistic update reflects in the grid before Apply.
                assert_eq!(
                    ws.tab(id).unwrap().rows[0][1],
                    CellValue::Text("beta".into())
                );
            })
            .unwrap();
    }

    /// Moving to another cell (single click → `set_cursor`, double click →
    /// `begin_edit`) stages the edit in progress, exactly like Enter. Cell-to-cell
    /// moves never blur (one shared `cell_input`), so this must happen explicitly.
    #[gpui::test]
    fn moving_to_another_cell_commits_the_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                load_rows(
                    ws,
                    id,
                    vec![
                        vec![CellValue::Text("1".into()), CellValue::Text("a".into())],
                        vec![CellValue::Text("2".into()), CellValue::Text("b".into())],
                    ],
                );

                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("x", window, cx));
                // Double-click another cell: no commit call in between.
                ws.begin_edit(id, 1, 1, window, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                assert_eq!(ws.tab(id).unwrap().rows[0][1], CellValue::Text("x".into()));
                assert_eq!(ws.tab(id).unwrap().editing, Some((1, 1)));

                ws.cell_input
                    .update(cx, |i, cx| i.set_value("y", window, cx));
                // Single-click a third cell.
                ws.set_cursor(id, 0, 0, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 2);
                assert!(ws.tab(id).unwrap().editing.is_none());
            })
            .unwrap();
    }

    /// Esc discards: nothing is staged and the grid keeps the loaded value.
    #[gpui::test]
    fn escape_discards_the_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                load_rows(
                    ws,
                    id,
                    vec![vec![
                        CellValue::Text("1".into()),
                        CellValue::Text("alpha".into()),
                    ]],
                );

                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("beta", window, cx));
                ws.cancel_cell_edit(cx);
                assert!(ws.tab(id).unwrap().editing.is_none());
                assert!(ws.tab(id).unwrap().pending.is_empty());
                assert_eq!(
                    ws.tab(id).unwrap().rows[0][1],
                    CellValue::Text("alpha".into())
                );
                // The blur that follows the input unmounting must stage nothing.
                ws.commit_cell_edit(cx);
                assert!(ws.tab(id).unwrap().pending.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn multiple_edits_accumulate_into_one_batch(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                load_rows(
                    ws,
                    id,
                    vec![
                        vec![CellValue::Text("1".into()), CellValue::Text("a".into())],
                        vec![CellValue::Text("2".into()), CellValue::Text("b".into())],
                    ],
                );

                // Edit two different rows; both stage without replacing each other.
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("x", window, cx));
                ws.commit_cell_edit(cx);
                ws.begin_edit(id, 1, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("y", window, cx));
                ws.commit_cell_edit(cx);

                assert_eq!(ws.tab(id).unwrap().pending.len(), 2);
                // Shown for review as just the changes — the BEGIN / COMMIT
                // they run inside stays out of sight.
                assert_eq!(
                    ws.pending_statements(id),
                    [
                        r#"UPDATE "public"."widget" SET "name" = 'x' WHERE "id" = '1'"#,
                        r#"UPDATE "public"."widget" SET "name" = 'y' WHERE "id" = '2'"#,
                    ]
                );
            })
            .unwrap();
    }

    /// Stage one UPDATE on a fresh editable Query tab; returns its id.
    fn staged_change(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> u64 {
        let id = seed_query_tab(ws, window, cx);
        editable_tab(ws, id, vec!["id", "name"]);
        load_rows(
            ws,
            id,
            vec![vec![
                CellValue::Text("1".into()),
                CellValue::Text("a".into()),
            ]],
        );
        ws.begin_edit(id, 0, 1, window, cx);
        ws.cell_input
            .update(cx, |i, cx| i.set_value("b", window, cx));
        ws.commit_cell_edit(cx);
        id
    }

    /// Apply (button / Ctrl+S) shows the statements first; Cancel keeps the
    /// changes staged and the setting alone, even with "Don't ask again" ticked.
    #[gpui::test]
    fn apply_asks_first_and_cancel_keeps_the_changes(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_change(ws, window, cx);
                ws.request_apply(id, cx);
                assert_eq!(ws.modal, Some(Modal::ConfirmApply(id)));
                assert!(!ws.apply_dont_ask, "the box starts unticked");

                ws.apply_dont_ask = true;
                ws.close_modal(cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                assert!(ws.settings.confirm_apply);

                // Asking again starts with the box unticked again.
                ws.request_apply(id, cx);
                assert!(!ws.apply_dont_ask);
            })
            .unwrap();
    }

    /// The cell still being typed into is part of what Apply shows.
    #[gpui::test]
    fn apply_stages_the_cell_being_edited(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                load_rows(
                    ws,
                    id,
                    vec![vec![
                        CellValue::Text("1".into()),
                        CellValue::Text("a".into()),
                    ]],
                );
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("b", window, cx));

                ws.apply_active(window, cx);
                assert_eq!(ws.tab(id).unwrap().editing, None);
                assert_eq!(ws.pending_statements(id).len(), 1);
                assert_eq!(ws.modal, Some(Modal::ConfirmApply(id)));
            })
            .unwrap();
    }

    /// "Don't ask again" counts only with Apply: it turns the review off, and
    /// from then on Apply runs at once (here: no connection, so the changes
    /// are put back for a retry, and no dialog opens).
    #[gpui::test]
    fn dont_ask_again_applies_directly_next_time(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_change(ws, window, cx);
                ws.request_apply(id, cx);
                ws.apply_dont_ask = true;
                ws.confirm_apply(id, cx);
                assert_eq!(ws.modal, None);
                assert!(!ws.settings.confirm_apply);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1, "kept for a retry");

                ws.request_apply(id, cx);
                assert_eq!(ws.modal, None, "no review once turned off");
            })
            .unwrap();
    }

    /// Nothing staged: Apply has nothing to show.
    #[gpui::test]
    fn apply_with_nothing_staged_opens_nothing(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.request_apply(id, cx);
                assert_ne!(ws.modal, Some(Modal::ConfirmApply(id)));
            })
            .unwrap();
    }

    #[gpui::test]
    fn revert_to_original_drops_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                {
                    let tab = ws.tab_mut(id).unwrap();
                    tab.rows = vec![vec![
                        CellValue::Text("1".into()),
                        CellValue::Text("alpha".into()),
                    ]];
                    tab.orig_rows = tab.rows.clone();
                }

                // Edit to a new value: stages + marks the cell.
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("beta", window, cx));
                ws.commit_cell_edit(cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                assert!(ws.tab(id).unwrap().edited_cells.contains(&(0, 1)));

                // Edit back to the original value: the staged edit is dropped and
                // the cell is no longer marked.
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("alpha", window, cx));
                ws.commit_cell_edit(cx);
                assert!(
                    ws.tab(id).unwrap().pending.is_empty(),
                    "edit reverted → no pending"
                );
                assert!(!ws.tab(id).unwrap().edited_cells.contains(&(0, 1)));
                assert_eq!(
                    ws.tab(id).unwrap().rows[0][1],
                    CellValue::Text("alpha".into())
                );
            })
            .unwrap();
    }

    /// A tab with one staged change, ready to Apply over a connection.
    fn staged_tab(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> u64 {
        let id = seed_query_tab(ws, window, cx);
        ws.conn = Some(1);
        seed_rows(ws, id, vec!["id", "name"], 2, cx);
        editable_tab(ws, id, vec!["id", "name"]);
        let tab = ws.tab_mut(id).unwrap();
        tab.last_sql = Some("SELECT * FROM widget".into());
        tab.pending = vec![RowEdit::Update {
            pk: vec![("id".into(), CellValue::Text("r0c0".into()))],
            set: vec![("name".into(), CellValue::Text("x".into()))],
        }];
        tab.edited_cells.insert((0, 1));
        id
    }

    /// Apply locks the tab like a run (loader, no editing, no second Apply);
    /// Stop stages the changes again at once — and if the COMMIT beat the
    /// cancel after all, they're dropped rather than left to be sent twice.
    #[gpui::test]
    fn apply_locks_the_tab_and_stop_restages(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                let id = staged_tab(ws, window, cx);
                ws.apply_pending(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.running);
                assert_eq!(tab.busy, Busy::Applying(1));
                assert_eq!(tab.loader(), Some(Loader::OverData));
                assert!(tab.pending.is_empty());
                // Locked: no cell editing, no re-run.
                ws.begin_edit(id, 0, 1, window, cx);
                assert!(ws.tab(id).unwrap().editing.is_none());
                assert!(ws.refuse_if_running(id, cx));
                assert!(ws.status.contains("being applied"), "{}", ws.status);
                ws.cancel_tab(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(!tab.running);
                assert_eq!(tab.pending.len(), 1);
                assert!(ws.status.contains("still staged"), "{}", ws.status);
                id
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(unserved.answer_applies(Ok(())), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _w, _| {
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty() && tab.edited_cells.is_empty());
                assert!(tab.applying.is_none());
                // …and it reloads.
                assert!(tab.running && tab.busy == Busy::Running);
            })
            .unwrap();
    }

    /// A failed Apply frees the tab and keeps the changes staged for a retry.
    #[gpui::test]
    fn failed_apply_keeps_the_changes(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                let id = staged_tab(ws, window, cx);
                ws.apply_pending(id, cx);
                id
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            unserved.answer_applies(Err(skimrow_db::DbError::Query("nope".into()))),
            1
        );
        cx.run_until_parked();
        window
            .update(cx, |ws, _w, _| {
                let tab = ws.tab(id).unwrap();
                assert!(!tab.running);
                assert_eq!(tab.pending.len(), 1);
                assert!(tab.edited_cells.contains(&(0, 1)));
                assert!(ws.status.starts_with("Apply failed"), "{}", ws.status);
            })
            .unwrap();
    }
}
