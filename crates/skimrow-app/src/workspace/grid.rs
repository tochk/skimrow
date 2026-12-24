//! The results grid: `ResultDelegate` (the gpui-component `TableDelegate` that
//! draws a tab's rows, headers and cell editor) and building the widget. The
//! tab that owns it is `tab.rs`.

use gpui::{
    div, prelude::FluentBuilder as _, px, rgba, App, AppContext, ClickEvent, Context,
    DragMoveEvent, Entity, EntityId, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Render, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
    menu::{PopupMenu, PopupMenuItem},
    table::{Column, TableDelegate, TableState},
    Icon, Sizable as _,
};
use skimrow_db::{CellValue, ColumnType};

use super::colors::{palette, Colors};
use super::select::Press;
use super::staged::GridRows;
use super::tab::Tab;
use super::Workspace;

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
/// A staged value the column's type can't take: a red fill and left bar, over
/// the blue marker and an added row's green.
const INVALID_BG: u32 = 0xef444466;
const INVALID_BAR: u32 = 0xdc2626ff;
const INVALID_HOVER: u32 = 0xef444499;
/// A boolean cell's checkbox.
const BOX_SIZE: Pixels = px(15.);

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

/// Renders a tab's results grid from the tab itself (never the `Workspace`),
/// and hands interactions (cell edit, sort, selection) to the workspace.
pub(crate) struct ResultDelegate {
    columns: Vec<Column>,
    /// The tab's rows as last handed over (a cheap copy: see `staged.rs`).
    rows: GridRows,
    /// Where clicks, edits and the row menu go.
    ws: WeakEntity<Workspace>,
    /// The tab this grid draws (its cursor, selection, marks, sort), and its
    /// id for the workspace's callbacks. Weak: the grid lives inside the tab.
    tab: WeakEntity<Tab>,
    tab_id: u64,
    /// The workspace's one inline cell editor, drawn in the cell being edited.
    cell_input: Option<Entity<InputState>>,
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
            tab: WeakEntity::new_invalid(),
            tab_id,
            cell_input: None,
            resize_grab: None,
        }
    }

    /// The tab this grid draws, once it is an entity (`Workspace::add_tab`),
    /// and the workspace's inline cell editor.
    pub(crate) fn attach(&mut self, tab: WeakEntity<Tab>, cell_input: Entity<InputState>) {
        self.tab = tab;
        self.cell_input = Some(cell_input);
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
        let selected = self.tab.upgrade().is_some_and(|tab| {
            let t = tab.read(cx);
            super::edit::in_multi_selection(t, row_ix) && t.cursor.is_none_or(|(r, _)| r != row_ix)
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
            .tab
            .upgrade()
            .and_then(|t| match t.read(cx).sort_state {
                Some((ci, desc)) if ci == data_ix => Some(if desc { " ▼" } else { " ▲" }),
                _ => None,
            })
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
    /// paste / clear the value of the cell under the pointer (which the press already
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
        let Some(tab) = self.tab.upgrade() else {
            return menu;
        };
        let can_paste = cx.read_from_clipboard().is_some_and(|c| c.text().is_some());
        let tab = tab.read(cx);
        if row_ix >= tab.edits.rows.len() {
            return menu;
        }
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
            .item(
                item("Set to NULL".into(), false, |w, id, row, col, cx| {
                    w.set_cell_null(id, row, col, cx)
                })
                .action(Box::new(super::keynav::GridSetNull))
                .disabled(
                    !super::edit::cell_writable(tab, row_ix, col)
                        || tab.edits.rows.cell(row_ix, col) == Some(&CellValue::Null),
                ),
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
            let (first, tint) = self
                .tab
                .upgrade()
                .map(|t| {
                    let t = t.read(cx);
                    (t.first_row, row_tint(t, row_ix))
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

        let Some(tab_entity) = self.tab.upgrade() else {
            return td_text(cell, c).into_any_element();
        };
        let tab = tab_entity.read(cx);
        let editing = tab.editing == Some((row_ix, col_ix));
        let editable = tab.edit_cols.get(col_ix).is_some_and(|o| o.is_some());
        let edited = tab.edits.rows.is_changed(row_ix, col_ix);
        let tint = row_tint(tab, row_ix);
        let boolean = super::edit::col_type(tab, col_ix) == ColumnType::Bool;
        let checkbox = super::edit::is_checkbox(tab, col_ix);
        let invalid = tab.edits.is_invalid(&tab.col_types, row_ix, col_ix);
        // What marks the cell: (fill, hover, left bar).
        let mark = if invalid {
            Some((INVALID_BG, INVALID_HOVER, INVALID_BAR))
        } else if edited && tint.is_none() {
            Some((EDITED_BG, EDITED_HOVER, EDITED_BAR))
        } else {
            None
        };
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
        let cell_input = self.cell_input.clone();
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
                .children(cell_input.as_ref().map(|input| {
                    Input::new(input)
                        .appearance(false)
                        .small()
                        .suffix(expand_button(self.ws.clone(), tab_id))
                }))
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
        let base = if checkbox {
            let on = matches!(cell, Some(CellValue::Text(s)) if s == "t");
            let empty = match cell {
                Some(CellValue::Null) if default_hint => Some("DEFAULT"),
                Some(CellValue::Null) => Some("NULL"),
                _ => None,
            };
            // Dim, not the NULL grey: only the label tells NULL from false.
            td_box()
                .gap_2()
                .text_color(c.fg_dim)
                .child(bool_box(self.ws.clone(), tab_id, row_ix, col_ix, on, cx))
                .children(empty)
        } else if default_hint {
            td_box().text_color(text.fg_null).child("DEFAULT")
        } else {
            match cell {
                Some(CellValue::Text(s)) if boolean => {
                    td_box().text_color(text.fg).child(bool_text(s))
                }
                _ => td_text(cell, text),
            }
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
                // A deleted / added row's tint wins over that marker; a value
                // the column can't take is red in an added row too.
                .when_some(tint.filter(|_| mark.is_none()), |d, (bg, hover)| {
                    d.bg(rgba(bg)).hover(move |s| s.bg(rgba(hover)))
                })
                .when_some(mark, |d, (bg, hover, bar)| {
                    d.bg(rgba(bg)).hover(move |s| s.bg(rgba(hover))).child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(rgba(bar)),
                    )
                })
                .when(mark.is_none() && tint.is_none(), |d| {
                    d.hover(|s| s.bg(c.hover))
                })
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
                // The press selected; a double click edits (not a checkbox).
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
            // Inside a selection of several rows the menu acts on all of them:
            // moving the cursor would shrink it to one.
            let multi = w.with_tab(tab_id, cx, |tab| {
                tab.menu_cell = Some((row, col));
                super::edit::in_multi_selection(tab, row)
            });
            if multi != Some(false) {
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

/// The checkbox of a boolean cell: a click on it toggles the value (Shift and
/// Ctrl clicks stay the selection's; the press has moved the cursor here).
/// Drawn by us — gpui-component's `Checkbox` takes the focus from the grid.
fn bool_box(
    ws: WeakEntity<Workspace>,
    tab_id: u64,
    row: usize,
    col: usize,
    on: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = gpui_component::ActiveTheme::theme(cx);
    div()
        .id(SharedString::from(format!("bool-{row}-{col}")))
        .debug_selector(|| format!("bool-{row}-{col}"))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(BOX_SIZE)
        .rounded(px(3.))
        .border_1()
        .border_color(theme.muted_foreground)
        .when(on, |d| {
            d.bg(theme.primary).border_color(theme.primary).child(
                Icon::empty()
                    .path("icons/check.svg")
                    .size(px(11.))
                    .text_color(theme.primary_foreground),
            )
        })
        .on_click(move |ev: &ClickEvent, _, app| {
            let m = ev.modifiers();
            if m.shift || m.secondary(app) {
                return;
            }
            // Every click of a fast double one counts.
            app.stop_propagation();
            ws.update(app, |w, cx| w.toggle_bool(tab_id, row, col, cx))
                .ok();
        })
}

/// How a read-only boolean reads: the server prints `t` / `f`.
fn bool_text(s: &str) -> String {
    match s {
        "t" => "true".into(),
        "f" => "false".into(),
        other => other.into(),
    }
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
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.set_cell_value(id, 1, 1, CellValue::Text("x".into()), cx);
                let tab = ws.tab(id, cx).unwrap();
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
                let table = ws.tab(id, cx).unwrap().table.clone();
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
