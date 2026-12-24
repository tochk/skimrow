//! The main application view: schema sidebar, center (SQL editor + results
//! table), and a bottom area (query log, messages, terminal).
//!
//! `Workspace` is the window's root entity; the connection, the sidebar's two
//! trees, the terminal, the updater and each tab are entities of their own
//! that report to it through events (docs/dev/workspace.md).
//!
//! Editing works for any query whose result maps to a single table with a known
//! primary key (resolved via `DbHandle::describe`). Cells are edited inline in
//! the grid; an edit is staged and its SQL shown before you Apply it. Clicking a
//! column header re-runs the query ordered by that column. Every executed query
//! is recorded in the query log.

use crate::lsp::{self, LspSlot};
use gpui::ClipboardItem;
use gpui::{
    actions, div, prelude::FluentBuilder as _, px, rgba, App, AppContext, ClickEvent, Context,
    Entity, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Window,
    WindowBounds, WindowControlArea,
};
use gpui_component::{
    button::{Button, ButtonVariants},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState, Textarea, TextareaState},
    resizable::{h_resizable, resizable_panel, v_resizable},
    table::ColumnSort,
    tree::{TreeItem, TreeState},
    v_flex, Disableable, Icon, IconName, Sizable,
};
use skimrow_config::{ConnectionEntry, Settings};
use skimrow_db::{
    CellValue, ColumnType, ConnId, ConnSetup, ConnectionConfig, DbHandle, ExportFormat, QueryEvent,
    RelationDetail, RelationKind, RowEdit, SchemaObjects,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

mod autoscroll;
mod bottom;
mod chrome;
pub(crate) mod colors;
mod conn;
mod conn_view;
mod connection;
mod dialogs;
mod discard;
mod edit;
mod export;
mod files;
mod grid;
mod keynav;
mod menu;
mod modal;
mod query;
mod select;
mod session;
mod settings;
mod sidebar_view;
mod staged;
mod tab;
mod tab_view;
mod tabs;
mod tree;
mod undo;
mod update;
mod util;
mod view;

use autoscroll::AutoScroll;
use colors::{palette, Colors};
use conn::ConnForm;
use connection::Connection;
use files::{FileTree, SidebarView};
pub use keynav::bind_keys;
#[cfg(test)]
pub(crate) use keynav::primary;
use keynav::*;
use menu::bind_menu_keys;
use menu::MenuBar;
use modal::{Confirm, Modal, ModalFocus, TrustHostKey};
use query::QueryLog;
use settings::SettingsPage;
use tab::{Busy, Clause, Loader, PageMove, Tab, TabKind};
use tree::{NodeMeta, SchemaTree};
pub use update::init_updates;
use update::{UpdateState, Updater};
use util::{entry_config, entry_to_config, oneline, order_by_sql, rel_icon, window_title};

actions!(
    skimrow,
    [
        RunQuery,
        CancelQuery,
        TogglePalette,
        ClosePalette,
        ToggleTerminal,
        TerminalCopy,
        TerminalCopyOrInterrupt,
        TerminalPaste,
        TerminalSelectAll,
        ToggleConnections,
        ToggleScratch,
        ToggleSettings,
        TreeOpenSelected
    ]
);

const ROW_LIMIT: usize = 500;

/// Lightweight milestone logging to stderr, enabled by setting `SKIMROW_LOG`.
fn log(msg: impl AsRef<str>) {
    if std::env::var_os("SKIMROW_LOG").is_some() {
        eprintln!("[skimrow] {}", msg.as_ref());
    }
}

// ---- workspace ----------------------------------------------------------

pub struct Workspace {
    db: DbHandle,
    /// The connection (see `connection.rs`).
    connection: Entity<Connection>,
    status: String,

    /// Sidebar schema tree (see `tree.rs`).
    tree: Entity<SchemaTree>,
    /// The sidebar's other view: the connection's folder (see `files.rs`).
    files: Entity<FileTree>,
    /// The folder dialog is up.
    picking_folder: bool,
    /// The file-system watcher (none under test, or where the OS refused
    /// one): the directories the Files view shows and those of the open
    /// files (`files.rs`).
    watch: Option<files::FsWatch>,
    /// Which of the two the sidebar shows.
    sidebar: SidebarView,
    /// A tree row's keyboard-opened context menu and where it shows (either
    /// tree's).
    sidebar_menu: Option<(
        Entity<gpui_component::menu::PopupMenu>,
        gpui::Point<gpui::Pixels>,
    )>,
    /// The env connection's folder (it has no saved entry to keep one in).
    env_folder: Option<PathBuf>,

    /// Open center tabs and the index of the active one (None = welcome pane).
    tabs: Vec<Entity<Tab>>,
    active: Option<usize>,
    /// Monotonic id source for tabs + the "Query N" counter.
    next_tab_id: u64,
    /// Scroll state of the tab strip; the active tab it last saw, and the one
    /// it last scrolled into view (see `render`).
    tab_strip: ScrollHandle,
    strip_seen: Option<u64>,
    strip_revealed: Option<u64>,

    /// What the current connection's session files are keyed by: the saved
    /// connection's id, or `session::ENV_CONN_KEY`. `None` = nothing persisted.
    conn_key: Option<String>,
    /// The connection's saved tabs have been restored, so the open tabs are now
    /// its set and may be written back (see `session.rs`).
    session_ready: bool,
    /// Whether a debounced session write is already scheduled.
    session_flush: bool,
    /// The tab set last read from / written to disk, to skip identical writes.
    last_saved: Option<skimrow_config::SavedTabs>,
    /// Last title pushed to the OS window (taskbar / alt-tab), so it's only
    /// sent to the platform when it actually changes.
    window_title: String,
    /// The window this is the root of (`with_window`).
    window: gpui::AnyWindowHandle,

    /// Shared inline-cell editor (only the active tab edits a cell at a time).
    cell_input: Entity<InputState>,
    /// Full-value editor for cells whose text spans multiple lines.
    cell_multi: Entity<TextareaState>,

    log: QueryLog,

    /// The dialog showing, if any (see `modal.rs`).
    modal: Option<Modal>,
    /// The Settings dialog's page, and its scroll (see `settings.rs`).
    settings_page: SettingsPage,
    settings_scroll: ScrollHandle,
    /// Settings' category list (a tab stop; Up / Down switch pages).
    settings_nav: gpui::FocusHandle,
    /// The application menu (see `menu.rs`).
    app_menu: MenuBar,
    modal_focus: ModalFocus,
    palette_input: Entity<InputState>,
    /// The palette's list (scrolled to keep the highlighted command in view).
    palette_scroll: ScrollHandle,

    /// The embedded terminal (see `bottom.rs`).
    terminal: Entity<bottom::TerminalPanel>,
    /// Settings' shell field (its placeholder names the default shell, once
    /// the terminal has found it).
    shell_input: Entity<InputState>,

    // Connections.
    settings: Settings,
    /// Whether the connection manager is showing the add form.
    conn_adding: bool,
    form: ConnForm,
    /// A once-a-second repaint is scheduled while something waits on the
    /// database, so the loaders' elapsed counters move even when the spinners
    /// don't animate (the OS asks for reduced motion). Started from the tabs'
    /// and the connection's observers.
    wait_ticker: bool,

    /// Latest window geometry seen in `render`, and whether a debounced write of
    /// it is already scheduled (resizing renders every frame — one write wins).
    pending_geom: Option<skimrow_config::WindowState>,
    geom_flush: bool,

    /// Middle-click autoscroll, while it is running (see `autoscroll.rs`).
    autoscroll: Option<AutoScroll>,
    /// A left-button drag selecting grid rows, while it runs (see `select.rs`).
    row_drag: Option<select::RowDrag>,

    /// The updater (see `update.rs`).
    updater: Entity<Updater>,

    /// Fallback focus for the workspace root, taken whenever nothing else holds
    /// focus (no tab open, the focused input just unmounted). gpui dispatches
    /// keys along the focus path, so with nothing focused no binding would
    /// reach our handlers and the keyboard would be dead.
    root_focus: gpui::FocusHandle,
}

/// The window's geometry as stored in settings. A maximized window reports its
/// *restore* bounds, so unmaximizing after a restart lands on the size the user
/// last dragged.
fn geom_state(bounds: WindowBounds, is_maximized: bool) -> skimrow_config::WindowState {
    let b = bounds.get_bounds();
    skimrow_config::WindowState {
        x: f32::from(b.origin.x),
        y: f32::from(b.origin.y),
        width: f32::from(b.size.width),
        height: f32::from(b.size.height),
        maximized: matches!(bounds, WindowBounds::Maximized(_)) || is_maximized,
    }
}

fn window_geom(window: &Window) -> skimrow_config::WindowState {
    geom_state(window.window_bounds(), window.is_maximized())
}

impl Workspace {
    pub fn new(
        db: DbHandle,
        settings: Settings,
        auto: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette_input = cx.new(|cx| InputState::new(window, cx).placeholder("Type a command…"));
        let cell_input = cx.new(|cx| InputState::new(window, cx));
        // A value with newlines CANNOT go into the single-line `cell_input`: gpui's
        // text system panics ("text argument should not contain newlines") when it
        // shapes such a line. Multi-line values are edited in full in this second
        // input, in the pane under the grid (`value_pane`). Empty saves as NULL.
        let cell_multi = cx.new(|cx| TextareaState::new(window, cx).placeholder("NULL"));

        // Commit inline edits on Enter *and* on focus loss — clicking away from a
        // cell stages the edit exactly like pressing Enter (Esc is the only way to
        // discard, handled by the `ClosePalette`/escape action, which clears
        // `editing` first so the resulting blur commits nothing). Enter also
        // steps the cursor down a row and keeps the keyboard in the grid.
        cx.subscribe(
            &cell_input,
            |this, _input, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_and_advance(cx),
                // Not when the edit just moved on to the value pane.
                InputEvent::Blur if !this.active_tab(cx).is_some_and(|t| t.editing_multi) => {
                    this.commit_cell_edit(cx)
                }
                _ => {}
            },
        )
        .detach();

        // The multi-line editor keeps Enter for newlines, so it commits only on
        // Ctrl/Cmd+Enter (or the Save button / moving to another cell). It must NOT
        // commit on blur either: clicking its own Cancel button blurs it first.
        cx.subscribe(&cell_multi, |this, _input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = event
            {
                if this.active_tab(cx).is_some_and(|t| t.editing.is_some()) {
                    this.focus_grid_soon(cx);
                }
                this.commit_cell_edit(cx);
            }
        })
        .detach();

        // The palette: typing filters (the first match highlighted again),
        // Enter runs the highlighted command.
        cx.subscribe_in(
            &palette_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.palette_select(0, cx),
                InputEvent::PressEnter { .. } => this.run_palette_selected(window, cx),
                _ => {}
            },
        )
        .detach();

        let form = ConnForm::new(window, cx);
        let tree = Self::new_schema_tree(db.clone(), window, cx);
        let files = Self::new_file_tree(cx);
        // Back from another app: the files may have changed meanwhile (the
        // watcher may have missed it, e.g. on a network drive).
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.recheck_disk(window, cx);
            }
        })
        .detach();

        // The terminal's shell (Settings): empty runs the platform default,
        // which the placeholder names. Saved as typed; the next terminal
        // started uses it.
        let shell_input =
            cx.new(|cx| InputState::new(window, cx).default_value(settings.terminal_shell.clone()));
        cx.subscribe(&shell_input, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let shell = input.read(cx).value().trim().to_string();
                this.set_terminal_shell(shell, cx);
            }
        })
        .detach();

        // Remember the window geometry so the next launch reopens the same size
        // and position (otherwise gpui picks its default bounds every start).
        // Fires on the OS close path (Windows close button / Alt+F4); the Linux
        // title-bar button calls `save_window_geometry` itself before removing
        // the window.
        // Quitting also installs a downloaded update (`update.rs`).
        // Unsaved file changes are asked about first (the dialog then closes
        // the window itself).
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let go = weak
                .update(cx, |this, cx| this.request_close_window(cx))
                .unwrap_or(true);
            if !go {
                return false;
            }
            let _ = weak.update(cx, |this, cx| {
                this.save_window_geometry(window);
                this.flush_session(cx);
                this.install_on_quit(cx);
            });
            session::store::flush_scratch();
            true
        });
        // Cmd+Q / an app-level quit skips the window's close hook.
        cx.on_app_quit(|this, cx| {
            this.install_on_quit(cx);
            async {}
        })
        .detach();

        let settings_auto_update = settings.auto_update;
        let root_focus = cx.focus_handle();
        let terminal = Self::new_terminal(root_focus.clone(), cx);
        let mut this = Self {
            connection: Self::make_connection(db.clone(), auto.clone(), cx),
            db,
            status: "Not connected".into(),
            tree,
            files,
            picking_folder: false,
            watch: None,
            sidebar: SidebarView::default(),
            sidebar_menu: None,
            // Handy for the env connection, which has nowhere to save one.
            env_folder: std::env::var_os("SKIMROW_FOLDER").map(PathBuf::from),
            tabs: Vec::new(),
            active: None,
            next_tab_id: 1,
            tab_strip: ScrollHandle::new(),
            strip_seen: None,
            strip_revealed: None,
            conn_key: auto.as_ref().map(|_| session::ENV_CONN_KEY.to_string()),
            session_ready: false,
            session_flush: false,
            last_saved: None,
            window_title: "skimrow".into(),
            window: window.window_handle(),
            cell_input,
            cell_multi,
            log: QueryLog::default(),
            modal: None,
            settings_page: SettingsPage::default(),
            settings_scroll: ScrollHandle::new(),
            settings_nav: cx.focus_handle().tab_stop(true),
            app_menu: MenuBar::default(),
            modal_focus: ModalFocus::new(cx),
            palette_input,
            palette_scroll: ScrollHandle::new(),
            terminal,
            shell_input,
            settings,
            conn_adding: false,
            form,
            wait_ticker: false,
            pending_geom: None,
            geom_flush: false,
            autoscroll: None,
            row_drag: None,
            updater: Self::new_updater(settings_auto_update, cx),
            root_focus,
        };
        if let Some(cfg) = auto {
            if let Some(pw) = cfg.password.clone() {
                let name = cfg.name.clone();
                this.connection
                    .update(cx, |c, _| c.passwords.insert(name, pw));
            }
            this.start_connect(cfg, cx);
        } else {
            this.modal = Some(Modal::Connections);
            this.conn_adding = this.settings.connections.is_empty();
        }
        // The taskbar / alt-tab can't see our client-area title bar: the real
        // window title names the connection, kept in step as it changes.
        cx.observe_in(&this.connection, window, |this, _, window, cx| {
            this.sync_window_title(window, cx)
        })
        .detach();
        // The keyboard never stays on something no longer drawn.
        cx.on_focus_lost(window, |this, window, cx| this.focus_lost(window, cx))
            .detach();
        // Remember size/position for the next launch (debounced; see the fn).
        cx.observe_window_bounds(window, |this, window, cx| {
            this.track_window_geometry(window, cx)
        })
        .detach();
        // Never under test: no network, no timers left running.
        #[cfg(not(test))]
        this.updater.update(cx, |u, cx| u.start_checks(cx));
        // Nor the file watcher: its events come from another thread, which the
        // test scheduler refuses (tests call `disk_changed` themselves).
        #[cfg(not(test))]
        this.start_watcher(window, cx);
        this
    }

    /// Run `f` with the window right after the current update — for the paths
    /// that have none at hand: an event from one of the parts, an async
    /// result. This is how they open a tab, move the keyboard or fill an
    /// input; `render` doesn't do it for them.
    pub(super) fn with_window(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let (window, this) = (self.window, cx.weak_entity());
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| f(this, window, cx)).ok();
                })
                .ok();
        });
    }

    /// Name the connection in the OS window's title (when it changed).
    fn sync_window_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = window_title(
            self.conn_cfg(cx)
                .filter(|_| self.conn(cx).is_some())
                .map(|cfg| cfg.name.as_str()),
        );
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    /// A message for the status line (e.g. that the settings couldn't be read
    /// at startup).
    pub fn show_notice(&mut self, message: String) {
        self.status = message;
    }

    /// Write the settings (the in-memory copy is the only writer: see
    /// `Settings::save_to`). Never under test — tests run on the dev
    /// machine, whose real settings they must not touch.
    pub(super) fn save_settings(&mut self) {
        #[cfg(not(test))]
        if let Err(e) = self.settings.save() {
            self.status = format!("Setting changed (disk write failed: {e})");
        }
    }

    /// Keep the window's current geometry for the next launch (the close
    /// paths; `track_window_geometry` covers everything else).
    pub(super) fn save_window_geometry(&mut self, window: &Window) {
        self.save_geometry(window_geom(window));
    }

    fn save_geometry(&mut self, state: skimrow_config::WindowState) {
        if self.settings.window != Some(state) {
            self.settings.window = Some(state);
            self.save_settings();
        }
    }

    /// Note the window's geometry (on every resize / move) and schedule one
    /// write half a second after it stops changing —
    /// so a drag doesn't hammer the settings file, and a geometry change is
    /// persisted even if the app never reaches its close path.
    pub(super) fn track_window_geometry(&mut self, window: &Window, cx: &mut Context<Self>) {
        let state = window_geom(window);
        if self.pending_geom == Some(state) {
            return;
        }
        self.pending_geom = Some(state);
        if self.geom_flush {
            return;
        }
        self.geom_flush = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, _cx| {
                this.geom_flush = false;
                if let Some(state) = this.pending_geom {
                    this.save_geometry(state);
                }
            });
        })
        .detach();
    }

    /// Run `fut` to completion, then apply its output to the workspace and
    /// notify. The single home for the async-result plumbing every DB call
    /// needs; the tab/conn may be gone by the time `apply` runs, so it must
    /// re-look-up whatever it touches.
    fn spawn_db<T: 'static>(
        &self,
        cx: &mut Context<Self>,
        fut: impl std::future::Future<Output = T> + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let out = fut.await;
            this.update(cx, |this, cx| {
                apply(this, out, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether anything shows a loader with an elapsed counter.
    fn waiting(&self, cx: &App) -> bool {
        self.connection.read(cx).connecting.is_some() || self.all_tabs(cx).any(|t| t.running)
    }

    /// Repaint once a second while `waiting` (see `wait_ticker`).
    pub(super) fn tick_wait_labels(&mut self, cx: &mut Context<Self>) {
        if self.wait_ticker || !self.waiting(cx) {
            return;
        }
        self.wait_ticker = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let go_on = this
                .update(cx, |this, cx| {
                    let waiting = this.waiting(cx);
                    this.wait_ticker = waiting;
                    if waiting {
                        cx.notify();
                    }
                    waiting
                })
                .unwrap_or(false);
            if !go_on {
                break;
            }
        })
        .detach();
    }

    // ---- selftest / palette / terminal -----------------------------------

    fn selftest(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.conn(cx) else { return };
        let db = self.db.clone();
        let fut = async move {
            for sql in [
                "DROP TABLE IF EXISTS public.skimrow_selftest",
                "CREATE TABLE public.skimrow_selftest (id int primary key, name text)",
                "INSERT INTO public.skimrow_selftest VALUES (1,'alpha'),(2,NULL)",
            ] {
                let mut rx = db.query(conn, sql);
                while rx.recv().await.is_some() {}
            }
        };
        self.spawn_db(cx, fut, |this, (), cx| {
            this.with_window(cx, |this, window, cx| {
                this.open_table_tab("public".into(), "skimrow_selftest".into(), window, cx);
            });
            log("selftest: table tab requested");
        });
    }

    /// Open the command palette — empty, the first command highlighted — or
    /// close it.
    pub(super) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open() {
            return self.close_modal(cx);
        }
        self.palette_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        self.palette_scroll.set_offset(gpui::Point::default());
        self.show_modal(Modal::Palette { selected: 0 }, cx);
    }

    /// Settings' Browse…: pick the shell's executable.
    pub(super) fn browse_terminal_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as shell".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shell = crate::terminal::quote(&path.to_string_lossy());
            this.update_in(cx, |this, window, cx| {
                this.set_shell_field(shell, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// A shell picked from Settings' list (or Browse) goes into the field —
    /// which saves it, like typing would.
    pub(super) fn set_shell_field(&mut self, shell: String, window: &mut Window, cx: &mut App) {
        self.shell_input
            .update(cx, |i, cx| i.replace_all(shell, window, cx));
    }
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod tests {
    use super::geom_state;
    use crate::workspace::test_support::*;
    use gpui::{point, px, size, Bounds, TestAppContext, WindowBounds};

    #[test]
    fn geometry_keeps_restore_bounds_when_maximized() {
        let bounds = Bounds {
            origin: point(px(30.), px(40.)),
            size: size(px(1000.), px(700.)),
        };
        let windowed = geom_state(WindowBounds::Windowed(bounds), false);
        assert_eq!((windowed.x, windowed.width), (30., 1000.));
        assert!(!windowed.maximized);

        // Maximized stores the *restore* size, flagged so it reopens maximized.
        let max = geom_state(WindowBounds::Maximized(bounds), true);
        assert_eq!((max.width, max.height), (1000., 700.));
        assert!(max.maximized);
    }

    /// The window's geometry goes into the in-memory settings — the one
    /// writer of the file — so saving any other setting later can't put an
    /// older geometry back on disk.
    #[gpui::test]
    fn geometry_lands_in_the_settings(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| ws.track_window_geometry(window, cx))
            .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        window
            .update(cx, |ws, window, _| {
                assert_eq!(ws.settings.window, Some(super::window_geom(window)));
            })
            .unwrap();
    }

    #[gpui::test]
    fn palette_opens_and_closes(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.toggle_palette(window, cx);
                assert!(ws.palette_open());
                ws.toggle_palette(window, cx);
                assert!(!ws.modal_open());
            })
            .unwrap();
    }
}
