//! The sidebar: its header and the Schema / Files switch, the schema tree's
//! rows and menus, the Files view, the connecting loader and the "not
//! connected" body.

use super::*;
use gpui::{canvas, Action, AnyElement, MouseButton, MouseDownEvent, WeakEntity};
use gpui_component::list::ListItem;
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tree::{tree, TreeEntry};
use gpui_component::{ActiveTheme, Selectable as _};
use view::*;

impl Workspace {
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let files_view = self.sidebar == SidebarView::Files;
        let connected = self.conn(cx).is_some();
        let title = self
            .conn_cfg(cx)
            .filter(|_| connected)
            .map(|cfg| cfg.name.clone())
            .unwrap_or_else(|| "DATABASE".into());
        let mut actions = h_flex()
            .gap_1()
            .items_center()
            .child(
                tool_button("connections", IconName::Globe)
                    .tooltip_with_action("Connections", &ToggleConnections, None)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_connections(cx)),
                    ),
            )
            .child(
                tool_button("settings", Icon::empty().path("icons/settings.svg"))
                    .tooltip_with_action("Settings", &ToggleSettings, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_settings(cx))),
            )
            .child(
                tool_button("shortcuts", Icon::empty().path("icons/keyboard.svg"))
                    .tooltip_with_action("Keyboard shortcuts", &ToggleShortcuts, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_shortcuts(cx))),
            );
        if connected && !files_view {
            actions = actions.child(
                tool_button("refresh", Icon::empty().path("icons/refresh-cw.svg"))
                    .loading(self.tree.read(cx).schemas_loading)
                    .loading_icon(loader_icon())
                    .tooltip_with_action("Refresh schemas", &RefreshSchemas, None)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.connect_or_refresh(cx)),
                    ),
            );
        }
        let header = h_flex()
            .px_3()
            .py_1()
            .bg(c.header)
            .border_b_1()
            .border_color(c.border)
            .justify_between()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.fg_dim)
                    .truncate()
                    .child(title),
            )
            .child(actions);

        // The two views: the database's schema tree, the connection's folder.
        let view_tab = |id: &'static str,
                        icon: &'static str,
                        label: &'static str,
                        tip: &'static str,
                        action: &dyn Action,
                        view: SidebarView| {
            tool_button(id, Icon::empty().path(icon))
                .small()
                .label(label)
                .selected(self.sidebar == view)
                .tooltip_with_action(tip, action, None)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.show_sidebar(view, cx)),
                )
        };
        let views = h_flex()
            .px_1()
            .py_1()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(c.border)
            .child(view_tab(
                "sidebar-schema",
                "icons/database.svg",
                "Schema",
                "Schema tree",
                &FocusTree,
                SidebarView::Schema,
            ))
            .child(view_tab(
                "sidebar-files",
                "icons/folder.svg",
                "Files",
                "Files — this connection's folder",
                &FocusFiles,
                SidebarView::Files,
            ));
        if files_view {
            return v_flex()
                .size_full()
                .bg(c.sidebar)
                .border_r_1()
                .border_color(c.border)
                .child(header)
                .child(views)
                .children(self.render_files(c, cx));
        }

        // Zed-style filter box: narrows the tree to matching relations.
        let filter = connected.then(|| {
            h_flex()
                .px_2()
                .py_1()
                .gap_1p5()
                .items_center()
                .border_b_1()
                .border_color(c.border)
                .child(tree_icon("icons/search.svg", c.fg_dim))
                .child(
                    // `down` steps from the filter box into the tree (the single-
                    // line input declines the key, so it reaches this context).
                    div().flex_1().key_context("TreeFilter").child(
                        Input::new(&self.tree.read(cx).filter_input)
                            .appearance(false)
                            .small(),
                    ),
                )
        });

        let tree_state = self.tree.read(cx).state.clone();
        let tree_focus = self.tree.read(cx).focus.clone();
        let connecting = self
            .connecting(cx)
            .map(|c| (c.label(), c.since, c.connected()));
        let body: AnyElement = if let Some(connecting) = connecting {
            self.connecting_body(connecting, c, cx).into_any_element()
        } else if connected {
            let weak = cx.weak_entity();
            div()
                .flex_grow(1.)
                .min_h(px(0.))
                // Our own focus target + key context around the widget: its focus
                // handle is private, so the keyboard reaches the tree through
                // this one (the handlers are on the workspace root).
                .track_focus(&tree_focus)
                .key_context(if self.settings.vim_navigation {
                    "SchemaTree vim"
                } else {
                    "SchemaTree"
                })
                .child(tree(&tree_state, move |ix, entry, selected, window, cx| {
                    schema_tree_row(ix, entry, selected, &weak, window, cx)
                }))
                .into_any_element()
        } else {
            let mut body = v_flex()
                .p_3()
                .gap_2()
                .child(div().text_sm().text_color(c.fg_dim).child("Not connected"));
            // Why the last connect didn't happen, and another go at it; after
            // a Disconnect, the way back.
            if let Some(error) = &self.connection.read(cx).error {
                body = body.child(
                    div()
                        .id("connect-error")
                        .text_xs()
                        .text_color(c.danger)
                        .child(error.clone()),
                );
            }
            if self.connection.read(cx).error.is_some() || self.conn_cfg(cx).is_some() {
                let again = if self.connection.read(cx).error.is_some() {
                    "Retry"
                } else {
                    "Reconnect"
                };
                body = body.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("connect-retry")
                                .small()
                                .tab_stop(false)
                                .label(again)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.connect_or_refresh(cx)
                                })),
                        )
                        .child(
                            Button::new("connect-list")
                                .small()
                                .ghost()
                                .tab_stop(false)
                                .label("Connections")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toggle_connections(cx)
                                })),
                        ),
                );
            }
            body.into_any_element()
        };

        v_flex()
            .size_full()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(header)
            .child(views)
            .children(filter)
            .child(body)
    }

    /// The sidebar's Files view: the folder's name and buttons over its tree;
    /// without a folder, why not and a way to choose one.
    pub(super) fn render_files(&self, c: Colors, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let note = |text: &'static str| div().text_sm().text_color(c.fg_dim).child(text);
        if self.conn_key.is_none() {
            return vec![v_flex()
                .p_3()
                .gap_2()
                .child(note("Not connected"))
                .child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .child("Each connection has its own folder of files."),
                )
                .into_any_element()];
        }
        let files = self.files.read(cx);
        let Some(root) = files.root.clone() else {
            return vec![v_flex()
                .p_3()
                .gap_2()
                .child(note("No folder for this connection"))
                .child(
                    h_flex().child(
                        Button::new("files-open-folder")
                            .small()
                            .tab_stop(false)
                            .icon(Icon::empty().path("icons/folder-open.svg"))
                            .label("Open folder…")
                            .loading(self.picking_folder)
                            .loading_icon(loader_icon())
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.choose_folder(cx)),
                            ),
                    ),
                )
                .into_any_element()];
        };
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        let full = root.display().to_string();
        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            tool_button(id, Icon::empty().path(icon))
                .xsmall()
                .tooltip(tip)
        };
        let bar = h_flex()
            .pl_3()
            .pr_1()
            .py(px(2.))
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .id("files-root")
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.fg_dim)
                    .truncate()
                    .child(name)
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                    }),
            )
            .child(
                button(
                    "files-choose",
                    "icons/folder-open.svg",
                    "Open another folder",
                )
                .loading(self.picking_folder)
                .loading_icon(loader_icon())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose_folder(cx))),
            )
            .child(
                button(
                    "files-collapse",
                    "icons/chevrons-down-up.svg",
                    "Collapse all",
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.files.update(cx, |f, cx| f.collapse(cx))
                })),
            )
            .child(
                button("files-refresh", "icons/refresh-cw.svg", "Refresh files")
                    .loading(files.loading())
                    .loading_icon(loader_icon())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh_files(cx))),
            );
        let weak = cx.weak_entity();
        let body = div()
            .flex_grow(1.)
            .min_h(px(0.))
            // As the schema tree: our focus + key context around the widget.
            .track_focus(&files.focus)
            .key_context(if self.settings.vim_navigation {
                "FileTree vim"
            } else {
                "FileTree"
            })
            .child(tree(
                &files.state,
                move |ix, entry, selected, window, cx| {
                    file_tree_row(ix, entry, selected, &weak, window, cx)
                },
            ));
        vec![bar.into_any_element(), body.into_any_element()]
    }

    /// The sidebar while a connect is on: a spinner, what it's doing (`label`,
    /// shown once that takes a while: `LABEL_AFTER`), and Cancel until it's
    /// `connected`.
    pub(super) fn connecting_body(
        &self,
        (label, since, connected): (String, std::time::Instant, bool),
        c: Colors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        v_flex()
            .id("connecting")
            .p_3()
            .pt(px(24.))
            .gap_2()
            .items_center()
            .child(spinner().color(c.fg_dim))
            .children(util::wait_label(&label, since.elapsed()).map(|text| {
                div()
                    .text_sm()
                    .text_color(c.fg_dim)
                    .text_center()
                    .child(text)
            }))
            .when(!connected, |this| {
                this.child(
                    Button::new("connect-cancel")
                        .small()
                        .ghost()
                        .tab_stop(false)
                        .label("Cancel")
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_connect(cx)),
                        ),
                )
            })
    }
}

fn chevron_icon(expanded: bool) -> &'static str {
    if expanded {
        "icons/chevron-down.svg"
    } else {
        "icons/chevron-right.svg"
    }
}

/// One virtualized row of the schema tree, Zed project-panel style: an indent
/// guide per ancestor depth, chevron for folders, kind icon, dim meta text.
/// Relation rows open in a tab from a name mouse-down (its own target that
/// stops propagation, so it doesn't also fire the widget's select+toggle);
/// right-click opens a per-kind context menu.
fn schema_tree_row(
    ix: usize,
    entry: &TreeEntry,
    selected: bool,
    weak: &WeakEntity<Workspace>,
    _window: &mut Window,
    cx: &mut App,
) -> ListItem {
    let c = palette(cx);
    let item = entry.item();
    let (meta, tree_state, sel_bounds, refreshing) = match weak.upgrade() {
        Some(ws) => {
            let tree = ws.read(cx).tree.read(cx);
            let meta = tree.meta.get(&item.id).cloned();
            // A loaded schema being loaded again (its Refresh): there is no
            // "loading…" row then, so the spinner takes the chevron's place.
            let refreshing = tree.loads.contains(&item.id)
                && matches!(&meta, Some(NodeMeta::Schema { name })
                    if tree.schemas.iter().any(|s| &s.name == name && s.relations.is_some()));
            (
                meta,
                Some(tree.state.clone()),
                Some(tree.sel_bounds.clone()),
                refreshing,
            )
        }
        None => (None, None, None, false),
    };

    // Continuous vertical guides: one 12px column per ancestor depth (rows are
    // uniform-height so the 1px rules line up across rows).
    let mut guides = h_flex().h_full().flex_shrink_0();
    for _ in 0..entry.depth() {
        guides = guides.child(
            div()
                .w(px(12.))
                .h_full()
                .flex_shrink_0()
                .child(div().w(px(1.)).h_full().ml(px(5.)).bg(c.border)),
        );
    }

    let mut row = h_flex()
        .h_full()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap_1p5()
        .overflow_hidden();
    row = row.child(if refreshing {
        spinner().color(c.fg_dim).small().into_any_element()
    } else if entry.is_folder() {
        tree_icon(chevron_icon(entry.is_expanded()), c.fg_dim).into_any_element()
    } else {
        div().w(px(14.)).flex_shrink_0().into_any_element()
    });

    row = match &meta {
        Some(NodeMeta::Db) => row
            .child(tree_icon("icons/database.svg", c.accent))
            .child(div().truncate().child(item.label.clone())),
        Some(NodeMeta::Schema { .. }) => row
            .child(tree_icon("icons/table.svg", c.fg_dim))
            .child(div().truncate().child(item.label.clone())),
        Some(NodeMeta::Rel { schema, name, kind }) => {
            let open = {
                let weak = weak.clone();
                let ts = tree_state.clone();
                let (s, t) = (schema.clone(), name.clone());
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    // Keep the widget's row handler (select+toggle) from also
                    // firing; select manually, then open the tab.
                    cx.stop_propagation();
                    if let Some(ts) = &ts {
                        ts.update(cx, |ts, cx| ts.set_selected_index(Some(ix), cx));
                    }
                    let double = ev.click_count >= 2;
                    weak.update(cx, |this, cx| {
                        this.click_tree_relation(s.clone(), t.clone(), double, window, cx)
                    })
                    .ok();
                }
            };
            row.child(
                h_flex()
                    .id(("rel-open", ix))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .child(tree_icon(rel_icon(*kind), c.fg_dim))
                    .child(div().truncate().child(name.clone()))
                    .on_mouse_down(MouseButton::Left, open),
            )
        }
        Some(NodeMeta::Group) => row.child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.fg_dim)
                .child(item.label.clone()),
        ),
        // Name must not be squeezed out by a long meta ("timestamp without
        // time zone NOT NULL"): name keeps its content width, meta shrinks
        // with an ellipsis.
        Some(NodeMeta::Leaf { name, meta }) => row
            .child(div().text_color(c.fg).flex_shrink_0().child(name.clone()))
            .when(!meta.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .min_w(px(0.))
                        .truncate()
                        .child(meta.clone()),
                )
            }),
        Some(NodeMeta::Loading) => row
            .child(spinner().color(c.fg_dim).small())
            .child(item.label.clone()),
        // Click retries (Enter too, via `open_selected_tree_node`); hover
        // says what went wrong.
        Some(NodeMeta::Failed { retry, message }) => {
            let (weak, retry, message) = (weak.clone(), retry.clone(), message.clone());
            row.child(
                h_flex()
                    .id(("tree-retry", ix))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .text_color(c.danger)
                    .child(tree_icon("icons/refresh-cw.svg", c.danger))
                    .child(div().truncate().child(item.label.clone()))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(message.clone()).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        let retry = retry.clone();
                        weak.update(cx, |this, cx| this.retry_tree_load(retry, cx))
                            .ok();
                    }),
            )
        }
        // Placeholder ("(empty)") or unknown: the label, dimmed by the
        // widget's disabled styling.
        _ => row.child(item.label.clone()),
    };

    let content = h_flex()
        .h(px(24.))
        .items_center()
        .child(guides)
        .child(row)
        // Remember where the selected row is painted: the keyboard-opened
        // context menu anchors to it.
        .children(sel_bounds.filter(|_| selected).map(|cell| {
            canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .size_full()
        }));

    // Per-kind right-click menu (the same items Shift+F10 shows).
    let content: AnyElement = match meta.filter(has_node_menu) {
        Some(meta) => {
            let weak = weak.clone();
            div()
                .w_full()
                .child(content)
                .context_menu(move |menu, _, _| node_menu(menu, &meta, &weak))
                .into_any_element()
        }
        None => content.into_any_element(),
    };

    ListItem::new(ix)
        .h(px(24.))
        .py_0()
        .px_1()
        .text_sm()
        .rounded_md()
        .child(content)
}

/// Whether a tree node has a context menu at all.
pub(super) fn has_node_menu(meta: &NodeMeta) -> bool {
    matches!(
        meta,
        NodeMeta::Rel { .. } | NodeMeta::Schema { .. } | NodeMeta::Leaf { .. }
    )
}

/// The context-menu items for a tree node — shared by the right-click menu and
/// the keyboard-opened one.
pub(super) fn node_menu(
    menu: PopupMenu,
    meta: &NodeMeta,
    weak: &WeakEntity<Workspace>,
) -> PopupMenu {
    let copy_name = |text: String| {
        PopupMenuItem::new("Copy name").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
    };
    match meta {
        NodeMeta::Rel { schema, name, .. } => {
            let (s, t, weak) = (schema.clone(), name.clone(), weak.clone());
            menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
                weak.update(cx, |this, cx| {
                    this.open_table_tab(s.clone(), t.clone(), window, cx)
                })
                .ok();
            }))
            .item(copy_name(format!("{schema}.{name}")))
        }
        NodeMeta::Schema { name } => {
            let (n, weak) = (name.clone(), weak.clone());
            menu.item(PopupMenuItem::new("Refresh").on_click(move |_, _, cx| {
                weak.update(cx, |this, cx| this.load_relations(n.clone(), cx))
                    .ok();
            }))
            .item(copy_name(name.clone()))
        }
        NodeMeta::Leaf { name, .. } => menu.item(copy_name(name.clone())),
        _ => menu,
    }
}

/// One row of the file tree, as the schema tree's: indent guides, a chevron
/// for directories, an icon (`.sql` files get the code one), the name. A
/// file's name area opens it on mouse-down (stopping the widget's own
/// select+toggle; a double click goes into its editor); right click = menu.
fn file_tree_row(
    ix: usize,
    entry: &TreeEntry,
    selected: bool,
    weak: &WeakEntity<Workspace>,
    _window: &mut Window,
    cx: &mut App,
) -> ListItem {
    let c = palette(cx);
    // The open file's icon (the theme's accent is too pale on the selection).
    let blue = cx.theme().blue;
    let item = entry.item();
    let (meta, tree_state, sel_bounds, root, open) = match weak.upgrade() {
        Some(ws) => {
            let ws = ws.read(cx);
            let files = ws.files.read(cx);
            let meta = files.meta.get(&item.id).cloned();
            // The active tab's file, as Zed marks it.
            let open = match (&meta, ws.active_tab(cx).and_then(|t| t.file_path())) {
                (Some(files::FileMeta::File(p)), Some(active)) => p.as_path() == active,
                _ => false,
            };
            (
                meta,
                Some(files.state.clone()),
                Some(files.sel_bounds.clone()),
                files.root.clone(),
                open,
            )
        }
        None => (None, None, None, None, false),
    };

    let mut guides = h_flex().h_full().flex_shrink_0();
    for _ in 0..entry.depth() {
        guides = guides.child(
            div()
                .w(px(12.))
                .h_full()
                .flex_shrink_0()
                .child(div().w(px(1.)).h_full().ml(px(5.)).bg(c.border)),
        );
    }
    let mut row = h_flex()
        .h_full()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap_1p5()
        .overflow_hidden();
    row = row.child(if entry.is_folder() {
        tree_icon(chevron_icon(entry.is_expanded()), c.fg_dim).into_any_element()
    } else {
        div().w(px(14.)).flex_shrink_0().into_any_element()
    });
    row = match &meta {
        Some(files::FileMeta::Dir(_)) => row
            .child(tree_icon(
                if entry.is_expanded() {
                    "icons/folder-open.svg"
                } else {
                    "icons/folder.svg"
                },
                c.fg_dim,
            ))
            .child(div().truncate().child(item.label.clone())),
        Some(files::FileMeta::File(path)) => {
            let icon = if tab::is_sql_path(path) {
                "icons/file-code.svg"
            } else {
                "icons/file.svg"
            };
            let pick = {
                let weak = weak.clone();
                let ts = tree_state.clone();
                let path = path.clone();
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    if let Some(ts) = &ts {
                        ts.update(cx, |ts, cx| ts.set_selected_index(Some(ix), cx));
                    }
                    let double = ev.click_count >= 2;
                    weak.update(cx, |this, cx| {
                        this.click_tree_file(path.clone(), double, window, cx)
                    })
                    .ok();
                }
            };
            row.child(
                h_flex()
                    .id(("file-open", ix))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .child(tree_icon(icon, if open { blue } else { c.fg_dim }))
                    .child(
                        div()
                            .truncate()
                            .when(open, |d| d.text_color(c.fg))
                            .child(item.label.clone()),
                    )
                    .on_mouse_down(MouseButton::Left, pick),
            )
        }
        Some(files::FileMeta::Loading) => row
            .child(spinner().color(c.fg_dim).small())
            .child(item.label.clone()),
        Some(files::FileMeta::Failed { dir, message }) => {
            let (weak, dir, message) = (weak.clone(), dir.clone(), message.clone());
            row.child(
                h_flex()
                    .id(("file-retry", ix))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .text_color(c.danger)
                    .child(tree_icon("icons/refresh-cw.svg", c.danger))
                    .child(div().truncate().child(item.label.clone()))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(message.clone()).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        let dir = dir.clone();
                        weak.update(cx, |this, cx| {
                            this.files.update(cx, |f, cx| f.retry_dir(dir, cx))
                        })
                        .ok();
                    }),
            )
        }
        _ => row.child(item.label.clone()),
    };

    let content = h_flex()
        .h(px(24.))
        .items_center()
        .child(guides)
        .child(row)
        .children(sel_bounds.filter(|_| selected).map(|cell| {
            canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .size_full()
        }));
    let content: AnyElement = match meta.filter(has_file_menu) {
        Some(meta) => {
            let weak = weak.clone();
            div()
                .w_full()
                .child(content)
                .context_menu(move |menu, _, _| file_menu(menu, &meta, root.as_deref(), &weak))
                .into_any_element()
        }
        None => content.into_any_element(),
    };
    ListItem::new(ix)
        .h(px(24.))
        .py_0()
        .px_1()
        .text_sm()
        .rounded_md()
        .child(content)
}

/// Whether a file-tree row has a context menu.
pub(super) fn has_file_menu(meta: &files::FileMeta) -> bool {
    matches!(meta, files::FileMeta::Dir(_) | files::FileMeta::File(_))
}

/// A file-tree row's menu (right click and Shift+F10): open / run a file,
/// refresh a directory, copy either's path.
pub(super) fn file_menu(
    menu: PopupMenu,
    meta: &files::FileMeta,
    root: Option<&std::path::Path>,
    weak: &WeakEntity<Workspace>,
) -> PopupMenu {
    let copy = |label: &'static str, text: String| {
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
    };
    let paths = |menu: PopupMenu, path: &std::path::Path| {
        let menu = menu.item(copy("Copy path", path.display().to_string()));
        match root.and_then(|r| files::relative_to(path, r)) {
            Some(rel) => menu.item(copy("Copy relative path", rel.display().to_string())),
            None => menu,
        }
    };
    match meta {
        files::FileMeta::File(path) => {
            let (p, w) = (path.clone(), weak.clone());
            let mut menu = menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
                w.update(cx, |this, cx| {
                    this.open_file_tab(p.clone(), window, cx);
                })
                .ok();
            }));
            if tab::is_sql_path(path) {
                let (p, w) = (path.clone(), weak.clone());
                menu = menu.item(
                    PopupMenuItem::new("Run file").on_click(move |_, window, cx| {
                        w.update(cx, |this, cx| this.run_file_path(p.clone(), window, cx))
                            .ok();
                    }),
                );
            }
            paths(menu.separator(), path)
        }
        files::FileMeta::Dir(dir) => {
            let (d, w) = (dir.clone(), weak.clone());
            let menu = menu.item(PopupMenuItem::new("Refresh").on_click(move |_, _, cx| {
                w.update(cx, |this, cx| {
                    this.files.update(cx, |f, cx| f.load_dir(d.clone(), cx))
                })
                .ok();
            }));
            paths(menu.separator(), dir)
        }
        _ => menu,
    }
}
