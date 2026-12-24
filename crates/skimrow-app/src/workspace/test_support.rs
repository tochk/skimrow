//! Shared `#[cfg(test)]` helpers used by the per-module workspace tests.

use super::staged::StagedEdits;
use super::*;
use gpui::TestAppContext;
use skimrow_db::EditTarget;

/// A workspace whose database requests the test answers itself (on its own
/// thread — see `DbHandle::unserved`).
pub(super) fn unserved_workspace(
    cx: &mut TestAppContext,
) -> (gpui::WindowHandle<Workspace>, skimrow_db::Unserved) {
    cx.update(gpui_component::init);
    let (db, unserved) = DbHandle::unserved();
    let window =
        cx.add_window(|window, cx| Workspace::new(db, Settings::default(), None, window, cx));
    (window, unserved)
}

pub(super) fn new_workspace(cx: &mut TestAppContext) -> gpui::WindowHandle<Workspace> {
    cx.update(gpui_component::init);
    let db = DbHandle::idle();
    cx.add_window(|window, cx| Workspace::new(db, Settings::default(), None, window, cx))
}

/// Open a blank Query tab and return its id (for tests needing a result grid).
pub(super) fn seed_query_tab(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> u64 {
    ws.open_query_tab(window, cx);
    ws.active_id(cx).expect("active tab")
}

/// Make `tab_id` an editable result over `public.widget(id pk, …)`.
pub(super) fn editable_tab(ws: &mut Workspace, tab_id: u64, headers: Vec<&str>, cx: &mut App) {
    let mut tab = ws.tab_mut(tab_id, cx).expect("tab");
    tab.headers = headers.iter().map(|s| s.to_string()).collect();
    tab.edit_target = Some(EditTarget {
        schema: "public".into(),
        table: "widget".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    });
    tab.edit_cols = headers.iter().map(|s| Some(s.to_string())).collect();
}

/// An editable `widget(id smallint, ok bool, n smallint)` of 4 rows — `ok` is
/// true, false, NULL, true — drawn in its grid, which has the focus and the
/// cursor on row 0's `ok`.
pub(super) fn typed_tab(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> u64 {
    let text = |s: &str| CellValue::Text(s.into());
    let headers = vec!["id", "ok", "n"];
    let id = seed_query_tab(ws, window, cx);
    editable_tab(ws, id, headers, cx);
    ws.tab_mut(id, cx).expect("tab").col_types =
        vec![ColumnType::Int2, ColumnType::Bool, ColumnType::Int2];
    let rows = [text("t"), text("f"), CellValue::Null, text("t")]
        .into_iter()
        .enumerate()
        .map(|(i, ok)| vec![text(&i.to_string()), ok, text("5")])
        .collect();
    load_rows(ws, id, rows, cx);
    show_result(ws, id, cx);
    ws.set_cursor(id, 0, 1, cx);
    ws.focus_grid(window, cx);
    id
}

/// Give `tab_id` `rows` as a loaded result, nothing staged on it (as a run
/// leaves it).
pub(super) fn load_rows(ws: &mut Workspace, tab_id: u64, rows: Vec<Vec<CellValue>>, cx: &mut App) {
    ws.tab_mut(tab_id, cx).expect("tab").edits = StagedEdits::new(rows);
}

/// Change loaded cell `(row, col)` of `tab_id` (a test's setup; drops what
/// was staged).
pub(super) fn set_loaded(
    ws: &mut Workspace,
    tab_id: u64,
    row: usize,
    col: usize,
    value: CellValue,
    cx: &mut App,
) {
    let mut rows = ws.tab(tab_id, cx).expect("tab").edits.rows.to_vec();
    rows[row][col] = value;
    load_rows(ws, tab_id, rows, cx);
}

/// Cell `(row, col)` of `tab_id` as the grid shows it.
pub(super) fn cell(ws: &Workspace, tab_id: u64, row: usize, col: usize, cx: &App) -> CellValue {
    ws.tab(tab_id, cx)
        .and_then(|t| t.edits.rows.cell(row, col).cloned())
        .expect("cell")
}

/// Hand `tab_id`'s whole result — columns and rows — to its grid, as a run's
/// result does.
pub(super) fn show_result(ws: &mut Workspace, tab_id: u64, cx: &mut Context<Workspace>) {
    let tab = ws.tab(tab_id, cx).expect("tab");
    let (headers, rows, table) = (
        tab.headers.clone(),
        tab.edits.rows.clone(),
        tab.table.clone(),
    );
    table.update(cx, |ts, cx| {
        ts.delegate_mut().set(&headers, rows);
        ts.refresh(cx);
    });
}

/// Give `tab_id` an `n`-row result over `headers` (cells `r{row}c{col}`), so
/// there are cells for the cursor to stand on.
pub(super) fn seed_rows(
    ws: &mut Workspace,
    tab_id: u64,
    headers: Vec<&str>,
    n: usize,
    cx: &mut Context<Workspace>,
) {
    let rows: Vec<Vec<CellValue>> = (0..n)
        .map(|r| {
            (0..headers.len())
                .map(|c| CellValue::Text(format!("r{r}c{c}")))
                .collect()
        })
        .collect();
    ws.tab_mut(tab_id, cx).expect("tab").headers = headers.iter().map(|s| s.to_string()).collect();
    load_rows(ws, tab_id, rows, cx);
    show_result(ws, tab_id, cx);
}
