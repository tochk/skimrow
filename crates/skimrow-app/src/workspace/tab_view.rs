//! A tab draws itself (`impl Render for Tab`): its toolbar, the editor and
//! the results (grid, messages, plan, value pane), the Table tab's filter bar
//! and pager. What it shows comes from the tab; what its buttons do is the
//! workspace's — they reach it through a weak handle (`Ws`), as the grid's
//! delegate does, never holding it.

use super::*;
use gpui::{
    relative, Action, AnyElement, DragMoveEvent, KeyDownEvent, MouseButton, MouseDownEvent,
    WeakEntity,
};
use gpui_component::input::{IndentInline, OutdentInline};
use gpui_component::table::DataTable;
use gpui_component::{ActiveTheme, Selectable as _};
use view::{
    fill, loader_icon, spinner, split_handle, tree_icon, value_size, weighted, EditorSplitDrag,
    ValueSplitDrag, PENDING_BLUE, TX_AMBER,
};

/// The workspace, from a tab's drawing: its buttons' handlers.
#[derive(Clone)]
pub(super) struct Ws(pub(super) WeakEntity<Workspace>);

impl Ws {
    /// A handler that runs `f` on the workspace (as `cx.listener` would on
    /// the workspace's own elements); nothing once it's gone.
    pub(super) fn listener<E: ?Sized>(
        &self,
        f: impl Fn(&mut Workspace, &E, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let ws = self.0.clone();
        move |event, window, cx| {
            ws.update(cx, |this, cx| f(this, event, window, cx)).ok();
        }
    }
}

impl Render for Tab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.ws.upgrade() else {
            return div().into_any_element();
        };
        let ws = Ws(self.ws.clone());
        let cx: &App = cx;
        let workspace = workspace.read(cx);
        let c = palette(cx);
        render_tab_body(
            self,
            &workspace.cell_multi,
            &workspace.settings,
            window,
            c,
            &ws,
            cx,
        )
        .into_any_element()
    }
}

/// The body of one tab: the action toolbar + (editor split | table grid).
fn render_tab_body(
    tab: &Tab,
    cell_multi: &Entity<TextareaState>,
    settings: &Settings,
    window: &Window,
    c: Colors,
    ws: &Ws,
    cx: &App,
) -> impl IntoElement {
    let tab_id = tab.id;
    let vim = settings.vim_navigation;
    let export_fmt = settings.export_format;
    let editable = tab.edit_target.is_some();
    // The grid's keys live on a context that exists only while no cell is
    // being edited — see `keynav.rs` for why it can't be the widget's own.
    let grid_context = match (tab.editing.is_some(), vim) {
        (true, _) => "GridEdit",
        (false, true) => "Grid vim",
        (false, false) => "Grid",
    };
    // A file that isn't SQL: its editor under a Save button, nothing else.
    if !tab.runs_sql() {
        let toolbar = h_flex()
            .px_2()
            .py_1()
            .gap_2()
            .items_center()
            .bg(c.center)
            .border_b_1()
            .border_color(c.border)
            .children(save_button(tab, ws))
            .children(disk_badge(tab, ws))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .text_color(c.fg_dim)
                    .children(tab.file_path().map(|p| p.display().to_string())),
            );
        return v_flex()
            .debug_selector(|| "tab-body".into())
            .size_full()
            .min_w(px(0.))
            .overflow_hidden()
            .bg(c.center)
            .child(toolbar)
            .children(tab.pane().map(|pane| editor_split(tab, pane, None, c, ws)));
    }
    let is_editor = !matches!(tab.kind, TabKind::Table { .. });
    let has_result = !tab.headers.is_empty();
    let has_sql = tab
        .editor()
        .is_none_or(|e| !e.read(cx).value().trim().is_empty());

    // Run toggles to Stop while a query is in flight.
    let run_btn = if tab.running {
        Button::new("run")
            .ghost()
            .tab_stop(false)
            .icon(
                Icon::empty()
                    .path("icons/circle-x.svg")
                    .text_color(rgba(0xef4444ff)),
            )
            .tooltip_with_action("Stop", &CancelQuery, None)
            .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx)))
    } else {
        Button::new("run")
            .ghost()
            .tab_stop(false)
            .icon(
                Icon::empty()
                    .path("icons/play.svg")
                    .text_color(rgba(0x22c55eff)),
            )
            .tooltip_with_action("Run", &RunQuery, None)
            .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.run_active_tab(cx)))
    };

    // +/- always visible; disabled when the result isn't editable / no row is
    // selected. Save-row appears only mid-insert.
    let del_tip = edit::remove_rows_label(tab);
    let dup_tip = edit::duplicate_label(tab);
    // The row keys are the grid's (bound on its context); under vim
    // Ctrl+D pages, so duplicate shows no key there.
    let grid_keys = Some(if vim { "Grid vim" } else { "Grid" });
    // Red only when actionable. Disabled, it takes the button's own (dimmed)
    // text color — a fixed one would make it look live.
    let del_enabled = editable && tab.current_row.is_some() && !tab.running;
    let can_apply = tab.edits.has_changes() && !tab.running;
    let divider = || div().flex_none().w(px(1.)).h(px(16.)).bg(c.border);
    let del_icon = Icon::empty()
        .path("icons/minus.svg")
        .when(del_enabled, |i| i.text_color(rgba(0xef4444ff)));
    // The content's color, like Zed's toolbar: the active tab chip runs on
    // into it.
    let mut toolbar = h_flex()
        .px_2()
        .py_1()
        .gap_2()
        .items_center()
        .bg(c.center)
        .border_b_1()
        .border_color(c.border)
        .child(run_btn)
        // Staged changes: review + apply them (one transaction). Refresh
        // drops them; Ctrl+Z / Ctrl+Y step through them one at a time.
        .child(
            Button::new("apply-changes")
                .ghost()
                .tab_stop(false)
                .icon(
                    Icon::empty()
                        .path("icons/check.svg")
                        .when(can_apply, |i| i.text_color(rgba(0x22c55eff))),
                )
                .tooltip_with_action("Apply changes", &ApplyEdits, None)
                .disabled(!can_apply)
                .on_click(
                    ws.listener(move |this, _: &ClickEvent, _, cx| this.request_apply(tab_id, cx)),
                ),
        )
        .children(save_button(tab, ws))
        .child(divider())
        .child(
            Button::new("add-row")
                .ghost()
                .tab_stop(false)
                .icon(IconName::Plus)
                .tooltip_with_action("Add row", &GridAddRow, grid_keys)
                .disabled(!editable || tab.running)
                .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| this.add_row(tab_id, cx))),
        )
        .child(
            Button::new("dup-row")
                .ghost()
                .tab_stop(false)
                .icon(Icon::empty().path("icons/copy-plus.svg"))
                .tooltip_with_action(dup_tip, &GridDuplicateRow, grid_keys)
                .disabled(!del_enabled)
                .on_click(
                    ws.listener(move |this, _: &ClickEvent, _, cx| this.duplicate_row(tab_id, cx)),
                ),
        )
        .child(
            Button::new("del-row")
                .ghost()
                .tab_stop(false)
                .icon(del_icon)
                .tooltip_with_action(del_tip, &GridRemoveRows, grid_keys)
                .disabled(!del_enabled)
                .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| {
                    this.delete_current_row(tab_id, cx)
                })),
        )
        .child(
            Button::new("reload")
                .ghost()
                .tab_stop(false)
                .icon(Icon::empty().path("icons/refresh-cw.svg"))
                .tooltip_with_action("Refresh data", &RefreshData, None)
                .disabled(tab.base_sql.is_none() || tab.running)
                .on_click(
                    ws.listener(move |this, _: &ClickEvent, _, cx| this.reload_data(tab_id, cx)),
                ),
        );
    // Groups: run + changes | row actions | pager (Table tabs) | what to do
    // with the result. The icons carry no color of their own, so a
    // disabled one dims.
    let action = |id: &'static str,
                  icon: &'static str,
                  tip: &'static str,
                  key: &dyn Action,
                  enabled: bool| {
        Button::new(id)
            .ghost()
            .tab_stop(false)
            .icon(Icon::empty().path(icon))
            .tooltip_with_action(tip, key, None)
            .disabled(!enabled)
    };
    if matches!(tab.kind, TabKind::Table { .. }) {
        toolbar = toolbar.child(divider()).child(render_pager(tab, c, ws, cx));
    }
    // Lit while its plan is up; a click then closes the plan.
    let explained = |analyze: bool| tab.plan.is_some() && tab.plan_analyze == analyze;
    toolbar = toolbar
        .child(divider())
        // EXPLAIN the current statement (plan shown in place of the grid).
        .child(
            action(
                "explain",
                "icons/list-tree.svg",
                "Explain — query plan (click again to close)",
                &ExplainQuery,
                has_sql && !tab.running,
            )
            .selected(explained(false))
            .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.explain_active(false, cx))),
        )
        .child(
            action(
                "explain-analyze",
                "icons/gauge.svg",
                "Explain Analyze — runs the query, plan with real timings",
                &ExplainAnalyze,
                has_sql && !tab.running,
            )
            .selected(explained(true))
            .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.explain_active(true, cx))),
        )
        // Export / copy the current result.
        .child(export_button(has_result, export_fmt, ws))
        .child(
            action(
                "copy-tsv",
                "icons/copy.svg",
                "Copy result to clipboard (TSV)",
                &CopyResult,
                has_result,
            )
            .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.copy_active_tsv(cx))),
        );
    if is_editor {
        toolbar = toolbar.child(
            action(
                "format-sql",
                "icons/braces.svg",
                "Format SQL",
                &FormatSql,
                has_sql,
            )
            .on_click(
                ws.listener(|this, _: &ClickEvent, window, cx| this.format_active(window, cx)),
            ),
        );
    }
    if let (Some(total), true) = (tab.capped_total, tab.shows_grid()) {
        let shown = tab.edits.rows.loaded_len();
        toolbar = toolbar.child(divider()).child(
            div()
                .id("capped-badge")
                .px_2()
                .py(px(2.))
                .rounded_md()
                .bg(c.active)
                .text_xs()
                .text_color(c.fg_dim)
                .cursor_pointer()
                .child(format!(
                    "First {} of {} rows",
                    util::grouped(shown),
                    util::grouped(total)
                ))
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(
                        "Only these rows were loaded; Export and Copy take just \
                         them. Click to change the limit.",
                    )
                    .build(window, cx)
                })
                .on_click(ws.listener(|this, _: &ClickEvent, _, cx| {
                    this.show_settings_page(SettingsPage::QueriesData, cx)
                })),
        );
    }
    if tab.edits.has_changes() {
        let n = tab.edits.pending().len();
        toolbar = toolbar.child(divider()).child(
            div()
                .id("pending-badge")
                .px_2()
                .py(px(2.))
                .rounded_md()
                .bg(rgba(PENDING_BLUE & 0xffffff00 | 0x26))
                .text_xs()
                .text_color(rgba(PENDING_BLUE))
                .cursor_pointer()
                .child(format!(
                    "{n} change{} staged",
                    if n == 1 { "" } else { "s" }
                ))
                .on_click(
                    ws.listener(move |this, _: &ClickEvent, _, cx| this.request_apply(tab_id, cx)),
                ),
        );
    }
    if tab.in_transaction {
        toolbar = toolbar.child(divider()).child(
            div()
                .id("tx-badge")
                .px_2()
                .py(px(2.))
                .rounded_md()
                .bg(rgba(TX_AMBER & 0xffffff00 | 0x26))
                .text_xs()
                .text_color(rgba(TX_AMBER))
                .child("Transaction open")
                .tooltip(|window, cx| {
                    gpui_component::tooltip::Tooltip::new(
                        "This tab holds its own connection until COMMIT or ROLLBACK. \
                         Closing the tab rolls the transaction back.",
                    )
                    .build(window, cx)
                }),
        );
    }
    if let Some(badge) = disk_badge(tab, ws) {
        toolbar = toolbar.child(divider()).child(badge);
    }
    if tab.edits.new_row().is_some() {
        toolbar = toolbar.child(
            Button::new("save-row")
                .tab_stop(false)
                .icon(IconName::Check)
                .tooltip("Save row")
                .primary()
                .on_click(
                    ws.listener(move |this, _: &ClickEvent, _, cx| this.save_new_row(tab_id, cx)),
                ),
        );
    }

    // `min_w(0)` + `overflow_hidden` all the way down to the Table element:
    // a flex item's automatic minimum size is its MIN-CONTENT width, which for
    // a wide grid is the sum of all column widths. Without the clamp every
    // ancestor (incl. gpui-component's `resizable_panel`, which is `flex_grow`
    // + `size_full` with no min-width of its own) grows to that width, the
    // table believes it fits, its internal horizontal scroll never engages, and
    // the off-window columns are simply clipped by the root `overflow_hidden`.
    let mut results = fill(v_flex()).overflow_hidden();
    if let Some(browse) = tab.browse() {
        results = results.child(render_filter_bar(tab, browse, window, c, ws, cx));
    }
    results = results.children(render_run_error(tab, c, ws, cx));
    // The results area shows the grid, or — after EXPLAIN — the plan text in
    // that same place (query data vs. plan, same spot). On a Query / Scratch
    // tab the statements that returned no rows list their messages there
    // (above the grid, if a later one did return rows). A running query
    // puts its loader over it.
    let grid = tab.plan.is_none() && tab.shows_grid();
    let shown = if let Some(plan) = &tab.plan {
        plan_view(tab_id, plan, tab.plan_analyze, c, ws, cx).into_any_element()
    } else if !grid {
        fill(v_flex())
            .children(render_messages(tab, true, c, ws))
            .into_any_element()
    } else {
        let grid = fill(div())
            .debug_selector(|| "result-grid".into())
            .overflow_hidden()
            .key_context(grid_context)
            // Type-to-edit: keys no binding claimed.
            .on_key_down(ws.listener(move |this, ev: &KeyDownEvent, window, cx| {
                this.grid_key_down(tab_id, ev, window, cx)
            }))
            // Wheel press = autoscroll (see `autoscroll.rs`). Stopping
            // propagation keeps the workspace root's "any click exits"
            // handler from undoing the press that just started it.
            .on_mouse_down(
                MouseButton::Middle,
                ws.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.toggle_autoscroll(tab_id, ev.position, cx);
                    cx.stop_propagation();
                }),
            )
            .child(DataTable::new(&tab.table).stripe(true).bordered(true));
        fill(v_flex())
            .overflow_hidden()
            .children(render_messages(tab, false, c, ws))
            .child(grid)
            .into_any_element()
    };
    let loader = tab.loader();
    let label = util::wait_label(&tab.busy.label(), tab.busy_since.elapsed());
    results = results.child(
        fill(v_flex())
            .relative()
            .overflow_hidden()
            .child(shown)
            .children(loader.map(|l| loading_overlay(tab_id, l, label, c, ws))),
    );

    // Table tabs hide the redundant generated `SELECT *` editor and let the
    // rows fill the pane; Query / Scratch keep the editor above the results
    // — once there are any: until then the editor has the whole tab.
    let body = match tab.pane() {
        Some(pane) => {
            editor_split(tab, pane, tab.has_output().then_some(results), c, ws).into_any_element()
        }
        None => results.into_any_element(),
    };
    let body = if tab.editing_multi {
        value_split(tab, body, cell_multi, c, ws, cx).into_any_element()
    } else {
        body
    };

    v_flex()
        .debug_selector(|| "tab-body".into())
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .bg(c.center)
        .child(toolbar)
        .child(body)
}

/// A File tab's Save: lit while it has unsaved changes, spinning while
/// they're written.
fn save_button(tab: &Tab, ws: &Ws) -> Option<Button> {
    let doc = tab.doc()?;
    let tab_id = tab.id;
    Some(
        Button::new("save-file")
            .ghost()
            .tab_stop(false)
            .icon(Icon::empty().path("icons/save.svg"))
            .loading(doc.saving)
            .loading_icon(loader_icon())
            .tooltip_with_action("Save file", &ApplyEdits, None)
            .disabled(!tab.file_needs_save() || doc.saving)
            .on_click(ws.listener(move |this, _: &ClickEvent, window, cx| {
                this.save_file(tab_id, window, cx)
            })),
    )
}

/// A File tab whose file changed on disk under unsaved edits (with
/// Reload), or was deleted there.
fn disk_badge(tab: &Tab, ws: &Ws) -> Option<AnyElement> {
    let doc = tab.doc()?;
    let tab_id = tab.id;
    let pill = |id: &'static str, text: &'static str, tip: &'static str| {
        div()
            .id(id)
            .px_2()
            .py(px(2.))
            .rounded_md()
            .bg(rgba(TX_AMBER & 0xffffff00 | 0x26))
            .text_xs()
            .text_color(rgba(TX_AMBER))
            .child(text)
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tip).build(window, cx))
    };
    if doc.disk_changed {
        return Some(
            h_flex()
                .gap_1()
                .items_center()
                .child(pill(
                    "disk-changed",
                    "Changed on disk",
                    "The file changed on disk while you edited it. Save writes your \
                     version over it; Reload takes the disk's (your edits are lost).",
                ))
                .child(
                    Button::new("disk-reload")
                        .ghost()
                        .xsmall()
                        .tab_stop(false)
                        .label("Reload")
                        .on_click(ws.listener(move |this, _: &ClickEvent, window, cx| {
                            this.reload_file(tab_id, window, cx)
                        })),
                )
                .into_any_element(),
        );
    }
    doc.missing.then(|| {
        pill(
            "disk-missing",
            "Deleted on disk",
            "The file was deleted or moved on disk. Save writes it again.",
        )
        .into_any_element()
    })
}

/// A Query / Scratch tab under its toolbar: the SQL editor over the
/// results, sharing the height by `Tab.editor_split` (half each to begin
/// with), and a handle between them to drag (double-click: back to half).
///
/// Built from flex weights, NOT gpui-component's `v_resizable` + `h_full`
/// inputs: those size by percentage heights, which taffy can leave
/// unresolved at fractional device sizes (a 1.25 scale makes 170px 212.5
/// device px) — the editor then collapsed to one line, or the results to
/// 100px, with the rest of the pane empty. Nothing here is a percentage:
/// the panes take `split : 1 - split` of the space left by the handle, and
/// the editor grows into its pane. `layout_tests` sweeps window sizes to
/// keep it that way.
///
/// No `results` (nothing run yet, or nothing left to show): the editor
/// fills it all, no handle; the split comes back as it was with them.
fn editor_split(
    tab: &Tab,
    pane: &tab::EditorPane,
    results: Option<gpui::Div>,
    c: Colors,
    ws: &Ws,
) -> impl IntoElement {
    let tab_id = tab.id;
    let editor = Editor::new(&pane.editor)
        .flex_grow(1.)
        .flex_basis(px(0.))
        .min_h(px(0.));
    let Some(results) = results else {
        return fill(v_flex())
            .debug_selector(|| "editor-split".into())
            .overflow_hidden()
            .child(
                fill(v_flex())
                    .debug_selector(|| "editor-pane".into())
                    .overflow_hidden()
                    .child(editor),
            );
    };
    let split = pane.split;
    let handle = split_handle("editor-split-handle", c)
        .on_drag(EditorSplitDrag(tab_id), |drag, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| drag.clone())
        })
        .on_click(ws.listener(move |this, e: &ClickEvent, _, cx| {
            if e.click_count() == 2 {
                this.with_tab(tab_id, cx, |t| {
                    if let Some(pane) = t.pane_mut() {
                        pane.split = tab::EDITOR_SPLIT;
                    }
                });
                cx.notify();
            }
        }));
    fill(v_flex())
        .debug_selector(|| "editor-split".into())
        .overflow_hidden()
        // Fires for the whole window while the handle is dragged; `bounds`
        // is this split's own box.
        .on_drag_move(
            ws.listener(move |this, e: &DragMoveEvent<EditorSplitDrag>, _, cx| {
                if e.drag(cx).0 == tab_id {
                    let y = e.event.position.y - e.bounds.top();
                    this.set_editor_split(tab_id, y, e.bounds.size.height, cx);
                }
            }),
        )
        .child(
            weighted(v_flex(), split)
                .debug_selector(|| "editor-pane".into())
                .overflow_hidden()
                .child(editor),
        )
        .child(handle)
        .child(
            weighted(v_flex(), 1. - split)
                .debug_selector(|| "results-pane".into())
                .overflow_hidden()
                .child(results),
        )
}

/// The messages of a run's statements that returned no rows (`Tab.messages`):
/// one line each — what it was, what it did, how long it took — under a
/// header with a close button. `alone`: no grid under them, so they take
/// the whole results pane; above a grid they keep to a few lines and scroll.
fn render_messages(tab: &Tab, alone: bool, c: Colors, ws: &Ws) -> Option<impl IntoElement> {
    if tab.messages.is_empty() {
        return None;
    }
    let tab_id = tab.id;
    let mut lines = v_flex().py_1();
    for m in &tab.messages {
        lines = lines.child(
            h_flex()
                .px_3()
                .py(px(3.))
                .gap_2()
                .items_center()
                .text_sm()
                .child(
                    Icon::empty()
                        .path("icons/check.svg")
                        .small()
                        .text_color(rgba(0x22c55eff)),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(m.tag.clone()),
                )
                .child(div().text_color(c.fg).child(m.outcome()))
                .child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .child(util::took(m.elapsed)),
                ),
        );
    }
    let n = tab.messages.len();
    let header = h_flex()
        .flex_none()
        .px_2()
        .py_1()
        .items_center()
        .justify_between()
        .bg(c.header)
        .border_b_1()
        .border_color(c.border)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.fg_dim)
                .child(if n == 1 {
                    "MESSAGES".to_string()
                } else {
                    format!("MESSAGES · {n} statements")
                }),
        )
        .child(
            Button::new("close-messages")
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(Icon::empty().path("icons/close.svg"))
                .tooltip("Dismiss")
                .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| {
                    this.dismiss_messages(tab_id, cx)
                })),
        );
    let list = div()
        .id("run-messages")
        .overflow_y_scroll()
        .map(|d| {
            if alone {
                d.flex_1().min_h(px(0.))
            } else {
                d.max_h(px(112.))
            }
        })
        .child(lines);
    Some(
        v_flex()
            .debug_selector(|| "run-messages".into())
            .overflow_hidden()
            .map(|d| {
                if alone {
                    fill(d)
                } else {
                    d.flex_none().border_b_1().border_color(c.border)
                }
            })
            .child(header)
            .child(list),
    )
}

/// Export: saves the result in the format picked in Settings.
fn export_button(
    has_result: bool,
    format: skimrow_config::ExportFormat,
    ws: &Ws,
) -> impl IntoElement {
    Button::new("export")
        .ghost()
        .tab_stop(false)
        .icon(Icon::empty().path("icons/download.svg"))
        .tooltip_with_action(
            format!(
                "Export result as {} (format: Settings)",
                export::export_label(format)
            ),
            &ExportResult,
            None,
        )
        .disabled(!has_result)
        .on_click(ws.listener(|this, _: &ClickEvent, _, cx| this.export_default(cx)))
}

/// The loader over a running tab's results: an animated spinner, on a
/// blank pane or over the previous rows, dimmed. Either way it
/// `occlude()`s what's under it — no click, hover or wheel reaches the grid
/// until the run is over (its keys are ignored meanwhile too) — and a
/// click on it asks whether to cancel the query.
fn loading_overlay(
    tab_id: u64,
    loader: Loader,
    label: Option<String>,
    c: Colors,
    ws: &Ws,
) -> impl IntoElement {
    let backdrop = match loader {
        Loader::Blank => c.center,
        Loader::OverData => c.center.opacity(0.6),
    };
    div()
        .id("loading-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .bg(backdrop)
        .flex()
        .flex_col()
        .gap_2()
        .items_center()
        .justify_center()
        .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| this.ask_cancel(tab_id, cx)))
        .child(spinner().color(c.fg_dim).large())
        // What it's waiting for, once that takes a while.
        .children(label.map(|text| {
            div()
                .debug_selector(|| "loader-label".into())
                .text_sm()
                .text_color(c.fg_dim)
                .child(text)
        }))
}

/// The last run's error, across the top of the results: the message
/// (DETAIL / HINT under it), its SQLSTATE, and — while the text it ran
/// from is unedited — a link that puts the cursor where it happened (the
/// spot is underlined in the editor, or its Table tab box tinted).
fn render_run_error(tab: &Tab, c: Colors, ws: &Ws, cx: &App) -> Option<impl IntoElement> {
    let err = tab.run_error.as_ref()?;
    let tab_id = tab.id;
    let spot = err.at.map(|at| match at {
        tab::ErrorAt::Editor { line, col } => {
            format!("Line {}, column {}", line + 1, col + 1)
        }
        tab::ErrorAt::Clause { clause, col } => {
            format!("{}, column {}", clause.keyword(), col + 1)
        }
    });
    let link = cx.theme().blue;
    let extra = |label: &'static str, text: &Option<String>| {
        text.as_ref().map(|t| {
            div()
                .text_xs()
                .text_color(c.fg_dim)
                .child(format!("{label}: {t}"))
        })
    };
    Some(
        h_flex()
            .debug_selector(|| "run-error".into())
            .flex_none()
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .max_h(px(140.))
            .overflow_hidden()
            .bg(c.danger.opacity(0.08))
            .border_b_1()
            .border_color(c.danger.opacity(0.4))
            .child(
                div().flex_none().pt(px(2.)).child(
                    Icon::empty()
                        .path("icons/circle-x.svg")
                        .small()
                        .text_color(c.danger),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.danger)
                                    .child(err.message.clone()),
                            )
                            .children(spot.map(|spot| {
                                div()
                                    .id("run-error-goto")
                                    .text_xs()
                                    .text_color(link)
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child(spot)
                                    .on_click(ws.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.go_to_error(tab_id, window, cx)
                                        },
                                    ))
                            })),
                    )
                    .children(extra("DETAIL", &err.detail))
                    .children(extra("HINT", &err.hint)),
            )
            .children(err.code.clone().map(|code| {
                div()
                    .flex_none()
                    .pt(px(2.))
                    .text_xs()
                    .text_color(c.fg_dim)
                    .child(code)
            }))
            .child(
                Button::new("run-error-close")
                    .ghost()
                    .xsmall()
                    .tab_stop(false)
                    .icon(Icon::empty().path("icons/close.svg"))
                    .tooltip("Dismiss")
                    .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| {
                        this.dismiss_run_error(tab_id, cx)
                    })),
            ),
    )
}

/// A Table tab's WHERE / ORDER BY / LIMIT strip, built like Zed's "Search
/// threads…" box: one full-width bar with no field chrome — a muted icon and
/// the SQL keyword, a borderless input that reads as the rest of the clause,
/// and a clear button once there's something to clear (not on LIMIT, where
/// empty means every row). The focused box lights up in place of a focus
/// border, and turns red when the last run failed on its text (the error
/// itself is in the banner under the bar). Enter (or Run / refresh) applies them all.
fn render_filter_bar(
    tab: &Tab,
    browse: &tab::TableBrowse,
    window: &Window,
    c: Colors,
    ws: &Ws,
    cx: &App,
) -> impl IntoElement {
    let tab_id = tab.id;
    let field = |id: &'static str,
                 icon: &'static str,
                 keyword: &'static str,
                 clause: Clause,
                 input: &Entity<EditorState>,
                 clearable: bool,
                 cx: &App| {
        let state = input.read(cx);
        let failed = browse.clause_error == Some(clause);
        let tint = if failed {
            c.danger
        } else if state.focus_handle(cx).is_focused(window) {
            c.fg
        } else {
            c.fg_dim
        };
        let clear = (clearable && !state.value().is_empty()).then(|| {
            let input = input.clone();
            Button::new(id)
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(Icon::empty().path("icons/close.svg").text_color(c.fg_dim))
                .tooltip("Clear")
                .on_click(ws.listener(move |this, _: &ClickEvent, window, cx| {
                    input.update(cx, |i, cx| {
                        i.replace_all("", window, cx);
                        i.focus(window, cx);
                    });
                    this.apply_where(tab_id, cx);
                }))
        });
        h_flex()
            .h(px(24.))
            .min_w(px(0.))
            .px_1p5()
            .gap_1p5()
            .items_center()
            .rounded_md()
            // The run failed on this box's text: the whole box says so.
            // (The border is always there, so the text doesn't shift.)
            .border_1()
            .border_color(gpui::transparent_black())
            .when(failed, |d| {
                d.bg(c.danger.opacity(0.12))
                    .border_color(c.danger.opacity(0.5))
            })
            .child(tree_icon(icon, tint))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tint)
                    .child(keyword),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    // Tab moves between fields here, it doesn't indent.
                    .capture_action(ws.listener(|this, _: &IndentInline, window, cx| {
                        cx.stop_propagation();
                        this.step_focus(true, window, cx);
                    }))
                    .capture_action(ws.listener(|this, _: &OutdentInline, window, cx| {
                        cx.stop_propagation();
                        this.step_focus(false, window, cx);
                    }))
                    // As tall as its text and padding, wider than the box: the row
                    // centers it, which centers the text.
                    .child(Editor::new(input).appearance(false).small().h(px(25.))),
            )
            .children(clear)
    };
    let filter = field(
        "clear-where",
        "icons/list-filter.svg",
        "WHERE",
        Clause::Where,
        &browse.where_input,
        true,
        cx,
    );
    let order = field(
        "clear-order",
        "icons/arrow-up-down.svg",
        "ORDER BY",
        Clause::OrderBy,
        &browse.order_input,
        true,
        cx,
    );
    let limit = field(
        "clear-limit",
        "icons/hash.svg",
        "LIMIT",
        Clause::Limit,
        &browse.limit_input,
        false,
        cx,
    );
    let divider = || div().flex_none().w(px(1.)).h(px(16.)).bg(c.border);
    h_flex()
        .h(px(32.))
        .flex_none()
        .pl_3()
        .pr_2()
        .gap_3()
        .items_center()
        .bg(c.center)
        .border_b_1()
        .border_color(c.border)
        // The inputs hold SQL: set them (and their keywords) in the code font.
        .font_family(cx.theme().mono_font_family.clone())
        .child(filter.flex_1())
        .child(divider())
        .child(order.flex_none().w(relative(0.32)))
        .child(divider())
        .child(limit.flex_none().w(px(124.)))
}

/// A Table tab's pager: `« ‹ 501–1000 of 12000 › »`. A page is LIMIT rows,
/// so without a LIMIT there's nothing to page; it also holds still while a
/// query runs (over staged edits a page turn asks first: it re-reads the
/// rows, which drops them). There's more to see while a page comes back full
/// — or, once the total is known, until it's reached. The total comes from
/// the `count(*)` that "last page" runs (not one per load: it can be slow on
/// a big table).
fn render_pager(tab: &Tab, c: Colors, ws: &Ws, cx: &App) -> impl IntoElement {
    let tab_id = tab.id;
    let loaded = tab.edits.rows.loaded_len();
    let (back, more) = tabs::page_moves(tab, cx);
    let mut label = if loaded == 0 {
        "No rows".to_string()
    } else {
        let (from, to) = (tab.first_row + 1, tab.first_row + loaded);
        format!("{}–{}", util::grouped(from), util::grouped(to))
    };
    if let Some(total) = tab.browse().and_then(|b| b.total_rows) {
        label.push_str(&format!(" of {}", util::grouped(total)));
    }
    let step = |id: &'static str,
                icon: &'static str,
                tip: &'static str,
                key: &dyn Action,
                to: PageMove,
                on: bool| {
        Button::new(id)
            .ghost()
            .tab_stop(false)
            .icon(Icon::empty().path(icon))
            .tooltip_with_action(tip, key, None)
            .disabled(!on)
            .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| this.go_page(tab_id, to, cx)))
    };
    h_flex()
        .gap_1()
        .items_center()
        .child(step(
            "page-first",
            "icons/chevrons-left.svg",
            "First page",
            &PageFirst,
            PageMove::First,
            back,
        ))
        .child(step(
            "page-prev",
            "icons/chevron-left.svg",
            "Previous page",
            &PagePrev,
            PageMove::Prev,
            back,
        ))
        .child(
            div()
                .min_w(px(72.))
                .px_1()
                .flex()
                .justify_center()
                .text_xs()
                .text_color(c.fg_dim)
                .child(label),
        )
        .child(step(
            "page-next",
            "icons/chevron-right.svg",
            "Next page",
            &PageNext,
            PageMove::Next,
            more,
        ))
        .child(step(
            "page-last",
            "icons/chevrons-right.svg",
            "Last page",
            &PageLast,
            PageMove::Last,
            more,
        ))
}

/// The tab's content over the value pane, sharing the height by
/// `Tab.value_split` with a handle to drag (double-click: back to the
/// default). Flex weights, no percentages — see `editor_split`.
fn value_split(
    tab: &Tab,
    body: AnyElement,
    cell_multi: &Entity<TextareaState>,
    c: Colors,
    ws: &Ws,
    cx: &App,
) -> impl IntoElement {
    let tab_id = tab.id;
    let split = tab.value_split;
    let handle = split_handle("value-split-handle", c)
        .on_drag(ValueSplitDrag(tab_id), |drag, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| drag.clone())
        })
        .on_click(ws.listener(move |this, e: &ClickEvent, _, cx| {
            if e.click_count() == 2 {
                if let Some(mut tab) = this.tab_mut(tab_id, cx) {
                    tab.value_split = tab::VALUE_SPLIT;
                }
                cx.notify();
            }
        }));
    fill(v_flex())
        .debug_selector(|| "value-split".into())
        .overflow_hidden()
        .on_drag_move(
            ws.listener(move |this, e: &DragMoveEvent<ValueSplitDrag>, _, cx| {
                if e.drag(cx).0 == tab_id {
                    let y = e.event.position.y - e.bounds.top();
                    this.set_value_split(tab_id, y, e.bounds.size.height, cx);
                }
            }),
        )
        .child(
            weighted(v_flex(), split)
                .debug_selector(|| "value-above".into())
                .overflow_hidden()
                .child(body),
        )
        .child(handle)
        .child(
            weighted(v_flex(), 1. - split)
                .debug_selector(|| "value-pane".into())
                .overflow_hidden()
                .child(value_pane(tab, cell_multi, c, ws, cx)),
        )
}

/// The value pane: a cell's value in full, for one that doesn't fit the
/// grid's one-line editor. Enter inserts a line break, so saving is
/// Ctrl/Cmd+Enter or Save; Esc leaves it like any other cell edit.
fn value_pane(
    tab: &Tab,
    cell_multi: &Entity<TextareaState>,
    c: Colors,
    ws: &Ws,
    cx: &App,
) -> impl IntoElement {
    let (row, col) = tab.editing.unwrap_or_default();
    let name = tab
        .headers
        .get(col)
        .cloned()
        .unwrap_or_else(|| format!("column {}", col + 1));
    let value = cell_multi.read(cx).value();
    let size = value_size(&value);
    let mono = cx.theme().mono_font_family.clone();
    let save_keys = if cfg!(target_os = "macos") {
        "Cmd+Enter"
    } else {
        "Ctrl+Enter"
    };
    let header = h_flex()
        .flex_none()
        .h(px(32.))
        .px_3()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(c.border)
        .text_xs()
        .text_color(c.fg_dim)
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .font_family(mono.clone())
                .text_color(c.fg)
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .child(format!("row {} · {size}", tab.first_row + row + 1)),
        )
        .child(div().flex_none().child(format!("{save_keys} to save")))
        .child(
            Button::new("value-cancel")
                .tab_stop(false)
                .label("Cancel")
                .ghost()
                .xsmall()
                .on_click(ws.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_cell_edit(cx);
                    this.pending_grid_focus = true;
                })),
        )
        .child(
            Button::new("value-save")
                .tab_stop(false)
                .label("Save")
                .primary()
                .xsmall()
                .on_click(ws.listener(|this, _: &ClickEvent, _, cx| {
                    this.commit_cell_edit(cx);
                    this.pending_grid_focus = true;
                })),
        );
    let input = Textarea::new(cell_multi)
        .appearance(false)
        .font_family(mono)
        .flex_grow(1.)
        .flex_basis(px(0.))
        .min_h(px(0.));
    fill(v_flex()).bg(c.center).child(header).child(input)
}

/// The EXPLAIN plan view: a header with a close button and a scrollable
/// monospace body (one row per plan line, horizontally scrollable so long
/// lines aren't clipped).
fn plan_view(
    tab_id: u64,
    plan: &str,
    analyze: bool,
    c: Colors,
    ws: &Ws,
    cx: &App,
) -> impl IntoElement {
    let mono = cx.theme().mono_font_family.clone();
    let mut lines = v_flex().p_2().gap(px(1.));
    for line in plan.lines() {
        lines = lines.child(
            div()
                .whitespace_nowrap()
                .text_color(c.fg)
                .child(line.to_string()),
        );
    }
    fill(v_flex())
        .bg(c.center)
        .child(
            h_flex()
                .px_2()
                .py_1()
                .items_center()
                .justify_between()
                .bg(c.header)
                .border_b_1()
                .border_color(c.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg_dim)
                        .child(if analyze {
                            "QUERY PLAN — EXPLAIN ANALYZE"
                        } else {
                            "QUERY PLAN"
                        }),
                )
                .child(
                    Button::new("close-plan")
                        .ghost()
                        .tab_stop(false)
                        .icon(Icon::empty().path("icons/close.svg").text_color(c.fg))
                        .tooltip("Close plan")
                        .on_click(ws.listener(move |this, _: &ClickEvent, _, cx| {
                            this.close_plan(tab_id, cx)
                        })),
                ),
        )
        .child(
            div()
                .id("plan-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_x_scroll()
                .overflow_y_scroll()
                .text_sm()
                .font_family(mono)
                .child(lines),
        )
}
