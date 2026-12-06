//! The main application view: schema sidebar, center (SQL editor + results
//! table), and a bottom area (query log + pending-edit review).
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
    CellValue, ConnId, ConnSetup, ConnectionConfig, DbHandle, ExportFormat, QueryEvent,
    RelationDetail, RelationKind, RowEdit, SchemaObjects,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

mod autoscroll;
pub(crate) mod colors;
mod conn;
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
mod staged;
mod tab;
mod tabs;
mod tree;
mod undo;
mod update;
mod util;
mod view;

use autoscroll::AutoScroll;
use colors::{palette, Colors};
use conn::ConnForm;
use files::{FileTree, SidebarView};
pub use keynav::bind_nav_keys;
use keynav::*;
pub(crate) use keynav::{ctrl_and_cmd, primary};
pub use menu::bind_menu_keys;
use menu::MenuBar;
use modal::{Modal, ModalFocus};
use query::QueryLog;
use settings::SettingsPage;
use tab::{Busy, Clause, Loader, PageMove, Tab, TabKind};
use tree::{NodeMeta, SchemaTree};
pub use update::init_updates;
use update::UpdateState;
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

/// One command-palette entry.
#[derive(Clone, Copy)]
enum PaletteCmd {
    Run,
    Explain,
    ExplainAnalyze,
    Cancel,
    Refresh,
    Terminal,
    Connections,
    Settings,
    Shortcuts,
    FocusTree,
    FocusFiles,
    OpenFolder,
    SaveFile,
    FocusEditor,
    FocusGrid,
    NextTab,
    PrevTab,
    CloseTab,
    ApplyEdits,
    Undo,
    Redo,
    DuplicateRow,
    Export,
    CopyTsv,
    Format,
    QueryLog,
    Messages,
    CheckUpdates,
    RestartToUpdate,
    Disconnect,
    Quit,
}

const PALETTE_COMMANDS: &[(&str, PaletteCmd)] = &[
    ("Run query", PaletteCmd::Run),
    ("Explain query", PaletteCmd::Explain),
    ("Explain analyze (runs query)", PaletteCmd::ExplainAnalyze),
    ("Format SQL", PaletteCmd::Format),
    ("Export result (format: Settings)", PaletteCmd::Export),
    ("Copy result (TSV) to clipboard", PaletteCmd::CopyTsv),
    ("Cancel query", PaletteCmd::Cancel),
    ("Refresh schemas", PaletteCmd::Refresh),
    ("Manage connections", PaletteCmd::Connections),
    ("Disconnect", PaletteCmd::Disconnect),
    ("Open settings", PaletteCmd::Settings),
    ("Keyboard shortcuts", PaletteCmd::Shortcuts),
    ("Toggle terminal", PaletteCmd::Terminal),
    ("Toggle query log", PaletteCmd::QueryLog),
    ("Toggle messages", PaletteCmd::Messages),
    ("Focus schema tree", PaletteCmd::FocusTree),
    ("Focus file tree", PaletteCmd::FocusFiles),
    ("Open folder for this connection…", PaletteCmd::OpenFolder),
    ("Save file", PaletteCmd::SaveFile),
    ("Focus editor / filter", PaletteCmd::FocusEditor),
    ("Focus result grid", PaletteCmd::FocusGrid),
    ("Next tab", PaletteCmd::NextTab),
    ("Previous tab", PaletteCmd::PrevTab),
    ("Close tab", PaletteCmd::CloseTab),
    ("Apply staged changes", PaletteCmd::ApplyEdits),
    ("Undo change", PaletteCmd::Undo),
    ("Redo change", PaletteCmd::Redo),
    ("Duplicate row", PaletteCmd::DuplicateRow),
    ("Check for updates", PaletteCmd::CheckUpdates),
    ("Restart to update", PaletteCmd::RestartToUpdate),
    ("Quit", PaletteCmd::Quit),
];

/// Lightweight milestone logging to stderr, enabled by setting `SKIMROW_LOG`.
fn log(msg: impl AsRef<str>) {
    if std::env::var_os("SKIMROW_LOG").is_some() {
        eprintln!("[skimrow] {}", msg.as_ref());
    }
}

// ---- workspace ----------------------------------------------------------

pub struct Workspace {
    db: DbHandle,
    cfg: Option<ConnectionConfig>,
    conn: Option<ConnId>,
    status: String,

    /// Sidebar schema tree (model + widget state; see `tree.rs`).
    tree: SchemaTree,
    /// The sidebar's other view: the connection's folder (see `files.rs`).
    files: FileTree,
    /// Which of the two the sidebar shows.
    sidebar: SidebarView,
    /// The env connection's folder (it has no saved entry to keep one in).
    env_folder: Option<PathBuf>,
    /// The unsaved-changes question while its dialog is up: which File tabs,
    /// and what to do once they're saved or let go.
    unsaved: Option<files::Unsaved>,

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
    /// A table to open on the next render (set from windowless async contexts,
    /// e.g. the selftest, where no `&mut Window` is available).
    pending_open: Option<(String, String)>,

    /// What the current connection's session files are keyed by: the saved
    /// connection's id, or `session::ENV_CONN_KEY`. `None` = nothing persisted.
    conn_key: Option<String>,
    /// The connection's saved tabs have been restored, so the open tabs are now
    /// its set and may be written back (see `session.rs`).
    session_ready: bool,
    /// Connected: restore the saved tabs on the next render (needs the window).
    pending_restore: bool,
    /// Whether a debounced session write is already scheduled.
    session_flush: bool,
    /// The tab set last read from / written to disk, to skip identical writes.
    last_saved: Option<skimrow_config::SavedTabs>,
    /// Last title pushed to the OS window (taskbar / alt-tab), so `render` only
    /// calls into the platform when it actually changes.
    window_title: String,

    /// Shared inline-cell editor (only the active tab edits a cell at a time).
    cell_input: Entity<InputState>,
    /// Full-value editor for cells whose text spans multiple lines.
    cell_multi: Entity<TextareaState>,

    /// Running `sqls` LSP handle (schema-aware completion), filled on connect.
    /// Shared with every SQL editor's completion provider.
    lsp_slot: LspSlot,
    /// Bumped per `start_lsp`: a server spawned for an older one is dropped.
    lsp_gen: u64,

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
    /// The cancel confirmation's "Don't ask again" box (taken on confirm only).
    cancel_dont_ask: bool,
    /// The apply-changes dialog's "Don't ask again" box.
    apply_dont_ask: bool,
    /// The question before an action drops staged changes, while its dialog
    /// is up (see `discard.rs`), and its "Don't ask again" box.
    discard: Option<discard::DiscardAsk>,
    discard_dont_ask: bool,
    modal_focus: ModalFocus,
    palette_input: Entity<InputState>,

    // Embedded terminal (a bottom panel). Hidden, it keeps running; it goes
    // when its shell exits or the panel's close button kills it.
    terminal: Option<crate::terminal::Terminal>,
    terminal_open: bool,
    /// Bumped per spawned terminal, so a late "exited" from a replaced one is
    /// ignored.
    terminal_gen: u64,
    /// Settings' shell field, and the shells found on this machine for its
    /// picker. A pick / Browse lands in `pending_shell` (setting the field
    /// needs the window, which `render` has).
    shell_input: Entity<InputState>,
    shell_choices: Vec<String>,
    pending_shell: Option<String>,
    /// The platform's default shell, once found (off the UI thread at startup:
    /// on Windows it's a PATH scan, which a dead network drive on PATH can
    /// stall for seconds). `render` then names it in the shell field.
    default_shell: Option<String>,
    shell_placeholder_due: bool,

    // Connections.
    settings: Settings,
    passwords: HashMap<String, String>,
    /// Whether the connection manager is showing the add form.
    conn_adding: bool,
    form: ConnForm,
    /// An SSH server's new host key the trust dialog asks about, and the
    /// config to connect with once it is trusted.
    host_key: Option<(skimrow_db::HostKey, ConnectionConfig)>,
    /// The connect in flight (sidebar + title bar loader), until its schema
    /// list is in. Dropping it abandons the connect.
    connecting: Option<conn::Connecting>,
    /// Bumped by every connect started or cancelled; a result for an older
    /// one is closed again, never applied.
    connect_gen: u64,
    /// Why the last connect didn't happen (the sidebar shows it with Retry).
    connect_error: Option<String>,
    /// A once-a-second repaint is scheduled while something waits on the
    /// database, so the loaders' elapsed counters move even when the spinners
    /// don't animate (the OS asks for reduced motion).
    wait_ticker: bool,

    /// Latest window geometry seen in `render`, and whether a debounced write of
    /// it is already scheduled (resizing renders every frame — one write wins).
    pending_geom: Option<skimrow_config::WindowState>,
    geom_flush: bool,

    /// Middle-click autoscroll, while it is running (see `autoscroll.rs`).
    autoscroll: Option<AutoScroll>,
    /// A left-button drag selecting grid rows, while it runs (see `select.rs`).
    row_drag: Option<select::RowDrag>,

    /// The updater (see `update.rs`), and whether its once-a-second repaint
    /// (download progress) is scheduled.
    update: UpdateState,
    update_ticker: bool,

    /// Focus the active grid on the next render (see `flush_pending_focus`).
    pending_grid_focus: bool,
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
                this.pending_grid_focus |= this.active_tab(cx).is_some_and(|t| t.editing.is_some());
                this.commit_cell_edit(cx);
            }
        })
        .detach();

        let form = ConnForm::new(window, cx);
        let tree = SchemaTree::new(window, cx);
        let files = FileTree::new(cx);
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
        let shells = cx.background_spawn(async {
            (
                crate::terminal::default_shell(),
                crate::terminal::shell_choices(),
            )
        });
        cx.spawn(async move |this, cx| {
            let (default, choices) = shells.await;
            this.update(cx, |this, cx| {
                this.default_shell = Some(default);
                this.shell_choices = choices;
                this.shell_placeholder_due = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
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
                this.install_on_quit();
            });
            session::store::flush_scratch();
            true
        });
        // Cmd+Q / an app-level quit skips the window's close hook.
        cx.on_app_quit(|this, _cx| {
            this.install_on_quit();
            async {}
        })
        .detach();

        let mut this = Self {
            db,
            cfg: auto.clone(),
            conn: None,
            status: "Not connected".into(),
            tree,
            files,
            sidebar: SidebarView::default(),
            // Handy for the env connection, which has nowhere to save one.
            env_folder: std::env::var_os("SKIMROW_FOLDER").map(PathBuf::from),
            unsaved: None,
            tabs: Vec::new(),
            active: None,
            next_tab_id: 1,
            tab_strip: ScrollHandle::new(),
            strip_seen: None,
            strip_revealed: None,
            pending_open: None,
            conn_key: auto.as_ref().map(|_| session::ENV_CONN_KEY.to_string()),
            session_ready: false,
            pending_restore: false,
            session_flush: false,
            last_saved: None,
            window_title: "skimrow".into(),
            cell_input,
            cell_multi,
            lsp_slot: lsp::new_slot(),
            lsp_gen: 0,
            log: QueryLog::default(),
            modal: None,
            settings_page: SettingsPage::default(),
            settings_scroll: ScrollHandle::new(),
            settings_nav: cx.focus_handle().tab_stop(true),
            app_menu: MenuBar::default(),
            cancel_dont_ask: false,
            apply_dont_ask: false,
            discard: None,
            discard_dont_ask: false,
            modal_focus: ModalFocus::new(cx),
            palette_input,
            terminal: None,
            terminal_open: false,
            terminal_gen: 0,
            shell_input,
            shell_choices: Vec::new(),
            pending_shell: None,
            default_shell: None,
            shell_placeholder_due: false,
            settings,
            passwords: HashMap::new(),
            conn_adding: false,
            form,
            host_key: None,
            connecting: None,
            connect_gen: 0,
            connect_error: None,
            wait_ticker: false,
            pending_geom: None,
            geom_flush: false,
            autoscroll: None,
            row_drag: None,
            update: UpdateState::Idle,
            update_ticker: false,
            pending_grid_focus: false,
            root_focus: cx.focus_handle(),
        };
        if let Some(cfg) = auto {
            if let Some(pw) = &cfg.password {
                this.passwords.insert(cfg.name.clone(), pw.clone());
            }
            this.start_connect(cfg, cx);
        } else {
            this.modal = Some(Modal::Connections);
            this.conn_adding = this.settings.connections.is_empty();
        }
        // Never under test: no network, no timers left running.
        #[cfg(not(test))]
        this.start_update_checks(cx);
        // Nor the file watcher: its events come from another thread, which the
        // test scheduler refuses (tests call `disk_changed` themselves).
        #[cfg(not(test))]
        this.start_watcher(window, cx);
        this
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

    /// Note the window's geometry (called from `render`, which runs on every
    /// resize) and schedule one write half a second after it stops changing —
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
        self.connecting.is_some() || self.all_tabs(cx).any(|t| t.running)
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
        let Some(conn) = self.conn else { return };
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
        self.spawn_db(cx, fut, |this, (), _cx| {
            // Opening a tab needs the window; defer to the next render (which
            // has it) via `pending_open`.
            this.pending_open = Some(("public".into(), "skimrow_selftest".into()));
            log("selftest: table tab requested");
        });
    }

    fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.toggle_modal(Modal::Palette, cx);
    }

    fn run_command(&mut self, cmd: PaletteCmd, window: &mut Window, cx: &mut Context<Self>) {
        self.modal = None;
        match cmd {
            PaletteCmd::Run => self.run_active_tab(cx),
            PaletteCmd::Explain => self.explain_active(false, cx),
            PaletteCmd::ExplainAnalyze => self.explain_active(true, cx),
            PaletteCmd::Format => self.format_active(window, cx),
            PaletteCmd::Export => self.export_default(cx),
            PaletteCmd::CopyTsv => self.copy_active_tsv(cx),
            PaletteCmd::Cancel => self.cancel(cx),
            PaletteCmd::Refresh => self.connect_or_refresh(cx),
            PaletteCmd::Terminal => self.toggle_terminal(window, cx),
            PaletteCmd::Connections => self.toggle_connections(cx),
            PaletteCmd::Settings => self.toggle_settings(cx),
            PaletteCmd::Shortcuts => self.toggle_shortcuts(cx),
            PaletteCmd::FocusTree => self.focus_tree(window, cx),
            PaletteCmd::FocusFiles => self.focus_files(window, cx),
            PaletteCmd::OpenFolder => self.open_folder(cx),
            PaletteCmd::SaveFile => self.save_active_file(window, cx),
            PaletteCmd::FocusEditor => self.focus_editor(window, cx),
            PaletteCmd::FocusGrid => self.focus_grid(window, cx),
            PaletteCmd::NextTab => self.cycle_tab(true, window, cx),
            PaletteCmd::PrevTab => self.cycle_tab(false, window, cx),
            PaletteCmd::CloseTab => self.close_active_tab(window, cx),
            PaletteCmd::ApplyEdits => self.apply_active(window, cx),
            PaletteCmd::Undo => self.undo_active(false, cx),
            PaletteCmd::Redo => self.undo_active(true, cx),
            PaletteCmd::DuplicateRow => {
                if let Some(id) = self.active_id(cx) {
                    self.duplicate_row(id, cx)
                }
            }
            PaletteCmd::QueryLog => self.toggle_query_log(cx),
            PaletteCmd::Messages => self.toggle_messages(cx),
            PaletteCmd::CheckUpdates => self.check_for_updates(true, cx),
            PaletteCmd::RestartToUpdate => self.request_update_restart(window, cx),
            PaletteCmd::Disconnect => self.disconnect(cx),
            PaletteCmd::Quit => self.quit(window, cx),
        }
    }

    /// Ctrl+` / the status-bar button: start a terminal, or show / hide the
    /// running one (hidden, its shell keeps running).
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(term) = &self.terminal else {
            return self.open_terminal(window, cx);
        };
        self.terminal_open = !self.terminal_open;
        let focus = term.view.read(cx).focus_handle().clone();
        if self.terminal_open {
            focus.focus(window, cx);
        } else if focus.is_focused(window) {
            // Its view unmounts: don't leave the keyboard on it.
            self.root_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Whether the terminal panel shows.
    pub(super) fn terminal_shown(&self) -> bool {
        self.terminal_open && self.terminal.is_some()
    }

    fn open_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = crate::terminal::TerminalStyle::from_theme(cx);
        // The default shell as found at startup (`spawn` looks for it itself
        // if that isn't done yet).
        let command = match (self.settings.terminal_shell.trim(), &self.default_shell) {
            ("", Some(default)) => default.clone(),
            (shell, _) => shell.to_string(),
        };
        match crate::terminal::spawn(&command, style, cx) {
            Ok((term, exited)) => {
                self.terminal_gen += 1;
                let gen = self.terminal_gen;
                cx.spawn(async move |this, cx| {
                    // Sent, or dropped with the watcher: the shell is gone
                    // either way.
                    let _ = exited.await;
                    this.update(cx, |this, cx| this.terminal_exited(gen, cx))
                        .ok();
                })
                .detach();
                let ctrl_clipboard = self.settings.terminal_ctrl_clipboard;
                term.view
                    .update(cx, |view, cx| view.set_ctrl_clipboard(ctrl_clipboard, cx));
                let focus = term.view.read(cx).focus_handle().clone();
                focus.focus(window, cx);
                self.status = format!("Terminal: {}", term.command);
                self.terminal = Some(term);
                self.terminal_open = true;
            }
            Err(e) => {
                let shell = match command.as_str() {
                    "" => crate::terminal::default_shell(),
                    s => s.to_string(),
                };
                self.status = format!("Terminal failed to start {shell}: {e} (shell: Settings)");
            }
        }
        cx.notify();
    }

    /// The shell of terminal `gen` exited (typed `exit`, or killed).
    fn terminal_exited(&mut self, gen: u64, cx: &mut Context<Self>) {
        if gen != self.terminal_gen || self.terminal.is_none() {
            return;
        }
        self.terminal = None;
        self.terminal_open = false;
        self.status = "Terminal exited".into();
        cx.notify();
    }

    /// The terminal panel's close button: end the shell.
    pub(super) fn close_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(term) = self.terminal.take() {
            if term.view.read(cx).focus_handle().is_focused(window) {
                self.root_focus.focus(window, cx);
            }
        }
        self.terminal_open = false;
        self.status = "Terminal closed".into();
        cx.notify();
    }

    /// Settings' shell field changed. Takes effect for the next terminal.
    fn set_terminal_shell(&mut self, shell: String, cx: &mut Context<Self>) {
        if self.settings.terminal_shell == shell {
            return;
        }
        self.settings.terminal_shell = shell;
        self.save_settings();
        cx.notify();
    }

    /// Settings' Browse…: pick the shell's executable.
    pub(super) fn browse_terminal_shell(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as shell".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shell = crate::terminal::quote(&path.to_string_lossy());
            this.update(cx, |this, cx| {
                this.pending_shell = Some(shell);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A shell picked from Settings' list (or Browse) goes into the field —
    /// which saves it, like typing would.
    pub(super) fn flush_pending_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.shell_placeholder_due) {
            if let Some(default) = self.default_shell.clone() {
                self.shell_input
                    .update(cx, |i, cx| i.set_placeholder(default, window, cx));
            }
        }
        if let Some(shell) = self.pending_shell.take() {
            self.shell_input
                .update(cx, |i, cx| i.replace_all(shell, window, cx));
        }
    }
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod tests {
    use super::{geom_state, Modal};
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
            .update(cx, |ws, _w, cx| {
                ws.toggle_palette(cx);
                assert!(ws.is_modal(Modal::Palette));
                ws.toggle_palette(cx);
                assert!(!ws.modal_open());
            })
            .unwrap();
    }
}
