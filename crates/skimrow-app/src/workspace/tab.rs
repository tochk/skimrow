//! One center tab: what kind it is, the state it owns (its editor or filter
//! boxes, its result and staged edits, its run), and how each kind is built.
//! The grid widget's side of it (`ResultDelegate`, rendering) is `grid.rs`.

use gpui::{App, AppContext, Context, Entity, FocusHandle, Focusable as _, IntoElement, Window};
use gpui_component::{
    input::{EditorState, InputEvent},
    table::TableState,
};
use skimrow_db::{ColumnType, DbError, DbHandle, EditTarget, RowEdit, Session};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use super::grid::{make_grid, ResultDelegate};
use super::select::RowSel;
use super::session;
use super::staged::StagedEdits;
use super::Workspace;
use crate::lsp::{self, LspSlot, SqlCompletion};

/// What a center tab shows.
/// What a center tab is, with the state only that kind of tab has.
pub(crate) enum TabKind {
    /// Ad-hoc SQL editor + results.
    Query(EditorPane),
    /// The single auto-saved scratch editor + results.
    Scratch(EditorPane),
    /// A table browsed from the schema tree: its rows under the WHERE /
    /// ORDER BY / LIMIT boxes, a page at a time.
    Table {
        schema: String,
        table: String,
        browse: TableBrowse,
    },
    /// A file of the connection's folder (sidebar Files view), edited and
    /// saved back; `sql` (a `.sql` file) also runs like a Query tab.
    File {
        path: PathBuf,
        sql: bool,
        pane: EditorPane,
        doc: FileDoc,
    },
}

/// The editor of a Query, Scratch or File tab.
pub(crate) struct EditorPane {
    pub(crate) editor: Entity<EditorState>,
    /// The share of the pane under the toolbar the editor gets; the results
    /// take the rest (dragged by the handle between).
    pub(crate) split: f32,
    /// The statement last run from the editor, and its byte offset in the
    /// editor text: where a failure's error position goes back as a mark.
    pub(crate) last_run: Option<(String, usize)>,
}

impl EditorPane {
    fn new(editor: Entity<EditorState>) -> Self {
        Self {
            editor,
            split: EDITOR_SPLIT,
            last_run: None,
        }
    }
}

/// A Table tab's own state: its WHERE / ORDER BY / LIMIT boxes and paging.
pub(crate) struct TableBrowse {
    /// The WHERE filter box.
    pub(crate) where_input: Entity<EditorState>,
    /// The ORDER BY box. Header clicks write into it, so the text is the
    /// single source of truth for the generated `ORDER BY`.
    pub(crate) order_input: Entity<EditorState>,
    /// The LIMIT box (empty = no limit). Also the page size.
    pub(crate) limit_input: Entity<EditorState>,
    /// Which page of `limit` rows is shown (`OFFSET page * limit`).
    pub(crate) page: usize,
    /// Rows under the current WHERE, once "last page" has counted them
    /// (forgotten when the boxes are applied again).
    pub(crate) total_rows: Option<usize>,
    /// The relation's primary-key columns — the order rows come in while the
    /// ORDER BY box is empty (none for a view). `None` until looked up,
    /// before the tab's first query.
    pub(crate) pk: Option<Vec<String>>,
    /// Restored from a saved session and not run yet (it is the first time
    /// it is shown).
    pub(crate) needs_load: bool,
    /// The box the last failed run's error points into.
    pub(crate) clause_error: Option<Clause>,
}

impl TableBrowse {
    /// The WHERE / ORDER BY / LIMIT box.
    pub(crate) fn input(&self, clause: Clause) -> &Entity<EditorState> {
        match clause {
            Clause::Where => &self.where_input,
            Clause::OrderBy => &self.order_input,
            Clause::Limit => &self.limit_input,
        }
    }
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

/// One center tab. Owns its kind's state (`TabKind`: the editor, or a Table
/// tab's filter boxes), its results grid and all its result / editing / run
/// state, so switching tabs preserves each tab's rows, selection and staged
/// edits.
pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) kind: TabKind,
    pub(crate) title: String,
    /// Number (0-based) of the result's first row in the whole table — the
    /// page's OFFSET when the rows were fetched. The row gutter counts from it.
    pub(crate) first_row: usize,
    /// The rows the shown result really had, when that's more than were
    /// loaded: a run from an editor keeps only the first
    /// `Settings.max_result_rows` (the toolbar then says "First N of M rows").
    pub(crate) capped_total: Option<usize>,
    pub(crate) table: Entity<TableState<ResultDelegate>>,
    /// The workspace it's in, for its buttons (`tab_view.rs`); set by
    /// `Workspace::add_tab`. Weak: a tab never keeps the workspace alive.
    pub(crate) ws: gpui::WeakEntity<super::Workspace>,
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
    /// Each result column's type, from the same describe — also when the
    /// result is read-only. Empty until it answers.
    pub(crate) col_types: Vec<ColumnType>,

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

    /// When set, an EXPLAIN plan to show in its own text view instead of the grid.
    pub(crate) plan: Option<String>,
    /// Whether `plan` came from EXPLAIN ANALYZE (its toolbar button is lit, and
    /// a second click on it closes the plan).
    pub(crate) plan_analyze: bool,
    /// What's above the value pane, as a share of the height the two have
    /// (`VALUE_SPLIT` to begin with).
    pub(crate) value_split: f32,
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
    /// The editor of a Query, Scratch or File tab.
    pub(crate) fn pane(&self) -> Option<&EditorPane> {
        match &self.kind {
            TabKind::Query(pane) | TabKind::Scratch(pane) | TabKind::File { pane, .. } => {
                Some(pane)
            }
            TabKind::Table { .. } => None,
        }
    }

    pub(crate) fn pane_mut(&mut self) -> Option<&mut EditorPane> {
        match &mut self.kind {
            TabKind::Query(pane) | TabKind::Scratch(pane) | TabKind::File { pane, .. } => {
                Some(pane)
            }
            TabKind::Table { .. } => None,
        }
    }

    /// The SQL (or text) editor, but on a Table tab.
    pub(crate) fn editor(&self) -> Option<&Entity<EditorState>> {
        self.pane().map(|pane| &pane.editor)
    }

    /// The text box the keyboard goes to in this tab: its editor, or a Table
    /// tab's WHERE box.
    pub(crate) fn main_input(&self) -> &Entity<EditorState> {
        match &self.kind {
            TabKind::Table { browse, .. } => &browse.where_input,
            TabKind::Query(pane) | TabKind::Scratch(pane) | TabKind::File { pane, .. } => {
                &pane.editor
            }
        }
    }

    /// Every text box the tab has: its editor, or a Table tab's three boxes.
    pub(crate) fn inputs(&self) -> Vec<&Entity<EditorState>> {
        match &self.kind {
            TabKind::Table { browse, .. } => vec![
                &browse.where_input,
                &browse.order_input,
                &browse.limit_input,
            ],
            _ => self.editor().into_iter().collect(),
        }
    }

    /// A Table tab's filter boxes and paging.
    pub(crate) fn browse(&self) -> Option<&TableBrowse> {
        match &self.kind {
            TabKind::Table { browse, .. } => Some(browse),
            _ => None,
        }
    }

    pub(crate) fn browse_mut(&mut self) -> Option<&mut TableBrowse> {
        match &mut self.kind {
            TabKind::Table { browse, .. } => Some(browse),
            _ => None,
        }
    }

    /// Whether it browses a table (the schema tree's tabs).
    pub(crate) fn is_table(&self) -> bool {
        matches!(self.kind, TabKind::Table { .. })
    }

    /// A File tab's document.
    pub(crate) fn doc(&self) -> Option<&FileDoc> {
        match &self.kind {
            TabKind::File { doc, .. } => Some(doc),
            _ => None,
        }
    }

    pub(crate) fn doc_mut(&mut self) -> Option<&mut FileDoc> {
        match &mut self.kind {
            TabKind::File { doc, .. } => Some(doc),
            _ => None,
        }
    }

    /// The page a Table tab shows (0 for the others).
    #[cfg(test)]
    pub(crate) fn page(&self) -> usize {
        self.browse().map_or(0, |b| b.page)
    }

    /// A Table tab's WHERE / ORDER BY / LIMIT box.
    pub(crate) fn clause_input(&self, clause: Clause) -> Option<&Entity<EditorState>> {
        self.browse().map(|b| b.input(clause))
    }

    /// Whether the grid is drawn: always on a Table tab (unless a plan is up);
    /// on a Query / Scratch tab only for a result with columns — a statement
    /// that returns no rows gets its message instead of an empty table.
    pub(crate) fn shows_grid(&self) -> bool {
        self.plan.is_none() && (self.is_table() || !self.headers.is_empty())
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

    fn base(
        id: u64,
        kind: TabKind,
        title: String,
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
            first_row: 0,
            capped_total: None,
            table,
            ws: gpui::WeakEntity::new_invalid(),
            grid_focus,
            headers: Vec::new(),
            edits: StagedEdits::default(),
            base_sql: None,
            last_sql: None,
            last_page: (0, false),
            sort_state: None,
            edit_target: None,
            edit_cols: Vec::new(),
            col_types: Vec::new(),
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
            plan: None,
            plan_analyze: false,
            value_split: VALUE_SPLIT,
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
                this.forget_error_spot(id, cx);
                this.mark_session_dirty(cx);
            }
        })
        .detach();
        let table = make_grid(weak, id, window, cx);
        let kind = TabKind::Query(EditorPane::new(editor));
        Tab::base(id, kind, format!("Query {n}"), table, cx)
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
                this.forget_error_spot(id, cx);
                session::store::save_scratch(key.as_deref(), &emitter.read(cx).value());
            }
        })
        .detach();
        let table = make_grid(weak, id, window, cx);
        let kind = TabKind::Scratch(EditorPane::new(editor));
        Tab::base(id, kind, "Scratch".into(), table, cx)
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
                this.forget_error_spot(id, cx);
                this.file_changed(id, cx);
            }
        })
        .detach();
        let table = make_grid(weak, id, window, cx);
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let kind = TabKind::File {
            path,
            sql,
            pane: EditorPane::new(editor),
            doc: FileDoc::new(),
        };
        Tab::base(id, kind, title, table, cx)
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
        self.doc().is_some_and(|d| d.dirty)
    }

    /// A File tab Save has something to do for: unsaved changes, or its file
    /// deleted on disk (Save writes it again).
    pub(crate) fn file_needs_save(&self) -> bool {
        self.doc().is_some_and(|d| d.dirty || d.missing)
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
                    this.with_tab(id, cx, |t| {
                        if let Some(browse) = t.browse_mut() {
                            browse.clause_error = None;
                        }
                    });
                    this.forget_error_spot(id, cx);
                    this.mark_session_dirty(cx);
                }
                _ => {}
            })
            .detach();
        }
        let table = make_grid(weak, id, window, cx);
        let title = format!("{schema}.{table_name}");
        let kind = TabKind::Table {
            schema,
            table: table_name,
            browse: TableBrowse {
                where_input,
                order_input,
                limit_input,
                page: 0,
                total_rows: None,
                pk: None,
                needs_load: false,
                clause_error: None,
            },
        };
        Tab::base(id, kind, title, table, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// Each kind builds only what it uses: a Table tab its three filter
    /// boxes and no editor, the editor tabs an editor and no filter boxes.
    #[gpui::test]
    fn each_kind_owns_only_its_state(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let table = ws.active_tab(cx).unwrap();
                assert!(table.is_table() && table.editor().is_none());
                assert_eq!(table.inputs().len(), 3);
                assert_eq!(
                    table.main_input(),
                    &table.browse().unwrap().where_input,
                    "the keyboard goes to WHERE"
                );

                let id = seed_query_tab(ws, window, cx);
                let query = ws.tab(id, cx).unwrap();
                assert!(query.browse().is_none() && query.clause_input(Clause::Where).is_none());
                assert_eq!(query.inputs().len(), 1);
                assert_eq!(query.main_input(), query.editor().unwrap());
                assert_eq!(query.pane().unwrap().split, EDITOR_SPLIT);
            })
            .unwrap();
    }
}
