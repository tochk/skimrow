//! Shared `#[cfg(test)]` helpers used by the per-module workspace tests.

use super::*;
use gpui::TestAppContext;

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
    cx.update(|cx| gpui_component::init(cx));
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
    ws.active_id().expect("active tab")
}

/// Make `tab_id` an editable result over `public.widget(id pk, …)`.
pub(super) fn editable_tab(ws: &mut Workspace, tab_id: u64, headers: Vec<&str>) {
    let tab = ws.tab_mut(tab_id).expect("tab");
    tab.headers = headers.iter().map(|s| s.to_string()).collect();
    tab.edit_target = Some(EditTarget {
        schema: "public".into(),
        table: "widget".into(),
        pk_columns: vec!["id".into()],
        ..Default::default()
    });
    tab.edit_cols = headers.iter().map(|s| Some(s.to_string())).collect();
}

/// Give `tab_id` `rows` as a loaded result (`rows` and `orig_rows`, as a run
/// leaves them).
pub(super) fn load_rows(ws: &mut Workspace, tab_id: u64, rows: Vec<Vec<CellValue>>) {
    let tab = ws.tab_mut(tab_id).expect("tab");
    tab.orig_rows = rows.clone();
    tab.rows = rows;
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
    let tab = ws.tab_mut(tab_id).expect("tab");
    tab.headers = headers.iter().map(|s| s.to_string()).collect();
    tab.rows = rows.clone();
    tab.orig_rows = rows;
    ws.refresh_table(tab_id, cx);
}
