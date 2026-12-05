//! Undo / redo of a tab's staged changes (Ctrl+Z / Ctrl+Y): cell edits and
//! pastes, the new row and Save row, duplicated rows, rows marked for deletion
//! and taken back, added rows removed. Each tab keeps its own history, and one
//! action is one step however many rows it touched.
//!
//! A step is a snapshot of the tab's staged-change state — not an inverse
//! operation: the actions keep several structures in step (`pending`, the
//! added rows that map to its INSERTs by position, the cell / row marks), and
//! putting all of them back at once can't get them out of step. It's compact:
//! of the loaded rows only the cells an edit changed are kept, the rest equal
//! `orig_rows`.
//!
//! The history lives as long as the rows it describes: a new result (Refresh,
//! Run, a sort, a page, Apply's reload) forgets it — applied changes are in
//! the database and can't be taken back from here.

use super::select::RowSel;
use super::*;

/// Steps kept per tab; the oldest go first.
const MAX_STEPS: usize = 100;

/// A tab's staged-change state: what an undo / redo step puts back.
#[derive(Clone, Debug, PartialEq)]
struct EditState {
    /// Cells of the loaded rows an edit changed, with their values.
    cells: HashMap<(usize, usize), CellValue>,
    edited_cells: HashSet<(usize, usize)>,
    /// The rows after the loaded ones: staged INSERTs, then the unsaved new row.
    added: Vec<Vec<CellValue>>,
    pending: Vec<RowEdit>,
    deleted_rows: HashSet<usize>,
    new_row_idx: Option<usize>,
}

/// Where the cursor stood, and the selection.
type Spot = (Option<(usize, usize)>, RowSel);

#[derive(Clone, Debug)]
struct Step {
    /// What the action did, in lower case ("remove 3 rows"): the status line
    /// names it.
    label: String,
    /// On the undo stack the state BEFORE the action, on the redo stack the
    /// state AFTER it.
    state: EditState,
    /// The cursor before and after the action: undo puts the first back,
    /// redo the second — either way it lands on what changed.
    before: Spot,
    after: Spot,
}

/// One tab's undo / redo stacks.
#[derive(Debug, Default)]
pub(crate) struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// An action is being recorded: one it runs inside isn't a step of its own.
    recording: bool,
}

impl History {
    /// Forget every step (the rows they describe are gone).
    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// A new action: it can be undone, and what was undone before it can no
    /// longer be redone.
    fn record(&mut self, step: Step) {
        self.undo.push(step);
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
}

impl Tab {
    /// How many of the rows are the loaded ones (the rest were added).
    fn loaded_rows(&self) -> usize {
        self.orig_rows.len().min(self.rows.len())
    }

    fn edit_state(&self) -> EditState {
        let loaded = self.loaded_rows();
        EditState {
            cells: self
                .edited_cells
                .iter()
                .filter(|(r, _)| *r < loaded)
                .filter_map(|&(r, c)| Some(((r, c), self.rows.get(r)?.get(c)?.clone())))
                .collect(),
            edited_cells: self.edited_cells.clone(),
            added: self.rows[loaded..].to_vec(),
            pending: self.pending.clone(),
            deleted_rows: self.deleted_rows.clone(),
            new_row_idx: self.new_row_idx,
        }
    }

    /// Make `state` the tab's staged-change state.
    fn put_back(&mut self, state: EditState) {
        let loaded = self.loaded_rows();
        // The loaded rows as they were loaded, then the state's edits on them.
        for &(r, c) in &self.edited_cells {
            if r >= loaded {
                continue;
            }
            if let (Some(cell), Some(orig)) = (self.rows[r].get_mut(c), self.orig_rows[r].get(c)) {
                *cell = orig.clone();
            }
        }
        self.rows.truncate(loaded);
        for ((r, c), value) in state.cells {
            if let Some(cell) = self.rows.get_mut(r).and_then(|row| row.get_mut(c)) {
                *cell = value;
            }
        }
        self.rows.extend(state.added);
        self.edited_cells = state.edited_cells;
        self.pending = state.pending;
        self.deleted_rows = state.deleted_rows;
        self.new_row_idx = state.new_row_idx;
        self.editing = None;
        self.editing_multi = false;
    }

    fn spot(&self) -> Spot {
        (self.cursor, self.sel.clone())
    }

    /// Whether Ctrl+Z / Ctrl+Y has anything to take back / do again.
    pub(super) fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }
}

impl Workspace {
    /// Run `action` — a change to `tab_id`'s staged edits — as one undo step
    /// called `label` (lower case). A cell still being edited is staged first,
    /// as a step of its own. An action that changed nothing (refused, or with
    /// nothing to do) leaves no step; one that did clears what Redo had.
    pub(super) fn undoable<R>(
        &mut self,
        tab_id: u64,
        label: impl Into<String>,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        if self.tab(tab_id).is_none_or(|t| t.history.recording) {
            return action(self, cx);
        }
        self.commit_cell_edit(cx);
        let before = self.tab_mut(tab_id).map(|tab| {
            tab.history.recording = true;
            (tab.edit_state(), tab.spot())
        });
        let out = action(self, cx);
        if let (Some((state, spot)), Some(tab)) = (before, self.tab_mut(tab_id)) {
            tab.history.recording = false;
            if tab.edit_state() != state {
                let after = tab.spot();
                tab.history.record(Step {
                    label: label.into(),
                    state,
                    before: spot,
                    after,
                });
            }
        }
        out
    }

    /// Ctrl+Z: take back the tab's last staged change.
    pub(super) fn undo_edit(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.step_history(tab_id, false, cx);
    }

    /// Ctrl+Y / Ctrl+Shift+Z: make the last change taken back again.
    pub(super) fn redo_edit(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.step_history(tab_id, true, cx);
    }

    fn step_history(&mut self, tab_id: u64, redo: bool, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx) {
            return;
        }
        // A cell still being typed into is a change too: staged first, it's
        // what Undo takes back (and it leaves nothing to redo).
        self.commit_cell_edit(cx);
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        let popped = if redo {
            tab.history.redo.pop()
        } else {
            tab.history.undo.pop()
        };
        let Some(step) = popped else {
            self.status = if redo {
                "Nothing to redo"
            } else {
                "Nothing to undo"
            }
            .into();
            cx.notify();
            return;
        };
        // The state it leaves goes on the other stack, to come back to.
        let Step {
            label,
            state,
            before,
            after,
        } = step;
        let spot = if redo { after.clone() } else { before.clone() };
        let back = Step {
            label: label.clone(),
            state: tab.edit_state(),
            before,
            after,
        };
        if redo {
            tab.history.undo.push(back);
        } else {
            tab.history.redo.push(back);
        }
        tab.put_back(state);
        let n = tab.pending.len();
        self.refresh_table(tab_id, cx);
        self.put_cursor(tab_id, spot, cx);
        let done = if redo { "Redone" } else { "Undone" };
        self.status = match n {
            0 => format!("{done}: {label} — nothing staged"),
            n => format!("{done}: {label} — {} staged", edit::changes(n)),
        };
        cx.notify();
    }

    /// Put the cursor and the selection back where a step had them.
    fn put_cursor(&mut self, tab_id: u64, (cursor, sel): Spot, cx: &mut Context<Self>) {
        let Some((row, col)) = cursor else {
            let Some(tab) = self.tab_mut(tab_id) else {
                return;
            };
            tab.cursor = None;
            tab.current_row = None;
            tab.sel = RowSel::default();
            let table = tab.table.clone();
            table.update(cx, |ts, cx| ts.clear_selection(cx));
            return;
        };
        self.set_cursor(tab_id, row, col, cx);
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.sel = sel;
        // Ctrl+click had taken the cursor's row out: no highlight on it.
        let lit = tab
            .cursor
            .is_some_and(|(r, _)| tab.sel.contains(r, tab.rows.len(), r));
        let table = tab.table.clone();
        table.update(cx, |ts, cx| {
            if !lit {
                ts.clear_selection(cx);
            }
            // Into view even when the row was already the selected one (the
            // widget scrolls only on a change) but scrolled away since.
            ts.scroll_to_row(row, cx);
        });
    }

    /// The undo / redo keys and palette entries: the active tab's history.
    pub(super) fn undo_active(&mut self, redo: bool, cx: &mut Context<Self>) {
        match self.active_id() {
            Some(id) if redo => self.redo_edit(id, cx),
            Some(id) => self.undo_edit(id, cx),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::edit::{insert_slot, selected_rows};
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// A 4-row editable `widget(id, name)` whose key has a default, cursor on
    /// row 1.
    fn tab_4(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> u64 {
        let id = seed_query_tab(ws, window, cx);
        seed_rows(ws, id, vec!["id", "name"], 4, cx);
        editable_tab(ws, id, vec!["id", "name"]);
        ws.tab_mut(id)
            .unwrap()
            .edit_target
            .as_mut()
            .unwrap()
            .defaulted = vec!["id".into()];
        ws.set_cursor(id, 1, 1, cx);
        id
    }

    fn type_into(
        ws: &mut Workspace,
        id: u64,
        (row, col): (usize, usize),
        text: &str,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        ws.begin_edit(id, row, col, window, cx);
        ws.cell_input
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        ws.commit_cell_edit(cx);
    }

    fn text(s: &str) -> CellValue {
        CellValue::Text(s.into())
    }

    /// Everything undo / redo restores, to compare whole states.
    fn state(ws: &Workspace, id: u64) -> EditState {
        ws.tab(id).unwrap().edit_state()
    }

    /// A cell edit comes back out and goes back in, with its UPDATE and mark;
    /// the cursor returns to the cell.
    #[gpui::test]
    fn undo_and_redo_a_cell_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                type_into(ws, id, (2, 1), "x", window, cx);
                ws.set_cursor(id, 0, 0, cx);

                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows[2][1], text("r2c1"));
                assert!(tab.pending.is_empty() && tab.edited_cells.is_empty());
                assert_eq!(tab.cursor, Some((2, 1)), "back on the edited cell");
                assert_eq!(ws.status, r#"Undone: edit of "name" — nothing staged"#);
                assert!(!tab.can_undo() && tab.can_redo());

                ws.redo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows[2][1], text("x"));
                assert!(tab.edited_cells.contains(&(2, 1)));
                assert_eq!(
                    ws.pending_statements(id),
                    [r#"UPDATE "public"."widget" SET "name" = 'x' WHERE "id" = 'r2c0'"#]
                );
                assert!(ws.status.starts_with("Redone: edit of"), "{}", ws.status);
                assert!(tab.can_undo() && !tab.can_redo());

                ws.redo_edit(id, cx);
                assert_eq!(ws.status, "Nothing to redo");
            })
            .unwrap();
    }

    /// Two edits of the same cell are two steps: the first undo goes back to
    /// the first edit's value (with its UPDATE), not to the loaded one.
    #[gpui::test]
    fn re_edits_of_one_cell_undo_one_at_a_time(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                type_into(ws, id, (0, 1), "a", window, cx);
                type_into(ws, id, (0, 1), "b", window, cx);
                ws.undo_edit(id, cx);
                assert_eq!(ws.tab(id).unwrap().rows[0][1], text("a"));
                assert_eq!(
                    ws.pending_statements(id),
                    [r#"UPDATE "public"."widget" SET "name" = 'a' WHERE "id" = 'r0c0'"#]
                );
                ws.undo_edit(id, cx);
                assert_eq!(ws.tab(id).unwrap().rows[0][1], text("r0c1"));
                assert!(ws.tab(id).unwrap().pending.is_empty());
                ws.undo_edit(id, cx);
                assert_eq!(ws.status, "Nothing to undo");
            })
            .unwrap();
    }

    /// Marking several rows for deletion is one step; so is taking it back.
    #[gpui::test]
    fn undo_marking_rows_for_deletion(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.extend_cursor(id, 3, 1, cx);
                ws.delete_current_row(id, cx);
                assert_eq!(ws.tab(id).unwrap().deleted_rows.len(), 3);
                ws.set_cursor(id, 0, 0, cx);

                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.deleted_rows.is_empty() && tab.pending.is_empty());
                assert_eq!(selected_rows(tab), vec![1, 2, 3], "the selection is back");
                assert_eq!(ws.status, "Undone: remove 3 rows — nothing staged");

                ws.redo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.deleted_rows, HashSet::from([1, 2, 3]));
                assert_eq!(tab.pending.len(), 3);

                // Taking the deletion back (− again) is a step too.
                ws.delete_current_row(id, cx);
                assert!(ws.tab(id).unwrap().deleted_rows.is_empty());
                ws.undo_edit(id, cx);
                assert_eq!(ws.tab(id).unwrap().deleted_rows.len(), 3);
                assert!(
                    ws.status.starts_with("Undone: restore 3 rows"),
                    "{}",
                    ws.status
                );
            })
            .unwrap();
    }

    /// Duplicated rows go and come back with their INSERTs, each added row
    /// still mapped to its own; the unsaved new row stays last throughout.
    #[gpui::test]
    fn undo_duplicate_and_add_row(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.add_row(id, cx); // row 4, the new row
                type_into(ws, id, (4, 1), "n", window, cx);
                ws.set_cursor(id, 0, 1, cx);
                ws.extend_cursor(id, 1, 1, cx);
                ws.duplicate_row(id, cx); // rows 4, 5; the new row → 6
                let dup = state(ws, id);
                assert_eq!(dup.new_row_idx, Some(6));

                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 5);
                assert_eq!(tab.new_row_idx, Some(4));
                assert_eq!(tab.rows[4][1], text("n"), "the new row keeps its value");
                assert!(tab.pending.is_empty());
                assert_eq!(selected_rows(tab), vec![0, 1]);

                ws.redo_edit(id, cx);
                assert_eq!(state(ws, id), dup);
                let tab = ws.tab(id).unwrap();
                assert_eq!(insert_slot(tab, 5), Some(1));
                assert_eq!(selected_rows(tab), vec![4, 5], "the copies selected");

                // Back past the duplicate, the value typed and the new row.
                ws.undo_edit(id, cx);
                ws.undo_edit(id, cx);
                assert_eq!(ws.tab(id).unwrap().rows[4][1], CellValue::Null);
                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 4);
                assert_eq!(tab.new_row_idx, None);
                assert_eq!(ws.status, "Undone: new row — nothing staged");
            })
            .unwrap();
    }

    /// Save row, removing an added row and a paste are steps; a new action
    /// drops what Redo had.
    #[gpui::test]
    fn save_row_remove_and_paste_are_steps(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.add_row(id, cx);
                type_into(ws, id, (4, 1), "n", window, cx);
                ws.save_new_row(id, cx);
                assert_eq!(ws.tab(id).unwrap().pending.len(), 1);
                ws.set_cursor(id, 4, 1, cx);
                ws.delete_current_row(id, cx); // the added row, with its INSERT
                assert_eq!(ws.tab(id).unwrap().rows.len(), 4);

                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.rows.len(), 5);
                assert_eq!(insert_slot(tab, 4), Some(0));
                assert!(ws.status.starts_with("Undone: remove added row"));
                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty());
                assert_eq!(tab.new_row_idx, Some(4), "unsaved again");

                cx.write_to_clipboard(ClipboardItem::new_string("p".into()));
                ws.paste_cell(id, 0, 1, cx);
                let tab = ws.tab(id).unwrap();
                assert!(!tab.can_redo(), "a new change drops the redo steps");
                assert_eq!(tab.rows[0][1], text("p"));
                ws.undo_edit(id, cx);
                assert_eq!(ws.tab(id).unwrap().rows[0][1], text("r0c1"));
                assert_eq!(ws.status, r#"Undone: paste into "name" — nothing staged"#);
            })
            .unwrap();
    }

    /// No step for what changed nothing: a refused action, a no-op, a cell
    /// edit back to the same value.
    #[gpui::test]
    fn no_step_without_a_change(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                type_into(ws, id, (0, 1), "r0c1", window, cx);
                ws.save_new_row(id, cx); // no new row
                ws.tab_mut(id).unwrap().edit_cols[1] = None;
                cx.write_to_clipboard(ClipboardItem::new_string("p".into()));
                ws.paste_cell(id, 0, 1, cx); // not writable
                assert!(!ws.tab(id).unwrap().can_undo());
            })
            .unwrap();
    }

    /// The cell still being typed into is staged first and is what Undo takes
    /// back.
    #[gpui::test]
    fn undo_stages_and_takes_back_the_open_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.set_cursor(id, 3, 1, cx);
                ws.delete_current_row(id, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("typed", window, cx));
                ws.undo_edit(id, cx);
                let tab = ws.tab(id).unwrap();
                assert_eq!(tab.editing, None);
                assert_eq!(tab.rows[0][1], text("r0c1"));
                assert!(tab.deleted_rows.contains(&3), "only the edit went");
                assert!(tab.can_redo());
            })
            .unwrap();
    }

    /// Each tab has its own history.
    #[gpui::test]
    fn history_is_per_tab(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let a = tab_4(ws, window, cx);
                ws.delete_current_row(a, cx);
                let b = tab_4(ws, window, cx);
                assert!(!ws.tab(b).unwrap().can_undo());
                ws.undo_active(false, cx); // b is active
                assert_eq!(ws.status, "Nothing to undo");
                assert!(ws.tab(a).unwrap().deleted_rows.contains(&1));
                ws.undo_edit(a, cx);
                assert!(ws.tab(a).unwrap().deleted_rows.is_empty());
            })
            .unwrap();
    }

    /// Nothing moves while the tab runs (an Apply, a reload).
    #[gpui::test]
    fn no_undo_while_running(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.delete_current_row(id, cx);
                ws.tab_mut(id).unwrap().running = true;
                ws.undo_edit(id, cx);
                assert!(ws.tab(id).unwrap().deleted_rows.contains(&1));
                assert!(ws.status.contains("Stop"), "{}", ws.status);
            })
            .unwrap();
    }

    /// Steps past the cap drop the oldest.
    #[gpui::test]
    fn history_is_capped(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                for _ in 0..MAX_STEPS + 5 {
                    ws.delete_current_row(id, cx);
                }
                assert_eq!(ws.tab(id).unwrap().history.undo.len(), MAX_STEPS);
            })
            .unwrap();
    }

    /// Undo one of two steps: there's something to undo and to redo.
    fn both_ways(ws: &mut Workspace, id: u64, cx: &mut Context<Workspace>) {
        ws.delete_current_row(id, cx);
        ws.set_cursor(id, 2, 1, cx);
        ws.delete_current_row(id, cx);
        ws.undo_edit(id, cx);
        let tab = ws.tab(id).unwrap();
        assert!(tab.can_undo() && tab.can_redo());
    }

    /// A reload (Refresh, Run, a sort, a page) forgets the history: the rows
    /// it describes are gone, the staged changes with them.
    #[gpui::test]
    fn a_reload_forgets_the_history(cx: &mut TestAppContext) {
        let (window, _unserved) = unserved_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.conn = Some(1);
                both_ways(ws, id, cx);
                ws.tab_mut(id).unwrap().base_sql = Some("SELECT * FROM widget".into());
                ws.reload_data(id, cx);
                let tab = ws.tab(id).unwrap();
                assert!(tab.pending.is_empty());
                assert!(!tab.can_undo() && !tab.can_redo());
            })
            .unwrap();
    }

    /// Applied changes are in the database: no taking them back from here. A
    /// failed Apply keeps them staged — and the history with them.
    #[gpui::test]
    fn apply_forgets_the_history(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                let id = tab_4(ws, window, cx);
                ws.conn = Some(1);
                ws.tab_mut(id).unwrap().last_sql = Some("SELECT * FROM widget".into());
                both_ways(ws, id, cx);
                ws.apply_pending(id, cx);
                id
            })
            .unwrap();
        cx.run_until_parked();
        let err = skimrow_db::DbError::Query("nope".into());
        assert_eq!(unserved.answer_applies(Err(err)), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let tab = ws.tab(id).unwrap();
                assert!(tab.can_undo() && tab.can_redo(), "failed: kept");
                ws.apply_pending(id, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(unserved.answer_applies(Ok(())), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _, _| {
                let tab = ws.tab(id).unwrap();
                assert!(!tab.can_undo() && !tab.can_redo());
            })
            .unwrap();
    }
}
