//! Query execution: run/explain the active tab, sorting, SQL formatting,
//! and the query log.

use super::staged::StagedEdits;
use super::*;
use gpui_component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_component::RopeExt as _;
use skimrow_db::{DbError, Session};
use tab::TabSession;

const LOG_CAP: usize = 500;

pub(super) struct LogEntry {
    pub(super) sql: String,
    pub(super) ok: bool,
}

/// The query log (most recent last, capped at `LOG_CAP`).
#[derive(Default)]
pub(super) struct QueryLog {
    pub(super) entries: Vec<LogEntry>,
}

impl QueryLog {
    pub(super) fn push(&mut self, sql: &str, ok: bool) {
        self.entries.push(LogEntry {
            sql: sql.to_string(),
            ok,
        });
        if self.entries.len() > LOG_CAP {
            self.entries.remove(0);
        }
    }
}

/// Everything a finished query produced, drained from its event stream.
#[derive(Default)]
struct QueryOutcome {
    /// The last result with columns (a submission of several statements
    /// shows its last one).
    headers: Vec<String>,
    rows: Vec<Vec<CellValue>>,
    /// That result's rows past the run's row cap: counted, not loaded.
    dropped: u64,
    /// Every statement that finished, in order.
    done: Vec<Finished>,
    /// The last statement's row count.
    affected: u64,
    /// All of them together.
    elapsed: std::time::Duration,
    error: Option<DbError>,
    /// The tab's session is left inside a transaction.
    in_transaction: bool,
}

/// One statement of a submission, finished.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Finished {
    /// It returned a result with columns (shown in the grid, not as a message).
    columns: bool,
    affected: u64,
    elapsed: std::time::Duration,
}

/// Collect a query's whole event stream into one `QueryOutcome`.
async fn drain_query(mut rx: skimrow_db::QueryStream) -> QueryOutcome {
    let mut out = QueryOutcome::default();
    let mut columns = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            QueryEvent::Columns(c) => {
                // A later result replaces an earlier one: its rows only.
                out.headers = c.iter().map(|m| m.name.clone()).collect();
                out.rows.clear();
                out.dropped = 0;
                columns = true;
            }
            QueryEvent::Rows(mut r) => out.rows.append(&mut r),
            QueryEvent::Done {
                affected,
                elapsed,
                dropped,
            } => {
                let columns = std::mem::take(&mut columns);
                if columns {
                    out.dropped = dropped;
                }
                out.done.push(Finished {
                    columns,
                    affected,
                    elapsed,
                });
                out.affected = affected;
                out.elapsed += elapsed;
            }
            QueryEvent::Failed(e) => out.error = Some(e),
            QueryEvent::Transaction(t) => out.in_transaction = t,
        }
    }
    out
}

/// The messages for the statements of `sql` that returned no rows, from what
/// each reported (`done`, one per statement the server ran).
fn run_messages(sql: &str, done: &[Finished]) -> Vec<tab::RunMessage> {
    // Named by their own text when the split lines up with what the server
    // ran (a body it splits differently, `BEGIN ATOMIC … END`, wouldn't).
    let stmts = util::statements(sql);
    let tags: Vec<String> = if stmts.len() == done.len() {
        stmts.iter().map(|s| util::command_tag(s)).collect()
    } else {
        Vec::new()
    };
    done.iter()
        .enumerate()
        .filter(|(_, d)| !d.columns)
        .map(|(i, d)| {
            let tag = tags
                .get(i)
                .filter(|t| !t.is_empty())
                .cloned()
                .unwrap_or_else(|| "Statement".into());
            // `CREATE TABLE … AS` counts its rows too, under another tag.
            let rows = (util::counts_rows(&tag) || d.affected > 0).then_some(d.affected);
            tab::RunMessage {
                tag,
                rows,
                elapsed: d.elapsed,
            }
        })
        .collect()
}

impl Workspace {
    // ---- query execution -------------------------------------------------

    /// `tab_id`'s own database session: a connection only that tab uses, so
    /// its work never queues behind another tab's and Stop cancels only its
    /// own. Dialed by the first job given to it; closed with the tab.
    pub(super) fn tab_session(&mut self, tab_id: u64, cx: &mut App) -> Option<Session> {
        let session = Session::new(self.conn(cx)?, tab_id);
        let db = self.db.clone();
        let mut tab = self.tab_mut(tab_id, cx)?;
        if tab.db_session.as_ref().map(|s| s.session) != Some(session) {
            tab.db_session = Some(TabSession { db, session });
        }
        Some(session)
    }

    /// Start a run of `tab_id` that waits for `busy`: whatever it still has
    /// in flight is stale from here on. Returns the run's number for
    /// `current_run`.
    pub(super) fn begin_run(&mut self, tab_id: u64, busy: Busy, cx: &mut App) -> Option<u64> {
        let mut tab = self.tab_mut(tab_id, cx)?;
        tab.run_gen += 1;
        tab.running = true;
        tab.busy = busy;
        tab.busy_since = Instant::now();
        tab.run_error = None;
        Some(tab.run_gen)
    }

    /// A step of a longer wait (primary key → rows, count → last page, apply
    /// → reload) has ended and `next` starts the following one: if that runs,
    /// its loader counts from when the whole wait began, not from zero.
    pub(super) fn chain_run(
        &mut self,
        tab_id: u64,
        since: Instant,
        cx: &mut Context<Self>,
        next: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        next(self, cx);
        if let Some(mut tab) = self.tab_mut(tab_id, cx).filter(|t| t.running) {
            tab.busy_since = since;
        }
    }

    /// The user asked `tab_id` to run (or re-run, sort, page…) while it still
    /// is: refuse, saying so. Stop first — a second run would only queue
    /// behind the first on the tab's connection.
    pub(super) fn refuse_if_running(&mut self, tab_id: u64, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tab(tab_id, cx).filter(|t| t.running) else {
            return false;
        };
        self.status = match tab.busy {
            Busy::Applying(_) => "Changes are being applied — wait, or Stop".into(),
            _ => "Query running — Stop it first".into(),
        };
        cx.notify();
        true
    }

    /// `tab_id`, if run `gen` is still its latest (not stopped or superseded).
    pub(super) fn current_run<'a>(
        &self,
        tab_id: u64,
        gen: u64,
        cx: &'a mut App,
    ) -> Option<gpui::GpuiBorrow<'a, Tab>> {
        let live = self.tab(tab_id, cx).is_some_and(|t| t.run_gen == gen);
        live.then(|| self.tab_mut(tab_id, cx)).flatten()
    }

    /// `with_tab` for a run's result: only while run `gen` is still the tab's
    /// latest (not stopped or superseded).
    pub(super) fn with_run<R>(
        &self,
        tab_id: u64,
        gen: u64,
        cx: &mut App,
        f: impl FnOnce(&mut Tab) -> R,
    ) -> Option<R> {
        let mut tab = self.current_run(tab_id, gen, cx)?;
        Some(f(&mut tab))
    }

    /// Record whether a finished query left the tab's session in a
    /// transaction — for a stopped run too: the session is in that state
    /// either way (a tab's jobs run in order, so a later run reports later).
    fn note_transaction(&mut self, tab_id: u64, in_transaction: bool, cx: &mut App) {
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            tab.in_transaction = in_transaction;
        }
    }

    /// Run the active tab: a Table tab rebuilds its query from the CURRENT
    /// filter input (not the stale `base_sql`, which still holds the last
    /// applied WHERE); a Query/Scratch tab runs the selected text, or with
    /// nothing selected the single statement under the cursor.
    pub(super) fn run_active_tab(&mut self, cx: &mut Context<Self>) {
        // Ctrl/Cmd+Enter is also the multi-line cell editor's "save": while that
        // strip is open it saves the value instead of re-running the query (which
        // would reload the rows and drop the edit in progress).
        if self.active_tab(cx).is_some_and(|t| t.editing_multi) {
            self.focus_grid_soon(cx);
            self.commit_cell_edit(cx);
            return;
        }
        if self
            .active_id(cx)
            .is_some_and(|id| self.refuse_if_running(id, cx))
        {
            return;
        }
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        let id = tab.id;
        if !tab.runs_sql() {
            self.status = "Only .sql files run".into();
            cx.notify();
            return;
        }
        if self.ask_discard(&[id], discard::AfterDiscard::Run(id), cx) {
            return;
        }
        let Some(tab) = self.tab(id, cx) else { return };
        if matches!(tab.kind, TabKind::Table { .. }) {
            self.apply_where(id, cx);
        } else if let Some(stmt) = self.editor_statement(id, cx) {
            self.run_new_query(id, stmt, cx);
        }
    }

    /// What Run / Explain take from `tab_id`'s editor (`util::run_range`: the
    /// selection, else the statement under the cursor), remembered with its
    /// place in the text so an error can be marked there.
    fn editor_statement(&mut self, tab_id: u64, cx: &mut App) -> Option<String> {
        let ed = self.tab(tab_id, cx)?.editor()?.read(cx);
        let full = ed.value().to_string();
        let range = util::run_range(&full, ed.selected_range(), ed.cursor());
        let stmt = full[range.clone()].to_string();
        let last_run = Some((stmt.clone(), range.start));
        self.with_tab(tab_id, cx, |t| {
            t.pane_mut().map(|pane| pane.last_run = last_run)
        })??;
        Some(stmt)
    }

    /// The SQL the active tab would run: a Table tab's generated `SELECT *`
    /// (with WHERE filter), else the editor text.
    pub(super) fn active_sql(&self, cx: &App) -> String {
        let Some(tab) = self.active_tab(cx) else {
            return String::new();
        };
        match tab.editor() {
            Some(editor) => editor.read(cx).value().to_string(),
            None => self.table_query(tab.id, cx),
        }
    }

    /// Run `EXPLAIN` (or `EXPLAIN (ANALYZE, BUFFERS)`) on the active tab's SQL and
    /// show the text plan in a dedicated plan view (not the results grid). Plain
    /// EXPLAIN does not execute the query; ANALYZE does. A toggle: asked again
    /// while its own plan is up, it closes the plan instead (the other kind
    /// replaces it).
    pub(super) fn explain_active(&mut self, analyze: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab(cx) {
            if tab.plan.is_some() && tab.plan_analyze == analyze && !tab.running {
                let id = tab.id;
                return self.close_plan(id, cx);
            }
        }
        let Some(id) = self.active_id(cx) else { return };
        if self.refuse_if_running(id, cx) {
            return;
        }
        if self.active_tab(cx).is_some_and(|t| !t.runs_sql()) {
            self.status = "Only .sql files run".into();
            cx.notify();
            return;
        }
        // Like Run: the selection or the statement under the cursor, which an
        // error is then marked in.
        let sql = match self.active_tab(cx) {
            Some(tab) if !matches!(tab.kind, TabKind::Table { .. }) => {
                self.editor_statement(id, cx).unwrap_or_default()
            }
            _ => self.active_sql(cx).trim().trim_end_matches(';').to_string(),
        };
        if sql.is_empty() {
            self.status = "Nothing to explain".into();
            cx.notify();
            return;
        }
        let prefix = if analyze {
            "EXPLAIN (ANALYZE, BUFFERS) "
        } else {
            "EXPLAIN "
        };
        self.run_explain(id, prefix, sql, analyze, cx);
    }

    /// Execute `prefix` (`EXPLAIN …`) + `sql` and collect the `QUERY PLAN`
    /// text into the tab's plan view (leaves the grid untouched).
    pub(super) fn run_explain(
        &mut self,
        tab_id: u64,
        prefix: &str,
        body: String,
        analyze: bool,
        cx: &mut Context<Self>,
    ) {
        let sql = format!("{prefix}{body}");
        let shift = prefix.chars().count() as u32;
        let Some(session) = self.tab_session(tab_id, cx) else {
            self.status = "Not connected".into();
            cx.notify();
            return;
        };
        let Some(gen) = self.begin_run(tab_id, Busy::Explaining, cx) else {
            return;
        };
        self.status = "Explaining…".into();
        log(format!("explain: {sql}"));
        let db = self.db.clone();
        let logged = sql.clone();
        let fut = async move { drain_query(db.query(session, sql)).await };
        self.spawn_db(cx, fut, move |this, out, cx| {
            this.note_transaction(tab_id, out.in_transaction, cx);
            let failed = out.error.is_some();
            let Some(editor) = this.with_run(tab_id, gen, cx, |tab| {
                tab.running = false;
                tab.plan_analyze = analyze;
                if let Some(browse) = tab.browse_mut() {
                    browse.clause_error = None;
                }
                if failed {
                    // Back to the grid, under the error banner.
                    tab.plan = None;
                }
                tab.editor().cloned()
            }) else {
                return;
            };
            if let Some(editor) = editor {
                tab::clear_marks(&editor, cx);
            }
            match out.error {
                Some(e) => {
                    this.log.push(&logged, false);
                    this.status = format!("Error: {e}");
                    this.fail_run(tab_id, &body, shift, &e, cx);
                }
                None => {
                    // Single "QUERY PLAN" column of text per row.
                    let lines: Vec<String> = out
                        .rows
                        .into_iter()
                        .filter_map(|row| match row.into_iter().next() {
                            Some(CellValue::Text(s)) => Some(s),
                            _ => None,
                        })
                        .collect();
                    let n = lines.len();
                    this.with_tab(tab_id, cx, |tab| tab.plan = Some(lines.join("\n")));
                    this.log.push(&logged, true);
                    this.status = format!("Plan: {n} line(s)");
                }
            }
        });
        cx.notify();
    }

    /// The messages' close button: drop them (with no rows either, the editor
    /// takes the whole tab again).
    pub(super) fn dismiss_messages(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            tab.messages.clear();
        }
        cx.notify();
    }

    /// Dismiss the plan view, back to the tab's normal editor / results.
    pub(super) fn close_plan(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            tab.plan = None;
        }
        cx.notify();
    }

    /// Re-run a tab's current query/table from the DB (discards staged edits),
    /// keeping its filter and sort.
    pub(super) fn reload_data(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx)
            || self.ask_discard(&[tab_id], discard::AfterDiscard::Refresh(tab_id), cx)
        {
            return;
        }
        let Some(tab) = self.tab(tab_id, cx) else {
            return;
        };
        let sort = tab.sort_state;
        if matches!(tab.kind, TabKind::Table { .. }) {
            // A Table tab's query IS its WHERE / ORDER BY boxes, so rebuild it
            // from them as Run does — `base_sql` predates any header sort. The
            // header arrow stays while the box still holds what its click wrote.
            let order = tab
                .clause_input(Clause::OrderBy)
                .map(|i| i.read(cx).value().trim().to_string())
                .unwrap_or_default();
            let keep = sort.filter(|_| order == sort_clause(&tab.headers, sort));
            self.with_table_pk(tab_id, cx, move |this, cx| {
                let sql = this.table_query(tab_id, cx);
                this.start_query(tab_id, sql.clone(), sql, keep, cx);
            });
            return;
        }
        let Some(base) = tab.base_sql.clone() else {
            return;
        };
        let shown = sorted_sql(&base, &tab.headers, sort);
        self.start_query(tab_id, base, shown, sort, cx);
    }

    /// The pager: show another page (`LIMIT` rows) of a Table tab, keeping its
    /// WHERE, ORDER BY and header sort. The last page needs the row count;
    /// without one yet it is counted first (`count_rows`).
    pub(super) fn go_page(&mut self, tab_id: u64, to: PageMove, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx)
            || self.ask_discard(&[tab_id], discard::AfterDiscard::Page(tab_id, to), cx)
        {
            return;
        }
        let Some(size) = self
            .tab(tab_id, cx)
            .and_then(|t| t.clause_input(Clause::Limit))
            .and_then(|i| tabs::page_size(&i.read(cx).value()))
        else {
            return;
        };
        // `None`: the last page, with no count yet.
        let turned = self
            .with_tab(tab_id, cx, |t| {
                let browse = t.browse_mut()?;
                let page = match to {
                    PageMove::First => 0,
                    PageMove::Prev => browse.page.saturating_sub(1),
                    PageMove::Next => browse.page + 1,
                    PageMove::Last => browse.total_rows?.saturating_sub(1) / size,
                };
                browse.page = page;
                Some(())
            })
            .flatten();
        match turned {
            Some(()) => self.reload_data(tab_id, cx),
            None if to == PageMove::Last && self.tab(tab_id, cx).is_some_and(|t| t.is_table()) => {
                self.count_rows(tab_id, cx)
            }
            None => {}
        }
    }

    /// `count(*)` a Table tab under its WHERE, then go to its last page.
    fn count_rows(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(sql) = self.table_count_query(tab_id, cx) else {
            return;
        };
        let Some(session) = self.tab_session(tab_id, cx) else {
            return;
        };
        let Some(gen) = self.begin_run(tab_id, Busy::Counting, cx) else {
            return;
        };
        self.status = "Counting rows…".into();
        let db = self.db.clone();
        let logged = sql.clone();
        let fut = async move { drain_query(db.query(session, sql)).await };
        self.spawn_db(cx, fut, move |this, out, cx| {
            this.note_transaction(tab_id, out.in_transaction, cx);
            let total = out.rows.first().and_then(|row| match row.first() {
                Some(CellValue::Text(n)) => n.parse::<usize>().ok(),
                _ => None,
            });
            let counted = total.filter(|_| out.error.is_none());
            let Some(since) = this.with_run(tab_id, gen, cx, |tab| {
                tab.running = false;
                if let (Some(total), Some(browse)) = (counted, tab.browse_mut()) {
                    browse.total_rows = Some(total);
                }
                tab.busy_since
            }) else {
                return;
            };
            match (out.error, total) {
                (None, Some(_)) => {
                    this.log.push(&logged, true);
                    this.chain_run(tab_id, since, cx, |this, cx| {
                        this.go_page(tab_id, PageMove::Last, cx)
                    });
                }
                (error, _) => {
                    this.log.push(&logged, false);
                    this.status = match &error {
                        Some(e) => format!("Error: {e}"),
                        None => "Couldn't count the rows".into(),
                    };
                    if let Some(e) = error {
                        this.with_tab(tab_id, cx, |tab| {
                            tab.run_error = Some(tab::RunError::new(&e))
                        });
                    }
                }
            }
        });
        cx.notify();
    }

    /// Start a new query for `tab_id`: remember it as the sort base, drop stale
    /// editability, then describe (for editability) and execute it.
    pub(super) fn run_new_query(&mut self, tab_id: u64, base: String, cx: &mut Context<Self>) {
        self.start_query(tab_id, base.clone(), base, None, cx);
    }

    /// `run_new_query`, showing the rows as `shown` (`base` under the header
    /// `sort`) — what a refresh needs to keep the order on screen.
    fn start_query(
        &mut self,
        tab_id: u64,
        base: String,
        shown: String,
        sort: Option<(usize, bool)>,
        cx: &mut Context<Self>,
    ) {
        {
            let Some(mut tab) = self.tab_mut(tab_id, cx) else {
                return;
            };
            tab.base_sql = Some(base.clone());
            tab.sort_state = sort;
            tab.edit_target = None;
            tab.edit_cols.clear();
            tab.col_types.clear();
            tab.plan = None;
        }
        self.drop_staged(tab_id, cx);
        // The cell cursor is deliberately left alone: `run_sql` clamps it to the
        // rows that come back, so a refresh / re-sort keeps your place.
        self.run_sql(tab_id, shown, cx);
        self.describe_async(tab_id, base, cx);
    }

    /// Drop a tab's staged changes, and the undo history of them: Refresh, Run,
    /// a new filter and a header sort read the rows again. The rows as loaded
    /// show until the new ones are in.
    pub(super) fn drop_staged(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let dropped = self.with_tab(tab_id, cx, |tab| {
            tab.editing = None;
            tab.editing_multi = false;
            tab.edits.discard();
            tab.history.clear();
        });
        if dropped.is_some() {
            self.refresh_table(tab_id, cx);
        }
    }

    /// Find out the column types of `sql`'s rows and whether they are
    /// editable, as part of the run just started (it queues behind that run
    /// on the tab's session, and is dropped with it).
    fn describe_async(&mut self, tab_id: u64, sql: String, cx: &mut Context<Self>) {
        // Several statements (a selection run) are never editable, and the
        // describe's prepare would fail on them — inside a transaction the run
        // left open (`begin; update …`) that error would abort it.
        if util::statements(&sql).len() != 1 {
            return;
        }
        let Some(session) = self.tab_session(tab_id, cx) else {
            return;
        };
        let Some(gen) = self.tab(tab_id, cx).map(|t| t.run_gen) else {
            return;
        };
        let db = self.db.clone();
        self.spawn_db(
            cx,
            async move { db.describe(session, sql).await },
            move |this, res, cx| {
                let (types, source) = match res {
                    Ok(Some(d)) => (d.types, d.source),
                    _ => Default::default(),
                };
                // Read-only rows have no `edit_cols`: one there is a cell the
                // grid lets the user edit.
                let (target, cols) =
                    source.map_or((None, Vec::new()), |s| (Some(s.target), s.columns));
                this.with_run(tab_id, gen, cx, |tab| {
                    tab.edit_target = target;
                    tab.edit_cols = cols;
                    tab.col_types = types;
                });
            },
        );
    }

    /// Most rows a run of `tab_id` loads: Settings' cap for SQL from an editor
    /// (Query / Scratch / File tabs), none for a Table tab — its LIMIT box
    /// pages it, and an emptied box asks for every row on purpose.
    pub(super) fn row_cap(&self, tab_id: u64, cx: &App) -> Option<usize> {
        let tab = self.tab(tab_id, cx)?;
        let max = self.settings.max_result_rows;
        if matches!(tab.kind, TabKind::Table { .. }) || max == 0 {
            return None;
        }
        Some(usize::try_from(max).unwrap_or(usize::MAX))
    }

    /// Execute `sql` for display in `tab_id` (does not change editability or sort base).
    pub(super) fn run_sql(&mut self, tab_id: u64, sql: String, cx: &mut Context<Self>) {
        if self.conn(cx).is_none() {
            self.status = "Not connected".into();
            cx.notify();
            return;
        }
        if sql.trim().is_empty() {
            if let Some(mut tab) = self.tab_mut(tab_id, cx) {
                tab.running = false;
            }
            self.status = "Nothing to run".into();
            cx.notify();
            return;
        }
        let Some(session) = self.tab_session(tab_id, cx) else {
            return;
        };
        let Some(gen) = self.begin_run(tab_id, Busy::Running, cx) else {
            return;
        };
        // Where these rows start in the table (the OFFSET), as of the request,
        // and whether they come back end-first (a page read from the far end).
        let page = self.table_page_of(tab_id, &sql, cx);
        let (first_row, reversed) = page;
        {
            let Some(mut tab) = self.tab_mut(tab_id, cx) else {
                return;
            };
            tab.editing = None;
            tab.last_sql = Some(sql.clone());
            tab.last_page = page;
        }
        self.status = "Running…".into();
        log(format!("run: {sql}"));
        let db = self.db.clone();
        let logged = sql.clone();
        let max_rows = self.row_cap(tab_id, cx);
        let fut = async move { drain_query(db.query_capped(session, sql, max_rows)).await };
        self.spawn_db(cx, fut, move |this, out, cx| {
            this.note_transaction(tab_id, out.in_transaction, cx);
            // The tab may have been closed or stopped while the query ran (or
            // run again).
            let editor = this.with_run(tab_id, gen, cx, |tab| {
                tab.running = false;
                // Marks from an earlier failure go, whatever this run did; so
                // do the last run's messages.
                if let Some(browse) = tab.browse_mut() {
                    browse.clause_error = None;
                }
                tab.messages.clear();
                tab.editor().cloned()
            });
            let Some(editor) = editor else {
                this.log.push(&logged, out.error.is_none());
                return;
            };
            if let Some(editor) = editor {
                tab::clear_marks(&editor, cx);
            }
            let QueryOutcome {
                headers,
                mut rows,
                dropped,
                done,
                affected,
                elapsed,
                error,
                ..
            } = out;
            if reversed {
                rows.reverse();
            }
            let status = match error {
                Some(e) => {
                    let s = format!("Error: {e}");
                    this.log.push(&logged, false);
                    this.fail_run(tab_id, &logged, 0, &e, cx);
                    s
                }
                None => {
                    let is_select = !headers.is_empty();
                    let n = rows.len();
                    let capped_total = (dropped > 0)
                        .then(|| n.saturating_add(usize::try_from(dropped).unwrap_or(usize::MAX)));
                    let messages = run_messages(&logged, &done);
                    let status = match &messages[..] {
                        _ if is_select => match capped_total {
                            Some(total) => format!(
                                "First {} of {} rows in {elapsed:?}",
                                util::grouped(n),
                                util::grouped(total),
                            ),
                            None => format!("{n} row(s) in {elapsed:?}"),
                        },
                        [one] => format!("{}: {} in {elapsed:?}", one.tag, one.outcome()),
                        [] => format!("{affected} row(s) affected in {elapsed:?}"),
                        many => format!("{} statements in {elapsed:?}", many.len()),
                    };
                    let landed = this.with_tab(tab_id, cx, |tab| {
                        tab.messages = messages;
                        tab.headers = headers.clone();
                        // A new result: nothing is staged on it (the rows are
                        // held once, shared with the grid).
                        tab.edits = StagedEdits::new(rows);
                        tab.capped_total = capped_total;
                        // Undo steps describe the rows that were here.
                        tab.history.clear();
                        tab.first_row = first_row;
                        // Fresh rows just landed: keep the cell cursor where it
                        // was, clamped to the new result (none if it is empty).
                        // Single point every result passes through, so the
                        // cursor, `current_row` and the widget's row highlight
                        // can't drift apart — or point past the data.
                        let start = tab
                            .cursor
                            .or(std::mem::take(&mut tab.cursor_on_load).then_some((0, 0)));
                        tab.cursor = keynav::clamp_cursor(start, n, headers.len());
                        tab.sel = Default::default();
                        tab.current_row = tab.cursor.map(|(r, _)| r);
                        (tab.table.clone(), tab.cursor, tab.edits.rows.clone())
                    });
                    let Some((table, cursor, grid_rows)) = landed else {
                        return;
                    };
                    table.update(cx, |ts, cx| {
                        ts.delegate_mut().set(&headers, grid_rows);
                        ts.delegate_mut().fit_gutter(first_row + n);
                        ts.refresh(cx);
                        match cursor {
                            Some((r, _)) => ts.set_selected_row(r, cx),
                            None => ts.clear_selection(cx),
                        }
                    });
                    this.log.push(&logged, true);
                    status
                }
            };
            this.status = status;
        });
        cx.notify();
    }

    /// Stop the active tab's run. The tab is free again at once — whatever
    /// comes back for the stopped run is dropped — while the server cancels it
    /// in the background (only this tab's session: other tabs' work goes on).
    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_id(cx) {
            self.cancel_tab(id, cx);
        }
    }

    /// A click on a running tab's loader: ask before stopping its query —
    /// unless Settings (or an earlier "Don't ask again") says not to.
    pub(super) fn ask_cancel(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if !self.tab(tab_id, cx).is_some_and(|t| t.running) {
            return;
        }
        if !self.settings.confirm_query_cancel {
            return self.cancel_tab(tab_id, cx);
        }
        self.show_modal(Modal::ConfirmCancel(Confirm::new(tab_id)), cx);
        cx.notify();
    }

    /// The confirmation's "Cancel query": stop the query, close the dialog,
    /// and stop asking if "Don't ask again" is ticked. ("Keep running" / Esc
    /// leave the setting alone, ticked or not.)
    pub(super) fn confirm_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::ConfirmCancel(ask)) = self.modal.take() else {
            return;
        };
        if ask.dont_ask {
            self.set_confirm_query_cancel(false, cx);
        }
        cx.notify();
        self.cancel_tab(ask.tab, cx);
    }

    /// Stop `tab_id`'s run (see `cancel`).
    pub(super) fn cancel_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(mut tab) = self.tab_mut(tab_id, cx) else {
            return;
        };
        if !tab.running {
            return;
        }
        tab.running = false;
        tab.run_gen += 1;
        if let Some(s) = &tab.db_session {
            s.db.cancel(s.session);
        }
        // A stopped Apply rolls back: its changes are staged again, at once.
        let restored = tab
            .applying
            .take()
            .map(|edits| tab.edits.restore_pending(edits));
        drop(tab);
        self.status = match restored {
            Some(()) => "Apply cancelled — the changes are still staged".into(),
            None => "Cancelled".into(),
        };
        cx.notify();
    }

    // ---- formatting ------------------------------------------------------

    /// Pretty-print the active editor's SQL in place (Query / Scratch tabs),
    /// keeping the cursor (and a selection) by the text it was at, its line
    /// where it was on screen — not back at the top, where replacing the whole
    /// text would leave it.
    pub(super) fn format_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        let Some(editor) = tab.editor().cloned().filter(|_| tab.runs_sql()) else {
            self.status = "Nothing to format".into();
            cx.notify();
            return;
        };
        let sql = editor.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let pretty = util::format_sql(&sql);
        if pretty == sql {
            return;
        }
        editor.update(cx, |state, cx| {
            let sel = state.selected_range();
            let start = util::map_offset(&sql, &pretty, sel.start);
            let end = if sel.is_empty() {
                start
            } else {
                util::map_offset(&sql, &pretty, sel.end).max(start)
            };
            // How far down the viewport the cursor's line was (none before the
            // first layout).
            let line_h = state.line_height();
            let was_y = line_h
                .map(|h| h * display_row(state, state.cursor()) as f32 + state.scroll_offset().y);
            state.replace_all(pretty, window, cx);
            state.set_selected_range(start..end, cx);
            // Put it back there. Not left to the selection's own scroll: that
            // still clamps to the old text's height, stopping short in a long
            // one. A set offset is clamped by the next layout, of the new text.
            if let (Some(h), Some(was_y)) = (line_h, was_y) {
                // On screen — at its edge if it had been scrolled away.
                let room = (state.input_bounds().size.height - h).max(px(0.));
                let y = was_y.clamp(px(0.), room);
                let row = display_row(state, state.cursor());
                state.set_scroll_offset(gpui::point(px(0.), y - h * row as f32), cx);
            }
        });
        cx.notify();
    }

    /// A run of `tab_id` failed: show its error over the results and mark
    /// where it happened. `sql` is what the server's error position counts
    /// in, after `shift` characters of a prefix the tab didn't write
    /// (`EXPLAIN …`).
    fn fail_run(
        &mut self,
        tab_id: u64,
        sql: &str,
        shift: u32,
        err: &DbError,
        cx: &mut Context<Self>,
    ) {
        let at = self.mark_failure(tab_id, sql, shift, err, cx);
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            let mut error = tab::RunError::new(err);
            error.at = at;
            tab.run_error = Some(error);
        }
    }

    /// Put a failed run's error back where it happened: underline the token
    /// Postgres points at in the editor (hovering shows the message), or flag
    /// the Table tab box it falls in. Either clears on the next edit or run.
    /// Returns the spot, for the error banner's "go to".
    fn mark_failure(
        &mut self,
        tab_id: u64,
        sql: &str,
        shift: u32,
        err: &DbError,
        cx: &mut Context<Self>,
    ) -> Option<tab::ErrorAt> {
        let DbError::Postgres {
            message,
            position: Some(pos),
            detail,
            hint,
            ..
        } = err
        else {
            return None;
        };
        // An error in the prefix itself has nowhere to go.
        let pos = pos.checked_sub(shift).filter(|&p| p > 0)?;
        let tab = self.tab(tab_id, cx)?;
        if matches!(tab.kind, TabKind::Table { .. }) {
            let (clause, col) = self.clause_spot(tab_id, sql, pos, cx)?;
            self.tab_mut(tab_id, cx)?.browse_mut()?.clause_error = Some(clause);
            return Some(tab::ErrorAt::Clause { clause, col });
        }
        // Only a statement run from the editor maps back onto its text (not a
        // re-sort's wrapper, say).
        let start = tab
            .pane()?
            .last_run
            .as_ref()
            .filter(|(run, _)| run == sql)
            .map(|(_, start)| *start)?;
        let span = util::error_span(sql, pos);
        if span.is_empty() {
            return None;
        }
        let mut text = message.clone();
        for (label, extra) in [("DETAIL", detail), ("HINT", hint)] {
            if let Some(extra) = extra {
                text.push_str(&format!("\n{label}: {extra}"));
            }
        }
        tab.editor()?.clone().update(cx, |state, cx| {
            let rope = state.text().clone();
            // Edited while it ran: the offsets no longer line up.
            if rope.to_string().get(start..start + sql.len()) != Some(sql) {
                return None;
            }
            let range = rope.offset_to_position(start + span.start)
                ..rope.offset_to_position(start + span.end);
            let at = tab::ErrorAt::Editor {
                line: range.start.line,
                col: range.start.character,
            };
            if let Some(marks) = state.diagnostics_mut() {
                marks.reset(&rope);
                marks.push(Diagnostic {
                    range,
                    severity: DiagnosticSeverity::Error,
                    message: text.into(),
                    source: Some("postgres".into()),
                    ..Default::default()
                });
            }
            cx.notify();
            Some(at)
        })
    }

    /// The tab's text was edited: its error banner keeps the message but no
    /// longer knows where in the text it was.
    pub(super) fn forget_error_spot(&mut self, tab_id: u64, cx: &mut App) {
        self.with_tab(tab_id, cx, |t| {
            if let Some(error) = t.run_error.as_mut() {
                error.at = None;
            }
        });
    }

    /// The error banner's close button.
    pub(super) fn dismiss_run_error(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            tab.run_error = None;
        }
        cx.notify();
    }

    /// The error banner's "go to": put the cursor where the error is, in the
    /// editor or the Table tab's box.
    pub(super) fn go_to_error(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(tab_id, cx) else {
            return;
        };
        let Some(at) = tab.run_error.as_ref().and_then(|e| e.at) else {
            return;
        };
        let (input, line, col) = match at {
            tab::ErrorAt::Editor { line, col } => (tab.editor().cloned(), line, col),
            tab::ErrorAt::Clause { clause, col } => (tab.clause_input(clause).cloned(), 0, col),
        };
        let Some(input) = input else {
            return;
        };
        input.update(cx, |state, cx| {
            state.set_cursor_position(gpui_component::input::Position::new(line, col), window, cx)
        });
        // Focusing an input needs the window's `Root` (absent in headless tests).
        if window.root::<gpui_component::Root>().flatten().is_some() {
            input.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    // ---- sorting ---------------------------------------------------------

    /// Clicking a header cycles its sort: none → ascending → descending → none,
    /// re-running the query ordered by that column.
    pub(super) fn toggle_sort(
        &mut self,
        tab_id: u64,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_if_running(tab_id, cx) {
            return;
        }
        // A sort reads the rows again, like Refresh: the staged changes go
        // (their marks would land on other rows) — after asking.
        if self.ask_discard(&[tab_id], discard::AfterDiscard::Sort(tab_id, col_ix), cx) {
            return;
        }
        self.drop_staged(tab_id, cx);
        let (next, base, headers, is_table) = {
            let Some(mut tab) = self.tab_mut(tab_id, cx) else {
                return;
            };
            let next = match tab.sort_state {
                Some((c, false)) if c == col_ix => Some((col_ix, true)),
                Some((c, true)) if c == col_ix => None,
                _ => Some((col_ix, false)),
            };
            tab.sort_state = next;
            let is_table = matches!(tab.kind, TabKind::Table { .. });
            (next, tab.base_sql.clone(), tab.headers.clone(), is_table)
        };
        // A table tab owns all the parts of its query: push the new sort into the
        // ORDER BY input and rebuild, instead of rewriting the SQL it produced
        // last time.
        if is_table {
            // A new order starts from the first page.
            self.with_tab(tab_id, cx, |t| {
                if let Some(browse) = t.browse_mut() {
                    browse.page = 0;
                }
            });
            let clause = sort_clause(&headers, next);
            if let Some(input) = self
                .tab(tab_id, cx)
                .and_then(|t| t.clause_input(Clause::OrderBy))
                .cloned()
            {
                input.update(cx, |state, cx| state.replace_all(clause, window, cx));
            }
            let sql = self.table_query(tab_id, cx);
            log(format!("sort: {sql}"));
            self.run_sql(tab_id, sql, cx);
            return;
        }
        let Some(base) = base else {
            log("sort: no base query");
            return;
        };
        let sql = sorted_sql(&base, &headers, next);
        log(format!("sort: {sql}"));
        self.run_sql(tab_id, sql, cx);
    }
}

/// The display row (soft-wrapped lines counted apart) of byte `offset` in an
/// editor.
fn display_row(state: &EditorState, offset: usize) -> usize {
    let at = state.text().offset_to_point(offset);
    state
        .display_map()
        .buffer_pos_to_display_pos(gpui_component::input::BufferPoint::new(at.row, at.column))
        .row
}

/// What a header sort writes into a Table tab's ORDER BY box: `"col" ASC|DESC`
/// (empty for no sort, or a column that's gone).
fn sort_clause(headers: &[String], sort: Option<(usize, bool)>) -> String {
    let Some((name, desc)) = sort.and_then(|(c, desc)| Some((headers.get(c)?, desc))) else {
        return String::new();
    };
    format!(
        "\"{}\" {}",
        name.replace('"', "\"\""),
        if desc { "DESC" } else { "ASC" }
    )
}

/// A Query tab's `base` under a header sort (unchanged for no sort).
fn sorted_sql(base: &str, headers: &[String], sort: Option<(usize, bool)>) -> String {
    match sort.and_then(|(c, desc)| Some((headers.get(c)?, desc))) {
        Some((col, desc)) => {
            let dir = if desc {
                ColumnSort::Descending
            } else {
                ColumnSort::Ascending
            };
            order_by_sql(base, col, dir)
        }
        None => base.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;
    use skimrow_db::EditTarget;

    #[gpui::test]
    fn header_click_cycles_sort(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.base_sql = Some("SELECT * FROM t".into());
                    tab.headers = vec!["qty".into()];
                }
                assert_eq!(ws.tab(id, cx).unwrap().sort_state, None);
                ws.toggle_sort(id, 0, window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().sort_state, Some((0, false))); // ascending
                ws.toggle_sort(id, 0, window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().sort_state, Some((0, true))); // descending
                ws.toggle_sort(id, 0, window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().sort_state, None); // cleared
            })
            .unwrap();
    }

    /// A header sort reads the rows again and drops the staged changes, like
    /// Refresh (after asking) — marks, added rows, statements and their undo
    /// history.
    #[gpui::test]
    fn header_sort_drops_staged_changes(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 2, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.tab_mut(id, cx).unwrap().base_sql = Some("SELECT * FROM widget".into());
                ws.set_cell_value(id, 0, 1, CellValue::Text("x".into()), cx);
                ws.add_row(id, cx);
                assert!(ws.tab(id, cx).unwrap().can_undo());
                ws.toggle_sort(id, 1, window, cx);
                assert!(matches!(ws.modal, Some(Modal::ConfirmDiscard(_))));
                ws.confirm_discard(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.sort_state, Some((1, false)));
                assert!(!tab.edits.has_changes());
                assert!(!tab.edits.rows.is_changed(0, 1));
                assert_eq!(tab.edits.rows.len(), 2, "the added row is gone");
                assert_eq!(
                    *tab.edits.rows.cell(0, 1).unwrap(),
                    CellValue::Text("r0c1".into())
                );
                assert!(!tab.can_undo());
            })
            .unwrap();
    }

    /// Explain / Explain Analyze are toggles: clicked while their own plan is
    /// up they close it; the other kind doesn't (it would replace the plan).
    #[gpui::test]
    fn explain_again_closes_its_plan(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let show = |ws: &mut Workspace, analyze: bool, cx: &mut App| {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.plan = Some("Seq Scan on t".into());
                    tab.plan_analyze = analyze;
                };
                let plan_shown = |ws: &Workspace, cx: &App| ws.tab(id, cx).unwrap().plan.is_some();

                show(ws, false, cx);
                ws.explain_active(true, cx);
                assert!(plan_shown(ws, cx), "Analyze isn't the plain plan's toggle");
                ws.explain_active(false, cx);
                assert!(!plan_shown(ws, cx));

                show(ws, true, cx);
                ws.explain_active(false, cx);
                assert!(plan_shown(ws, cx));
                ws.explain_active(true, cx);
                assert!(!plan_shown(ws, cx));
            })
            .unwrap();
    }

    /// Run takes the selection when there is one — several statements and
    /// all — else the statement under the cursor.
    #[gpui::test]
    fn run_takes_the_selection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                let sql = "select 1;\nupdate t set a = 1;\nselect 2;";
                editor.update(cx, |e, cx| {
                    e.set_value(sql, window, cx);
                    e.set_selected_range(10..sql.len(), cx);
                });
                ws.run_active_tab(cx);
                let tab = ws.tab(id, cx).unwrap();
                let picked = "update t set a = 1;\nselect 2";
                assert_eq!(tab.base_sql.as_deref(), Some(picked));
                assert_eq!(tab.pane().unwrap().last_run, Some((picked.into(), 10)));

                // Nothing selected: the cursor's statement.
                editor.update(cx, |e, cx| e.set_selected_range(3..3, cx));
                ws.run_active_tab(cx);
                assert_eq!(
                    ws.tab(id, cx).unwrap().base_sql.as_deref(),
                    Some("select 1")
                );

                // Explain the selection too.
                editor.update(cx, |e, cx| e.set_selected_range(10..29, cx));
                ws.explain_active(false, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(
                    tab.pane().unwrap().last_run,
                    Some(("update t set a = 1".into(), 10))
                );
            })
            .unwrap();
    }

    /// A selection of several statements runs without a describe after it:
    /// its prepare would fail, and inside the transaction the run may have
    /// left open (`begin; update …`) that failure would abort it.
    #[gpui::test]
    fn no_describe_for_several_statements(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let run = |sql: &'static str, cx: &mut TestAppContext| {
            window
                .update(cx, |ws, window, cx| {
                    ws.connection.update(cx, |c, _| c.conn = Some(1));
                    let id = match ws.active_id(cx) {
                        Some(id) => id,
                        None => seed_query_tab(ws, window, cx),
                    };
                    let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                    editor.update(cx, |e, cx| {
                        e.set_value(sql, window, cx);
                        e.set_selected_range(0..sql.len(), cx);
                    });
                    ws.run_active_tab(cx);
                    ws.tab_mut(id, cx).unwrap().running = false;
                })
                .unwrap();
            cx.run_until_parked();
        };
        run("begin; update t set a = 1;", cx);
        assert_eq!(unserved.pending_jobs(), 1, "the run alone");
        unserved.fail_jobs(DbError::Query("unanswered".into()));
        cx.run_until_parked();
        run("select * from t;", cx);
        assert_eq!(unserved.pending_jobs(), 2, "the run + its describe");
    }

    /// A run from the editor loads at most Settings' row cap: the database
    /// is asked for that many, and a result cut short says how many rows it
    /// really had. Table tabs page with their LIMIT box instead.
    #[gpui::test]
    fn editor_runs_load_at_most_the_row_cap(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let run = |cx: &mut TestAppContext| {
            window
                .update(cx, |ws, window, cx| {
                    ws.connection.update(cx, |c, _| c.conn = Some(1));
                    let id = match ws.active_id(cx) {
                        Some(id) => id,
                        None => seed_query_tab(ws, window, cx),
                    };
                    let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                    editor.update(cx, |e, cx| e.set_value("select n from t", window, cx));
                    ws.run_active_tab(cx);
                    id
                })
                .unwrap()
        };
        // Three rows sent, the rest counted: what a server with 25,000 rows
        // answers under the cap (shrunk here: the events are made up).
        let answer = |caps: std::rc::Rc<std::cell::RefCell<Vec<Option<usize>>>>, dropped| {
            move |_: &str, cap: Option<usize>| {
                caps.borrow_mut().push(cap);
                let rows = (0..3)
                    .map(|n| vec![CellValue::Text(n.to_string())])
                    .collect();
                vec![
                    QueryEvent::Columns(std::sync::Arc::new(vec![skimrow_db::ColumnMeta::named(
                        "n",
                    )])),
                    QueryEvent::Rows(rows),
                    QueryEvent::Done {
                        affected: 3 + dropped,
                        elapsed: std::time::Duration::from_millis(5),
                        dropped,
                    },
                ]
            }
        };
        let caps = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));

        let id = run(cx);
        cx.run_until_parked();
        assert_eq!(unserved.answer_queries(answer(caps.clone(), 24_997)), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.edits.rows.len(), 3);
                assert_eq!(tab.capped_total, Some(25_000));
                assert!(
                    ws.status.starts_with("First 3 of 25,000 rows"),
                    "{}",
                    ws.status
                );
            })
            .unwrap();

        // Uncut: no total to show. And with the cap off, nothing is asked.
        window
            .update(cx, |ws, _, cx| ws.set_max_result_rows(0, cx))
            .unwrap();
        run(cx);
        cx.run_until_parked();
        assert_eq!(unserved.answer_queries(answer(caps.clone(), 0)), 1);
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.tab(id, cx).unwrap().capped_total, None);
                assert_eq!(ws.status.split(" in ").next(), Some("3 row(s)"));
            })
            .unwrap();
        assert_eq!(*caps.borrow(), [Some(10_000), None]);

        // Table tabs: their LIMIT box decides, whatever the setting.
        window
            .update(cx, |ws, window, cx| {
                ws.set_max_result_rows(1_000, cx);
                assert_eq!(ws.row_cap(id, cx), Some(1_000));
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let table = ws.active_id(cx).unwrap();
                assert_eq!(ws.row_cap(table, cx), None);
            })
            .unwrap();
    }

    /// Statements that returned no rows get a message each, named by their
    /// own text; ones with rows go to the grid instead.
    #[test]
    fn statements_without_rows_get_messages() {
        let ms = std::time::Duration::from_millis;
        let done = |columns, affected| Finished {
            columns,
            affected,
            elapsed: ms(2),
        };
        let sql = "begin;\nupdate t set a = 1;\n-- note\nselect * from t;\ncreate table u as select 1;\ndrop table u";
        let out = run_messages(
            sql,
            &[
                done(false, 0),
                done(false, 3),
                done(true, 3),
                done(false, 1),
                done(false, 0),
            ],
        );
        let said: Vec<(String, String)> =
            out.iter().map(|m| (m.tag.clone(), m.outcome())).collect();
        let pair = |t: &str, o: &str| (t.to_string(), o.to_string());
        assert_eq!(
            said,
            vec![
                pair("BEGIN", "done"),
                pair("UPDATE", "3 rows affected"),
                pair("CREATE TABLE", "1 row affected"),
                pair("DROP TABLE", "done"),
            ]
        );
        // An UPDATE that matched nothing still says so.
        let out = run_messages("update t set a = 1 where false", &[done(false, 0)]);
        assert_eq!(out[0].outcome(), "0 rows affected");
        // The server ran a different number of statements than the split
        // found: no names to trust.
        let out = run_messages("select 1", &[done(false, 0), done(false, 0)]);
        assert!(out.iter().all(|m| m.tag == "Statement"));
    }

    /// Format leaves the cursor by the token it was at, not at the top.
    #[gpui::test]
    fn format_keeps_the_cursor(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                let sql = "select a from t;\n\nupdate t set a = 2 where id = 3;";
                let at = sql.find("where").unwrap() + 2;
                editor.update(cx, |e, cx| {
                    e.set_value(sql, window, cx);
                    e.set_selected_range(at..at, cx);
                });
                ws.format_active(window, cx);
                let ed = editor.read(cx);
                let text = ed.value().to_string();
                assert_ne!(text, sql);
                assert_eq!(ed.cursor(), text.find("WHERE").unwrap() + 2, "{text}");
            })
            .unwrap();
    }

    #[gpui::test]
    fn run_without_connection_is_guarded(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.run_sql(id, "SELECT 1".into(), cx);
                assert_eq!(ws.status, "Not connected");
                assert!(!ws.tab(id, cx).unwrap().running);
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_query_resets_editability(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.edit_target = Some(EditTarget {
                        schema: "public".into(),
                        table: "t".into(),
                        pk_columns: vec!["id".into()],
                        ..Default::default()
                    });
                    tab.edit_cols = vec![Some("id".into())];
                    tab.col_types = vec![ColumnType::Int4];
                }
                ws.run_new_query(id, "SELECT 1".into(), cx);
                assert!(ws.tab(id, cx).unwrap().edit_target.is_none());
                assert!(ws.tab(id, cx).unwrap().edit_cols.is_empty());
                assert!(ws.tab(id, cx).unwrap().col_types.is_empty());
            })
            .unwrap();
    }

    #[gpui::test]
    fn run_button_rereads_table_filter(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let input = ws
                    .tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .where_input
                    .clone();
                input.update(cx, |i, cx| i.set_value("id > 5", window, cx));
                ws.apply_where(id, cx);
                let base = ws.tab(id, cx).unwrap().base_sql.clone().unwrap();
                assert!(base.contains("WHERE id > 5"));

                // Clearing the filter and pressing Run must drop the WHERE —
                // without requiring Enter in the filter box first.
                input.update(cx, |i, cx| i.set_value("", window, cx));
                ws.run_active_tab(cx);
                let base = ws.tab(id, cx).unwrap().base_sql.clone().unwrap();
                assert!(!base.contains("WHERE"));
            })
            .unwrap();
    }

    /// Refresh re-runs a Table tab from its WHERE / ORDER BY boxes — including
    /// a header sort, which never touched `base_sql`.
    #[gpui::test]
    fn refresh_keeps_table_filter_and_sort(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let (filter, order) = {
                    let tab = ws.tab(id, cx).unwrap();
                    (
                        tab.browse().unwrap().where_input.clone(),
                        tab.browse().unwrap().order_input.clone(),
                    )
                };
                filter.update(cx, |i, cx| i.set_value("id > 5", window, cx));
                ws.apply_where(id, cx);
                ws.tab_mut(id, cx).unwrap().headers = vec!["id".into(), "name".into()];
                ws.toggle_sort(id, 1, window, cx);

                ws.reload_data(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                let base = tab.base_sql.clone().unwrap();
                assert!(
                    base.contains("WHERE id > 5 ORDER BY \"name\" ASC"),
                    "{base}"
                );
                assert_eq!(tab.sort_state, Some((1, false)));

                // Typed over the header's clause: the text wins, the arrow goes.
                order.update(cx, |i, cx| i.set_value("id DESC", window, cx));
                ws.reload_data(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert!(tab
                    .base_sql
                    .clone()
                    .unwrap()
                    .ends_with("ORDER BY id DESC LIMIT 500"));
                assert_eq!(tab.sort_state, None);
            })
            .unwrap();
    }

    /// A Query tab's header sort survives a refresh; the base stays unsorted.
    #[gpui::test]
    fn refresh_keeps_query_tab_sort(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.base_sql = Some("SELECT * FROM t".into());
                    tab.headers = vec!["qty".into()];
                }
                ws.toggle_sort(id, 0, window, cx);
                ws.reload_data(id, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.base_sql.as_deref(), Some("SELECT * FROM t"));
                assert_eq!(tab.sort_state, Some((0, false)));
                assert_eq!(
                    sorted_sql("SELECT * FROM t", &tab.headers, tab.sort_state),
                    order_by_sql("SELECT * FROM t", "qty", ColumnSort::Ascending)
                );
            })
            .unwrap();
    }

    /// Stop frees the tab at once; whatever the stopped run sends back later
    /// is dropped.
    #[gpui::test]
    fn stop_frees_the_tab_and_drops_the_late_result(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                ws.open_query_tab(window, cx);
                let id = ws.active_id(cx).unwrap();
                let gen = ws.begin_run(id, Busy::Running, cx).unwrap();
                assert!(ws.tab(id, cx).unwrap().running);
                ws.cancel(cx);
                assert!(!ws.tab(id, cx).unwrap().running);
                assert!(ws.current_run(id, gen, cx).is_none());
                // Nothing running: Stop does nothing.
                let now = ws.tab(id, cx).unwrap().run_gen;
                ws.cancel(cx);
                assert_eq!(ws.tab(id, cx).unwrap().run_gen, now);
            })
            .unwrap();
    }

    /// The loader shows as soon as a run starts: on a blank pane, or over the
    /// rows from before, which take no input until the run is over.
    #[gpui::test]
    fn loader_shows_while_a_run_goes_on(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().loader(), None);
                ws.begin_run(id, Busy::Running, cx).unwrap();
                assert_eq!(ws.tab(id, cx).unwrap().loader(), Some(Loader::Blank));

                seed_rows(ws, id, vec!["id", "name"], 3, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.set_cursor(id, 0, 0, cx);
                assert_eq!(ws.tab(id, cx).unwrap().loader(), Some(Loader::OverData));
                ws.grid_motion(Motion::Down, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!((tab.cursor, tab.editing), (Some((0, 0)), None));

                // A click on the loader asks first; keeping it running
                // changes nothing, confirming stops it.
                ws.ask_cancel(id, cx);
                assert!(matches!(&ws.modal, Some(Modal::ConfirmCancel(a)) if a.tab == id));
                ws.close_modal(cx);
                assert!(ws.tab(id, cx).unwrap().running);
                ws.ask_cancel(id, cx);
                ws.confirm_cancel(cx);
                assert!(!ws.modal_open());
                assert!(
                    ws.settings.confirm_query_cancel,
                    "box not ticked: still asks"
                );
                // Stopped: no loader, and the grid answers again.
                assert_eq!(ws.tab(id, cx).unwrap().loader(), None);
                ws.grid_motion(Motion::Down, cx);
                assert_eq!(ws.tab(id, cx).unwrap().cursor, Some((1, 0)));
            })
            .unwrap();
    }

    /// "Don't ask again" counts only with "Cancel query"; after that a click
    /// on the loader cancels straight away.
    #[gpui::test]
    fn dont_ask_again_only_on_cancel(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                ws.begin_run(id, Busy::Running, cx).unwrap();

                ws.ask_cancel(id, cx);
                ws.set_dont_ask(true, cx);
                ws.close_modal(cx); // Keep running
                assert!(ws.settings.confirm_query_cancel);
                assert!(ws.tab(id, cx).unwrap().running);

                ws.ask_cancel(id, cx);
                assert!(!ws.dont_ask_ticked(), "the box starts unticked each time");
                ws.set_dont_ask(true, cx);
                ws.confirm_cancel(cx);
                assert!(!ws.settings.confirm_query_cancel);

                ws.begin_run(id, Busy::Running, cx).unwrap();
                ws.ask_cancel(id, cx);
                assert!(!ws.modal_open());
                assert!(!ws.tab(id, cx).unwrap().running);
            })
            .unwrap();
    }

    fn pg_error(position: u32) -> DbError {
        DbError::Postgres {
            message: "column \"nme\" does not exist".into(),
            code: Some("42703".into()),
            position: Some(position),
            detail: None,
            hint: Some("Perhaps you meant \"name\".".into()),
        }
    }

    /// A failed editor run is marked on the statement's own text (not where
    /// the same offset would land in the whole editor), and editing clears it.
    #[gpui::test]
    fn failed_run_is_marked_in_the_editor(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let stmt = "select nme from t";
        let editor = window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                editor.update(cx, |e, cx| {
                    e.set_value(format!("select 1;\n{stmt}"), window, cx)
                });
                ws.tab_mut(id, cx).unwrap().pane_mut().unwrap().last_run = Some((stmt.into(), 10));
                ws.mark_failure(id, stmt, 0, &pg_error(8), cx);
                assert_eq!(editor.read(cx).diagnostics().map(|d| d.len()), Some(1));

                // The run's text no longer where it was: nothing is marked.
                ws.tab_mut(id, cx).unwrap().pane_mut().unwrap().last_run = Some((stmt.into(), 3));
                tab::clear_marks(&editor, cx);
                ws.mark_failure(id, stmt, 0, &pg_error(8), cx);
                assert_eq!(editor.read(cx).diagnostics().map(|d| d.len()), Some(0));

                ws.tab_mut(id, cx).unwrap().pane_mut().unwrap().last_run = Some((stmt.into(), 10));
                ws.mark_failure(id, stmt, 0, &pg_error(8), cx);
                editor.update(cx, |e, cx| e.set_value("select 2", window, cx));
                editor
            })
            .unwrap();
        cx.run_until_parked();
        let left = cx.read(|cx| editor.read(cx).diagnostics().map(|d| d.len()));
        assert_eq!(left, Some(0));
    }

    /// A failed run puts its error over the results, with the spot it points
    /// at (a link to it): forgotten once the text is edited, gone with the
    /// next run. An EXPLAIN's error lands on the statement, past its prefix.
    #[gpui::test]
    fn failed_run_shows_its_error(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                let stmt = "select nme from t";
                editor.update(cx, |e, cx| {
                    e.set_value(format!("select 1;\n{stmt}"), window, cx)
                });
                ws.tab_mut(id, cx).unwrap().pane_mut().unwrap().last_run = Some((stmt.into(), 10));
                ws.fail_run(id, stmt, 0, &pg_error(8), cx);
                let err = ws.tab(id, cx).unwrap().run_error.clone().unwrap();
                assert_eq!(err.message, "column \"nme\" does not exist");
                assert_eq!(err.code.as_deref(), Some("42703"));
                assert_eq!(err.hint.as_deref(), Some("Perhaps you meant \"name\"."));
                assert_eq!(err.at, Some(tab::ErrorAt::Editor { line: 1, col: 7 }));
                ws.go_to_error(id, window, cx);
                assert_eq!(editor.read(cx).cursor(), 10 + 7);

                // EXPLAIN's prefix isn't in the editor: the same error, counted
                // from the prefix, marks the same token.
                tab::clear_marks(&editor, cx);
                let shift = "EXPLAIN ".len() as u32;
                ws.fail_run(id, stmt, shift, &pg_error(8 + shift), cx);
                assert_eq!(editor.read(cx).diagnostics().map(|d| d.len()), Some(1));
                assert_eq!(
                    ws.tab(id, cx).unwrap().run_error.as_ref().unwrap().at,
                    Some(tab::ErrorAt::Editor { line: 1, col: 7 })
                );
                // …and one inside the prefix has no spot (but still shows).
                ws.fail_run(id, stmt, shift, &pg_error(3), cx);
                let err = ws.tab(id, cx).unwrap().run_error.clone().unwrap();
                assert_eq!(err.at, None);

                ws.fail_run(id, stmt, 0, &pg_error(8), cx);
                ws.forget_error_spot(id, cx);
                let err = ws.tab(id, cx).unwrap().run_error.clone().unwrap();
                assert_eq!((err.at, err.message.is_empty()), (None, false));
                ws.begin_run(id, Busy::Running, cx);
                assert!(ws.tab(id, cx).unwrap().run_error.is_none());
                // Not a server error (the connection dropped, say): the text.
                ws.fail_run(id, stmt, 0, &DbError::Query("connection closed".into()), cx);
                let err = ws.tab(id, cx).unwrap().run_error.clone().unwrap();
                assert_eq!(err.message, "query failed: connection closed");
                ws.dismiss_run_error(id, cx);
                assert!(ws.tab(id, cx).unwrap().run_error.is_none());
            })
            .unwrap();
    }

    /// A Table tab error is pinned on the box it falls in — including one
    /// reported just past the box's text, at the next keyword.
    #[gpui::test]
    fn table_errors_point_at_their_box(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let (filter, order) = {
                    let tab = ws.tab(id, cx).unwrap();
                    (
                        tab.browse().unwrap().where_input.clone(),
                        tab.browse().unwrap().order_input.clone(),
                    )
                };
                filter.update(cx, |i, cx| i.set_value("id >", window, cx));
                order.update(cx, |i, cx| i.set_value("nme", window, cx));
                let sql = ws.table_query(id, cx);
                let at = |s: &str| sql.find(s).unwrap() as u32 + 1;
                assert_eq!(ws.clause_at(id, &sql, at("id >"), cx), Some(Clause::Where));
                assert_eq!(
                    ws.clause_at(id, &sql, at(" ORDER"), cx),
                    Some(Clause::Where)
                );
                assert_eq!(ws.clause_at(id, &sql, at("nme"), cx), Some(Clause::OrderBy));
                assert_eq!(
                    ws.clause_at(id, &sql, at("LIMIT"), cx),
                    Some(Clause::OrderBy)
                );
                assert_eq!(ws.clause_at(id, &sql, at("users"), cx), None);
                // SQL the boxes no longer produce isn't attributed.
                assert_eq!(ws.clause_at(id, "SELECT 1", 1, cx), None);

                ws.fail_run(id, &sql, 0, &pg_error(at("nme") + 1), cx);
                assert_eq!(
                    ws.tab(id, cx).unwrap().browse().unwrap().clause_error,
                    Some(Clause::OrderBy)
                );
                assert_eq!(
                    ws.tab(id, cx).unwrap().run_error.as_ref().unwrap().at,
                    Some(tab::ErrorAt::Clause {
                        clause: Clause::OrderBy,
                        col: 1
                    })
                );
                ws.go_to_error(id, window, cx);
                assert_eq!(order.read(cx).cursor(), 1);
                // Typing in the box forgets the spot.
                order.update(cx, |i, cx| i.replace_all("name", window, cx));
                id
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.tab(id, cx).unwrap().run_error.as_ref().unwrap().at, None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn query_log_records_runs(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, _cx| {
                assert!(ws.log.entries.is_empty());
                ws.log.push("SELECT 1", true);
                ws.log.push("BAD", false);
                assert_eq!(ws.log.entries.len(), 2);
                assert!(!ws.log.entries[1].ok);
            })
            .unwrap();
    }

    /// Running again while a run is on (Ctrl+Enter, Explain, Refresh, a sort)
    /// is refused with a hint — it would only queue behind the first.
    #[gpui::test]
    fn no_second_run_while_running(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.connection.update(cx, |c, _| c.conn = Some(1));
                {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.base_sql = Some("SELECT 1".into());
                    tab.headers = vec!["n".into()];
                }
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                editor.update(cx, |e, cx| e.set_value("SELECT 2", window, cx));
                let gen = ws.begin_run(id, Busy::Running, cx).unwrap();
                ws.run_active_tab(cx);
                assert!(ws.status.contains("Stop it first"), "{}", ws.status);
                ws.explain_active(false, cx);
                ws.reload_data(id, cx);
                ws.toggle_sort(id, 0, window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.run_gen, gen);
                assert_eq!(tab.sort_state, None);
            })
            .unwrap();
    }

    /// The loader's counter covers a whole multi-step wait (key → rows,
    /// count → page), not just its last step.
    #[gpui::test]
    fn chained_runs_keep_counting(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.begin_run(id, Busy::Counting, cx).unwrap();
                let since = Instant::now() - std::time::Duration::from_secs(9);
                ws.tab_mut(id, cx).unwrap().running = false;
                ws.chain_run(id, since, cx, |ws, cx| {
                    ws.begin_run(id, Busy::Running, cx);
                });
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.busy_since, since);
                let label = util::wait_label(&tab.busy.label(), tab.busy_since.elapsed());
                assert_eq!(label.as_deref(), Some("Running query · 9s"));
            })
            .unwrap();
    }
}
