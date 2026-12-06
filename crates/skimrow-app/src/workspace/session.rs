//! Per-connection session: which tabs are open (order, active one, each tab's
//! SQL / WHERE / ORDER BY) is saved under the connection's id and reopened on
//! the next connect to it. Rows are never stored — a restored Table tab
//! re-queries the first time it is shown, a Query tab waits for Run.

use super::*;
use skimrow_config::{SavedTab, SavedTabKind, SavedTabs};

/// Session key of the env-var (`SKIMROW_HOST`) connection, which has no saved
/// `ConnectionEntry` and so no id of its own.
pub(super) const ENV_CONN_KEY: &str = "env";

/// The session files. Tests run against the dev machine's real config
/// directory, so there they get an in-memory stand-in instead.
#[cfg(not(test))]
pub(super) mod store {
    use skimrow_config::SavedTabs;
    use std::sync::{mpsc, Mutex, OnceLock};
    use std::time::Duration;

    pub(crate) fn load_tabs(key: &str) -> Option<SavedTabs> {
        skimrow_config::load_tabs(key).unwrap_or_else(|e| {
            crate::workspace::log(format!("saved tabs ignored: {e:#}"));
            None
        })
    }

    pub(crate) fn save_tabs(key: &str, tabs: &SavedTabs) {
        if let Err(e) = skimrow_config::save_tabs(key, tabs) {
            crate::workspace::log(format!("saving tabs failed: {e:#}"));
        }
    }

    pub(crate) fn load_scratch(key: Option<&str>) -> String {
        skimrow_config::load_scratch_for(key)
    }

    /// A save for the scratch writer, or a wait until it has written all.
    enum ScratchWrite {
        Save(Option<String>, String),
        Flush(mpsc::Sender<()>),
    }

    /// Scratch text goes to disk on its own thread: it's saved on every
    /// keystroke, and a config dir on a slow (network) drive would otherwise
    /// make typing stall. One thread keeps the writes in order; a burst
    /// writes only its latest text per file.
    fn scratch_writer() -> &'static Mutex<mpsc::Sender<ScratchWrite>> {
        static WRITER: OnceLock<Mutex<mpsc::Sender<ScratchWrite>>> = OnceLock::new();
        WRITER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<ScratchWrite>();
            let spawned = std::thread::Builder::new()
                .name("skimrow-scratch".into())
                .spawn(move || {
                    while let Ok(first) = rx.recv() {
                        let mut latest: Vec<(Option<String>, String)> = Vec::new();
                        let mut flushed = Vec::new();
                        let mut next = Some(first);
                        while let Some(write) = next.take().or_else(|| rx.try_recv().ok()) {
                            match write {
                                ScratchWrite::Save(key, text) => {
                                    match latest.iter_mut().find(|(k, _)| *k == key) {
                                        Some(entry) => entry.1 = text,
                                        None => latest.push((key, text)),
                                    }
                                }
                                ScratchWrite::Flush(ack) => flushed.push(ack),
                            }
                        }
                        for (key, text) in latest {
                            skimrow_config::save_scratch_for(key.as_deref(), &text);
                        }
                        for ack in flushed {
                            let _ = ack.send(());
                        }
                    }
                });
            if let Err(e) = spawned {
                crate::workspace::log(format!("scratch writer failed to start: {e}"));
            }
            Mutex::new(tx)
        })
    }

    pub(crate) fn save_scratch(key: Option<&str>, text: &str) {
        let write = ScratchWrite::Save(key.map(str::to_string), text.to_string());
        if let Ok(writer) = scratch_writer().lock() {
            if writer.send(write).is_err() {
                // No writer thread: write here instead.
                skimrow_config::save_scratch_for(key, text);
            }
        }
    }

    /// Wait (two seconds at most) until every scratch save so far is on
    /// disk — the app is closing.
    pub(crate) fn flush_scratch() {
        let (ack, done) = mpsc::channel();
        let sent = scratch_writer()
            .lock()
            .is_ok_and(|w| w.send(ScratchWrite::Flush(ack)).is_ok());
        if sent {
            let _ = done.recv_timeout(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
pub(super) mod store {
    use skimrow_config::SavedTabs;
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static TABS: RefCell<HashMap<String, SavedTabs>> = RefCell::default();
        static SCRATCH: RefCell<HashMap<Option<String>, String>> = RefCell::default();
    }

    pub(crate) fn load_tabs(key: &str) -> Option<SavedTabs> {
        TABS.with_borrow(|m| m.get(key).cloned())
    }

    pub(crate) fn save_tabs(key: &str, tabs: &SavedTabs) {
        TABS.with_borrow_mut(|m| m.insert(key.to_string(), tabs.clone()));
    }

    pub(crate) fn load_scratch(key: Option<&str>) -> String {
        SCRATCH.with_borrow(|m| {
            m.get(&key.map(str::to_string))
                .or_else(|| m.get(&None))
                .cloned()
                .unwrap_or_default()
        })
    }

    pub(crate) fn save_scratch(key: Option<&str>, text: &str) {
        SCRATCH.with_borrow_mut(|m| m.insert(key.map(str::to_string), text.to_string()));
    }

    pub(crate) fn flush_scratch() {}
}

/// The number for the next "Query N" tab: one past the highest in use, so a
/// restored "Query 3" is never joined by a second one.
pub(super) fn next_query_n<'a>(titles: impl Iterator<Item = &'a str>) -> u64 {
    titles
        .filter_map(|t| t.strip_prefix("Query ")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

impl Workspace {
    /// The open tabs as they would be written to disk.
    pub(super) fn snapshot_session(&self, cx: &App) -> SavedTabs {
        let tabs = self
            .all_tabs(cx)
            .map(|tab| SavedTab {
                title: tab.title.clone(),
                kind: match &tab.kind {
                    TabKind::Query(pane) => SavedTabKind::Query {
                        sql: pane.editor.read(cx).value().to_string(),
                    },
                    TabKind::Scratch(_) => SavedTabKind::Scratch,
                    TabKind::Table {
                        schema,
                        table,
                        browse,
                    } => SavedTabKind::Table {
                        schema: schema.clone(),
                        table: table.clone(),
                        filter: browse.where_input.read(cx).value().to_string(),
                        order_by: browse.order_input.read(cx).value().to_string(),
                        limit: Some(browse.limit_input.read(cx).value().to_string()),
                    },
                    TabKind::File { path, .. } => SavedTabKind::File {
                        path: path.to_string_lossy().into_owned(),
                    },
                },
            })
            .collect();
        SavedTabs::new(self.active, tabs)
    }

    /// Something a saved session records has changed: schedule one write half a
    /// second out (typing fires this per keystroke), so the set also survives an
    /// exit that never reaches a close hook.
    pub(super) fn mark_session_dirty(&mut self, cx: &mut Context<Self>) {
        if !self.session_ready || self.session_flush {
            return;
        }
        self.session_flush = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.session_flush = false;
                this.flush_session(cx);
            });
        })
        .detach();
    }

    /// Write the current tab set now, if it differs from what is on disk.
    /// A no-op until this connection's saved set has been restored — otherwise
    /// a failed connect (no tabs open) would overwrite it with nothing.
    pub(super) fn flush_session(&mut self, cx: &App) {
        if !self.session_ready || !self.settings.restore_tabs {
            return;
        }
        let Some(key) = self.conn_key.clone() else {
            return;
        };
        let snapshot = self.snapshot_session(cx);
        if self.last_saved.as_ref() == Some(&snapshot) {
            return;
        }
        store::save_tabs(&key, &snapshot);
        self.last_saved = Some(snapshot);
    }

    /// Reopen the connection's saved tabs (once per connect; called from
    /// `render`, which has the window). Tabs opened while not connected belong
    /// to no connection and are replaced — except File tabs: they come from
    /// this connection's folder (opened while it was connecting) and may hold
    /// unsaved changes, so they stay, after the restored ones.
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The selftest opens its own tab and must start from a known state.
        if self.session_ready || std::env::var_os("SKIMROW_SELFTEST").is_some() {
            return;
        }
        let Some(key) = self.conn_key.clone() else {
            return;
        };
        if !self.settings.restore_tabs {
            return;
        }
        let was_active = self.active_id(cx);
        let (kept, dropped): (Vec<Entity<Tab>>, Vec<Entity<Tab>>) = std::mem::take(&mut self.tabs)
            .into_iter()
            .partition(|t| t.read(cx).doc().is_some());
        drop(dropped);
        self.active = None;
        let saved = store::load_tabs(&key);
        let mut file_loads = Vec::new();
        for tab in saved.iter().flat_map(|s| &s.tabs) {
            let id = self.next_tab_id;
            let slot = self.lsp_slot(cx);
            let restored = match &tab.kind {
                SavedTabKind::Query { sql } => {
                    let mut t = Tab::query(id, 0, slot, window, cx);
                    t.title = tab.title.clone();
                    if let Some(editor) = t.editor() {
                        editor.update(cx, |i, cx| i.set_value(sql.clone(), window, cx));
                    }
                    t
                }
                SavedTabKind::Scratch => {
                    if self
                        .all_tabs(cx)
                        .any(|t| matches!(t.kind, TabKind::Scratch(_)))
                    {
                        continue;
                    }
                    Tab::scratch(id, Some(key.clone()), slot, window, cx)
                }
                SavedTabKind::Table {
                    schema,
                    table,
                    filter,
                    order_by,
                    limit,
                } => {
                    if self.all_tabs(cx).any(|t| {
                        matches!(&t.kind, TabKind::Table { schema: s, table: tt, .. }
                            if s == schema && tt == table)
                    }) {
                        continue;
                    }
                    let mut t = Tab::table(id, schema.clone(), table.clone(), slot, window, cx);
                    if let Some(b) = t.browse_mut() {
                        b.where_input
                            .clone()
                            .update(cx, |i, cx| i.set_value(filter.clone(), window, cx));
                        b.order_input
                            .clone()
                            .update(cx, |i, cx| i.set_value(order_by.clone(), window, cx));
                        // Files from before the LIMIT box keep its default.
                        if let Some(limit) = limit {
                            b.limit_input
                                .clone()
                                .update(cx, |i, cx| i.set_value(limit.clone(), window, cx));
                        }
                        b.needs_load = true;
                    }
                    t
                }
                SavedTabKind::File { path } => {
                    let path = std::path::PathBuf::from(path);
                    if kept
                        .iter()
                        .any(|t| t.read(cx).file_path() == Some(path.as_path()))
                    {
                        continue;
                    }
                    file_loads.push(id);
                    Tab::file(id, path, slot, window, cx)
                }
            };
            self.next_tab_id += 1;
            self.add_tab(restored, cx);
        }
        // Read off the UI thread; one that's gone by now closes again.
        for id in file_loads {
            self.load_file(id, window, cx);
        }
        self.sync_watches(cx);
        self.session_ready = true;
        let active = saved
            .as_ref()
            .and_then(|s| s.active)
            .filter(|&i| i < self.tabs.len())
            .or((!self.tabs.is_empty()).then_some(0));
        // A file being worked on stays in front.
        let n_restored = self.tabs.len();
        let kept_active = kept.iter().position(|t| Some(t.read(cx).id) == was_active);
        self.tabs.extend(kept);
        let active = kept_active.map(|i| n_restored + i).or(active);
        self.last_saved = saved;
        if let Some(idx) = active {
            self.activate_tab(idx, window, cx);
        }
    }

    /// Run a restored Table tab's query the first time it becomes the active
    /// tab (called wherever the active tab changes: `activate_tab`,
    /// `remove_tabs`).
    pub(super) fn load_restored_tab(&mut self, cx: &mut Context<Self>) {
        if self.conn(cx).is_none() {
            return;
        }
        let Some(mut tab) = self
            .active_tab_mut(cx)
            .filter(|t| t.browse().is_some_and(|b| b.needs_load))
        else {
            return;
        };
        if let Some(b) = tab.browse_mut() {
            b.needs_load = false;
        }
        let id = tab.id;
        drop(tab);
        self.apply_where(id, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    #[test]
    fn next_query_number_skips_past_the_highest() {
        assert_eq!(next_query_n(std::iter::empty()), 1);
        assert_eq!(next_query_n(["Query 1", "Query 2"].into_iter()), 3);
        // A gap is not reused, and unrelated titles are ignored.
        assert_eq!(next_query_n(["Query 4", "Query 1", "notes"].into_iter()), 5);
    }

    /// Open a Query tab, a filtered Table tab and the scratch tab under `key`,
    /// with the Table tab active.
    fn seed_session(
        ws: &mut Workspace,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        ws.conn_key = Some(key.into());
        ws.session_ready = true;
        ws.open_query_tab(window, cx);
        ws.open_query_tab(window, cx);
        let first = ws.tabs[0].read(cx).id;
        ws.close_tab(first, cx);
        ws.active_tab(cx)
            .unwrap()
            .editor()
            .unwrap()
            .clone()
            .update(cx, |i, cx| i.set_value("select 42", window, cx));
        ws.open_table_tab("public".into(), "users".into(), window, cx);
        let tab = ws.active_tab(cx).unwrap();
        let (filter, order) = (
            tab.browse().unwrap().where_input.clone(),
            tab.browse().unwrap().order_input.clone(),
        );
        let limit = tab.browse().unwrap().limit_input.clone();
        filter.update(cx, |i, cx| i.set_value("id > 5", window, cx));
        order.update(cx, |i, cx| i.set_value("\"name\" DESC", window, cx));
        limit.update(cx, |i, cx| i.set_value("100", window, cx));
        ws.focus_scratch_tab(window, cx);
        ws.activate_tab(1, window, cx);
    }

    #[gpui::test]
    fn session_round_trips_through_a_connection_switch(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_session(ws, "conn-a", window, cx);
                let before = ws.snapshot_session(cx);
                assert_eq!(before.tabs.len(), 3);

                // Switching away saves A's set and leaves B with none of it.
                let cfg = ConnectionConfig::new("b", "127.0.0.1", "d", "u");
                ws.switch_connection(cfg.clone(), Some("conn-b".into()), cx);
                assert!(ws.tabs.is_empty());
                assert_eq!(store::load_tabs("conn-a"), Some(before.clone()));
                ws.restore_session(window, cx);
                assert!(ws.tabs.is_empty());

                // Back on A: same tabs, order, texts and active tab.
                ws.switch_connection(cfg, Some("conn-a".into()), cx);
                ws.restore_session(window, cx);
                assert_eq!(ws.snapshot_session(cx), before);
                assert_eq!(ws.active, Some(1));
                assert_eq!(ws.tabs[0].read(cx).title, "Query 2");
                // Nothing was queried: the Table tab waits to be shown, the
                // Query tab for Run.
                assert!(ws.tabs[1].read(cx).browse().unwrap().needs_load);
                assert!(ws.all_tabs(cx).all(|t| t.last_sql.is_none()));
                assert_eq!(
                    ws.table_query(ws.tabs[1].read(cx).id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 ORDER BY \"name\" DESC LIMIT 100"
                );
                // A new tab doesn't reuse the restored tab's number.
                ws.open_query_tab(window, cx);
                assert_eq!(ws.active_tab(cx).unwrap().title, "Query 3");
            })
            .unwrap();
    }

    /// Connected, the connection's saved tabs reopen right away (no frame
    /// drawn in between), and the active Table tab reads its rows.
    #[gpui::test]
    fn connecting_reopens_the_saved_tabs(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                seed_session(ws, "conn-r", window, cx);
                let saved = ws.snapshot_session(cx);
                store::save_tabs("conn-r", &saved);
                let all: Vec<u64> = ws.all_tabs(cx).map(|t| t.id).collect();
                ws.remove_tabs(&all, cx);
                ws.session_ready = false;
                let cfg = ConnectionConfig::new("r", "127.0.0.1", "d", "u");
                ws.switch_connection(cfg, Some("conn-r".into()), cx);
                assert!(ws.tabs.is_empty());
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(unserved.accept_connects(1), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.tabs.len(), 3);
                let tab = ws.active_tab(cx).unwrap();
                assert!(tab.is_table());
                assert!(!tab.browse().unwrap().needs_load, "its rows were asked for");
                assert!(tab.running);
            })
            .unwrap();
        // The schema list and the Table tab's rows.
        assert_eq!(unserved.pending_jobs(), 2);
    }

    #[gpui::test]
    fn failed_connect_keeps_the_saved_set(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_session(ws, "conn-a", window, cx);
                ws.flush_session(cx);
                let saved = store::load_tabs("conn-a").expect("saved");

                // Reconnect to A, but the restore never runs (connect failed).
                // Whatever happens to the tabs meanwhile must not reach disk.
                let cfg = ConnectionConfig::new("a", "127.0.0.1", "d", "u");
                ws.switch_connection(cfg, Some("conn-a".into()), cx);
                ws.open_query_tab(window, cx);
                ws.flush_session(cx);
                ws.close_all_tabs(cx);
                ws.flush_session(cx);
                assert_eq!(store::load_tabs("conn-a"), Some(saved));
            })
            .unwrap();
    }

    #[gpui::test]
    fn setting_off_neither_restores_nor_saves(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_session(ws, "conn-a", window, cx);
                ws.flush_session(cx);
                let saved = store::load_tabs("conn-a").expect("saved");

                ws.settings.restore_tabs = false;
                let cfg = ConnectionConfig::new("a", "127.0.0.1", "d", "u");
                ws.switch_connection(cfg.clone(), Some("conn-a".into()), cx);
                ws.restore_session(window, cx);
                assert!(ws.tabs.is_empty());
                ws.open_query_tab(window, cx);
                ws.flush_session(cx);
                // Turning it back on mid-session doesn't start saving over the
                // old set either; that is back on the next connect.
                ws.settings.restore_tabs = true;
                ws.flush_session(cx);
                assert_eq!(store::load_tabs("conn-a"), Some(saved.clone()));
                ws.switch_connection(cfg, Some("conn-a".into()), cx);
                ws.restore_session(window, cx);
                assert_eq!(ws.snapshot_session(cx), saved);
            })
            .unwrap();
    }

    #[gpui::test]
    fn scratch_text_is_per_connection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        store::save_scratch(None, "global");
        store::save_scratch(Some("conn-a"), "for a");
        window
            .update(cx, |ws, window, cx| {
                let text = |ws: &Workspace, cx: &App| {
                    ws.active_tab(cx)
                        .unwrap()
                        .editor()
                        .unwrap()
                        .read(cx)
                        .value()
                        .to_string()
                };
                // Not connected: the global scratch.
                ws.focus_scratch_tab(window, cx);
                assert_eq!(text(ws, cx), "global");
                ws.close_all_tabs(cx);
                ws.conn_key = Some("conn-a".into());
                ws.focus_scratch_tab(window, cx);
                assert_eq!(text(ws, cx), "for a");
                // A connection without its own scratch starts from the global one.
                ws.close_all_tabs(cx);
                ws.conn_key = Some("conn-b".into());
                ws.focus_scratch_tab(window, cx);
                assert_eq!(text(ws, cx), "global");
            })
            .unwrap();
    }
}
