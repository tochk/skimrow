//! Row selection in the result grid, Explorer-style.
//!
//! The selection is the RANGE from an anchor to the cursor's row, plus rows
//! picked before it with Ctrl+click (Cmd+click on macOS) — [`RowSel`]. With the
//! mouse: a press selects its row (Shift = the range from the anchor, Ctrl =
//! the row in or out besides the others, Ctrl+Shift = a range added to them);
//! holding the button and moving over rows selects every row from the press to
//! the pointer, and past the grid's top / bottom edge the rows scroll by. The
//! keys' Shift+arrow selection is the same range (`Workspace::extend_cursor`).
//!
//! The drag is tracked by each row's own `on_mouse_move` (`ResultDelegate::
//! render_tr` — the fake rows filling the space under the last one too), and
//! window-wide by `view.rs`'s root while it runs: the release ends it wherever
//! it happens, and the pointer's distance past the body's edge drives the
//! scroll (`row_drag_tick`).

use super::*;
use gpui::{Pixels, Point, Task};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;

/// Tick period of the scroll past the grid's edge.
const EDGE_TICK_MS: u64 = 50;
/// Past the edge, one more row per tick for every this many pixels.
const EDGE_PX_PER_ROW: f32 = 20.0;
/// Ceiling on the rows one tick moves, so a fling to the screen edge stays
/// controllable.
const EDGE_MAX_ROWS: usize = 15;

/// Which rows of a grid are selected, besides the cursor that ends the range.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RowSel {
    /// Where the range under way starts; it runs to the cursor's row. `None` =
    /// the cursor's row alone.
    pub(crate) anchor: Option<usize>,
    /// Rows picked before that range (Ctrl+click, a Ctrl+drag), selected
    /// besides it. Empty for a plain selection.
    pub(crate) kept: BTreeSet<usize>,
    /// Ctrl+click took the cursor's row OUT: the range doesn't count, the
    /// selection is `kept` alone (never empty: the last row can't go out).
    pub(crate) range_off: bool,
}

/// How a cursor move changes the selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Select {
    /// Just the cursor's row: a click, an arrow key.
    Only,
    /// Anchor → cursor, nothing else: Shift+click / Shift+arrow, a drag.
    Extend,
    /// Anchor → cursor besides the rows picked before: a Ctrl+drag.
    Grow,
    /// Everything selected stays, plus anchor → cursor: Ctrl+Shift+click.
    AddRange,
    /// The cursor's row in or out, the others kept: Ctrl+click.
    Toggle,
}

impl RowSel {
    /// The range part with the cursor on `cursor`, of `len` rows.
    fn range(&self, cursor: usize, len: usize) -> Option<RangeInclusive<usize>> {
        if self.range_off || len == 0 {
            return None;
        }
        let anchor = self.anchor.unwrap_or(cursor).min(len - 1);
        Some(anchor.min(cursor)..=anchor.max(cursor))
    }

    pub(crate) fn contains(&self, cursor: usize, len: usize, row: usize) -> bool {
        row < len
            && (self.kept.contains(&row)
                || self.range(cursor, len).is_some_and(|r| r.contains(&row)))
    }

    /// How many rows are selected (without listing them: drawn per row).
    pub(crate) fn count(&self, cursor: usize, len: usize) -> usize {
        let kept = self.kept.range(..len);
        match self.range(cursor, len) {
            None => kept.count(),
            Some(r) => r.clone().count() + kept.filter(|&&k| !r.contains(&k)).count(),
        }
    }

    /// The selected rows, in order.
    pub(crate) fn rows(&self, cursor: usize, len: usize) -> Vec<usize> {
        let mut rows: BTreeSet<usize> = self.kept.range(..len).copied().collect();
        rows.extend(self.range(cursor, len).into_iter().flatten());
        rows.into_iter().collect()
    }

    /// The selection once the cursor goes from row `from` (None: there was no
    /// cursor) to row `to` of `len`.
    pub(crate) fn moved(&self, from: Option<usize>, to: usize, len: usize, how: Select) -> RowSel {
        let anchor = self.anchor.or(from);
        let selected = || -> BTreeSet<usize> {
            from.map(|f| self.rows(f, len).into_iter().collect())
                .unwrap_or_default()
        };
        match how {
            Select::Only => RowSel::default(),
            Select::Extend => RowSel {
                anchor,
                ..RowSel::default()
            },
            Select::Grow => RowSel {
                anchor,
                kept: self.kept.clone(),
                range_off: false,
            },
            Select::AddRange => RowSel {
                anchor,
                kept: selected(),
                range_off: false,
            },
            Select::Toggle => {
                let mut kept = selected();
                if !kept.remove(&to) {
                    // In: the others are kept, the cursor's row is the range.
                    return RowSel {
                        anchor: None,
                        kept,
                        range_off: false,
                    };
                }
                if kept.is_empty() {
                    // The only selected row stays (the grid always has one).
                    return RowSel::default();
                }
                RowSel {
                    anchor: None,
                    kept,
                    range_off: true,
                }
            }
        }
    }
}

/// A left-button drag over a grid's rows (see the module docs).
pub(crate) struct RowDrag {
    tab_id: u64,
    /// The column of the press: the cursor stays in it.
    col: usize,
    /// Ctrl / Cmd at the press: the rows passed over are added to the ones
    /// picked before (`Select::Grow`), not instead of them.
    add: bool,
    /// How far past the grid body's top (< 0) / bottom (> 0) edge the pointer
    /// is; 0 inside it.
    edge: f32,
    /// The scroll past the edge, started the first time the pointer gets there.
    ticker: Option<Task<()>>,
}

/// What the modifiers of a press on a grid row ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Press {
    pub(crate) shift: bool,
    /// Ctrl, or Cmd on macOS.
    pub(crate) ctrl: bool,
    pub(crate) clicks: usize,
}

/// Rows one tick moves with the pointer `edge` pixels past the grid's edge.
fn edge_rows(edge: f32) -> usize {
    (1 + (edge.abs() / EDGE_PX_PER_ROW) as usize).min(EDGE_MAX_ROWS)
}

/// How far `y` is past the top (< 0) / bottom (> 0) of `body`; 0 inside.
fn past_edge(y: Pixels, top: Pixels, bottom: Pixels) -> f32 {
    if y < top {
        f32::from(y - top)
    } else if y > bottom {
        f32::from(y - bottom)
    } else {
        0.0
    }
}

impl Workspace {
    /// A left press on grid row `row` (`col` None = the row-number gutter: the
    /// cursor keeps its column). Selects per the modifiers, then starts a drag
    /// that selects the rows the pointer goes over — unless the press took
    /// the row out of the selection (Ctrl on a selected row).
    pub(super) fn grid_press(
        &mut self,
        tab_id: u64,
        row: usize,
        col: Option<usize>,
        press: Press,
        cx: &mut Context<Self>,
    ) {
        self.row_drag = None;
        // The second press of a double click: the first one selected the row,
        // and the click that follows opens the editor.
        if press.clicks >= 2 && !press.shift && !press.ctrl {
            return;
        }
        let col = col.unwrap_or_else(|| self.cursor_col(tab_id, cx));
        let how = match (press.shift, press.ctrl) {
            (false, false) => Select::Only,
            (true, false) => Select::Extend,
            (true, true) => Select::AddRange,
            (false, true) => Select::Toggle,
        };
        self.place_cursor(tab_id, row, col, how, cx);
        if self
            .tab(tab_id, cx)
            .is_some_and(|t| edit::row_selected(t, row))
        {
            self.row_drag = Some(RowDrag {
                tab_id,
                col,
                add: press.ctrl,
                edge: 0.0,
                ticker: None,
            });
        }
    }

    /// The pointer, button held, is over grid row `row` (a row past the last
    /// one = the last one): the drag's range runs to there.
    pub(super) fn row_drag_over(&mut self, tab_id: u64, row: usize, cx: &mut Context<Self>) {
        let Some(drag) = self.row_drag.as_mut().filter(|d| d.tab_id == tab_id) else {
            return;
        };
        drag.edge = 0.0;
        let (col, add) = (drag.col, drag.add);
        let Some(tab) = self.tab(tab_id, cx).filter(|t| !t.edits.rows.is_empty()) else {
            return;
        };
        let row = row.min(tab.edits.rows.len() - 1);
        if tab.cursor.is_some_and(|(r, _)| r == row) {
            return;
        }
        self.place_cursor(tab_id, row, col, drag_select(add), cx);
    }

    /// Any pointer move while a drag runs (window-wide): a move without the
    /// button means its release went unseen (outside the window) — it's over;
    /// past the grid's top / bottom edge the rows start scrolling by.
    pub(super) fn row_drag_move(&mut self, at: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        if !held {
            self.end_row_drag(cx);
            return;
        }
        let Some(tab_id) = self.row_drag.as_ref().map(|d| d.tab_id) else {
            return;
        };
        let Some(body) = self.tab(tab_id, cx).map(|t| {
            t.table
                .read(cx)
                .vertical_scroll_handle
                .0
                .borrow()
                .base_handle
                .bounds()
        }) else {
            self.end_row_drag(cx);
            return;
        };
        let edge = past_edge(at.y, body.top(), body.bottom());
        self.set_drag_edge(edge, cx);
    }

    /// The pointer's distance past the grid's edge (0 = inside), which the
    /// tick scrolls by; starts the tick the first time.
    pub(super) fn set_drag_edge(&mut self, edge: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.row_drag.as_mut() else {
            return;
        };
        drag.edge = edge;
        if edge != 0.0 && drag.ticker.is_none() {
            drag.ticker = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(EDGE_TICK_MS))
                    .await;
                let alive = this
                    .update(cx, |this, cx| this.row_drag_tick(cx))
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }));
        }
    }

    /// The button went up (anywhere): the drag is over.
    pub(super) fn end_row_drag(&mut self, cx: &mut Context<Self>) {
        if self.row_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn row_dragging(&self) -> bool {
        self.row_drag.is_some()
    }

    /// One tick of the drag past the grid's edge: the range grows by a few
    /// rows that way — from the last row shown, as the pointer went past all
    /// of them — and moving the cursor scrolls its row into view. Returns
    /// false once the drag is over, which ends the ticks.
    pub(super) fn row_drag_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.row_drag.as_ref() else {
            return false;
        };
        let (tab_id, col, add, edge) = (drag.tab_id, drag.col, drag.add, drag.edge);
        let Some(tab) = self.tab(tab_id, cx) else {
            self.row_drag = None;
            return false;
        };
        let Some((cur, _)) = tab.cursor else {
            return true;
        };
        if edge == 0.0 || tab.edits.rows.is_empty() {
            return true;
        }
        let last = tab.edits.rows.len() - 1;
        let shown = tab.table.read(cx).visible_range().rows().clone();
        let step = edge_rows(edge);
        let to = if edge < 0.0 {
            let from = if shown.is_empty() {
                cur
            } else {
                cur.min(shown.start)
            };
            from.saturating_sub(step)
        } else {
            let from = cur.max(shown.end.saturating_sub(1));
            (from + step).min(last)
        };
        if to != cur {
            self.place_cursor(tab_id, to, col, drag_select(add), cx);
        }
        true
    }
}

fn drag_select(add: bool) -> Select {
    if add {
        Select::Grow
    } else {
        Select::Extend
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::edit::{self, selected_rows};
    use crate::workspace::test_support::*;
    use gpui::{px, TestAppContext};
    use std::collections::HashSet;

    fn set(rows: &[usize]) -> BTreeSet<usize> {
        rows.iter().copied().collect()
    }

    #[test]
    fn the_selection_is_the_range_plus_the_kept_rows() {
        let plain = RowSel::default();
        assert_eq!(plain.rows(4, 10), vec![4]);
        assert_eq!(plain.count(4, 10), 1);
        assert!(plain.contains(4, 10, 4) && !plain.contains(4, 10, 5));

        let range = RowSel {
            anchor: Some(7),
            ..RowSel::default()
        };
        assert_eq!(range.rows(5, 10), vec![5, 6, 7]);
        // An anchor past the rows (they shrank) is clamped to the last one.
        assert_eq!(range.rows(1, 3), vec![1, 2]);

        let picked = RowSel {
            anchor: Some(2),
            kept: set(&[0, 3, 8, 20]),
            range_off: false,
        };
        assert_eq!(
            picked.rows(4, 10),
            vec![0, 2, 3, 4, 8],
            "kept past the rows is left out"
        );
        assert_eq!(picked.count(4, 10), 5);

        let off = RowSel {
            kept: set(&[1, 6]),
            range_off: true,
            ..RowSel::default()
        };
        assert_eq!(off.rows(3, 10), vec![1, 6]);
        assert!(!off.contains(3, 10, 3), "the cursor's row was taken out");
        assert_eq!(off.count(3, 10), 2);
    }

    #[test]
    fn ctrl_click_toggles_a_row_and_keeps_the_others() {
        // Rows 2..=4 selected (anchor 2, cursor on 4); Ctrl+click on 7.
        let sel = RowSel {
            anchor: Some(2),
            ..RowSel::default()
        };
        let sel = sel.moved(Some(4), 7, 10, Select::Toggle);
        assert_eq!(sel.rows(7, 10), vec![2, 3, 4, 7]);
        // Ctrl+click on 3: out, and the cursor's row with it.
        let sel = sel.moved(Some(7), 3, 10, Select::Toggle);
        assert_eq!(sel.rows(3, 10), vec![2, 4, 7]);
        assert!(sel.range_off);
        // Shift+click from there: the range from the toggled row, the rest gone.
        let ext = sel.moved(Some(3), 5, 10, Select::Extend);
        assert_eq!(ext.rows(5, 10), vec![3, 4, 5]);
        // Ctrl+Shift+click: that range on top of what's selected.
        let add = sel.moved(Some(3), 5, 10, Select::AddRange);
        assert_eq!(add.rows(5, 10), vec![2, 3, 4, 5, 7]);
        // Ctrl+click on the one row selected leaves it selected.
        let one = RowSel::default().moved(Some(6), 6, 10, Select::Toggle);
        assert_eq!(one.rows(6, 10), vec![6]);
        // A plain move forgets all of it.
        assert_eq!(add.moved(Some(5), 1, 10, Select::Only).rows(1, 10), vec![1]);
    }

    #[test]
    fn a_ctrl_drag_grows_a_range_besides_the_picked_rows() {
        // Row 1 picked, Ctrl+press on 4 (in), then the drag runs to 6 and back to 5.
        let sel = RowSel::default().moved(Some(1), 4, 10, Select::Toggle);
        let sel = sel.moved(Some(4), 6, 10, Select::Grow);
        assert_eq!(sel.rows(6, 10), vec![1, 4, 5, 6]);
        let sel = sel.moved(Some(6), 5, 10, Select::Grow);
        assert_eq!(
            sel.rows(5, 10),
            vec![1, 4, 5],
            "going back drops what it passed"
        );
    }

    #[test]
    fn edge_speed_grows_with_the_distance_and_is_capped() {
        assert_eq!(edge_rows(1.0), 1);
        assert_eq!(edge_rows(-1.0), 1);
        assert!(edge_rows(60.0) > edge_rows(10.0));
        assert_eq!(edge_rows(100_000.0), EDGE_MAX_ROWS);
        assert_eq!(past_edge(px(50.), px(10.), px(100.)), 0.0);
        assert_eq!(past_edge(px(4.), px(10.), px(100.)), -6.0);
        assert_eq!(past_edge(px(130.), px(10.), px(100.)), 30.0);
    }

    fn press() -> Press {
        Press {
            clicks: 1,
            ..Press::default()
        }
    }

    #[gpui::test]
    fn dragging_over_rows_selects_them(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 6, cx);
                ws.grid_press(id, 1, Some(1), press(), cx);
                assert!(ws.row_dragging());
                ws.row_drag_over(id, 3, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(selected_rows(tab), vec![1, 2, 3]);
                assert_eq!(
                    tab.cursor,
                    Some((3, 1)),
                    "the cursor keeps the press's column"
                );
                // Back up past the press: the range turns around it.
                ws.row_drag_over(id, 0, cx);
                assert_eq!(selected_rows(ws.tab(id, cx).unwrap()), vec![0, 1]);
                // The empty space under the last row = the last row.
                ws.row_drag_over(id, 99, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(
                    selected_rows(tab),
                    (1..tab.edits.rows.len()).collect::<Vec<_>>()
                );
                ws.end_row_drag(cx);
                assert!(!ws.row_dragging());
                // No drag: moving over rows changes nothing.
                ws.row_drag_over(id, 2, cx);
                assert_eq!(ws.tab(id, cx).unwrap().cursor.map(|c| c.0), Some(5));
            })
            .unwrap();
    }

    #[gpui::test]
    fn ctrl_and_shift_presses(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 6, cx);
                let ctrl = Press {
                    ctrl: true,
                    ..press()
                };
                let shift = Press {
                    shift: true,
                    ..press()
                };
                ws.grid_press(id, 0, Some(0), press(), cx);
                ws.grid_press(id, 2, Some(0), ctrl, cx);
                ws.grid_press(id, 4, Some(0), ctrl, cx);
                assert_eq!(selected_rows(ws.tab(id, cx).unwrap()), vec![0, 2, 4]);
                // Ctrl on a selected row: out, the widget's highlight off it,
                // and no drag from there.
                ws.grid_press(id, 2, Some(0), ctrl, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(selected_rows(tab), vec![0, 4]);
                assert_eq!(tab.cursor, Some((2, 0)));
                assert_eq!(tab.table.read(cx).selected_row(), None);
                assert!(!ws.row_dragging());
                // A Ctrl+drag from a row put in adds the rows it passes.
                ws.grid_press(id, 1, Some(0), ctrl, cx);
                ws.row_drag_over(id, 3, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(selected_rows(tab), vec![0, 1, 2, 3, 4]);
                assert_eq!(tab.table.read(cx).selected_row(), Some(3));
                ws.end_row_drag(cx);
                // Shift+press: the range from the anchor, nothing else.
                ws.grid_press(id, 5, Some(0), shift, cx);
                assert_eq!(selected_rows(ws.tab(id, cx).unwrap()), vec![1, 2, 3, 4, 5]);
                // The gutter (no column) keeps the cursor's column.
                ws.set_cursor(id, 0, 1, cx);
                ws.grid_press(id, 3, None, press(), cx);
                assert_eq!(ws.tab(id, cx).unwrap().cursor, Some((3, 1)));
                // The second press of a double click leaves things alone.
                ws.grid_press(
                    id,
                    3,
                    Some(0),
                    Press {
                        clicks: 2,
                        ..press()
                    },
                    cx,
                );
                assert_eq!(ws.tab(id, cx).unwrap().cursor, Some((3, 1)));
                assert!(!ws.row_dragging());
            })
            .unwrap();
    }

    #[gpui::test]
    fn picked_rows_are_removed_together_and_undo_picks_them_again(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 6, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                let ctrl = Press {
                    ctrl: true,
                    ..press()
                };
                ws.grid_press(id, 0, Some(1), press(), cx);
                ws.grid_press(id, 2, Some(1), ctrl, cx);
                ws.grid_press(id, 4, Some(1), ctrl, cx);
                ws.end_row_drag(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(edit::remove_rows_label(tab), "Remove 3 rows");
                assert_eq!(edit::duplicate_label(tab), "Duplicate 3 rows");
                // Right press on one of them: the selection stays for the menu.
                assert!(edit::in_multi_selection(tab, 2));
                assert!(!edit::in_multi_selection(tab, 3));

                ws.delete_current_row(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(*tab.edits.deleted(), HashSet::from([0, 2, 4]));
                assert_eq!(tab.edits.pending().len(), 3);

                ws.set_cursor(id, 5, 0, cx);
                ws.undo_edit(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert!(tab.edits.deleted().is_empty());
                assert_eq!(
                    selected_rows(tab),
                    vec![0, 2, 4],
                    "the picked rows are back"
                );
                assert_eq!(tab.cursor, Some((4, 1)));

                // Ctrl took the cursor's row out: undo puts it back out, unlit.
                ws.grid_press(id, 4, Some(1), ctrl, cx);
                ws.delete_current_row(id, cx);
                assert_eq!(
                    *ws.tab(id, cx).unwrap().edits.deleted(),
                    HashSet::from([0, 2])
                );
                ws.set_cursor(id, 5, 0, cx);
                ws.undo_edit(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(selected_rows(tab), vec![0, 2]);
                assert_eq!(tab.cursor, Some((4, 1)));
                assert_eq!(tab.table.read(cx).selected_row(), None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn past_the_edge_the_range_keeps_growing(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 30, cx);
                let row = |ws: &Workspace, cx: &App| ws.tab(id, cx).unwrap().cursor.unwrap().0;
                ws.grid_press(id, 20, Some(0), press(), cx);
                // Above the top: up from the press (or the first row shown).
                ws.set_drag_edge(-5.0, cx);
                assert!(ws.row_drag_tick(cx));
                let up = row(ws, cx);
                assert!(up < 20);
                assert_eq!(
                    selected_rows(ws.tab(id, cx).unwrap()),
                    (up..=20).collect::<Vec<_>>()
                );
                // Farther past it: faster, down to the first row and no further.
                ws.set_drag_edge(-500.0, cx);
                for _ in 0..30 {
                    ws.row_drag_tick(cx);
                }
                assert_eq!(
                    selected_rows(ws.tab(id, cx).unwrap()),
                    (0..=20).collect::<Vec<_>>()
                );
                // Below the bottom: the range turns round the press.
                ws.set_drag_edge(500.0, cx);
                for _ in 0..30 {
                    ws.row_drag_tick(cx);
                }
                assert_eq!(
                    selected_rows(ws.tab(id, cx).unwrap()),
                    (20..30).collect::<Vec<_>>()
                );
                // Back inside: nothing moves.
                ws.row_drag_over(id, 25, cx);
                ws.row_drag_tick(cx);
                assert_eq!(row(ws, cx), 25);
                ws.end_row_drag(cx);
                assert!(!ws.row_drag_tick(cx), "the ticks stop with the drag");
            })
            .unwrap();
    }
}
