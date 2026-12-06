//! Center-tab management: accessors, tab lifecycle, and the table-tab
//! query builders (`table_query` / `apply_where`).

use super::*;
use gpui::{GpuiBorrow, Pixels};

impl Workspace {
    // ---- tab management --------------------------------------------------

    /// Tab `id`.
    pub(super) fn tab<'a>(&self, id: u64, cx: &'a App) -> Option<&'a Tab> {
        self.tabs.iter().map(|t| t.read(cx)).find(|t| t.id == id)
    }

    /// Tab `id`, to change. The tab is notified when the borrow ends — and
    /// the workspace with it, which observes every tab (`add_tab`).
    pub(super) fn tab_mut<'a>(&self, id: u64, cx: &'a mut App) -> Option<GpuiBorrow<'a, Tab>> {
        let tab = self.tab_entity(id, cx)?;
        Some(tab.as_mut(cx))
    }

    /// Change tab `id` with `f` (`None`: no such tab), giving it back — and
    /// `cx` — as soon as `f` is done. A plain `&mut Tab`, so `f` can borrow
    /// its fields separately.
    pub(super) fn with_tab<R>(
        &self,
        id: u64,
        cx: &mut App,
        f: impl FnOnce(&mut Tab) -> R,
    ) -> Option<R> {
        let mut tab = self.tab_mut(id, cx)?;
        Some(f(&mut tab))
    }

    /// `with_tab` on the active tab.
    pub(super) fn with_active_tab<R>(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut Tab) -> R,
    ) -> Option<R> {
        let mut tab = self.active_tab_mut(cx)?;
        Some(f(&mut tab))
    }

    /// Tab `id`'s entity. A task or a callback that outlives this call holds
    /// it WEAKLY (`downgrade`): a closed tab must go away — its `TabSession`
    /// closes its database session on drop.
    pub(super) fn tab_entity(&self, id: u64, cx: &App) -> Option<Entity<Tab>> {
        self.tabs.iter().find(|t| t.read(cx).id == id).cloned()
    }

    pub(super) fn active_tab<'a>(&self, cx: &'a App) -> Option<&'a Tab> {
        self.active
            .and_then(|i| self.tabs.get(i))
            .map(|t| t.read(cx))
    }

    pub(super) fn active_tab_mut<'a>(&self, cx: &'a mut App) -> Option<GpuiBorrow<'a, Tab>> {
        let tab = self.active.and_then(|i| self.tabs.get(i))?.clone();
        Some(tab.as_mut(cx))
    }

    pub(super) fn active_id(&self, cx: &App) -> Option<u64> {
        self.active_tab(cx).map(|t| t.id)
    }

    /// Every tab, in strip order.
    pub(super) fn all_tabs<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a Tab> + 'a {
        self.tabs.iter().map(move |t| t.read(cx))
    }

    /// Put `tab` last in the strip, as an entity the workspace observes (a
    /// change to it redraws the window), and tell its grid which tab it draws.
    pub(super) fn add_tab(&mut self, tab: Tab, cx: &mut Context<Self>) -> Entity<Tab> {
        let ws = cx.weak_entity();
        let entity = cx.new(|_| Tab { ws, ..tab });
        cx.observe(&entity, |this, _, cx| {
            // Its run ended, its changes went, its file was saved: a
            // question about them has nothing left to ask.
            this.drop_stale_dialog(cx);
            // A run started: its loader counts the seconds.
            this.tick_wait_labels(cx);
            cx.notify();
        })
        .detach();
        let table = entity.read(cx).table.clone();
        let (weak, cell_input) = (entity.downgrade(), self.cell_input.clone());
        table.update(cx, |ts, _| ts.delegate_mut().attach(weak, cell_input));
        self.tabs.push(entity.clone());
        entity
    }

    /// Make tab `idx` active: stage any in-flight cell edit (leaving a cell any
    /// way but Esc keeps the edit) and focus its input.
    pub(super) fn activate_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if idx >= self.tabs.len() {
            return;
        }
        // Before `active` moves: the edit belongs to the tab being left.
        self.commit_cell_edit(cx);
        self.active = Some(idx);
        // Auto-reveal: a Table tab selects + scrolls to its node in the sidebar.
        // A File tab, its file in the Files view.
        match &self.tabs[idx].read(cx).kind {
            TabKind::Table { schema, table, .. } => {
                let (s, t) = (schema.clone(), table.clone());
                self.reveal_relation(&s, &t, cx);
            }
            TabKind::File { path, .. } => {
                let path = path.clone();
                self.reveal_file(&path, cx);
            }
            _ => {}
        }
        // A restored Table tab reads its rows the first time it shows.
        self.load_restored_tab(cx);
        self.focus_editor(window, cx);
        self.mark_session_dirty(cx);
        cx.notify();
    }

    /// Focus the active tab's text input: the SQL editor, or the WHERE filter on
    /// a Table tab (whose generated editor is hidden).
    pub(super) fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        let focus = tab.main_input().clone();
        // Focusing a gpui-component input touches the window's `Root` layer, which
        // only exists under a real app (not in headless `#[gpui::test]` windows).
        if window.root::<gpui_component::Root>().flatten().is_some() {
            focus.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// Scroll the tab strip just far enough to show the active tab's chip; false
    /// while the chip hasn't been laid out yet (try again next frame).
    ///
    /// Not `ScrollHandle::scroll_to_item`: gpui applies that in prepaint BEFORE
    /// it refreshes the scroller's own bounds, so on the first frame with chips
    /// it measured against the empty strip (0 wide) and scrolled a chip too far.
    /// Here both the chip and the strip bounds come from the same, finished,
    /// layout. Chip bounds are unscrolled; the offset is 0 at the start and
    /// negative when scrolled right.
    pub(super) fn reveal_active_chip(&self) -> bool {
        let Some(ix) = self.active else {
            return true;
        };
        let (Some(chip), strip) = (self.tab_strip.bounds_for_item(ix), self.tab_strip.bounds())
        else {
            return false;
        };
        if strip.size.width <= px(0.) {
            return false;
        }
        let offset = self.tab_strip.offset();
        let x = keynav::reveal_offset(
            offset.x,
            chip.left() - strip.left(),
            chip.size.width,
            strip.size.width,
        );
        self.tab_strip.set_offset(gpui::point(x, offset.y));
        true
    }

    /// Open a fresh blank "Query N" tab and focus it.
    pub(super) fn open_query_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let n = session::next_query_n(
            self.all_tabs(cx)
                .filter(|t| matches!(t.kind, TabKind::Query(_)))
                .map(|t| t.title.as_str()),
        );
        let tab = Tab::query(id, n, self.lsp_slot(cx), window, cx);
        self.add_tab(tab, cx);
        self.activate_tab(self.tabs.len() - 1, window, cx);
    }

    /// Open (or focus, if already open) a table-browse tab and run its query.
    pub(super) fn open_table_tab(
        &mut self,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.all_tabs(cx).position(
            |t| matches!(&t.kind, TabKind::Table { schema: s, table: tt, .. } if *s == schema && *tt == table),
        );
        if let Some(idx) = found {
            self.activate_tab(idx, window, cx);
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = Tab::table(id, schema, table, self.lsp_slot(cx), window, cx);
        self.add_tab(tab, cx);
        self.activate_tab(self.tabs.len() - 1, window, cx);
        self.apply_where(id, cx);
    }

    /// Do `then` once `tab_id`'s primary key — a Table tab's default order —
    /// is known: at once, or after looking it up (the first query of the tab).
    /// A Stop meanwhile drops `then`; a failed lookup counts as no key.
    pub(super) fn with_table_pk(
        &mut self,
        tab_id: u64,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let (Some(conn), Some(tab)) = (self.conn(cx), self.tab(tab_id, cx)) else {
            return then(self, cx);
        };
        let TabKind::Table {
            schema,
            table,
            browse,
        } = &tab.kind
        else {
            return then(self, cx);
        };
        if browse.pk.is_some() {
            return then(self, cx);
        }
        let (schema, table) = (schema.clone(), table.clone());
        let Some(gen) = self.begin_run(tab_id, Busy::LoadingTable, cx) else {
            return;
        };
        let db = self.db.clone();
        let fut = async move { db.primary_key(conn, schema, table).await };
        self.spawn_db(cx, fut, move |this, pk, cx| {
            let Some(since) = this.with_run(tab_id, gen, cx, |tab| {
                tab.running = false;
                if let Some(browse) = tab.browse_mut() {
                    browse.pk = Some(pk.unwrap_or_default());
                }
                tab.busy_since
            }) else {
                return;
            };
            this.chain_run(tab_id, since, cx, then);
            // Still the table's first load, as far as the loader says.
            this.with_tab(tab_id, cx, |tab| {
                if tab.running {
                    tab.busy = Busy::LoadingTable;
                }
            });
        });
        cx.notify();
    }

    /// Focus the singleton scratch tab, opening it if absent.
    pub(super) fn focus_scratch_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self
            .all_tabs(cx)
            .position(|t| matches!(t.kind, TabKind::Scratch(_)));
        if let Some(idx) = found {
            self.activate_tab(idx, window, cx);
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = Tab::scratch(id, self.conn_key.clone(), self.lsp_slot(cx), window, cx);
        self.add_tab(tab, cx);
        self.activate_tab(self.tabs.len() - 1, window, cx);
    }

    /// Close tab `id` (asking first if it is a file with unsaved changes).
    pub(super) fn close_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        self.close_tabs(vec![id], cx);
    }

    /// Keep only `id` (tab-strip context menu "Close Others").
    pub(super) fn close_other_tabs(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.all_tabs(cx).any(|t| t.id == id) {
            return;
        }
        let others = self
            .all_tabs(cx)
            .map(|t| t.id)
            .filter(|&t| t != id)
            .collect();
        self.close_tabs(others, cx);
    }

    /// Drop every tab after `id` (tab-strip context menu "Close to the Right").
    pub(super) fn close_tabs_right(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(idx) = self.all_tabs(cx).position(|t| t.id == id) else {
            return;
        };
        let right = self.tabs[idx + 1..].iter().map(|t| t.read(cx).id).collect();
        self.close_tabs(right, cx);
    }

    /// Drop every tab (tab-strip context menu "Close All").
    pub(super) fn close_all_tabs(&mut self, cx: &mut Context<Self>) {
        let all = self.all_tabs(cx).map(|t| t.id).collect();
        self.close_tabs(all, cx);
    }

    /// Close these tabs — after asking, when some of them have staged
    /// changes (`discard.rs`) or are files with unsaved changes (the dialog
    /// then closes them, or not).
    fn close_tabs(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        if ids.is_empty()
            || self.ask_before_closing(&ids, files::AfterUnsaved::CloseTabs(ids.clone()), cx)
        {
            return;
        }
        self.remove_tabs(&ids, cx);
    }

    /// Drop these tabs, no questions asked. The active tab stays if it is
    /// kept; else the first kept one at or after its place takes over (the
    /// neighbour sliding into the slot), else the last kept one.
    pub(super) fn remove_tabs(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        if !self.all_tabs(cx).any(|t| ids.contains(&t.id)) {
            return;
        }
        let active = self.active.unwrap_or(0);
        let next = self
            .all_tabs(cx)
            .enumerate()
            .filter(|(_, t)| !ids.contains(&t.id))
            .find(|&(i, _)| i >= active)
            .map(|(_, t)| t.id);
        self.tabs.retain(|t| !ids.contains(&t.read(cx).id));
        self.active = match next {
            Some(id) => self.all_tabs(cx).position(|t| t.id == id),
            None => self.tabs.len().checked_sub(1),
        };
        self.load_restored_tab(cx);
        // A question about these tabs has nothing left to ask.
        self.drop_stale_dialog(cx);
        // A closed file's directory may not need watching any more.
        self.sync_watches(cx);
        self.mark_session_dirty(cx);
        cx.notify();
    }

    /// The editor / results divider of a Query or Scratch tab was dragged to
    /// `y` within a split `height` tall (see `editor_split_at`).
    pub(super) fn set_editor_split(
        &mut self,
        tab_id: u64,
        y: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) {
        let split = editor_split_at(y, height);
        let moved = self.with_tab(tab_id, cx, |tab| match tab.pane_mut() {
            Some(pane) if (pane.split - split).abs() > f32::EPSILON => {
                pane.split = split;
                true
            }
            _ => false,
        });
        if moved == Some(true) {
            cx.notify();
        }
    }

    /// The divider above the value pane was dragged to `y` within a split
    /// `height` tall.
    pub(super) fn set_value_split(
        &mut self,
        tab_id: u64,
        y: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) {
        let split = editor_split_at(y, height);
        let moved = self.with_tab(tab_id, cx, |tab| {
            let moved = (tab.value_split - split).abs() > f32::EPSILON;
            tab.value_split = split;
            moved
        });
        if moved == Some(true) {
            self.reveal_value_row(tab_id, cx);
            cx.notify();
        }
    }

    /// `SELECT * FROM <table> [WHERE …] [ORDER BY …] LIMIT n` for a table tab.
    /// The whole statement is rebuilt from the tab's own parts (filter + sort),
    /// so sorting never has to rewrite previously generated SQL.
    pub(super) fn table_query(&self, tab_id: u64, cx: &App) -> String {
        self.table_sql(tab_id, cx)
            .map(|q| q.sql)
            .unwrap_or_default()
    }

    fn table_sql(&self, tab_id: u64, cx: &App) -> Option<TableSql> {
        let tab = self.tab(tab_id, cx)?;
        let TabKind::Table {
            schema,
            table,
            browse,
        } = &tab.kind
        else {
            return None;
        };
        let w = browse.where_input.read(cx).value();
        let o = browse.order_input.read(cx).value();
        let l = browse.limit_input.read(cx).value();
        let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
        let relation = format!("{}.{}", quote(schema), quote(table));
        let pk_order = browse
            .pk
            .iter()
            .flatten()
            .map(|c| quote(c))
            .collect::<Vec<_>>()
            .join(", ");
        Some(TableSql::new(
            &relation,
            w.trim(),
            o.trim(),
            &pk_order,
            l.trim(),
            browse.page,
            browse.total_rows,
        ))
    }

    /// Where the rows of `sql`, run in `tab_id`, start in the table (the
    /// OFFSET; it numbers the row gutter) and whether they come back end-first
    /// (a page read from the far end). `(0, false)` unless it is a Table
    /// tab's page.
    pub(super) fn table_page_of(&self, tab_id: u64, sql: &str, cx: &App) -> (usize, bool) {
        let Some(tab) = self.tab(tab_id, cx) else {
            return (0, false);
        };
        match self.table_sql(tab_id, cx) {
            Some(q) if q.sql == sql => (q.first_row, q.reversed),
            // Boxes edited since, then a re-run of the last query (the reload
            // after Apply): it is still the page it was.
            Some(_) if tab.last_sql.as_deref() == Some(sql) => tab.last_page,
            _ => (0, false),
        }
    }

    /// `SELECT count(*)` over a Table tab's rows under its WHERE (for the
    /// pager's last page).
    pub(super) fn table_count_query(&self, tab_id: u64, cx: &App) -> Option<String> {
        self.table_sql(tab_id, cx).map(|q| q.count_sql)
    }

    /// `clause_spot` without the column.
    #[cfg(test)]
    pub(super) fn clause_at(&self, tab_id: u64, sql: &str, pos: u32, cx: &App) -> Option<Clause> {
        self.clause_spot(tab_id, sql, pos, cx)
            .map(|(clause, _)| clause)
    }

    /// Which of a Table tab's boxes a failure of `sql` at 1-based character
    /// `pos` points into, and the error's column in that box's text
    /// (characters, at most its length). An error just past a box's text
    /// (`WHERE id >` fails at the next keyword) belongs to that box too.
    /// `None` if the boxes no longer produce `sql` (edited since) or the error
    /// is in the fixed part.
    pub(super) fn clause_spot(
        &self,
        tab_id: u64,
        sql: &str,
        pos: u32,
        cx: &App,
    ) -> Option<(Clause, u32)> {
        let q = self.table_sql(tab_id, cx).filter(|q| q.sql == sql)?;
        let at = sql
            .char_indices()
            .nth(pos.checked_sub(1)? as usize)
            .map_or(sql.len(), |(i, _)| i);
        let (start, clause) = [
            (q.limit_at, Clause::Limit),
            (q.order_at, Clause::OrderBy),
            (q.where_at, Clause::Where),
        ]
        .into_iter()
        .find_map(|(start, clause)| start.filter(|&s| at >= s).map(|s| (s, clause)))?;
        let len = self
            .tab(tab_id, cx)?
            .clause_input(clause)?
            .read(cx)
            .value()
            .chars()
            .count();
        Some((clause, sql[start..at].chars().count().min(len) as u32))
    }

    /// Re-run a table tab from its WHERE / ORDER BY / LIMIT inputs, from its first
    /// page. A hand-typed ORDER BY replaces whatever a header click had set, so
    /// the header arrows are cleared.
    pub(super) fn apply_where(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx)
            || self.ask_discard(&[tab_id], discard::AfterDiscard::Filter(tab_id), cx)
        {
            return;
        }
        if !matches!(
            self.tab(tab_id, cx).map(|t| &t.kind),
            Some(TabKind::Table { .. })
        ) {
            return;
        }
        if let Some(mut tab) = self.tab_mut(tab_id, cx) {
            tab.sort_state = None;
            if let Some(browse) = tab.browse_mut() {
                browse.page = 0;
                browse.total_rows = None;
            }
        }
        self.with_table_pk(tab_id, cx, move |this, cx| {
            let sql = this.table_query(tab_id, cx);
            this.run_new_query(tab_id, sql, cx);
        });
    }
}

/// Height of the drag handle between a Query tab's editor and its results.
pub(super) const SPLIT_HANDLE_H: Pixels = px(5.);
/// Neither side of that split is dragged smaller than this.
const SPLIT_MIN_PANE: Pixels = px(60.);

/// The editor's share of a split `height` tall when the divider is dragged to
/// `y` (from the split's top): the handle centred on the cursor, both panes
/// kept at least `SPLIT_MIN_PANE` — or an even split when there isn't room
/// for that.
pub(super) fn editor_split_at(y: Pixels, height: Pixels) -> f32 {
    let room = height - SPLIT_HANDLE_H;
    if room < SPLIT_MIN_PANE * 2. {
        return tab::EDITOR_SPLIT;
    }
    let editor = (y - SPLIT_HANDLE_H / 2.).clamp(SPLIT_MIN_PANE, room - SPLIT_MIN_PANE);
    editor / room
}

/// The LIMIT box as a page size: a positive whole number, else no paging.
pub(super) fn page_size(limit: &str) -> Option<usize> {
    limit.trim().parse().ok().filter(|&n| n > 0)
}

/// Whether the pager can go back / forward from here. It holds still while
/// running, and without a LIMIT (no pages). Over staged edits a page turn
/// asks first (it re-reads the rows, which drops them: `discard.rs`).
pub(super) fn page_moves(tab: &Tab, cx: &App) -> (bool, bool) {
    let Some(browse) = tab.browse() else {
        return (false, false);
    };
    let size = page_size(&browse.limit_input.read(cx).value());
    let loaded = tab.edits.rows.loaded_len();
    let idle = size.is_some() && !tab.running;
    let back = idle && browse.page > 0;
    let more = idle
        && match browse.total_rows {
            Some(total) => tab.first_row + loaded < total,
            None => size.is_some_and(|n| loaded >= n),
        };
    (back, more)
}

/// A Table tab's generated `SELECT`, and where (in characters, as Postgres
/// counts error positions) its WHERE / ORDER BY / LIMIT text starts.
pub(super) struct TableSql {
    pub(super) sql: String,
    /// `count(*)` of the rows the WHERE lets through.
    count_sql: String,
    where_at: Option<usize>,
    order_at: Option<usize>,
    limit_at: Option<usize>,
    /// Number (0-based) of the page's first row.
    first_row: usize,
    /// The page is read from the far end: ORDER BY reversed, so its rows
    /// arrive last-first and are flipped back.
    reversed: bool,
}

impl TableSql {
    /// An empty box adds nothing (no LIMIT = every row) — except ORDER BY,
    /// which then falls back to `pk_order` (the primary key; empty for none),
    /// so rows keep their place across reloads: without an order Postgres
    /// returns them as stored, and an UPDATE moves a row (it used to jump to
    /// another page after Apply). `page` > 0 adds the OFFSET of that many
    /// pages of `limit` rows.
    ///
    /// With the row count (`total`) known, a page nearer the end than the
    /// start is read from the end instead — ORDER BY reversed, OFFSET counting
    /// the rows after it — when the ORDER BY can be reversed. OFFSET makes the
    /// server walk every row it skips, so the last page of a big table then
    /// costs nothing extra (instant with an index on the order) instead of
    /// another pass over the whole table.
    fn new(
        relation: &str,
        filter: &str,
        order: &str,
        pk_order: &str,
        limit: &str,
        page: usize,
        total: Option<usize>,
    ) -> Self {
        // An error in the fallback order isn't the (empty) box's.
        let (order, own_order) = match order {
            "" => (pk_order, false),
            typed => (typed, true),
        };
        let mut sql = format!("SELECT * FROM {relation}");
        // Appends ` <keyword> <text>`, giving where `text` starts.
        fn clause(sql: &mut String, keyword: &str, text: &str) -> Option<usize> {
            (!text.is_empty()).then(|| {
                sql.push_str(keyword);
                let at = sql.chars().count();
                sql.push_str(text);
                at
            })
        }
        let where_at = clause(&mut sql, " WHERE ", filter);
        let count_sql = sql.replacen("SELECT * FROM", "SELECT count(*) FROM", 1);
        let size = page_size(limit).filter(|_| page > 0);
        let first_row = size.map_or(0, |n| n * page);
        let from_end = size.zip(total).and_then(|(n, total)| {
            let len = n.min(total.saturating_sub(first_row));
            let after = total.saturating_sub(first_row + len);
            (len > 0 && after < first_row)
                .then(|| util::reverse_order(order))
                .flatten()
                .map(|rev| (rev, len, after))
        });
        let reversed = from_end.is_some();
        let (order_at, limit_at): (Option<usize>, Option<usize>) = match from_end {
            Some((rev, len, after)) => {
                let order_at = clause(&mut sql, " ORDER BY ", &rev);
                let limit_at = clause(&mut sql, " LIMIT ", &len.to_string());
                if after > 0 {
                    sql.push_str(&format!(" OFFSET {after}"));
                }
                (order_at, limit_at)
            }
            None => {
                let order_at = clause(&mut sql, " ORDER BY ", order);
                let limit_at = clause(&mut sql, " LIMIT ", limit);
                if size.is_some() {
                    sql.push_str(&format!(" OFFSET {first_row}"));
                }
                (order_at, limit_at)
            }
        };
        Self {
            sql,
            count_sql,
            where_at,
            order_at: order_at.filter(|_| own_order),
            limit_at,
            first_row,
            reversed,
        }
    }
}

impl Workspace {
    pub(super) fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        let Some(active) = self.active.filter(|_| n > 1) else {
            return;
        };
        let next = if forward {
            (active + 1) % n
        } else {
            (active + n - 1) % n
        };
        self.activate_tab(next, window, cx);
    }

    pub(super) fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_id(cx) else {
            return;
        };
        self.cancel_cell_edit(cx);
        self.close_tab(id, cx);
        // Land the keyboard in the tab that took its place.
        if let Some(idx) = self.active {
            self.activate_tab(idx, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    #[test]
    fn editor_split_follows_the_divider() {
        // 600 to share + the 5px handle; the handle is centred on the cursor.
        let h = px(605.);
        assert_eq!(editor_split_at(px(302.5), h), 0.5);
        assert_eq!(editor_split_at(px(152.5), h), 0.25);
        // Neither pane goes below 60px…
        assert_eq!(editor_split_at(px(0.), h), 0.1);
        assert_eq!(editor_split_at(px(9999.), h), 0.9);
        // …and with no room for both, it's an even split.
        assert_eq!(editor_split_at(px(30.), px(100.)), tab::EDITOR_SPLIT);
    }

    /// With the ORDER BY box empty, rows come in primary-key order (so an
    /// UPDATE doesn't move them between pages); a typed order wins, and errors
    /// in the fallback aren't pinned on the empty box. Far pages read from the
    /// end reverse it like any other order.
    /// A closed tab is let go: its database session closes with it (which
    /// rolls back a transaction it left open). Tabs are entities — nothing may
    /// keep one alive past its close.
    #[gpui::test]
    fn closing_a_tab_closes_its_session(cx: &mut TestAppContext) {
        let (window, mut unserved) = unserved_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                ws.connection.update(cx, |c, _| c.conn = Some(1));
                let id = seed_query_tab(ws, window, cx);
                ws.tab_mut(id, cx).unwrap().base_sql = Some("SELECT 1".into());
                ws.reload_data(id, cx);
                assert!(ws.tab(id, cx).unwrap().running, "it holds a session now");
                ws.close_tab(id, cx);
                assert!(ws.tab(id, cx).is_none());
                id
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            unserved.closed_sessions(),
            vec![skimrow_db::Session::new(1, id)]
        );
    }

    #[gpui::test]
    fn empty_order_falls_back_to_the_primary_key(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "pairs".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let base = "SELECT * FROM \"public\".\"pairs\"";
                // Not looked up yet (no connection): no order at all.
                assert_eq!(ws.table_query(id, cx), format!("{base} LIMIT 500"));

                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().pk =
                    Some(vec!["c".into(), "a\"b".into()]);
                let sql = ws.table_query(id, cx);
                assert_eq!(sql, format!(r#"{base} ORDER BY "c", "a""b" LIMIT 500"#));
                let pos = sql.find("ORDER BY").unwrap() as u32 + 12;
                assert_eq!(ws.clause_at(id, &sql, pos, cx), None);

                let order = ws
                    .tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .order_input
                    .clone();
                order.update(cx, |i, cx| i.set_value("name DESC", window, cx));
                assert_eq!(
                    ws.table_query(id, cx),
                    format!("{base} ORDER BY name DESC LIMIT 500")
                );
                order.update(cx, |i, cx| i.set_value("", window, cx));

                // Last of 3 pages of 500: read backwards from the end.
                {
                    let mut tab = ws.tab_mut(id, cx).unwrap();
                    tab.browse_mut().unwrap().page = 2;
                    tab.browse_mut().unwrap().total_rows = Some(1200);
                }
                assert_eq!(
                    ws.table_query(id, cx),
                    format!(r#"{base} ORDER BY "c" DESC, "a""b" DESC LIMIT 200"#)
                );

                // A view: no key, no order.
                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().pk = Some(vec![]);
                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().page = 0;
                assert_eq!(ws.table_query(id, cx), format!("{base} LIMIT 500"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn table_query_builds_where(cx: &mut TestAppContext) {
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
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 LIMIT 500"
                );
                input.update(cx, |i, cx| i.set_value("", window, cx));
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" LIMIT 500"
                );
            })
            .unwrap();
    }

    /// LIMIT comes from its box (empty = no LIMIT) and doubles as the page size:
    /// later pages add an OFFSET; a new filter or sort starts again at page 1.
    #[gpui::test]
    fn limit_box_and_pages(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let base = "SELECT * FROM \"public\".\"users\"";
                let limit = ws
                    .tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .limit_input
                    .clone();
                limit.update(cx, |i, cx| i.set_value("50", window, cx));

                ws.go_page(id, PageMove::Next, cx);
                ws.go_page(id, PageMove::Next, cx);
                assert_eq!(ws.tab(id, cx).unwrap().page(), 2);
                assert_eq!(
                    ws.table_query(id, cx),
                    format!("{base} LIMIT 50 OFFSET 100")
                );
                ws.go_page(id, PageMove::Prev, cx);
                assert_eq!(ws.table_query(id, cx), format!("{base} LIMIT 50 OFFSET 50"));
                // Refresh stays on the page.
                ws.reload_data(id, cx);
                let shown = ws.tab(id, cx).unwrap().base_sql.clone().unwrap();
                assert!(shown.ends_with("OFFSET 50"), "{shown}");

                ws.go_page(id, PageMove::First, cx);
                assert_eq!(ws.tab(id, cx).unwrap().page(), 0);
                // Last page: from the counted total (counting needs a connection,
                // so without one nothing moves).
                ws.go_page(id, PageMove::Last, cx);
                assert_eq!(ws.tab(id, cx).unwrap().page(), 0);
                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().total_rows = Some(120);
                ws.go_page(id, PageMove::Last, cx);
                assert_eq!(
                    ws.table_query(id, cx),
                    format!("{base} LIMIT 50 OFFSET 100")
                );

                // Applying the boxes starts over: first page, total forgotten.
                ws.tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .where_input
                    .clone()
                    .update(cx, |i, cx| i.set_value("id > 5", window, cx));
                ws.apply_where(id, cx);
                assert_eq!(ws.tab(id, cx).unwrap().page(), 0);
                assert_eq!(ws.tab(id, cx).unwrap().browse().unwrap().total_rows, None);
                assert_eq!(
                    ws.table_query(id, cx),
                    format!("{base} WHERE id > 5 LIMIT 50")
                );
                // The count ignores ORDER BY / LIMIT / OFFSET.
                assert_eq!(
                    ws.table_count_query(id, cx).unwrap(),
                    "SELECT count(*) FROM \"public\".\"users\" WHERE id > 5"
                );
                ws.tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .where_input
                    .clone()
                    .update(cx, |i, cx| i.set_value("", window, cx));

                ws.go_page(id, PageMove::Next, cx);
                ws.tab_mut(id, cx).unwrap().headers = vec!["id".into()];
                ws.toggle_sort(id, 0, window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().page(), 0);

                // No LIMIT: every row, and nothing to page by.
                limit.update(cx, |i, cx| i.set_value("", window, cx));
                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().page = 3;
                assert_eq!(
                    ws.table_query(id, cx),
                    format!("{base} ORDER BY \"id\" ASC")
                );
                assert_eq!(page_size(""), None);
                assert_eq!(page_size("0"), None);
                assert_eq!(page_size("abc"), None);
                assert_eq!(page_size(" 25 "), Some(25));
            })
            .unwrap();
    }

    /// The pager keys move only where its buttons would: not back from the
    /// first page, not past the counted end. Over staged edits a page turn
    /// asks first (it drops them).
    #[gpui::test]
    fn pager_keys_follow_the_buttons(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                ws.tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .limit_input
                    .clone()
                    .update(cx, |i, cx| i.set_value("50", window, cx));
                seed_rows(ws, id, vec!["id"], 50, cx);
                let page = |ws: &Workspace, cx: &App| ws.tab(id, cx).unwrap().page();

                ws.page_key(PageMove::Prev, cx);
                ws.page_key(PageMove::First, cx);
                assert_eq!(page(ws, cx), 0);
                // A full page loaded: there may be more.
                ws.page_key(PageMove::Next, cx);
                assert_eq!(page(ws, cx), 1);
                ws.page_key(PageMove::Prev, cx);
                assert_eq!(page(ws, cx), 0);

                // Over staged edits it asks; confirmed, the page turns.
                ws.tab_mut(id, cx)
                    .unwrap()
                    .edits
                    .restore_pending(vec![RowEdit::Delete {
                        pk: vec![("id".into(), CellValue::Text("1".into()))],
                    }]);
                ws.page_key(PageMove::Next, cx);
                assert!(matches!(ws.modal, Some(Modal::ConfirmDiscard(_))));
                assert_eq!(page(ws, cx), 0);
                ws.confirm_discard(window, cx);
                assert_eq!(page(ws, cx), 1);
                assert!(!ws.tab(id, cx).unwrap().edits.has_changes());
                ws.page_key(PageMove::Prev, cx);
                assert_eq!(page(ws, cx), 0);

                // Counted, and these are the last rows: no further.
                ws.with_tab(id, cx, |tab| {
                    tab.browse_mut().unwrap().total_rows = Some(50)
                });
                ws.page_key(PageMove::Next, cx);
                ws.page_key(PageMove::Last, cx);
                assert_eq!(page(ws, cx), 0);
            })
            .unwrap();
    }

    /// Once the rows are counted, pages past the middle are read from the end
    /// (ORDER BY reversed) — the last page needs no OFFSET at all.
    #[gpui::test]
    fn far_pages_are_read_from_the_end(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let base = "SELECT * FROM \"public\".\"users\"";
                let browse = ws.tab(id, cx).unwrap().browse().unwrap();
                let (limit, order) = (browse.limit_input.clone(), browse.order_input.clone());
                limit.update(cx, |i, cx| i.set_value("50", window, cx));
                order.update(cx, |i, cx| i.set_value("id", window, cx));
                let page = |ws: &Workspace, cx: &App| {
                    let sql = ws.table_query(id, cx);
                    let at = ws.table_page_of(id, &sql, cx);
                    (sql, at)
                };

                // Not counted yet: forward, as always.
                ws.go_page(id, PageMove::Next, cx);
                assert_eq!(
                    page(ws, cx),
                    (
                        format!("{base} ORDER BY id LIMIT 50 OFFSET 50"),
                        (50, false)
                    )
                );

                ws.tab_mut(id, cx).unwrap().browse_mut().unwrap().total_rows = Some(120);
                ws.go_page(id, PageMove::Last, cx);
                assert_eq!(
                    page(ws, cx),
                    (format!("{base} ORDER BY id DESC LIMIT 20"), (100, true))
                );
                ws.go_page(id, PageMove::Prev, cx);
                assert_eq!(
                    page(ws, cx),
                    (
                        format!("{base} ORDER BY id DESC LIMIT 50 OFFSET 20"),
                        (50, true)
                    )
                );
                ws.go_page(id, PageMove::Prev, cx);
                assert_eq!(
                    page(ws, cx),
                    (format!("{base} ORDER BY id LIMIT 50"), (0, false))
                );

                // An ORDER BY that can't be flipped, or none: forward.
                ws.with_tab(id, cx, |tab| tab.browse_mut().unwrap().page = 2);
                order.update(cx, |i, cx| i.set_value("id USING <", window, cx));
                assert_eq!(
                    page(ws, cx).0,
                    format!("{base} ORDER BY id USING < LIMIT 50 OFFSET 100")
                );
                ws.tab(id, cx)
                    .unwrap()
                    .browse()
                    .unwrap()
                    .order_input
                    .clone()
                    .update(cx, |i, cx| i.set_value("", window, cx));
                assert_eq!(
                    page(ws, cx),
                    (format!("{base} LIMIT 50 OFFSET 100"), (100, false))
                );
            })
            .unwrap();
    }

    /// A bad LIMIT is reported on the LIMIT box; one at the LIMIT keyword is
    /// still the box before it.
    #[gpui::test]
    fn limit_errors_point_at_the_limit_box(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                let tab = ws.tab(id, cx).unwrap();
                let (filter, limit) = (
                    tab.browse().unwrap().where_input.clone(),
                    tab.browse().unwrap().limit_input.clone(),
                );
                filter.update(cx, |i, cx| i.set_value("id >", window, cx));
                limit.update(cx, |i, cx| i.set_value("ten", window, cx));
                let sql = ws.table_query(id, cx);
                let at = |s: &str| sql.find(s).unwrap() as u32 + 1;
                assert_eq!(ws.clause_at(id, &sql, at("ten"), cx), Some(Clause::Limit));
                assert_eq!(
                    ws.clause_at(id, &sql, at(" LIMIT"), cx),
                    Some(Clause::Where)
                );
            })
            .unwrap();
    }

    /// A header click on a table tab produces a plain `ORDER BY` in the generated
    /// query (no subquery wrapper) and fills the ORDER BY input.
    #[gpui::test]
    fn table_query_builds_order_by(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_table_tab("public".into(), "users".into(), window, cx);
                let id = ws.active_id(cx).unwrap();
                ws.tab_mut(id, cx).unwrap().headers = vec!["id".into(), "name".into()];
                ws.tab(id, cx)
                    .unwrap()
                    .browse().unwrap().where_input.clone()
                    .update(cx, |i, cx| i.set_value("id > 5", window, cx));

                ws.toggle_sort(id, 1, window, cx);
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 ORDER BY \"name\" ASC LIMIT 500"
                );
                ws.toggle_sort(id, 1, window, cx);
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 ORDER BY \"name\" DESC LIMIT 500"
                );
                // Third click clears the sort and empties the input.
                ws.toggle_sort(id, 1, window, cx);
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 LIMIT 500"
                );

                // A hand-typed clause is used verbatim.
                ws.tab(id, cx)
                    .unwrap()
                    .browse().unwrap().order_input.clone()
                    .update(cx, |i, cx| i.set_value("name DESC NULLS LAST", window, cx));
                assert_eq!(
                    ws.table_query(id, cx),
                    "SELECT * FROM \"public\".\"users\" WHERE id > 5 ORDER BY name DESC NULLS LAST LIMIT 500"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_query_tab_titles_increment(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                assert!(ws.active.is_none());
                ws.open_query_tab(window, cx);
                ws.open_query_tab(window, cx);
                assert_eq!(ws.tabs.len(), 2);
                assert_eq!(ws.tabs[0].read(cx).title, "Query 1");
                assert_eq!(ws.tabs[1].read(cx).title, "Query 2");
                assert_eq!(ws.active, Some(1));
            })
            .unwrap();
    }

    #[gpui::test]
    fn close_last_tab_shows_welcome(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.close_tab(id, cx);
                assert!(ws.tabs.is_empty());
                assert_eq!(ws.active, None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn close_other_tabs_keeps_one(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_query_tab(ws, window, cx);
                let mid = seed_query_tab(ws, window, cx);
                seed_query_tab(ws, window, cx);
                ws.close_other_tabs(mid, cx);
                assert_eq!(ws.tabs.len(), 1);
                assert_eq!(ws.tabs[0].read(cx).id, mid);
                assert_eq!(ws.active, Some(0));
            })
            .unwrap();
    }

    #[gpui::test]
    fn close_tabs_right_truncates(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let first = seed_query_tab(ws, window, cx);
                seed_query_tab(ws, window, cx);
                seed_query_tab(ws, window, cx);
                ws.close_tabs_right(first, cx);
                assert_eq!(ws.tabs.len(), 1);
                assert_eq!(ws.active, Some(0));
            })
            .unwrap();
    }

    #[gpui::test]
    fn close_tabs_right_keeps_active_left_of_anchor(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_query_tab(ws, window, cx);
                let mid = seed_query_tab(ws, window, cx);
                seed_query_tab(ws, window, cx);
                ws.activate_tab(0, window, cx);
                ws.close_tabs_right(mid, cx);
                assert_eq!(ws.tabs.len(), 2);
                assert_eq!(ws.active, Some(0));
            })
            .unwrap();
    }

    #[gpui::test]
    fn close_tabs_right_on_last_is_noop(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_query_tab(ws, window, cx);
                let last = seed_query_tab(ws, window, cx);
                ws.close_tabs_right(last, cx);
                assert_eq!(ws.tabs.len(), 2);
                assert_eq!(ws.active, Some(1));
            })
            .unwrap();
    }

    #[gpui::test]
    fn scratch_tab_is_singleton(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.focus_scratch_tab(window, cx);
                ws.focus_scratch_tab(window, cx);
                let n = ws
                    .all_tabs(cx)
                    .filter(|t| matches!(t.kind, TabKind::Scratch(_)))
                    .count();
                assert_eq!(n, 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn switching_tables_preserves_state(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                // Open table A and select a row (both the widget's own highlight
                // and our `current_row`).
                ws.open_table_tab("public".into(), "aaa".into(), window, cx);
                let a = ws.active_id(cx).unwrap();
                let a_table = ws.tab(a, cx).unwrap().table.clone();
                seed_rows(ws, a, vec!["id"], 5, cx);
                a_table.update(cx, |ts, cx| ts.set_selected_row(4, cx));
                ws.set_cursor(a, 4, 0, cx);
                assert_eq!(ws.tab(a, cx).unwrap().current_row, Some(4));

                // Open table B: a brand-new tab with its own (empty) selection.
                ws.open_table_tab("public".into(), "bbb".into(), window, cx);
                let b = ws.active_id(cx).unwrap();
                assert_ne!(a, b);
                assert_eq!(ws.tab(b, cx).unwrap().current_row, None);
                assert_eq!(ws.tab(b, cx).unwrap().table.read(cx).selected_row(), None);

                // Switch back to A: its selection is intact (tabs keep their state).
                let a_idx = ws.all_tabs(cx).position(|t| t.id == a).unwrap();
                ws.activate_tab(a_idx, window, cx);
                assert_eq!(ws.tab(a, cx).unwrap().current_row, Some(4));
                assert_eq!(
                    ws.tab(a, cx).unwrap().table.read(cx).selected_row(),
                    Some(4)
                );

                // Re-opening A's table focuses the SAME tab (focus-if-open, no dup).
                ws.open_table_tab("public".into(), "aaa".into(), window, cx);
                assert_eq!(ws.active_id(cx), Some(a));
                let n = ws
                    .all_tabs(cx)
                    .filter(|t| matches!(&t.kind, TabKind::Table { table, .. } if table == "aaa"))
                    .count();
                assert_eq!(n, 1);
            })
            .unwrap();
    }
}
