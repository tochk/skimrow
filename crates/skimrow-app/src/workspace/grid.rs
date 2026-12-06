//! The results grid (`ResultDelegate` / `TableDelegate`) and the per-tab state
//! that owns it (`Tab`), so switching tabs preserves each tab's rows, selection,
//! and staged edits.

use gpui::{
    div, prelude::FluentBuilder as _, px, rgba, App, AppContext, ClickEvent, Context,
    DragMoveEvent, Entity, EntityId, FocusHandle, Focusable as _, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{EditorState, Input, InputEvent},
    menu::{PopupMenu, PopupMenuItem},
    table::{Column, TableDelegate, TableState},
    Icon, Sizable as _,
};
use skimrow_db::{CellValue, DbError, DbHandle, EditTarget, RowEdit, Session};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use super::colors::{palette, Colors};
use super::select::{Press, RowSel};
use super::session;
use super::staged::{GridRows, StagedEdits};
use super::Workspace;
use crate::lsp::{self, LspSlot, SqlCompletion};

/// Translucent blue fill for a cell with a staged (unsaved) edit, plus a solid
/// blue left bar. Fixed so it reads on both light and dark themes.
const EDITED_BG: u32 = 0x3b82f666;
const EDITED_BAR: u32 = 0x2563ebff;
const EDITED_HOVER: u32 = 0x2563eb99;
/// Whole-row tints for staged row changes, diff-style: light red for a row
/// staged for DELETE, light green for a row added in the grid (new / INSERT).
const DELETED_BG: u32 = 0xef444433;
const DELETED_HOVER: u32 = 0xef444455;
const ADDED_BG: u32 = 0x22c55e33;
const ADDED_HOVER: u32 = 0x22c55e55;
/// Outline of the keyboard cell cursor (drawn only while the grid has focus).
const CURSOR_RING: u32 = 0x2563ebff;

/// Grid column 0 is a row-number gutter, so grid column `i+1` renders result
/// column `i`. Everything the `Workspace` stores (sort state, `edit_cols`,
/// `editing`, `edited_cells`) is in RESULT-column space — this file is the only
/// place that maps between the two.
pub(crate) const ROWNUM_COL: usize = 0;

/// Default (and minimum) column widths. A drag can widen a column but never
/// shrink it below the width it starts at.
const ROWNUM_W: Pixels = px(56.);
const COL_W: Pixels = px(180.);
/// Grab zone for our own resize handle. The widget's built-in one is 2px wide
/// (`col_resizable(false)` in `make_grid` turns it off) — nobody can hit that.
const HANDLE_W: Pixels = px(9.);
/// The widget wraps our `render_th` in a flex that gets `pr(cell_padding.right -
/// column padding.right)` — 8px, since our columns are `p_0()` — to leave room
/// for its sort icon. So the box we render into ends 8px SHORT of the column's
/// real right edge, and the handle has to be pushed back out by that much to sit
/// on the boundary the user actually sees (it stays inside the cell, so the
/// cell's `overflow_hidden` doesn't clip it away).
const HEADER_PR: Pixels = px(8.);

fn min_col_width(col_ix: usize) -> Pixels {
    if col_ix == ROWNUM_COL {
        ROWNUM_W
    } else {
        COL_W
    }
}

/// Drag payload for a column resize: which table, which column.
#[derive(Clone, Copy)]
struct ResizeCol(EntityId, usize);

impl Render for ResizeCol {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The drag preview is invisible; the column width itself is the feedback.
        div()
    }
}

// ---- results table delegate ---------------------------------------------

/// Renders the results grid and bridges interactions (cell edit, sort) back to
/// the `Workspace`, which owns all editing state.
pub(crate) struct ResultDelegate {
    columns: Vec<Column>,
    /// The tab's rows as last handed over (a cheap copy: see `staged.rs`).
    rows: GridRows,
    ws: WeakEntity<Workspace>,
    /// The tab this grid belongs to; render reads that tab's editing state.
    tab_id: u64,
    /// Where inside the resize handle the current drag was grabbed (column +
    /// offset from the column's right edge), so the column doesn't jump by the
    /// grab offset on the first mouse move.
    resize_grab: Option<(usize, Pixels)>,
}

impl ResultDelegate {
    fn new(ws: WeakEntity<Workspace>, tab_id: u64) -> Self {
        Self {
            columns: Vec::new(),
            rows: GridRows::default(),
            ws,
            tab_id,
            resize_grab: None,
        }
    }

    /// A new result: its columns and rows.
    pub(crate) fn set(&mut self, headers: &[String], rows: GridRows) {
        // `p_0()` zeroes the widget's own cell padding (`table_cell_padding`,
        // 8px/4px) so OUR td element fills the whole cell box — otherwise the
        // edit/edited highlight paints inside that padding and reads visibly
        // smaller than the cell. We re-add the padding ourselves in `td_text`
        // / `render_th` so the text lands in the same place as before.
        // Re-running the same query (sort, refresh, reload after an edit) must not
        // throw away the widths the user dragged, so carry them over per column
        // name; a genuinely different result set just won't match.
        let old: std::collections::HashMap<SharedString, Pixels> = self
            .columns
            .iter()
            .skip(1)
            .map(|c| (c.name.clone(), c.width))
            .collect();
        let rownum_w = self.columns.first().map_or(ROWNUM_W, |c| c.width);
        let rownum = Column::new(SharedString::from("rownum"), SharedString::from(""))
            .width(rownum_w.max(ROWNUM_W))
            .fixed_left()
            .p_0();
        self.columns = std::iter::once(rownum)
            .chain(headers.iter().enumerate().map(|(i, h)| {
                let name = SharedString::from(h.clone());
                let w = old.get(&name).copied().unwrap_or(COL_W).max(COL_W);
                Column::new(SharedString::from(format!("c{i}")), name)
                    .width(w)
                    .p_0()
            }))
            .collect();
        self.rows = rows;
        self.resize_grab = None;
    }

    /// The same result's rows, changed by an edit.
    pub(crate) fn set_rows(&mut self, rows: GridRows) {
        self.rows = rows;
    }

    /// Widen the row-number gutter to fit numbers up to `last` (deep pages
    /// count into the millions). Never narrows it.
    pub(crate) fn fit_gutter(&mut self, last: usize) {
        let digits = last.max(1).ilog10() as f32 + 1.;
        // ~8px a digit at `text_sm`, plus the cell's `px_2` either side.
        let fit = px(digits * 8. + 16.);
        if let Some(gutter) = self.columns.first_mut() {
            gutter.width = gutter.width.max(fit);
        }
    }

    /// Left edge (within the scrollable columns, i.e. past the pinned row-number
    /// gutter) and width of RESULT column `col`.
    pub(crate) fn col_span(&self, col: usize) -> Option<(Pixels, Pixels)> {
        let width = self.columns.get(col + 1)?.width;
        let left = self.columns[1..=col]
            .iter()
            .fold(px(0.), |sum, c| sum + c.width);
        Some((left, width))
    }

    /// Applies a dragged width (clamped to the column's minimum). Returns
    /// whether anything changed — the caller only refreshes when it did.
    fn set_col_width(&mut self, col_ix: usize, width: Pixels) -> bool {
        let width = width.max(min_col_width(col_ix)).floor();
        let Some(col) = self.columns.get_mut(col_ix) else {
            return false;
        };
        if (col.width - width).abs() < px(1.) {
            return false;
        }
        col.width = width;
        true
    }
}

/// A fat, draggable grab zone on the right edge of a header cell.
///
/// The widget's own handle is disabled (see `make_grid`) because it is 2px wide.
/// This one is [`HANDLE_W`] and does the resize itself: `on_drag_move` fires for
/// the whole window while a drag is live (gpui checks only the payload type, not
/// the bounds), and `e.bounds` is this handle's own box — its right edge IS the
/// column's right edge, so the new width follows the cursor with no drift.
fn resize_handle(col_ix: usize, cx: &mut Context<TableState<ResultDelegate>>) -> impl IntoElement {
    let entity_id = cx.entity_id();
    div()
        .id(SharedString::from(format!("colresize-{col_ix}")))
        // Keeps the header's sort click (and the widget's column-move drag) from
        // firing when the user is aiming at the handle.
        .occlude()
        .absolute()
        .top_0()
        .bottom_0()
        .right(-HEADER_PR)
        .w(HANDLE_W)
        .cursor_col_resize()
        .on_drag(ResizeCol(entity_id, col_ix), |drag, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| *drag)
        })
        .on_drag_move(cx.listener(
            move |ts: &mut TableState<ResultDelegate>, e: &DragMoveEvent<ResizeCol>, _, cx| {
                let ResizeCol(id, ix) = *e.drag(cx);
                if id != cx.entity_id() || ix != col_ix {
                    return;
                }
                let offset = e.event.position.x - e.bounds.right();
                let grab = match ts.delegate().resize_grab {
                    Some((c, grab)) if c == ix => grab,
                    // First move of this drag: remember where inside the handle
                    // the cursor grabbed, so the column doesn't jump.
                    _ => {
                        ts.delegate_mut().resize_grab = Some((ix, offset));
                        offset
                    }
                };
                let width = ts
                    .delegate()
                    .columns
                    .get(ix)
                    .map(|c| c.width)
                    .unwrap_or(COL_W)
                    + offset
                    - grab;
                if ts.delegate_mut().set_col_width(ix, width) {
                    // Rebuilds the widget's cached `col_groups` from our columns.
                    ts.refresh(cx);
                }
            },
        ))
        .on_mouse_up_out(
            gpui::MouseButton::Left,
            cx.listener(|ts: &mut TableState<ResultDelegate>, _, _, _| {
                ts.delegate_mut().resize_grab = None;
            }),
        )
        .on_mouse_up(
            gpui::MouseButton::Left,
            cx.listener(|ts: &mut TableState<ResultDelegate>, _, _, _| {
                ts.delegate_mut().resize_grab = None;
            }),
        )
}

impl TableDelegate for ResultDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    /// The selected rows besides the cursor's get the fill the widget paints
    /// under the cursor's row (the whole row, past the last column too). It's
    /// a child under the cells, not the row's background: the widget's hover
    /// color replaces that on every row but its own selected one, so the row
    /// under the pointer looked deselected. A staged row change's tint on the
    /// cells still shows. Moving over a row with the button held carries on a
    /// drag selection (`select.rs`) — also over the empty rows the widget draws
    /// under the last one.
    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> gpui::Stateful<gpui::Div> {
        let tab_id = self.tab_id;
        // The cursor's row is the widget's own selected row: it paints that one.
        let selected = self.ws.upgrade().is_some_and(|ws| {
            ws.read(cx).tab(tab_id).is_some_and(|t| {
                super::edit::in_multi_selection(t, row_ix)
                    && t.cursor.is_none_or(|(r, _)| r != row_ix)
            })
        });
        let weak = self.ws.clone();
        div()
            .id(("row", row_ix))
            .when(selected, |d| {
                // Opaque under the (translucent) selection color, so a stripe
                // doesn't show through it: every selected row the same shade.
                let base = gpui_component::ActiveTheme::theme(&**cx).tokens.table;
                d.relative().child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(base)
                        .child(div().size_full().bg(selection_bg(cx))),
                )
            })
            .on_mouse_move(move |ev: &MouseMoveEvent, _, app| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    weak.update(app, |w, cx| w.row_drag_over(tab_id, row_ix, cx))
                        .ok();
                }
            })
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let name = self
            .columns
            .get(col_ix)
            .map(|c| c.name.to_string())
            .unwrap_or_default();
        // Sort arrow for the currently-sorted column (in result-column space).
        let tab_id = self.tab_id;
        let data_ix = col_ix.wrapping_sub(1);
        let arrow = self
            .ws
            .upgrade()
            .and_then(
                |w| match w.read(cx).tab(tab_id).and_then(|t| t.sort_state) {
                    Some((ci, desc)) if ci == data_ix => Some(if desc { " ▼" } else { " ▲" }),
                    _ => None,
                },
            )
            .unwrap_or("");
        let weak = self.ws.clone();
        div()
            .id(SharedString::from(format!("th-{col_ix}")))
            .size_full()
            .flex()
            .items_center()
            // Columns are `p_0()`, so the header supplies its own padding (matches
            // `td_text`'s `px_2` → header and cell text share one left edge).
            .px_2()
            .relative()
            .children(col_sep(col_ix, palette(cx)))
            .child(format!("{name}{arrow}"))
            // The row-number gutter has no data to sort by.
            .when(col_ix != ROWNUM_COL, |d| {
                d.cursor_pointer()
                    .on_click(move |_: &ClickEvent, window, app| {
                        weak.update(app, |w, cx| w.toggle_sort(tab_id, data_ix, window, cx))
                            .ok();
                    })
            })
            .child(resize_handle(col_ix, cx))
    }

    /// The right-click menu of a row: remove / duplicate the whole row, copy /
    /// paste the value of the cell under the pointer (which the press already
    /// put the cursor on — `right_click_cursor`). Every item names its cell,
    /// so it acts on that one whatever happens to the cursor meanwhile.
    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let tab_id = self.tab_id;
        let Some(ws) = self.ws.upgrade() else {
            return menu;
        };
        let can_paste = cx.read_from_clipboard().is_some_and(|c| c.text().is_some());
        let ws = ws.read(cx);
        let Some(tab) = ws.tab(tab_id).filter(|t| row_ix < t.edits.rows.len()) else {
            return menu;
        };
        let cursor_col = tab.cursor.filter(|(r, _)| *r == row_ix).map(|(_, c)| c);
        let col = match tab.menu_cell {
            Some((r, Some(c))) if r == row_ix => c,
            _ => cursor_col.unwrap_or(0),
        };
        let row_ok = tab.edit_target.is_some() && !tab.running;
        // Pressed inside a selection of several rows: remove / duplicate act on
        // all of them (the press left the selection alone). Copy / paste are
        // about one cell and put the cursor there.
        let whole = super::edit::in_multi_selection(tab, row_ix);
        type Run = fn(&mut Workspace, u64, usize, usize, &mut Context<Workspace>);
        let item = |label: SharedString, keep_selection: bool, run: Run| {
            let weak = self.ws.clone();
            PopupMenuItem::new(label).on_click(move |_, _, app| {
                weak.update(app, |w, cx| {
                    if !keep_selection {
                        w.set_cursor(tab_id, row_ix, col, cx);
                    }
                    run(w, tab_id, row_ix, col, cx);
                })
                .ok();
            })
        };
        let (remove, duplicate) = if whole {
            (
                super::edit::remove_rows_label(tab),
                super::edit::duplicate_label(tab),
            )
        } else {
            (
                super::edit::remove_label(tab, row_ix).to_string(),
                "Duplicate row".to_string(),
            )
        };
        menu.action_context(tab.grid_focus.clone())
            .item(
                item(remove.into(), whole, |w, id, _, _, cx| {
                    w.delete_current_row(id, cx)
                })
                .action(Box::new(super::keynav::GridRemoveRows))
                .disabled(!row_ok),
            )
            .item(
                item(duplicate.into(), whole, |w, id, _, _, cx| {
                    w.duplicate_row(id, cx)
                })
                .action(Box::new(super::keynav::GridDuplicateRow))
                .disabled(!row_ok),
            )
            .separator()
            .item(
                item("Copy value".into(), false, |w, id, row, col, cx| {
                    w.copy_cell(id, row, col, cx)
                })
                .action(Box::new(super::keynav::GridCopyCell)),
            )
            .item(
                item("Paste value".into(), false, |w, id, row, col, cx| {
                    w.paste_cell(id, row, col, cx)
                })
                .action(Box::new(super::keynav::GridPasteCell))
                .disabled(!can_paste || !super::edit::cell_writable(tab, row_ix, col)),
            )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let tab_id = self.tab_id;

        // Column 0 is the row-number gutter: not data, not editable, but clicking
        // it selects the row like any other cell.
        if col_ix == ROWNUM_COL {
            let weak = self.ws.clone();
            let (first, tint) = weak
                .upgrade()
                .and_then(|ws| {
                    ws.read(cx)
                        .tab(tab_id)
                        .map(|t| (t.first_row, row_tint(t, row_ix)))
                })
                .unwrap_or((0, None));
            return div()
                .id(SharedString::from(format!("rownum-{row_ix}")))
                .size_full()
                .when_some(tint, |d, (bg, _)| d.bg(rgba(bg)))
                .flex()
                .items_center()
                .justify_end()
                .px_2()
                .text_sm()
                .text_color(c.fg_dim)
                .cursor_pointer()
                .child((first + row_ix + 1).to_string())
                .on_mouse_down(
                    MouseButton::Right,
                    right_click_cursor(&weak, tab_id, row_ix, None),
                )
                .on_mouse_down(MouseButton::Left, left_press(&weak, tab_id, row_ix, None))
                .into_any_element();
        }

        // Grid column i+1 renders result column i. From here on `col_ix` is a
        // RESULT column index (what the tab's edit/sort state is keyed by); every
        // data cell sits right of the gutter, so all of them get a separator.
        let col_ix = col_ix - 1;
        let cell = self.rows.cell(row_ix, col_ix);

        let Some(ws_entity) = self.ws.upgrade() else {
            return td_text(cell, c).into_any_element();
        };
        let ws = ws_entity.read(cx);
        let Some(tab) = ws.tab(tab_id) else {
            return td_text(cell, c).into_any_element();
        };
        let editing = tab.editing == Some((row_ix, col_ix));
        let editable = tab.edit_cols.get(col_ix).is_some_and(|o| o.is_some());
        let edited = tab.edits.rows.is_changed(row_ix, col_ix);
        let tint = row_tint(tab, row_ix);
        // An empty cell of an added row is left out of its INSERT: where the
        // server fills that column in, the cell says so instead of "NULL".
        let default_hint = matches!(cell, Some(CellValue::Null))
            && row_ix >= tab.edits.rows.loaded_len()
            && tab
                .edit_cols
                .get(col_ix)
                .and_then(|c| c.as_deref())
                .zip(tab.edit_target.as_ref())
                .is_some_and(|(name, target)| target.has_default(name));
        let cell_input = ws.cell_input.clone();
        // The keyboard cursor: an outline, and only while the grid itself holds
        // focus (the row highlight is what stays when focus moves elsewhere).
        let cursor = (tab.cursor == Some((row_ix, col_ix)) && tab.grid_focus.is_focused(window))
            .then(cursor_ring);

        if editing && tab.editing_multi {
            // A multi-line value is edited in the pane under the grid (see
            // `value_pane`); the cell only marks itself as the target.
            return div()
                .size_full()
                .relative()
                .bg(c.active)
                .child(sep_line(c))
                .child(td_text(cell, c))
                .into_any_element();
        }
        if editing {
            // Seamless inline edit: `appearance(false)` drops the input's border /
            // background, and `.small()` sets its horizontal padding to 8px — the
            // same as `td_text`'s `px_2` — so the text sits exactly where the
            // display text was (no shift right/down). The wrapper carries NO padding
            // or border of its own (that was the original "text shifts right and
            // down" problem); it fills the whole cell (columns are `p_0()`) and
            // centers the input vertically, so the highlight matches the cell box.
            return div()
                .size_full()
                .flex()
                .items_center()
                .relative()
                .bg(c.active)
                .text_sm()
                .child(sep_line(c))
                .child(
                    Input::new(&cell_input)
                        .appearance(false)
                        .small()
                        .suffix(expand_button(self.ws.clone(), tab_id)),
                )
                .into_any_element();
        }

        // The NULL grey all but vanishes on a tinted row: darker there.
        let text = if tint.is_some() {
            Colors {
                fg_null: c.fg_dim,
                ..c
            }
        } else {
            c
        };
        let base = if default_hint {
            td_box().text_color(text.fg_null).child("DEFAULT")
        } else {
            td_text(cell, text)
        };
        if editable {
            let weak = self.ws.clone();
            div()
                .id(SharedString::from(format!("cell-{row_ix}-{col_ix}")))
                .size_full()
                .relative()
                // Column separator goes in FIRST so the dirty gutter below paints
                // over it (both sit on the left edge).
                .child(sep_line(c))
                // Staged-edit marker: blue fill + a solid blue left bar (the bar
                // stays visible even over the row-selection tint, like a dirty
                // gutter in DataGrip / Zed). Hover keeps the blue identity (a bit
                // darker) rather than reverting to the neutral hover color.
                // The bar is an ABSOLUTE overlay, not `border_l_2`: a real border
                // takes part in layout and shifted the cell text 2px right, which
                // was plainly visible next to unedited rows.
                // A deleted / added row's tint wins over the per-cell marker.
                .when_some(tint, |d, (bg, hover)| {
                    d.bg(rgba(bg)).hover(move |s| s.bg(rgba(hover)))
                })
                .when(edited && tint.is_none(), |d| {
                    d.bg(rgba(EDITED_BG))
                        .hover(|s| s.bg(rgba(EDITED_HOVER)))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(rgba(EDITED_BAR)),
                        )
                })
                .when(!edited && tint.is_none(), |d| d.hover(|s| s.bg(c.hover)))
                .cursor_pointer()
                .child(base)
                .children(cursor)
                .on_mouse_down(
                    MouseButton::Right,
                    right_click_cursor(&weak, tab_id, row_ix, Some(col_ix)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    left_press(&weak, tab_id, row_ix, Some(col_ix)),
                )
                // The press selected; a double click edits.
                .on_click(move |ev: &ClickEvent, window, app| {
                    let m = ev.modifiers();
                    if ev.click_count() >= 2 && !m.shift && !m.secondary(app) {
                        weak.update(app, |w, cx| {
                            w.begin_edit(tab_id, row_ix, col_ix, window, cx)
                        })
                        .ok();
                    }
                })
                .into_any_element()
        } else {
            // Read-only cells still take the cursor (navigation and copy work on
            // any result, not just editable ones).
            let weak = self.ws.clone();
            base.id(SharedString::from(format!("cell-{row_ix}-{col_ix}")))
                .when_some(tint, |d, (bg, _)| d.bg(rgba(bg)))
                .relative()
                .child(sep_line(c))
                .children(cursor)
                .on_mouse_down(
                    MouseButton::Right,
                    right_click_cursor(&weak, tab_id, row_ix, Some(col_ix)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    left_press(&weak, tab_id, row_ix, Some(col_ix)),
                )
                .into_any_element()
        }
    }
}

/// The fill of a selected row: what the widget paints under the cursor's row.
fn selection_bg(cx: &App) -> gpui::Hsla {
    let theme = gpui_component::ActiveTheme::theme(cx);
    if theme.list.active_highlight {
        theme.table_active
    } else {
        theme.accent
    }
}

/// The (fill, hover) tint of a whole row with a staged row change: red for a
/// staged DELETE, green for a row added in the grid (past the loaded rows —
/// the unsaved new row and staged INSERTs).
pub(crate) fn row_tint(tab: &Tab, row: usize) -> Option<(u32, u32)> {
    if tab.edits.is_deleted(row) {
        Some((DELETED_BG, DELETED_HOVER))
    } else if tab.edits.rows.is_added(row) {
        Some((ADDED_BG, ADDED_HOVER))
    } else {
        None
    }
}

/// A 1px rule on a cell's LEFT edge, separating it from the previous column
/// (skipped for column 0 so no line hugs the table's left edge).
///
/// It is an absolute overlay rather than `border_l_1`/`border_r_1` on purpose:
/// a real border takes part in layout and would nudge the cell text sideways —
/// and it must be the left edge in BOTH the header and the body, because the
/// widget pads the header's inner flex on the right (`offset_pr`) so a
/// right-edge rule would not line up between the two.
fn col_sep(col_ix: usize, c: Colors) -> Option<gpui::Div> {
    (col_ix > 0).then(|| sep_line(c))
}

/// A right press on a cell (or the row-number gutter: `col` = None, the column
/// stays) puts the cursor there before the row menu opens, so the menu's copy
/// / paste act on the cell under the pointer.
fn right_click_cursor(
    ws: &WeakEntity<Workspace>,
    tab_id: u64,
    row: usize,
    col: Option<usize>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let ws = ws.clone();
    move |_, _, app| {
        ws.update(app, |w, cx| {
            let Some(tab) = w.tab_mut(tab_id) else {
                return;
            };
            tab.menu_cell = Some((row, col));
            // Inside a selection of several rows the menu acts on all of them:
            // moving the cursor would shrink it to one.
            if super::edit::in_multi_selection(tab, row) {
                return;
            }
            match col {
                Some(col) => w.set_cursor(tab_id, row, col, cx),
                None => w.set_cursor_row(tab_id, row, cx),
            }
        })
        .ok();
    }
}

/// A left press on a cell (or the row-number gutter: `col` = None) selects its
/// row, Explorer-style: plain, Shift = range, Ctrl / Cmd = toggle, both =
/// range added; holding the button and moving selects the rows passed over
/// (`Workspace::grid_press`).
fn left_press(
    ws: &WeakEntity<Workspace>,
    tab_id: u64,
    row: usize,
    col: Option<usize>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let ws = ws.clone();
    move |ev, _, app| {
        let press = Press {
            shift: ev.modifiers.shift,
            ctrl: ev.modifiers.secondary(app),
            clicks: ev.click_count,
        };
        ws.update(app, |w, cx| w.grid_press(tab_id, row, col, press, cx))
            .ok();
    }
}

/// In the inline cell editor: moves the edit to the value pane.
fn expand_button(ws: WeakEntity<Workspace>, tab_id: u64) -> impl IntoElement {
    Button::new("cell-expand")
        .tab_stop(false)
        .ghost()
        .xsmall()
        .icon(Icon::empty().path("icons/maximize-2.svg"))
        .tooltip("Edit in the value pane (Shift+Enter)")
        .on_click(move |_, window, cx| {
            let _ = ws.update(cx, |ws, cx| ws.expand_cell_edit(tab_id, window, cx));
        })
}

fn sep_line(c: Colors) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .w(px(1.))
        .bg(c.grid)
}

/// The cell-cursor outline. An absolute overlay like the dirty gutter — a real
/// border would take part in layout and nudge the text.
fn cursor_ring() -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .border_1()
        .border_color(rgba(CURSOR_RING))
}

fn td_text(cell: Option<&CellValue>, c: Colors) -> gpui::Div {
    let base = td_box();
    match cell {
        Some(CellValue::Text(s)) => base.text_color(c.fg).child(display_text(s)),
        Some(CellValue::Null) => base.text_color(c.fg_null).child("NULL"),
        None => base.child(""),
    }
}

/// The box a cell's text sits in. Fills the cell (columns are `p_0()`) and
/// carries the padding the widget used to add, so highlights cover the full
/// cell while the text stays put. Vertically centered, matching the inline edit
/// input. `whitespace_nowrap` + clipping keep a multi-line value one row tall:
/// without them the text WRAPS inside the fixed 32px row, so a 3-line value
/// shows only its middle line and a tall one bleeds over its neighbours.
fn td_box() -> gpui::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .px_2()
        .text_sm()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
}

/// How many characters of a cell value the grid draws. Past this the text is far
/// wider than any column, and shaping a whole document per cell is wasted work.
pub(crate) const CELL_MAX_CHARS: usize = 300;

/// Flattens a value for DISPLAY only — the inline editor loads the raw string
/// from the tab's rows, and export/copy use the raw rows too, so a newline survives
/// a round trip through the grid. Line breaks become `⏎` (as in Zed / DataGrip)
/// rather than vanishing, which would make two different values look identical.
fn display_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(CELL_MAX_CHARS));
    for ch in s.chars().take(CELL_MAX_CHARS) {
        match ch {
            '\n' => out.push('⏎'),
            '\r' => {}
            '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    if s.chars().nth(CELL_MAX_CHARS).is_some() {
        out.push('…');
    }
    out
}

// ---- tabs ----------------------------------------------------------------

/// What a center tab shows.
pub(crate) enum TabKind {
    /// Ad-hoc SQL editor + results.
    Query,
    /// The single auto-saved scratch editor + results.
    Scratch,
    /// A table browsed from the schema tree: grid + WHERE filter.
    Table { schema: String, table: String },
    /// A file of the connection's folder (sidebar Files view), edited and
    /// saved back; `sql` (a `.sql` file) also runs like a Query tab.
    File { path: PathBuf, sql: bool },
}

/// A File tab's document: what its editor was loaded from and whether it has
/// been changed since.
pub(crate) struct FileDoc {
    /// The text as last read from / written to disk, `\n` line ends. `None`
    /// until the first read is in.
    pub(crate) saved: Option<String>,
    /// The file has `\r\n` line ends, which a save writes back (the editor
    /// holds `\n` only).
    pub(crate) crlf: bool,
    /// The file starts with a UTF-8 byte-order mark, which a save writes back
    /// (the editor doesn't show it).
    pub(crate) bom: bool,
    /// The editor's text differs from `saved` (the tab's dot, Save, the
    /// question before it closes).
    pub(crate) dirty: bool,
    /// A write is on its way.
    pub(crate) saving: bool,
    /// Run the whole file once its text is in (the tree's "Run file").
    pub(crate) run_on_load: bool,
    /// The file as last read / written (modified time + size): a check that
    /// finds it the same skips reading it again.
    pub(crate) stat: Option<FileStat>,
    /// The file changed on disk while the tab had unsaved edits: they are
    /// kept, a badge offers Reload (Save writes over the disk's version).
    pub(crate) disk_changed: bool,
    /// The file is gone from disk (Save writes it again).
    pub(crate) missing: bool,
}

/// A file's modified time and size, to tell whether it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStat {
    pub(crate) modified: Option<std::time::SystemTime>,
    pub(crate) len: u64,
}

impl FileStat {
    pub(crate) fn of(meta: &std::fs::Metadata) -> Self {
        Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        }
    }
}

impl FileDoc {
    pub(crate) fn new() -> Self {
        Self {
            saved: None,
            crlf: false,
            bom: false,
            dirty: false,
            saving: false,
            run_on_load: false,
            stat: None,
            disk_changed: false,
            missing: false,
        }
    }
}

/// Whether `path` is an SQL file (runs from its tab).
pub(crate) fn is_sql_path(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
}

/// One center tab. Owns its editor, results grid, and all editing state, so
/// switching tabs preserves each tab's rows, selection, and staged edits.
pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) kind: TabKind,
    pub(crate) title: String,
    /// SQL editor (Query / Scratch tabs); allocated-but-hidden for Table tabs.
    pub(crate) editor: Entity<EditorState>,
    /// WHERE filter input (Table tabs).
    pub(crate) where_input: Entity<EditorState>,
    /// ORDER BY input (Table tabs). Header clicks write into it, so the text is
    /// the single source of truth for the generated `ORDER BY`.
    pub(crate) order_input: Entity<EditorState>,
    /// LIMIT input (Table tabs; empty = no limit). Also the page size.
    pub(crate) limit_input: Entity<EditorState>,
    /// Table tabs: which page of `limit` rows is shown (`OFFSET page * limit`).
    pub(crate) page: usize,
    /// Number (0-based) of the result's first row in the whole table — the
    /// page's OFFSET when the rows were fetched. The row gutter counts from it.
    pub(crate) first_row: usize,
    /// Table tabs: rows under the current WHERE, once "last page" has counted
    /// them (forgotten when the boxes are applied again).
    pub(crate) total_rows: Option<usize>,
    /// The rows the shown result really had, when that's more than were
    /// loaded: a run from an editor keeps only the first
    /// `Settings.max_result_rows` (the toolbar then says "First N of M rows").
    pub(crate) capped_total: Option<usize>,
    /// Table tabs: the relation's primary-key columns — the order rows come in
    /// while the ORDER BY box is empty (none for a view). `None` until looked
    /// up, before the tab's first query.
    pub(crate) table_pk: Option<Vec<String>>,
    pub(crate) table: Entity<TableState<ResultDelegate>>,
    /// The grid's focus handle (a clone of the `TableState`'s). Kept here because
    /// `render_td` runs while that entity is being rendered and can't read it.
    pub(crate) grid_focus: FocusHandle,

    // Current result.
    pub(crate) headers: Vec<String>,
    /// The result's rows and the changes staged on them (`staged.rs`).
    pub(crate) edits: StagedEdits,
    pub(crate) base_sql: Option<String>,
    pub(crate) last_sql: Option<String>,
    /// `last_sql`'s page: its first row's number and whether it was read
    /// end-first (`Workspace::table_page_of`).
    pub(crate) last_page: (usize, bool),
    pub(crate) sort_state: Option<(usize, bool)>,

    // Editability (from DbHandle::describe of `base_sql`).
    pub(crate) edit_target: Option<EditTarget>,
    pub(crate) edit_cols: Vec<Option<String>>,

    // Inline editing.
    pub(crate) editing: Option<(usize, usize)>,
    /// Whether the cell being edited holds a multi-line value, which is edited in
    /// the value pane under the grid instead of inline (a single-line
    /// input panics gpui's text shaper on a newline).
    pub(crate) editing_multi: bool,
    pub(crate) current_row: Option<usize>,
    /// Keyboard cell cursor, `(row, result column)`. `current_row` always equals
    /// its row; go through `Workspace::set_cursor` to keep the two (and the
    /// widget's row highlight) in step.
    pub(crate) cursor: Option<(usize, usize)>,
    /// The selected rows: from an anchor (Shift+click / Shift+arrow, a drag)
    /// to the cursor's row, plus the rows Ctrl+click picked
    /// (`edit::selected_rows`, `select.rs`). Default = just the cursor's row.
    pub(crate) sel: RowSel,
    /// The cell a right press landed on (`col` = None on the row-number
    /// gutter): the row menu's copy / paste act on it. A press inside a
    /// selection of several rows doesn't move the cursor — that would shrink
    /// the selection the menu's remove / duplicate act on.
    pub(crate) menu_cell: Option<(usize, Option<usize>)>,
    /// Put the cursor on the first cell when the next result lands (the tab was
    /// opened from the keyboard, before it had any rows to stand on).
    pub(crate) cursor_on_load: bool,
    /// The tab's own undo / redo history of those staged changes (Ctrl+Z /
    /// Ctrl+Y, `undo.rs`). Forgotten whenever the rows are read again.
    pub(crate) history: super::undo::History,

    pub(crate) running: bool,
    /// What the run waits for, and since when (the loader's label).
    pub(crate) busy: Busy,
    pub(crate) busy_since: Instant,
    /// The batch an Apply is sending (a copy): Stop puts it back as staged
    /// at once.
    pub(crate) applying: Option<Vec<RowEdit>>,
    /// Bumped by every run (and by Stop): a result that comes back for an
    /// older one is stale and dropped.
    pub(crate) run_gen: u64,
    /// The tab's database session (its place in the connection pool), once
    /// it has run something.
    pub(crate) db_session: Option<TabSession>,
    /// The last query left the session inside a transaction, so it holds a
    /// connection of its own until a COMMIT / ROLLBACK (closing the tab rolls
    /// it back).
    pub(crate) in_transaction: bool,
    /// A Table tab restored from a saved session that hasn't run its query yet
    /// (it does the first time it is shown).
    pub(crate) needs_load: bool,

    /// When set, an EXPLAIN plan to show in its own text view instead of the grid.
    pub(crate) plan: Option<String>,
    /// Whether `plan` came from EXPLAIN ANALYZE (its toolbar button is lit, and
    /// a second click on it closes the plan).
    pub(crate) plan_analyze: bool,
    /// Query / Scratch tabs: the share of the pane under the toolbar that the
    /// editor gets; the results take the rest (dragged by the handle between).
    pub(crate) editor_split: f32,
    /// What's above the value pane, as a share of the height the two have
    /// (`VALUE_SPLIT` to begin with).
    pub(crate) value_split: f32,
    /// File tabs: the document behind the editor.
    pub(crate) doc: Option<FileDoc>,

    /// The statement last run from the editor, and its byte offset in the
    /// editor text: where a failure's error position goes back as a mark.
    pub(crate) editor_run: Option<(String, usize)>,
    /// Table tabs: the box the last failed run's error points into.
    pub(crate) clause_error: Option<Clause>,
    /// The last run's failure, shown over the results until the next run
    /// (or its close button).
    pub(crate) run_error: Option<RunError>,
    /// The last run's statements that returned no rows (UPDATE, CREATE…), one
    /// line each under the editor, until the next result (or their close button).
    pub(crate) messages: Vec<RunMessage>,
}

/// A statement of a run that returned no rows, as its line under the editor
/// says it: `UPDATE  3 rows affected  4 ms`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunMessage {
    /// `UPDATE`, `CREATE TABLE`… (`util::command_tag`).
    pub(crate) tag: String,
    /// How many rows it changed, for the statements that count them.
    pub(crate) rows: Option<u64>,
    pub(crate) elapsed: std::time::Duration,
}

impl RunMessage {
    /// What it did: `3 rows affected`, or `done`.
    pub(crate) fn outcome(&self) -> String {
        match self.rows {
            Some(1) => "1 row affected".into(),
            Some(n) => format!("{n} rows affected"),
            None => "done".into(),
        }
    }
}

/// A failed run, as the error banner over the results shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunError {
    pub(crate) message: String,
    pub(crate) detail: Option<String>,
    pub(crate) hint: Option<String>,
    /// SQLSTATE, e.g. `42703`.
    pub(crate) code: Option<String>,
    /// Where in the tab's own text it happened — while that text is as it was
    /// run (an edit forgets it).
    pub(crate) at: Option<ErrorAt>,
}

impl RunError {
    pub(crate) fn new(err: &DbError) -> Self {
        match err {
            DbError::Postgres {
                message,
                code,
                detail,
                hint,
                ..
            } => Self {
                message: message.clone(),
                detail: detail.clone(),
                hint: hint.clone(),
                code: code.clone(),
                at: None,
            },
            other => Self {
                message: other.to_string(),
                detail: None,
                hint: None,
                code: None,
                at: None,
            },
        }
    }
}

/// Where an error points, 0-based, columns in characters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ErrorAt {
    Editor {
        line: u32,
        col: u32,
    },
    /// A Table tab's box (single line).
    Clause {
        clause: Clause,
        col: u32,
    },
}

/// A new Query / Scratch tab's editor share of the pane: half, results below.
pub(crate) const EDITOR_SPLIT: f32 = 0.5;

/// A tab's share above the value pane when it first opens.
pub(crate) const VALUE_SPLIT: f32 = 0.6;

/// What a running tab is waiting for — its loader's label once slow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Busy {
    Running,
    Explaining,
    Counting,
    /// A Table tab's first query: looking up its primary key, then its rows.
    LoadingTable,
    /// Sending `n` staged changes.
    Applying(usize),
}

impl Busy {
    pub(crate) fn label(self) -> String {
        match self {
            Busy::Running => "Running query".into(),
            Busy::Explaining => "Explaining".into(),
            Busy::Counting => "Counting rows".into(),
            Busy::LoadingTable => "Loading table".into(),
            Busy::Applying(1) => "Applying 1 change".into(),
            Busy::Applying(n) => format!("Applying {n} changes"),
        }
    }
}

/// The loader over a tab's results while it runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Loader {
    /// Nothing to show yet: the spinner on a blank pane.
    Blank,
    /// Over the dimmed rows (or plan) from before, which stay put but take no
    /// input until the run is over.
    OverData,
}

/// A tab's database session (`Workspace::tab_session`). Dropping it — the tab
/// closed, or a connection switch — cancels its work and closes a connection
/// it holds for an open transaction (rolling that back).
pub(crate) struct TabSession {
    pub(crate) db: DbHandle,
    pub(crate) session: Session,
}

impl Drop for TabSession {
    fn drop(&mut self) {
        self.db.close_session(self.session);
    }
}

/// A Table tab's WHERE / ORDER BY / LIMIT box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Clause {
    Where,
    OrderBy,
    Limit,
}

impl Clause {
    /// The keyword the box is labelled with.
    pub(crate) fn keyword(self) -> &'static str {
        match self {
            Clause::Where => "WHERE",
            Clause::OrderBy => "ORDER BY",
            Clause::Limit => "LIMIT",
        }
    }
}

/// Where the pager goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PageMove {
    First,
    Prev,
    Next,
    Last,
}

/// Drop an editor's error marks. They are byte offsets into the text they
/// were made for, so any edit invalidates them (and one past the new end would
/// trip gpui's text layout).
pub(crate) fn clear_marks(input: &Entity<EditorState>, cx: &mut App) {
    input.update(cx, |state, _| {
        if let Some(marks) = state.diagnostics_mut() {
            marks.clear();
        }
    });
}

/// A WHERE / ORDER BY / LIMIT box. An editor rather than an `InputState`, as only
/// an editor can have a completion provider; Enter submits, so it stays one line.
pub(crate) fn one_line_editor(window: &mut Window, cx: &mut Context<EditorState>) -> EditorState {
    let mut state = EditorState::new(window, cx)
        .line_number(false)
        .folding(false)
        .indent_guides(false)
        .soft_wrap(false)
        .submit_on_enter(true)
        // `None` is the default room below the last line (half the box), which
        // let the wheel scroll the one line out of sight.
        .scroll_beyond_last_line(Some(0))
        .scroll_bounce(false);
    // No scrollbar: the theme shows them always (see `main.rs`), and a box one
    // line tall has nothing to scroll to.
    state.set_scrollbar_renderer(Some(Rc::new(|_, _, _| gpui::Empty.into_any_element())));
    state
}

pub(crate) fn make_grid(
    weak: WeakEntity<Workspace>,
    id: u64,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<TableState<ResultDelegate>> {
    cx.new(|cx| {
        TableState::new(ResultDelegate::new(weak, id), window, cx)
            .row_selectable(true)
            // Shift / Ctrl clicks select our way (`select.rs`); the widget's own
            // highlight would land on a row Ctrl+click just took out.
            .select_on_modifier_click(false)
            // We keep our own cell cursor; the widget's whole-column selection
            // (its left/right keys, header clicks) would only fight it.
            .col_selectable(false)
            // The widget's own resize handle is 2px wide and unhittable; we draw
            // a fat one in `render_th` and do the resize ourselves.
            .col_resizable(false)
            // Column moves reorder the widget's `col_groups` only — our rows and
            // the row-number gutter keep their order, so a move would desync the
            // grid-column → result-column mapping.
            .col_movable(false)
    })
}

pub(crate) fn make_sql_editor(
    placeholder: &str,
    slot: LspSlot,
    tab_id: u64,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<EditorState> {
    let ph = placeholder.to_string();
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language("sql")
            .line_number(true)
            .placeholder(ph);
        // Schema-aware completion via the shared `sqls` handle (no-op until a
        // server is running).
        state.lsp_mut().completion_provider = Some(Rc::new(SqlCompletion::new(slot, tab_id)));
        state
    })
}

impl Tab {
    /// A Table tab's WHERE / ORDER BY / LIMIT input.
    pub(crate) fn clause_input(&self, clause: Clause) -> &Entity<EditorState> {
        match clause {
            Clause::Where => &self.where_input,
            Clause::OrderBy => &self.order_input,
            Clause::Limit => &self.limit_input,
        }
    }

    /// Whether the grid is drawn: always on a Table tab (unless a plan is up);
    /// on a Query / Scratch tab only for a result with columns — a statement
    /// that returns no rows gets its message instead of an empty table.
    pub(crate) fn shows_grid(&self) -> bool {
        self.plan.is_none()
            && (matches!(self.kind, TabKind::Table { .. }) || !self.headers.is_empty())
    }

    /// Whether a Query / Scratch tab has anything for the pane under its editor
    /// — rows, a plan, an error, messages, or a run's loader. Without, the
    /// editor takes the whole tab.
    pub(crate) fn has_output(&self) -> bool {
        !self.headers.is_empty()
            || self.plan.is_some()
            || self.run_error.is_some()
            || !self.messages.is_empty()
            || self.running
    }

    /// The loader to draw: from the moment a run starts until it is over.
    pub(crate) fn loader(&self) -> Option<Loader> {
        if !self.running {
            return None;
        }
        Some(if self.headers.is_empty() && self.plan.is_none() {
            Loader::Blank
        } else {
            Loader::OverData
        })
    }

    // Every kind of tab is built from all of these for now.
    #[allow(clippy::too_many_arguments)]
    fn base(
        id: u64,
        kind: TabKind,
        title: String,
        editor: Entity<EditorState>,
        where_input: Entity<EditorState>,
        order_input: Entity<EditorState>,
        limit_input: Entity<EditorState>,
        table: Entity<TableState<ResultDelegate>>,
        cx: &App,
    ) -> Self {
        // A tab stop, so Tab from the filter / editor lands in the grid. The
        // flag lives on the shared focus entry, so the widget's own copy (which
        // it tracks) picks it up too.
        let grid_focus = table.read(cx).focus_handle(cx).tab_stop(true);
        Self {
            id,
            kind,
            title,
            editor,
            where_input,
            order_input,
            limit_input,
            page: 0,
            first_row: 0,
            total_rows: None,
            capped_total: None,
            table_pk: None,
            table,
            grid_focus,
            headers: Vec::new(),
            edits: StagedEdits::default(),
            base_sql: None,
            last_sql: None,
            last_page: (0, false),
            sort_state: None,
            edit_target: None,
            edit_cols: Vec::new(),
            editing: None,
            editing_multi: false,
            current_row: None,
            cursor: None,
            sel: RowSel::default(),
            menu_cell: None,
            cursor_on_load: false,
            history: Default::default(),
            running: false,
            busy: Busy::Running,
            busy_since: Instant::now(),
            applying: None,
            run_gen: 0,
            db_session: None,
            in_transaction: false,
            needs_load: false,
            plan: None,
            plan_analyze: false,
            editor_split: EDITOR_SPLIT,
            value_split: VALUE_SPLIT,
            doc: None,
            editor_run: None,
            clause_error: None,
            run_error: None,
            messages: Vec::new(),
        }
    }

    /// A blank ad-hoc query tab ("Query N").
    pub(crate) fn query(
        id: u64,
        n: u64,
        slot: LspSlot,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let weak = cx.weak_entity();
        let editor = make_sql_editor("SELECT * FROM ... ;  (press Run)", slot, id, window, cx);
        cx.subscribe(&editor, move |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                clear_marks(&input, cx);
                this.forget_error_spot(id);
                this.mark_session_dirty(cx);
            }
        })
        .detach();
        let where_input = cx.new(|cx| one_line_editor(window, cx));
        let order_input = cx.new(|cx| one_line_editor(window, cx));
        let limit_input = cx.new(|cx| one_line_editor(window, cx));
        let table = make_grid(weak, id, window, cx);
        Tab::base(
            id,
            TabKind::Query,
            format!("Query {n}"),
            editor,
            where_input,
            order_input,
            limit_input,
            table,
            cx,
        )
    }

    /// The singleton scratch tab: editor seeded from disk and auto-saved on edit.
    /// `key` is the connection the text belongs to (`None` = the global scratch,
    /// used while not connected).
    pub(crate) fn scratch(
        id: u64,
        key: Option<String>,
        slot: LspSlot,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let weak = cx.weak_entity();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .placeholder("Scratch query — auto-saved")
                .default_value(session::store::load_scratch(key.as_deref()));
            state.lsp_mut().completion_provider = Some(Rc::new(SqlCompletion::new(slot, id)));
            state
        });
        // Persist scratch text to disk on every change.
        cx.subscribe(&editor, move |this, emitter, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                clear_marks(&emitter, cx);
                this.forget_error_spot(id);
                session::store::save_scratch(key.as_deref(), &emitter.read(cx).value());
            }
        })
        .detach();
        let where_input = cx.new(|cx| one_line_editor(window, cx));
        let order_input = cx.new(|cx| one_line_editor(window, cx));
        let limit_input = cx.new(|cx| one_line_editor(window, cx));
        let table = make_grid(weak, id, window, cx);
        Tab::base(
            id,
            TabKind::Scratch,
            "Scratch".into(),
            editor,
            where_input,
            order_input,
            limit_input,
            table,
            cx,
        )
    }

    /// A file of the connection's folder. Its text arrives later
    /// (`Workspace::load_file`); every edit decides whether it differs from
    /// what is on disk. A `.sql` file gets the SQL editor (highlighting,
    /// completion, Run); anything else plain text.
    pub(crate) fn file(
        id: u64,
        path: PathBuf,
        slot: LspSlot,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let weak = cx.weak_entity();
        let sql = is_sql_path(&path);
        let editor = if sql {
            make_sql_editor("", slot, id, window, cx)
        } else {
            cx.new(|cx| EditorState::new(window, cx).line_number(true))
        };
        cx.subscribe(&editor, move |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                clear_marks(&input, cx);
                this.forget_error_spot(id);
                this.file_changed(id, cx);
            }
        })
        .detach();
        let where_input = cx.new(|cx| one_line_editor(window, cx));
        let order_input = cx.new(|cx| one_line_editor(window, cx));
        let limit_input = cx.new(|cx| one_line_editor(window, cx));
        let table = make_grid(weak, id, window, cx);
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let mut tab = Tab::base(
            id,
            TabKind::File { path, sql },
            title,
            editor,
            where_input,
            order_input,
            limit_input,
            table,
            cx,
        );
        tab.doc = Some(FileDoc::new());
        tab
    }

    /// The file a File tab shows.
    pub(crate) fn file_path(&self) -> Option<&std::path::Path> {
        match &self.kind {
            TabKind::File { path, .. } => Some(path),
            _ => None,
        }
    }

    /// A File tab with changes not saved yet.
    pub(crate) fn file_dirty(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty)
    }

    /// A File tab Save has something to do for: unsaved changes, or its file
    /// deleted on disk (Save writes it again).
    pub(crate) fn file_needs_save(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.dirty || d.missing)
    }

    /// Whether Run / Explain / Format apply: everything but a non-SQL file.
    pub(crate) fn runs_sql(&self) -> bool {
        !matches!(self.kind, TabKind::File { sql: false, .. })
    }

    /// A table-browse tab; the WHERE / ORDER BY / LIMIT inputs re-run the query
    /// on Enter.
    pub(crate) fn table(
        id: u64,
        schema: String,
        table_name: String,
        slot: LspSlot,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let weak = cx.weak_entity();
        let editor = make_sql_editor("", slot.clone(), id, window, cx);
        // The bar labels each field with its keyword, so the placeholder only
        // shows what goes after it. Both complete the table's columns.
        let clause_input = |key: &str,
                            keyword: &str,
                            example: &str,
                            window: &mut Window,
                            cx: &mut Context<Workspace>| {
            let completion = SqlCompletion::clause(
                slot.clone(),
                &format!("tab-{id}-{key}"),
                lsp::clause_head(&schema, &table_name, keyword),
            );
            let example = example.to_string();
            cx.new(|cx| {
                let mut state = one_line_editor(window, cx).placeholder(example);
                state.lsp_mut().completion_provider = Some(Rc::new(completion));
                state
            })
        };
        let where_input = clause_input(
            "where",
            "WHERE",
            "e.g. id > 10 AND name ILIKE 'a%'",
            window,
            cx,
        );
        let order_input = clause_input("order", "ORDER BY", "default: primary key", window, cx);
        let limit_input = cx.new(|cx| {
            one_line_editor(window, cx)
                .placeholder("none")
                .default_value(super::ROW_LIMIT.to_string())
        });
        for input in [&where_input, &order_input, &limit_input] {
            cx.subscribe(input, move |this, _i, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.apply_where(id, cx),
                InputEvent::Change => {
                    if let Some(tab) = this.tab_mut(id) {
                        tab.clause_error = None;
                    }
                    this.forget_error_spot(id);
                    this.mark_session_dirty(cx);
                }
                _ => {}
            })
            .detach();
        }
        let table = make_grid(weak, id, window, cx);
        let title = format!("{schema}.{table_name}");
        Tab::base(
            id,
            TabKind::Table {
                schema,
                table: table_name,
            },
            title,
            editor,
            where_input,
            order_input,
            limit_input,
            table,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// Display flattening is DISPLAY-only: newlines become `⏎`, tabs a space,
    /// and only the drawn text is capped (the editor gets `tab.rows` in full).
    #[test]
    fn display_text_flattens_and_caps() {
        assert_eq!(display_text("a\r\nb\tc"), "a⏎b c");
        assert_eq!(display_text("plain"), "plain");
        let long = "x".repeat(CELL_MAX_CHARS + 10);
        let shown = display_text(&long);
        assert_eq!(shown.chars().count(), CELL_MAX_CHARS + 1);
        assert_eq!(shown.chars().last(), Some('…'));
        // Exactly at the cap: nothing is added.
        let exact = "y".repeat(CELL_MAX_CHARS);
        assert_eq!(display_text(&exact), exact);
    }

    /// The grid is handed the tab's rows without a copy of them: an edit
    /// shares the loaded rows, and the grid shows the edited value.
    #[gpui::test]
    fn the_grid_shares_the_loaded_rows(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 3, cx);
                editable_tab(ws, id, vec!["id", "name"]);
                ws.set_cell_value(id, 1, 1, CellValue::Text("x".into()), cx);
                let tab = ws.tab(id).unwrap();
                let grid = tab.table.read(cx).delegate().rows.clone();
                assert!(grid.shares_loaded(&tab.edits.rows));
                assert_eq!(grid.cell(1, 1), Some(&CellValue::Text("x".into())));
                assert_eq!(
                    grid.loaded_cell(1, 1),
                    Some(&CellValue::Text("r1c1".into()))
                );
            })
            .unwrap();
    }

    /// The grid has one more column than the result (the row-number gutter),
    /// dragged widths survive a re-run of the same query, and a column never
    /// shrinks below its default width.
    #[gpui::test]
    fn gutter_column_and_resize_rules(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let table = ws.tab(id).unwrap().table.clone();
                let headers = vec!["id".to_string(), "name".to_string()];
                table.update(cx, |ts, _cx| {
                    let d = ts.delegate_mut();
                    d.set(
                        &headers,
                        GridRows::new(vec![vec![CellValue::Null, CellValue::Null]]),
                    );
                    assert_eq!(d.columns.len(), headers.len() + 1);
                    assert_eq!(d.columns[ROWNUM_COL].width, ROWNUM_W);
                    assert_eq!(d.columns[1].name.as_ref(), "id");

                    // Widen "name", then re-run the same query: the width sticks.
                    assert!(d.set_col_width(2, px(300.)));
                    d.set(&headers, GridRows::default());
                    assert_eq!(d.columns[2].width, px(300.));

                    // Below the default is clamped (and reported as no change).
                    assert!(!d.set_col_width(1, px(20.)));
                    assert_eq!(d.columns[1].width, COL_W);
                    assert!(!d.set_col_width(ROWNUM_COL, px(1.)));
                    assert_eq!(d.columns[ROWNUM_COL].width, ROWNUM_W);

                    // The gutter grows to fit deep pages' row numbers.
                    d.fit_gutter(4_200);
                    assert_eq!(d.columns[ROWNUM_COL].width, ROWNUM_W);
                    d.fit_gutter(10_000_000);
                    assert_eq!(d.columns[ROWNUM_COL].width, px(8. * 8. + 16.));
                });
            })
            .unwrap();
    }
}
