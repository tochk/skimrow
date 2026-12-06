//! All view code for `Workspace`: the `render_*` panel/modal builders, the
//! `impl Render`, and small free view helpers. Split out of `mod.rs`. This is a
//! child module, so it reaches `Workspace`'s private fields and logic methods
//! directly — no visibility bumps needed.

use super::*;
use gpui::{
    anchored, canvas, deferred, Action, AnyElement, DispatchPhase, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, WeakEntity,
};
use gpui_component::checkbox::Checkbox;
use gpui_component::list::ListItem;
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::tree::{tree, TreeEntry};
use gpui_component::{ActiveTheme, Selectable as _};

/// Amber of the "transaction open" markers (tab chip dot, toolbar badge).
pub(super) const TX_AMBER: u32 = 0xf59e0bff;
/// Blue of the "N changes staged" toolbar badge (the edited cells' hue).
pub(super) const PENDING_BLUE: u32 = 0x3b82f6ff;
/// Height of the status bar along the window's bottom edge: Zed's, 22px buttons
/// with 4px above and below.
const STATUS_BAR_H: gpui::Pixels = px(30.);

/// The app's loading spinner (gpui-component's default icon isn't bundled).
pub(super) fn spinner() -> Spinner {
    Spinner::new().icon(Icon::empty().path("icons/loader-circle.svg"))
}

/// A spinner's icon for `Button::loading_icon`.
pub(super) fn loader_icon() -> Icon {
    Icon::empty().path("icons/loader-circle.svg")
}

impl Workspace {
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                Button::new("connections")
                    .ghost()
                    .tab_stop(false)
                    .icon(IconName::Globe)
                    .tooltip_with_action("Connections", &ToggleConnections, None)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_connections(cx)),
                    ),
            )
            .child(
                Button::new("settings")
                    .ghost()
                    .tab_stop(false)
                    .icon(Icon::empty().path("icons/settings.svg"))
                    .tooltip_with_action("Settings", &ToggleSettings, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_settings(cx))),
            )
            .child(
                Button::new("shortcuts")
                    .ghost()
                    .tab_stop(false)
                    .icon(Icon::empty().path("icons/keyboard.svg"))
                    .tooltip_with_action("Keyboard shortcuts", &ToggleShortcuts, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_shortcuts(cx))),
            );
        if connected && !files_view {
            actions = actions.child(
                Button::new("refresh")
                    .ghost()
                    .tab_stop(false)
                    .icon(Icon::empty().path("icons/refresh-cw.svg"))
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
            Button::new(id)
                .ghost()
                .small()
                .tab_stop(false)
                .icon(Icon::empty().path(icon))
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
    fn render_files(&self, c: Colors, cx: &mut Context<Self>) -> Vec<AnyElement> {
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
            Button::new(id)
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(Icon::empty().path(icon))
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
    fn connecting_body(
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

    fn render_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let strip = self.render_tab_strip(c, cx);
        // The active tab draws itself (`tab_view.rs`).
        let body = match self.active.and_then(|idx| self.tabs.get(idx)) {
            Some(tab) => tab.clone().into_any_element(),
            None => welcome_pane(c).into_any_element(),
        };
        v_flex()
            .size_full()
            .min_w(px(0.))
            .overflow_hidden()
            .bg(c.center)
            .child(strip)
            .child(body)
    }

    /// The tab bar, after Zed's: chips on the bar's own shade, the active one
    /// in the content's color with no rule under it (it runs on into the
    /// toolbar below), 1px rules between chips (`tab_edges`), the × on hover —
    /// in its place a dot while the tab holds an open transaction (amber) or
    /// staged changes (blue) — and the new-query / scratch buttons pinned at
    /// the right end. The chips scroll sideways once they overflow (the wheel
    /// scrolls them — gpui turns vertical wheel into horizontal on an x-only
    /// scroller) and `render` keeps the active one in view. A middle click
    /// closes a chip; a double click on the empty bar opens a new query.
    fn render_tab_strip(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let mut chips = h_flex()
            .id("tab-strip")
            .size_full()
            .overflow_x_scroll()
            .track_scroll(&self.tab_strip);
        let weak = cx.weak_entity();
        let n_tabs = self.tabs.len();
        let active = self.active.filter(|&a| a < n_tabs);
        for (idx, tab) in self.all_tabs(cx).enumerate() {
            let is_active = active == Some(idx);
            let id = tab.id;
            let group = SharedString::from(format!("tabgroup-{id}"));
            let kind_icon = match tab.kind {
                TabKind::Table { .. } => "icons/table.svg",
                TabKind::File { sql: true, .. } => "icons/file-code.svg",
                _ => "icons/file.svg",
            };
            // A File tab's whole path on hover (the chip shows its name).
            let path = tab.file_path().map(|p| p.display().to_string());
            let tint = if is_active { c.fg } else { c.fg_dim };
            // Separate clickable regions (title = activate, x = close) so a close
            // click doesn't also re-activate a just-removed tab.
            let label = h_flex()
                .id(SharedString::from(format!("tab-{id}")))
                .h_full()
                .pl(px(12.))
                .pr(px(6.))
                .gap_1p5()
                .items_center()
                .cursor_pointer()
                .text_sm()
                .text_color(tint)
                // Waiting on the database (any tab, shown or not): a spinner
                // in place of its kind icon.
                .child(if tab.running {
                    spinner().color(tint).small().into_any_element()
                } else {
                    tree_icon(kind_icon, tint).into_any_element()
                })
                .child(div().max_w(px(180.)).truncate().child(tab.title.clone()))
                .when_some(path, |d, path| {
                    d.tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                    })
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.activate_tab(idx, window, cx)
                }));
            // Zed's "modified" dot, in the ×'s place until the chip is hovered.
            let dot = if tab.in_transaction {
                Some(TX_AMBER)
            } else if tab.edits.has_changes() || tab.file_dirty() {
                Some(PENDING_BLUE)
            } else {
                None
            };
            let close = div()
                .id(SharedString::from(format!("tabx-{id}")))
                .relative()
                .flex_none()
                .size(px(18.))
                .mr(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .when_some(dot, |d, color| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .group_hover(group.clone(), |s| s.invisible())
                            .child(div().size(px(6.)).rounded_full().bg(rgba(color))),
                    )
                })
                .child(
                    div()
                        .flex()
                        .invisible()
                        .group_hover(group.clone(), |s| s.visible())
                        .child(
                            Icon::empty()
                                .path("icons/close.svg")
                                .text_color(c.fg_dim)
                                .xsmall(),
                        ),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.close_tab(id, cx)));
            let weak = weak.clone();
            let has_others = n_tabs > 1;
            let has_right = idx + 1 < n_tabs;
            // `ContextMenuExt::context_menu` hardcodes the element id
            // ("context-menu"), so sibling chips would all share ONE element
            // state (menu open flag + full-window occluding overlay) — every
            // chip then paints the popup and the last overlay swallows the
            // clicks. Wrapping each chip in a UNIQUELY id'd div puts a distinct
            // id on the stack above the menu, giving each its own state.
            let chip = tab_edges(
                h_flex()
                    .group(group)
                    .h_full()
                    .items_center()
                    .flex_shrink_0()
                    .bg(if is_active { c.center } else { c.header })
                    .border_color(c.border),
                idx,
                active,
                n_tabs,
            )
            .child(label)
            .child(close)
            // Middle click closes, as in Zed (not while autoscroll — a wheel
            // press elsewhere — is running: its release lands here too).
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if this.autoscroll.is_none() {
                        this.close_tab(id, cx)
                    }
                }),
            )
            // Right-click anywhere on the chip: close variants.
            .context_menu(move |menu, _, _| {
                let w = weak.clone();
                let mut menu = menu.item(PopupMenuItem::new("Close").on_click(move |_, _, cx| {
                    w.update(cx, |this, cx| this.close_tab(id, cx)).ok();
                }));
                if has_others {
                    let w = weak.clone();
                    menu = menu.item(PopupMenuItem::new("Close Others").on_click(
                        move |_, _, cx| {
                            w.update(cx, |this, cx| this.close_other_tabs(id, cx)).ok();
                        },
                    ));
                }
                if has_right {
                    let w = weak.clone();
                    menu = menu.item(PopupMenuItem::new("Close to the Right").on_click(
                        move |_, _, cx| {
                            w.update(cx, |this, cx| this.close_tabs_right(id, cx)).ok();
                        },
                    ));
                }
                let w = weak.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Close All").on_click(move |_, _, cx| {
                        w.update(cx, |this, cx| this.close_all_tabs(cx)).ok();
                    }))
            });
            chips = chips.child(
                div()
                    .id(SharedString::from(format!("tabchip-{id}")))
                    .h_full()
                    .flex()
                    .flex_shrink_0()
                    .child(chip),
            );
        }
        // The empty rest of the bar (after the chips, so their scroll-handle
        // indices stay theirs): a double click opens a new query.
        chips = chips.child(
            div()
                .id("tab-strip-end")
                .flex_1()
                .min_w(px(24.))
                .h_full()
                .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() == 2 {
                        this.open_query_tab(window, cx)
                    }
                })),
        );
        let buttons = h_flex()
            .flex_none()
            .h_full()
            .px_1()
            .gap_0p5()
            .items_center()
            .border_l_1()
            .border_b_1()
            .border_color(c.border)
            .child(
                Button::new("tab-add")
                    .ghost()
                    .small()
                    .tab_stop(false)
                    .icon(IconName::Plus)
                    .tooltip_with_action("New query", &NewQueryTab, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_query_tab(window, cx)
                    })),
            )
            .child(
                Button::new("tab-scratch")
                    .ghost()
                    .small()
                    .tab_stop(false)
                    .icon(IconName::File)
                    .tooltip_with_action("Scratch", &ToggleScratch, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.focus_scratch_tab(window, cx)
                    })),
            );
        h_flex()
            .h(px(34.))
            .flex_shrink_0()
            .bg(c.header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .overflow_hidden()
                    // The rule under the bar: the inactive chips draw their
                    // own over it, the active one covers it.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .border_b_1()
                            .border_color(c.border),
                    )
                    .child(chips),
            )
            .child(buttons)
    }

    /// "Cancel the running query?" — asked by a click on a tab's loader.
    fn render_confirm_cancel(&self, ask: &Confirm, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let tab_id = ask.tab;
        let title = self
            .tab(tab_id, cx)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let applying = self
            .tab(tab_id, cx)
            .is_some_and(|t| matches!(t.busy, Busy::Applying(_)));
        let (question, detail, confirm) = if applying {
            (
                "Stop applying the changes?".to_string(),
                "Nothing will be saved; the changes stay staged.".to_string(),
                "Stop applying",
            )
        } else {
            (
                "Cancel the running query?".to_string(),
                format!("“{title}” is still waiting for the database."),
                "Cancel query",
            )
        };
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(question),
                )
                .child(div().text_xs().text_color(c.fg_dim).child(detail))
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().child(
                                Checkbox::new("cancel-dont-ask")
                                    .label("Don't ask again")
                                    .checked(ask.dont_ask)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.set_dont_ask(*on, cx)
                                    })),
                            ),
                        )
                        .child(Button::new("keep-running").label("Keep running").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("confirm-cancel")
                                .label(confirm)
                                .danger()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.confirm_cancel(cx)
                                })),
                        ),
                );
        self.modal_layer(v_flex().mt(px(120.)).w(px(460.)).child(body), cx)
    }

    /// "Discard 3 staged changes?" — before an action drops them
    /// (`discard.rs`).
    fn render_confirm_discard(
        &self,
        ask: &discard::DiscardAsk,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let tabs: Vec<&Tab> = ask.tabs.iter().filter_map(|&id| self.tab(id, cx)).collect();
        let question = match tabs.as_slice() {
            [tab] => format!("Discard {}?", discard::unapplied_label(tab)),
            _ => format!("Discard the staged changes in {} tabs?", tabs.len()),
        };
        let detail = ask.then.detail(match tabs.as_slice() {
            [tab] => Some(*tab),
            _ => None,
        });
        let confirm = ask.then.button();
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(question),
                )
                .child(div().text_xs().text_color(c.fg_dim).child(detail))
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().child(
                                Checkbox::new("discard-dont-ask")
                                    .label("Don't ask again")
                                    .checked(ask.dont_ask)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.set_dont_ask(*on, cx)
                                    })),
                            ),
                        )
                        .child(Button::new("discard-cancel").label("Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("discard-confirm")
                                .label(confirm)
                                .danger()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.confirm_discard(window, cx)
                                })),
                        ),
                );
        self.modal_layer(v_flex().mt(px(120.)).w(px(460.)).child(body), cx)
    }

    /// "Trust this SSH server?" — its host key isn't in any known_hosts file
    /// yet, as `ssh` asks on a first connect.
    fn render_trust_host_key(
        &self,
        key: &skimrow_db::HostKey,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let server = match key.port {
            22 => key.host.clone(),
            port => format!("{}:{port}", key.host),
        };
        let file = skimrow_config::known_hosts_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child("Trust this SSH server?"),
                )
                .child(div().text_xs().text_color(c.fg_dim).child(format!(
                    "{server} hasn't been connected to before. Check that its key fingerprint \
                 is the one its administrator gives: if it isn't, someone may be \
                 intercepting the connection."
                )))
                .child(
                    v_flex()
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .bg(c.hover)
                        .font_family(mono)
                        .text_xs()
                        .child(div().text_color(c.fg_dim).child(key.algorithm.clone()))
                        .child(div().text_color(c.fg).child(key.fingerprint.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .child(format!("Trusted keys are kept in {file}")),
                )
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("distrust-host").label("Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("trust-host")
                                .label("Trust and connect")
                                .primary()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.trust_host_key(cx)
                                })),
                        ),
                );
        self.modal_layer(v_flex().mt(px(120.)).w(px(480.)).child(body), cx)
    }

    /// "Apply N changes?" — a tab's staged changes as the statements they run
    /// (one transaction; its BEGIN / COMMIT aren't shown), for review first.
    fn render_confirm_apply(
        &self,
        ask: &Confirm,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let tab_id = ask.tab;
        let mono = cx.theme().mono_font_family.clone();
        let stmts = self.pending_statements(tab_id, cx);
        let n = stmts.len();
        let target = self
            .tab(tab_id, cx)
            .and_then(|t| t.edit_target.as_ref())
            .map(|t| format!("{}.{}", t.schema, t.table))
            .unwrap_or_default();
        // Inside the tab's open transaction they join it (a savepoint), and
        // are kept only once the user commits it.
        let how = if self.tab(tab_id, cx).is_some_and(|t| t.in_transaction) {
            "This tab has a transaction open: they run inside it, all of them or none, \
             and are kept once you COMMIT it."
        } else {
            "They run in one transaction: all of them, or none if one fails."
        };
        let mut list = v_flex().p_3().gap_1();
        for stmt in stmts {
            list = list.child(div().text_color(c.fg).child(format!("{stmt};")));
        }
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(format!(
                            "Apply {n} change{} to {target}?",
                            if n == 1 { "" } else { "s" }
                        )),
                )
                .child(div().text_xs().text_color(c.fg_dim).child(how))
                .child(
                    div()
                        .id("apply-statements")
                        .max_h(window.viewport_size().height * 0.5)
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .rounded_md()
                        .border_1()
                        .border_color(c.border)
                        .bg(c.header)
                        .text_xs()
                        .font_family(mono)
                        .whitespace_nowrap()
                        .child(list),
                )
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().child(
                                Checkbox::new("apply-dont-ask")
                                    .label("Don't ask again")
                                    .checked(ask.dont_ask)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.set_dont_ask(*on, cx)
                                    })),
                            ),
                        )
                        .child(Button::new("apply-cancel").label("Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("apply-confirm")
                                .label("Apply")
                                .primary()
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.confirm_apply(cx)
                                })),
                        ),
                );
        let width = px(760.).min(window.viewport_size().width - px(80.));
        self.modal_layer(v_flex().mt(px(90.)).w(width).child(body), cx)
    }

    /// Zed-style status bar along the window's bottom edge: toggles for the
    /// bottom panels (lit while open) and — while Messages is hidden — the
    /// latest message, so hiding it doesn't hide what just happened.
    fn render_status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        // An open panel's toggle turns blue, so "on" reads at a glance.
        let blue = cx.theme().blue;
        let toggle = |id: &'static str,
                      icon: &'static str,
                      tip: &'static str,
                      key: &dyn Action,
                      on: bool| {
            Button::new(id)
                .ghost()
                .small()
                .tab_stop(false)
                .icon(Icon::empty().path(icon).when(on, |i| i.text_color(blue)))
                .tooltip_with_action(tip, key, None)
                .selected(on)
        };
        // Pinned to the window width like the title bar (see there): a wide
        // grid's min-content width must not push anything off-screen.
        h_flex()
            .w(window.viewport_size().width)
            .h(STATUS_BAR_H)
            .flex_shrink_0()
            .px_1p5()
            .gap_1()
            .items_center()
            .bg(c.header)
            .border_t_1()
            .border_color(c.border)
            .child(
                toggle(
                    "toggle-log",
                    "icons/history.svg",
                    "Query log",
                    &ToggleQueryLog,
                    self.settings.show_query_log,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_query_log(cx))),
            )
            .child(
                toggle(
                    "toggle-messages",
                    "icons/message-square.svg",
                    "Messages",
                    &ToggleMessages,
                    self.settings.show_messages,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_messages(cx))),
            )
            .child(
                toggle(
                    "toggle-terminal",
                    "icons/square-terminal.svg",
                    "Terminal",
                    &ToggleTerminal,
                    self.terminal_shown(cx),
                )
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle_terminal(window, cx)
                    }),
                ),
            )
            .when(!self.settings.show_messages, |bar| {
                bar.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .pl_2()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .truncate()
                        .child(oneline(&self.status)),
                )
            })
    }

    fn render_conn_manager(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let show_form = self.conn_adding || self.settings.connections.is_empty();

        let body = if show_form {
            let label_w = px(96.);
            let label = |text: &'static str| {
                div()
                    .w(label_w)
                    .flex_none()
                    .text_xs()
                    .text_color(c.fg_dim)
                    .child(text)
            };
            let field = |text: &'static str, input: &Entity<InputState>| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(label(text))
                    .child(div().w(px(380.)).child(Input::new(input)))
            };
            // Multi-line fields: label at the top, a hint under the input.
            let lines = |text: &'static str, input: &Entity<TextareaState>, hint: &'static str| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(div().pt(px(6.)).child(label(text)))
                    .child(
                        v_flex()
                            .w(px(380.))
                            .gap(px(2.))
                            .child(Textarea::new(input))
                            .child(div().text_xs().text_color(c.fg_dim).child(hint)),
                    )
            };
            let editing = self.form.editing.is_some();
            let save = Button::new("save-conn")
                .label(if editing { "Save" } else { "Save & Connect" })
                .primary()
                // A label-only button shows no spinner of its own.
                .when(self.form.applying, |b| b.icon(spinner().small()))
                .disabled(self.form.applying)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_connection(cx)));
            let test = Button::new("test-conn")
                .label("Test")
                .when(self.form.testing, |b| b.icon(spinner().small()))
                .disabled(self.form.testing)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.test_connection(cx)));
            // How the last Test went: green with the server version, or red.
            let test_line = self.form.test.clone().map(|res| {
                let (ok, text) = match res {
                    Ok(version) if version.is_empty() => (true, "Connection OK".to_string()),
                    Ok(version) => (true, format!("Connection OK — {version}")),
                    Err(e) => (false, format!("Connection failed: {e}")),
                };
                let color = if ok { cx.theme().green } else { c.danger };
                h_flex()
                    .id("conn-test-result")
                    .pl(label_w + px(8.))
                    .gap_1()
                    .items_start()
                    .text_xs()
                    .text_color(color)
                    .child(
                        Icon::empty()
                            .path(if ok {
                                "icons/check.svg"
                            } else {
                                "icons/close.svg"
                            })
                            .xsmall()
                            .text_color(color),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(text))
            });
            let cancel = Button::new("cancel-conn")
                .label("Cancel")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_conn_form(cx)));
            let hint = |text: &'static str| {
                div()
                    .pl(label_w + px(8.))
                    .text_xs()
                    .text_color(c.fg_dim)
                    .child(text)
            };
            let auth = self.form.ssh_auth;
            let auth_btn = |label: &'static str, kind: skimrow_config::SshAuthKind| {
                Button::new(SharedString::from(format!("ssh-auth-{label}")))
                    .label(label)
                    .when(auth == kind, |b| b.primary())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.form.ssh_auth = kind;
                        cx.notify();
                    }))
            };
            let ssh_on = Checkbox::new("ssh-on")
                .label("Connect through an SSH server")
                .checked(self.form.ssh)
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.form.ssh = *on;
                    cx.notify();
                }));
            let ssh_fields = v_flex()
                .gap_1()
                .child(hint(
                    "Host and port above are the database as the SSH server reaches it \
                     (e.g. localhost).",
                ))
                .child(field("SSH host", &self.form.ssh_host))
                .child(field("SSH port", &self.form.ssh_port))
                .child(field("SSH user", &self.form.ssh_user))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(label("Log in with"))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(auth_btn("Key file", skimrow_config::SshAuthKind::Key))
                                .child(auth_btn("Password", skimrow_config::SshAuthKind::Password))
                                .child(auth_btn("Agent", skimrow_config::SshAuthKind::Agent)),
                        ),
                )
                .when(auth == skimrow_config::SshAuthKind::Key, |d| {
                    d.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(label("Key file"))
                            .child(
                                h_flex()
                                    .w(px(380.))
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .child(Input::new(&self.form.ssh_key)),
                                    )
                                    .child(
                                        Button::new("ssh-key-browse")
                                            .icon(Icon::empty().path("icons/folder-open.svg"))
                                            .tooltip("Browse for the private key")
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    this.browse_ssh_key(cx)
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .child(field("Passphrase", &self.form.ssh_secret))
                    .child(hint("Leave the passphrase empty for a key without one."))
                })
                .when(auth == skimrow_config::SshAuthKind::Password, |d| {
                    d.child(field("SSH password", &self.form.ssh_secret))
                })
                .when(auth == skimrow_config::SshAuthKind::Agent, |d| {
                    d.child(hint(if cfg!(windows) {
                        "Uses the keys of the OpenSSH Authentication Agent service, or Pageant."
                    } else {
                        "Uses the keys of the running ssh-agent (SSH_AUTH_SOCK)."
                    }))
                });
            v_flex()
                // Taller than a small window with SSH on: it scrolls instead.
                .id("conn-form")
                .max_h(window.viewport_size().height - modal::TITLEBAR_H - px(52.))
                .overflow_y_scroll()
                .child(section_header(
                    if editing {
                        "EDIT CONNECTION"
                    } else {
                        "ADD CONNECTION"
                    },
                    c,
                ))
                .child(
                    v_flex()
                        .p_2()
                        .gap_1()
                        .child(field("Name", &self.form.name))
                        .child(field("Host", &self.form.host))
                        .child(field("Port", &self.form.port))
                        .child(field("User", &self.form.user))
                        .child(field("Database", &self.form.db))
                        .child(field("Password", &self.form.password))
                        .child(field("SSL mode", &self.form.ssl))
                        .child(div().pl(label_w + px(8.)).py(px(4.)).child(ssh_on))
                        .when(self.form.ssh, |d| d.child(ssh_fields))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(label("Folder"))
                                .child(
                                    h_flex()
                                        .w(px(380.))
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .child(Input::new(&self.form.folder)),
                                        )
                                        .child(
                                            Button::new("conn-folder-browse")
                                                .icon(Icon::empty().path("icons/folder-open.svg"))
                                                .tooltip("Choose the folder")
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        this.browse_conn_folder(cx)
                                                    },
                                                )),
                                        ),
                                ),
                        )
                        .child(hint("The sidebar's Files view shows this folder."))
                        .child(div().h(px(4.)))
                        .child(lines(
                            "Parameters",
                            &self.form.params,
                            "key=value per line. libpq keys (application_name, \
                             connect_timeout…) set up the connection, others are server settings.",
                        ))
                        .child(lines(
                            "On connect",
                            &self.form.init_sql,
                            "SQL run on every connection of the pool, e.g. SET statements.",
                        ))
                        .children(self.form.error.clone().map(|e| {
                            div()
                                .pl(label_w + px(8.))
                                .text_xs()
                                .text_color(c.danger)
                                .child(e)
                        }))
                        .children(test_line)
                        .child(
                            h_flex()
                                .pt_1()
                                .gap_2()
                                .child(test)
                                .child(div().flex_1())
                                .child(cancel)
                                .child(save),
                        ),
                )
                .into_any_element()
        } else {
            let mut list = v_flex().p_1().gap(px(2.));
            for (i, e) in self.settings.connections.iter().enumerate() {
                let active = self.conn(cx).is_some()
                    && self.conn_cfg(cx).is_some_and(|cur| cur.name == e.name);
                let mut subtitle = format!("{}@{}:{}/{}", e.user, e.host, e.port, e.dbname);
                if let Some(ssh) = &e.ssh {
                    subtitle.push_str(&format!(" via {}", ssh.host));
                }
                // The edit button is a SIBLING of the row's click area, not
                // inside it: nested click handlers would both fire.
                list = list.child(
                    h_flex()
                        .pr_1()
                        .gap_1()
                        .items_center()
                        .rounded_md()
                        .when(active, |d| d.bg(c.active))
                        .hover(|s| s.bg(c.hover))
                        .child(
                            div()
                                .id(SharedString::from(format!("conn-{i}")))
                                .flex_1()
                                .min_w(px(0.))
                                .px_2()
                                .py(px(6.))
                                .gap_2()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(7.))
                                        .rounded_full()
                                        .when(active, |d| d.bg(rgba(0x22c55eff)))
                                        .when(!active, |d| d.border_1().border_color(c.fg_dim)),
                                )
                                .child(tree_icon("icons/database.svg", c.fg_dim))
                                .child(
                                    v_flex()
                                        .min_w(px(0.))
                                        .gap(px(1.))
                                        .child(
                                            div().text_sm().text_color(c.fg).child(e.name.clone()),
                                        )
                                        .child(
                                            div().text_xs().text_color(c.fg_dim).child(subtitle),
                                        ),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.connect_saved(i, cx)
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("edit-conn-{i}")))
                                .ghost()
                                .small()
                                .icon(Icon::empty().path("icons/pencil.svg"))
                                .tooltip("Edit connection")
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.show_edit_form(i, window, cx)
                                })),
                        ),
                );
            }
            v_flex()
                .child(section_header("CONNECTIONS", c))
                .child(
                    div()
                        .id("conn-list")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(list),
                )
                .child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .justify_end()
                        .border_t_1()
                        .border_color(c.border)
                        .child(Button::new("close-conn").label("Close").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_connections(cx)),
                        ))
                        .child(Button::new("add-new").label("Add").primary().on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.show_add_form(window, cx)
                            }),
                        )),
                )
                .into_any_element()
        };

        self.modal_layer(v_flex().mt(px(26.)).w(px(520.)).child(body), cx)
    }

    /// "Quit skimrow?" / "Close the window?" / "Restart to update?" — doing
    /// it now would end an open transaction or a running query.
    fn render_confirm_interrupt(
        &self,
        then: &files::AfterUnsaved,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let (question, doing, confirm) = match then {
            files::AfterUnsaved::Restart => {
                let version = self
                    .update_state(cx)
                    .release()
                    .map(|r| r.version.to_string())
                    .unwrap_or_default();
                (
                    format!("Restart to update to skimrow {version}?"),
                    "Restarting",
                    "Restart",
                )
            }
            files::AfterUnsaved::CloseWindow => {
                ("Close the window?".to_string(), "Closing it", "Close")
            }
            _ => ("Quit skimrow?".to_string(), "Quitting", "Quit"),
        };
        let mut detail = format!("{doing} rolls back open transactions and stops running queries.");
        if matches!(then, files::AfterUnsaved::Restart) {
            detail.push_str(" Otherwise the update installs when you quit.");
        }
        let lost = self.closing_interrupts(cx);
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(question),
                )
                .child(
                    v_flex().gap_1().children(
                        lost.into_iter()
                            .map(|line| div().text_xs().text_color(c.fg).child(line)),
                    ),
                )
                .child(div().text_xs().text_color(c.fg_dim).child(detail))
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("interrupt-cancel").label("Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("interrupt-confirm")
                                .label(confirm)
                                .danger()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.confirm_interrupt(window, cx)
                                })),
                        ),
                );
        self.modal_layer(v_flex().mt(px(120.)).w(px(460.)).child(body), cx)
    }

    /// "Save changes to …?" before a step drops File tabs with unsaved
    /// changes (closing them, switching connections, closing the window).
    fn render_confirm_unsaved(
        &self,
        ask: &files::Unsaved,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let names: Vec<String> = ask
            .tabs
            .iter()
            .filter_map(|&id| self.tab(id, cx))
            .map(|t| {
                t.file_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| t.title.clone())
            })
            .collect();
        let title = match ask.tabs.len() {
            1 => format!(
                "Save changes to {}?",
                self.tab(ask.tabs[0], cx)
                    .map(|t| t.title.clone())
                    .unwrap_or_default()
            ),
            n => format!("Save changes to {n} files?"),
        };
        let body =
            v_flex()
                .p_4()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child(title),
                )
                .child(
                    v_flex().gap_1().children(
                        names
                            .into_iter()
                            .map(|n| div().text_xs().text_color(c.fg_dim).truncate().child(n)),
                    ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .child("Your changes are lost if you don't save them."),
                )
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .child(Button::new("unsaved-discard").label("Don't save").on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.unsaved_discard(window, cx)
                            }),
                        ))
                        .child(div().flex_1())
                        .child(Button::new("unsaved-cancel").label("Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_modal(cx)),
                        ))
                        .child(
                            Button::new("unsaved-save")
                                .label("Save")
                                .primary()
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.unsaved_save(window, cx)
                                })),
                        ),
                );
        self.modal_layer(v_flex().mt(px(120.)).w(px(460.)).child(body), cx)
    }

    /// The keyboard-shortcut reference (F1): every section of
    /// `keynav::SHORTCUTS`, flowed into two columns.
    fn render_shortcuts(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let column = |sections: &'static [ShortcutSection], window: &Window| {
            let mut col = v_flex().flex_1().min_w(px(0.));
            for (title, keys) in sections.iter().copied() {
                let mut list = v_flex().px_3().py_1().gap(px(2.));
                for (action, key) in keys.iter().copied() {
                    let key = shown_keys(key, window);
                    // A long row wraps its description; the keys stay on one
                    // line, whole.
                    list = list.child(
                        h_flex()
                            .py(px(2.))
                            .gap_3()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_sm()
                                    .text_color(c.fg)
                                    .child(action),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("shortcut-keys: {action}"))
                                    .flex_none()
                                    .px_1p5()
                                    .rounded_md()
                                    .bg(c.header)
                                    .text_xs()
                                    .text_color(c.fg_dim)
                                    .child(key),
                            ),
                    );
                }
                col = col.child(section_header(title, c)).child(list);
            }
            col
        };
        // Split so the two columns come out about the same height.
        let rows = |s: &[ShortcutSection]| s.iter().map(|(_, k)| k.len() + 1).sum::<usize>();
        let split = (1..SHORTCUTS.len())
            .min_by_key(|&i| rows(&SHORTCUTS[..i]).abs_diff(rows(&SHORTCUTS[i..])))
            .unwrap_or(SHORTCUTS.len());
        let viewport = window.viewport_size();
        self.modal_layer(
            v_flex()
                .mt(px(14.))
                .w(px(760.))
                .max_w(viewport.width - px(32.))
                .max_h(viewport.height - px(80.))
                .child(
                    h_flex()
                        .id("shortcuts-body")
                        .debug_selector(|| "shortcuts-body".into())
                        .flex_1()
                        .min_h(px(0.))
                        .items_start()
                        .overflow_y_scroll()
                        .child(column(&SHORTCUTS[..split], window))
                        .child(column(&SHORTCUTS[split..], window)),
                )
                .child(
                    h_flex()
                        .p_2()
                        .justify_between()
                        .items_center()
                        .border_t_1()
                        .border_color(c.border)
                        .child(
                            div()
                                .px_1()
                                .text_xs()
                                .text_color(c.fg_dim)
                                .child("Ctrl is Cmd on macOS"),
                        )
                        .child(Button::new("close-shortcuts").label("Close").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_shortcuts(cx)),
                        )),
                ),
            cx,
        )
    }

    fn render_palette(
        &self,
        selected: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let mut list = v_flex()
            .id("palette-commands")
            .p_1()
            .gap(px(1.))
            .max_h(window.viewport_size().height - px(200.))
            .overflow_y_scroll()
            .track_scroll(&self.palette_scroll);
        for (ix, (label, item)) in self.palette_matches(cx).into_iter().enumerate() {
            let keys = menu::key_hint(
                item.hint.as_deref().unwrap_or(item.action.as_ref()),
                item.keys_in,
                window,
            );
            let action = item.action;
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("cmd-{label}")))
                    .px_3()
                    .py_2()
                    .gap_3()
                    .justify_between()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(c.fg)
                    .when(ix == selected, |row| row.bg(c.active))
                    .when(ix != selected, |row| row.hover(|s| s.bg(c.hover)))
                    .child(label)
                    .children(keys)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.run_palette_command(action.boxed_clone(), window, cx)
                    })),
            );
        }

        self.modal_layer(
            v_flex()
                .mt(px(46.))
                .w(px(540.))
                .child(
                    div()
                        .p_2()
                        .border_b_1()
                        .border_color(c.border)
                        // Up / Down move the highlight: the single-line input
                        // doesn't use them, so they reach this context.
                        .key_context("Palette")
                        .on_action(
                            cx.listener(|this, _: &PalettePrev, _, cx| {
                                this.palette_step(false, cx)
                            }),
                        )
                        .on_action(
                            cx.listener(|this, _: &PaletteNext, _, cx| this.palette_step(true, cx)),
                        )
                        .child(Input::new(&self.palette_input)),
                )
                .child(list),
            cx,
        )
    }

    /// Zed-style custom title bar: replaces the OS title bar (the window is
    /// opened with `appears_transparent`). Shows the app name + a connection
    /// status dot + the active connection on the left, a native drag region in
    /// the middle, and our own minimize / maximize-restore / close controls on
    /// the right. We draw the controls ourselves (rather than using
    /// `gpui_component::TitleBar`) because that component's control glyphs take
    /// their color from the ambient `window.text_style()`, which an ancestor
    /// `.text_color` does not reach — so they render invisible. Ours set an
    /// explicit color. On Windows the OS handles drag/click via the
    /// `window_control_area` hit-test hints; on Linux we wire the actions.
    fn render_titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let connected = self.conn(cx).is_some();
        let conn_name = match self.connecting(cx) {
            Some(connecting) if !connected => format!("Connecting to {}…", connecting.name),
            _ => self
                .conn_cfg(cx)
                .filter(|_| connected)
                .map(|cfg| cfg.name.clone())
                .unwrap_or_else(|| "Not connected".into()),
        };
        let dot = if connected {
            rgba(0x22c55eff)
        } else {
            rgba(0x9ca3afff)
        };

        let (max_icon, max_area) = if window.is_maximized() {
            ("icons/window-restore.svg", WindowControlArea::Max)
        } else {
            ("icons/window-maximize.svg", WindowControlArea::Max)
        };

        // Left: app name + connection status dot + active connection. On macOS
        // the native traffic lights are drawn over the client area at the
        // top-left (traffic_light_position in title_bar_options), so the
        // content starts past them; elsewhere the application menu's ☰ comes
        // first, and while a menu is open its names stand where the app name
        // was (the first of them is "skimrow").
        let mac = cfg!(target_os = "macos");
        let menu_open = self.app_menu.open_menu().is_some();
        let left = h_flex()
            .flex_shrink_0()
            .h_full()
            .items_center()
            .gap_2()
            .pl(if mac { px(80.) } else { px(6.) })
            .when(!menu_open, |left| {
                left.child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.fg)
                        .child("skimrow"),
                )
            })
            .child(div().w(px(1.)).h(px(14.)).bg(c.border))
            .child(match self.connecting(cx).filter(|c| !c.connected()) {
                // Connecting: a spinner where the dot goes, and to whom.
                Some(_) => spinner().color(c.fg_dim).xsmall().into_any_element(),
                None => div().size(px(7.)).rounded_full().bg(dot).into_any_element(),
            })
            .child(div().text_xs().text_color(c.fg_dim).child(conn_name));

        let controls = h_flex()
            .flex_shrink_0()
            .h_full()
            .items_center()
            .child(self.window_control(
                "win-min",
                "icons/window-minimize.svg",
                c.fg,
                c.header,
                WindowControlArea::Min,
                cx,
            ))
            .child(self.window_control("win-max", max_icon, c.fg, c.header, max_area, cx))
            .child(self.window_control(
                "win-close",
                "icons/window-close.svg",
                c.fg,
                rgba(0xef4444ff),
                WindowControlArea::Close,
                cx,
            ));

        // The DRAG region must wrap ONLY the left content, not the control
        // buttons. gpui's window-control hit test (events.rs → on_hit_test_window
        // _control) returns the FIRST area in paint order whose hitbox is under
        // the cursor. A parent paints before its children, so tagging the whole
        // bar `Drag` makes every button resolve to `Drag` (the bar wins) and the
        // min/max/close clicks do nothing. Keeping the controls OUTSIDE the drag
        // area — as gpui-component's own TitleBar does — lets each button claim
        // its own Min/Max/Close region. The flex_1 drag region also pushes the
        // controls to the right edge (no `justify_between` needed); `min_w(0)` +
        // `overflow_hidden` stop a long connection name from inflating the bar.
        let drag = h_flex()
            .flex_1()
            .h_full()
            .items_center()
            .min_w(px(0.))
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag)
            .child(left);

        // On Linux there's no native non-client drag; start a window move when the
        // drag region is pressed.
        #[cfg(not(target_os = "windows"))]
        let drag = drag.id("titlebar").on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, window, _| window.start_window_move()),
        );

        // The bar width is set EXPLICITLY to the window's logical width. `w_full`
        // does NOT work: the results table's min-content width inflates the layout
        // width past the window, pushing the controls off-screen right. A definite
        // width pins the right edge.
        // The update button sits OUTSIDE the drag region too (a press there
        // would move the window instead of clicking it).
        // The menu sits OUTSIDE the drag region, like the controls: a press on
        // it must open a menu, not move the window.
        let mut bar = h_flex()
            .w(window.viewport_size().width)
            .h(modal::TITLEBAR_H)
            .flex_shrink_0()
            .items_center()
            .bg(c.header)
            .border_b_1()
            .border_color(c.border)
            .when(!mac, |bar| bar.child(self.render_app_menu(cx)))
            .child(drag)
            .children(self.render_update_button(c, cx));
        // macOS keeps its native traffic lights; drawing our own controls would
        // duplicate them (and ours would overlap the top-right corner).
        if !mac {
            bar = bar.child(controls);
        }

        bar
    }

    /// The title bar's update button (Zed's "Restart to update"): there only
    /// once there is something to click — a downloaded update, or a newer
    /// release this copy can't install itself (opens its page).
    fn render_update_button(&self, c: Colors, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let inner = match self.update_state(cx) {
            UpdateState::Ready { release, .. } => Button::new("update-restart")
                .small()
                .tab_stop(false)
                .primary()
                .icon(Icon::empty().path("icons/download.svg"))
                .label("Restart to update")
                .tooltip(format!(
                    "skimrow {} is downloaded: restart to install it",
                    release.version
                ))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.request_update_restart(window, cx)
                }))
                .into_any_element(),
            UpdateState::Installing { .. } => h_flex()
                .gap_1()
                .items_center()
                .child(spinner().color(c.fg_dim).xsmall())
                .child(
                    div()
                        .text_xs()
                        .text_color(c.fg_dim)
                        .child("Installing update…"),
                )
                .into_any_element(),
            UpdateState::Manual { release, why } => Button::new("update-available")
                .small()
                .tab_stop(false)
                .ghost()
                .icon(Icon::empty().path("icons/download.svg"))
                .label(format!("{} available", release.version))
                .tooltip(format!("Open the release page ({why})"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_release_page(cx)))
                .into_any_element(),
            UpdateState::Failed {
                release: Some(release),
                message,
            } => Button::new("update-available")
                .small()
                .tab_stop(false)
                .ghost()
                .icon(Icon::empty().path("icons/download.svg"))
                .label(format!("{} available", release.version))
                .tooltip(format!("Update failed: {message}. Open the release page"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_release_page(cx)))
                .into_any_element(),
            _ => return None,
        };
        Some(div().flex_shrink_0().px_2().child(inner).into_any_element())
    }

    /// One window-control button (minimize / maximize / close). `hover_bg` is the
    /// background shown on hover (red for close). The icon color is explicit so it
    /// renders regardless of the ambient text style.
    fn window_control(
        &self,
        id: &'static str,
        icon_path: &'static str,
        color: impl Into<Hsla>,
        hover_bg: impl Into<Hsla>,
        area: WindowControlArea,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // `area` is used only on Windows (native hit-test); `cx` only elsewhere
        // (click handlers). Discard the unused one per platform without moving cx.
        #[cfg(target_os = "windows")]
        let _ = cx;
        #[cfg(not(target_os = "windows"))]
        let _ = area;
        let color: Hsla = color.into();
        let hover_bg: Hsla = hover_bg.into();
        let btn = div()
            .id(id)
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(hover_bg))
            .child(Icon::empty().path(icon_path).text_color(color));

        #[cfg(target_os = "windows")]
        let btn = btn.window_control_area(area);
        #[cfg(not(target_os = "windows"))]
        let btn = btn.on_click(
            cx.listener(move |this, _: &ClickEvent, window, cx| match id {
                "win-min" => window.minimize_window(),
                "win-max" => window.zoom_window(),
                _ => {
                    // `remove_window` bypasses the OS close path, so the hook in
                    // `Workspace::new` never runs — ask about unsaved files and
                    // save geometry and tabs here.
                    if this.request_close_window(cx) {
                        this.close_window_now(window, cx)
                    }
                }
            }),
        );

        btn
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        self.sync_modal_focus(window, cx);
        self.sync_native_menus(cx);
        if window.focused(cx).is_none() {
            self.root_focus.focus(window, cx);
        }
        // Keep the active tab's chip in view in the scrolling strip — only when
        // the active tab changes (so scrolling it by hand isn't undone), and a
        // frame later: chip positions come from the last layout, which has to
        // show the current tabs already.
        let active = self.active_id(cx);
        if active != self.strip_revealed {
            if active != self.strip_seen {
                self.strip_seen = active;
                cx.notify();
            } else if self.reveal_active_chip() {
                self.strip_revealed = active;
            } else {
                cx.notify();
            }
        }
        let center = self.render_center(cx).into_any_element();
        let top = h_resizable("skimrow-top")
            .child(
                resizable_panel()
                    .size(px(280.))
                    .size_range(px(180.)..px(560.))
                    .child(self.render_sidebar(cx)),
            )
            .child(resizable_panel().child(center));

        // Both panels need an explicit size: gpui-component's resizable seeds any
        // panel without one to PANEL_MIN_SIZE, which squeezed the bottom panel
        // (query-review / log) off-screen. Sizes are ratio-scaled to the window.
        // Hidden from the status bar, the bottom panel stays in the group as an
        // invisible panel (so its height is remembered for the next show) and
        // the top one, uncapped, fills the space.
        let bottom = self.bottom_visible(cx);
        // A terminal wants more height than the log / messages do.
        let bottom_max = if self.terminal_shown(cx) {
            px(1000.)
        } else {
            px(460.)
        };
        let main = v_resizable("skimrow-root")
            .child(
                resizable_panel()
                    .size(px(560.))
                    .size_range(px(200.)..if bottom { px(1200.) } else { gpui::Pixels::MAX })
                    .child(top),
            )
            .child(
                resizable_panel()
                    .size(px(200.))
                    .size_range(px(80.)..bottom_max)
                    .visible(bottom)
                    .when(bottom, |p| p.child(self.render_bottom(cx))),
            );

        // `min_w(0)` + `overflow_hidden` stop a wide descendant (the results table's
        // min-content width) from stretching the column past the window width.
        // Without this the title bar (`w_full`) followed the overflow and its
        // right-aligned controls landed off-screen.
        let content = v_flex()
            .size_full()
            .min_w(px(0.))
            .overflow_hidden()
            .bg(c.center)
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(main),
            )
            .child(self.render_status_bar(window, cx));

        let root = div()
            .relative()
            .size_full()
            // Window-wide default text color (the ambient `window.text_style()`
            // is otherwise transparent).
            .text_color(c.fg)
            .key_context("skimrow")
            // The query / tab chords act on the panes, which a dialog
            // covers: swallowed while one is open.
            .on_action(cx.listener(|this, _: &RunQuery, _, cx| {
                if !this.modal_open() {
                    this.run_active_tab(cx)
                }
            }))
            // Ctrl+. is the editor's code-actions chord too: handed on when
            // nothing runs.
            .on_action(cx.listener(|this, _: &CancelQuery, _, cx| {
                if this.active_tab(cx).is_some_and(|t| t.running) {
                    this.cancel(cx)
                } else {
                    cx.propagate()
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleScratch, window, cx| {
                if !this.modal_open() {
                    this.focus_scratch_tab(window, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &TogglePalette, window, cx| this.toggle_palette(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ClosePalette, window, cx| {
                // An open completion menu takes Esc first (see the fn).
                let escape = Box::new(gpui_component::input::Escape);
                if this.completion_menu_action(escape, window, cx) {
                    return;
                }
                // Esc closes the dialog; behind one, nothing else is live.
                if this.modal_open() {
                    this.close_modal(cx);
                    return;
                }
                this.stop_autoscroll(cx);
                // Esc discards the inline cell edit (or stages it, per the
                // setting). Clearing `editing` first means the blur that
                // follows (the input unmounts) finds nothing to commit.
                if this.active_tab(cx).is_some_and(|t| t.editing.is_some()) {
                    this.escape_cell_edit(cx);
                } else {
                    // Not ours: a binding with no context outranks the rest, so
                    // an open popup menu only sees the key if it's handed on.
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleTerminal, window, cx| {
                if !this.modal_open() {
                    this.toggle_terminal(window, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &ToggleConnections, _, cx| this.toggle_connections(cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSettings, _, cx| this.toggle_settings(cx)));
        let root = Self::menu_actions(root, cx);
        let mut root = Self::nav_actions(root, cx)
            // The fallback focus target is a ZERO-SIZE child, not the root itself.
            // A focusable element claims every mouse-down inside it (focus +
            // `prevent_default`), and the root contains the title bar: on Windows
            // gpui then treats the press on min/max/close as handled and never
            // arms the button, so the window couldn't be closed. With no area it
            // is never under the pointer, yet keys still bubble from it to the
            // root's handlers.
            .child(div().absolute().size_0().track_focus(&self.root_focus))
            .child(content);

        // Middle-click autoscroll: the cursor tracking and the exits live on the
        // root, not on the grid, so they keep working when the pointer wanders
        // off the table (and off the window's panels entirely). They're only
        // bound while the mode runs — otherwise the root would swallow the very
        // press that starts it.
        if let Some(anchor) = self.autoscroll_anchor() {
            root = root
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    this.autoscroll_move(ev.position, cx)
                }))
                .on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| this.autoscroll_release(cx)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| this.stop_autoscroll(cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| this.stop_autoscroll(cx)),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| this.stop_autoscroll(cx)),
                )
                .child(autoscroll_marker(anchor, c));
        }

        // A drag selecting grid rows: its release and the pointer past the
        // grid's edge are watched window-wide — not via the root's own
        // listeners, which need the pointer over the window (a release outside
        // it would leave the drag running).
        if self.row_dragging() {
            let ws = cx.weak_entity();
            root = root.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let moved = ws.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let held = e.pressed_button == Some(MouseButton::Left);
                                moved
                                    .update(cx, |this, cx| this.row_drag_move(e.position, held, cx))
                                    .ok();
                            }
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                ws.update(cx, |this, cx| this.end_row_drag(cx)).ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            );
        }

        // The tree's keyboard-opened context menu, anchored under its row.
        if let Some((menu, at)) = &self.sidebar_menu {
            root = root.child(
                deferred(
                    anchored()
                        .position(*at)
                        .snap_to_window_with_margin(px(8.))
                        .child(menu.clone()),
                )
                .with_priority(1),
            );
        }
        let dialog = match &self.modal {
            Some(Modal::Connections) => {
                Some(self.render_conn_manager(window, cx).into_any_element())
            }
            Some(Modal::Settings) => Some(self.render_settings(window, cx).into_any_element()),
            Some(Modal::Shortcuts) => Some(self.render_shortcuts(window, cx).into_any_element()),
            Some(Modal::Palette { selected }) => Some(
                self.render_palette(*selected, window, cx)
                    .into_any_element(),
            ),
            Some(Modal::ConfirmCancel(ask)) => {
                Some(self.render_confirm_cancel(ask, cx).into_any_element())
            }
            Some(Modal::ConfirmApply(ask)) => Some(
                self.render_confirm_apply(ask, window, cx)
                    .into_any_element(),
            ),
            Some(Modal::ConfirmInterrupt(then)) => {
                Some(self.render_confirm_interrupt(then, cx).into_any_element())
            }
            Some(Modal::ConfirmUnsaved(ask)) => {
                Some(self.render_confirm_unsaved(ask, cx).into_any_element())
            }
            Some(Modal::ConfirmDiscard(ask)) => {
                Some(self.render_confirm_discard(ask, cx).into_any_element())
            }
            Some(Modal::TrustHostKey(ask)) => {
                Some(self.render_trust_host_key(&ask.key, cx).into_any_element())
            }
            None => None,
        };
        root.children(dialog)
    }
}

impl Workspace {
    /// Keyboard-navigation handlers, all on the workspace root: every action is
    /// bound to a key context (see `keynav::bind_keys`), so it only ever
    /// arrives from the pane it belongs to.
    fn nav_actions(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        // Pane / tab chords: swallowed behind a dialog (they act on what it
        // covers), and shell keys inside the terminal — handed back there (an
        // unhandled action lets the keystroke through to its key handler).
        macro_rules! unless_terminal {
            ($action:ty, |$this:ident, $window:ident, $cx:ident| $body:expr) => {
                cx.listener(|$this, _: &$action, $window, $cx| {
                    if $this.modal_open() {
                        return;
                    }
                    if $this.terminal_focused($window, $cx) {
                        $cx.propagate();
                        return;
                    }
                    $body
                })
            };
        }
        macro_rules! grid {
            ($action:ty, $motion:expr) => {
                cx.listener(|this, _: &$action, _, cx| this.grid_motion($motion, cx))
            };
        }
        macro_rules! tree {
            ($action:ty, $motion:expr) => {
                cx.listener(|this, _: &$action, _, cx| this.tree_move($motion, cx))
            };
        }
        root.on_action(unless_terminal!(FocusTree, |this, window, cx| this.focus_tree(window, cx)))
            .on_action(unless_terminal!(FocusEditor, |this, window, cx| this
                .focus_editor(window, cx)))
            .on_action(unless_terminal!(FocusGrid, |this, window, cx| this.focus_grid(window, cx)))
            .on_action(unless_terminal!(CloseTab, |this, window, cx| this
                .close_active_tab(window, cx)))
            .on_action(unless_terminal!(ApplyEdits, |this, window, cx| this
                .apply_active(window, cx)))
            .on_action(unless_terminal!(FocusFiles, |this, window, cx| this
                .focus_files(window, cx)))
            // The toolbar's buttons.
            .on_action(unless_terminal!(NewQueryTab, |this, window, cx| this
                .open_query_tab(window, cx)))
            .on_action(unless_terminal!(RefreshData, |this, window, cx| this.refresh_active(cx)))
            .on_action(unless_terminal!(ExplainQuery, |this, window, cx| this
                .explain_active(false, cx)))
            .on_action(unless_terminal!(ExplainAnalyze, |this, window, cx| this
                .explain_active(true, cx)))
            .on_action(unless_terminal!(ExportResult, |this, window, cx| this.export_default(cx)))
            .on_action(unless_terminal!(CopyResult, |this, window, cx| this.copy_active_tsv(cx)))
            .on_action(
                unless_terminal!(FormatSql, |this, window, cx| this.format_active(window, cx))
            )
            .on_action(unless_terminal!(PageFirst, |this, window, cx| this
                .page_key(PageMove::First, cx)))
            .on_action(unless_terminal!(PagePrev, |this, window, cx| this
                .page_key(PageMove::Prev, cx)))
            .on_action(unless_terminal!(PageNext, |this, window, cx| this
                .page_key(PageMove::Next, cx)))
            .on_action(unless_terminal!(PageLast, |this, window, cx| this
                .page_key(PageMove::Last, cx)))
            .on_action(cx.listener(|this, _: &ToggleQueryLog, _, cx| {
                if !this.modal_open() {
                    this.toggle_query_log(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleMessages, _, cx| {
                if !this.modal_open() {
                    this.toggle_messages(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefreshSchemas, _, cx| {
                if !this.modal_open() && this.conn(cx).is_some() {
                    this.connect_or_refresh(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleShortcuts, _, cx| this.toggle_shortcuts(cx)))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                if !this.modal_open() {
                    this.cycle_tab(true, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
                if !this.modal_open() {
                    this.cycle_tab(false, window, cx)
                }
            }))
            .on_action(
                cx.listener(|this, _: &FocusNextField, window, cx| {
                    this.step_focus(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &FocusPrevField, window, cx| {
                this.step_focus(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AcceptCompletion, window, cx| {
                this.accept_completion(window, cx)
            }))
            .on_action(grid!(GridUp, Motion::Up))
            .on_action(grid!(GridDown, Motion::Down))
            .on_action(grid!(GridLeft, Motion::Left))
            .on_action(grid!(GridRight, Motion::Right))
            .on_action(grid!(GridRowStart, Motion::RowStart))
            .on_action(grid!(GridRowEnd, Motion::RowEnd))
            .on_action(grid!(GridFirst, Motion::First))
            .on_action(grid!(GridLast, Motion::Last))
            .on_action(grid!(GridTop, Motion::Top))
            .on_action(grid!(GridBottom, Motion::Bottom))
            .on_action(
                cx.listener(|this, _: &GridSelectUp, _, cx| this.grid_select(Motion::Up, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridSelectDown, _, cx| this.grid_select(Motion::Down, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridSelectTop, _, cx| this.grid_select(Motion::Top, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridSelectBottom, _, cx| {
                    this.grid_select(Motion::Bottom, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &GridSelectPageUp, _, cx| this.grid_page_select(false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridSelectPageDown, _, cx| this.grid_page_select(true, cx)),
            )
            .on_action(cx.listener(|this, _: &GridSelectAll, _, cx| this.grid_select_all(cx)))
            .on_action(
                cx.listener(|this, _: &GridPageUp, _, cx| this.grid_page_motion(false, false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridPageDown, _, cx| this.grid_page_motion(true, false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GridHalfPageUp, _, cx| {
                    this.grid_page_motion(false, true, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &GridHalfPageDown, _, cx| {
                this.grid_page_motion(true, true, cx)
            }))
            .on_action(cx.listener(|this, _: &GridNextCell, _, cx| this.grid_tab(true, cx)))
            .on_action(cx.listener(|this, _: &GridPrevCell, _, cx| this.grid_tab(false, cx)))
            .on_action(cx.listener(|this, _: &GridEdit, window, cx| this.grid_edit(window, cx)))
            .on_action(
                cx.listener(|this, _: &GridEditPane, window, cx| this.grid_edit_pane(window, cx)),
            )
            .on_action(cx.listener(|this, _: &GridCopyCell, _, cx| this.grid_copy_cell(cx)))
            .on_action(cx.listener(|this, _: &GridPasteCell, _, cx| this.grid_paste_cell(cx)))
            .on_action(cx.listener(|this, _: &GridAddRow, _, cx| this.grid_add_row(cx)))
            .on_action(cx.listener(|this, _: &GridRemoveRows, _, cx| this.grid_remove_rows(cx)))
            // Their bindings leave text fields and the terminal alone.
            .on_action(cx.listener(|this, _: &UndoEdit, _, cx| {
                if !this.modal_open() {
                    this.undo_active(false, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RedoEdit, _, cx| {
                if !this.modal_open() {
                    this.undo_active(true, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &GridDuplicateRow, _, cx| {
                if let Some(id) = this.active_id(cx) {
                    this.duplicate_row(id, cx)
                }
            }))
            .on_action(tree!(TreeUp, TreeMove::Up))
            .on_action(tree!(TreeDown, TreeMove::Down))
            .on_action(tree!(TreeFirst, TreeMove::First))
            .on_action(tree!(TreeLast, TreeMove::Last))
            .on_action(tree!(TreePageUp, TreeMove::PageUp))
            .on_action(tree!(TreePageDown, TreeMove::PageDown))
            .on_action(cx.listener(|this, _: &TreeLeft, _, cx| this.tree_expand(false, cx)))
            .on_action(cx.listener(|this, _: &TreeRight, _, cx| this.tree_expand(true, cx)))
            .on_action(cx.listener(|this, _: &TreeOpenSelected, window, cx| {
                this.open_selected_tree_node(window, cx)
            }))
            .on_action(cx.listener(|this, _: &TreeEscape, window, cx| this.tree_escape(window, cx)))
            .on_action(
                cx.listener(|this, _: &TreeMenu, window, cx| this.open_tree_menu(window, cx)),
            )
            .on_action(cx.listener(|this, _: &TreeFocusFilter, window, cx| {
                this.focus_tree_filter(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FilterToTree, window, cx| this.focus_tree(window, cx)),
            )
    }
}

// ---- helpers -------------------------------------------------------------

/// Fill what the parent flex container has left along its main axis — by
/// flex, not `size_full`'s percentage (see `editor_split` for why). `min_*(0)`
/// lets it shrink below its content: a wide grid must scroll, not stretch
/// every ancestor (the "can't scroll right" clamp chain).
pub(super) fn fill<E: Styled>(e: E) -> E {
    weighted(e, 1.)
}

/// `fill`, taking `weight` of the free space next to its weighted siblings.
pub(super) fn weighted<E: Styled>(mut e: E, weight: f32) -> E {
    let style = e.style();
    style.flex_grow = Some(weight);
    style.flex_shrink = Some(1.);
    e.flex_basis(px(0.)).min_h(px(0.)).min_w(px(0.))
}

/// A split's divider: a thin line in a slightly taller grab zone.
pub(super) fn split_handle(id: &'static str, c: Colors) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(tabs::SPLIT_HANDLE_H)
        .flex()
        .items_center()
        .cursor_row_resize()
        .hover(|s| s.bg(c.hover))
        .child(div().flex_1().h(px(1.)).bg(c.border))
}

/// "4 lines · 45 chars" for the value pane's header; an empty value saves as
/// NULL, and says so.
pub(super) fn value_size(value: &str) -> String {
    if value.is_empty() {
        return "NULL".into();
    }
    let lines = value.split('\n').count();
    let chars = value.chars().count();
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    format!(
        "{lines} line{} · {chars} char{}",
        plural(lines),
        plural(chars)
    )
}

/// Drag payload of the divider above the value pane (its tab id).
#[derive(Clone)]
pub(super) struct ValueSplitDrag(pub(super) u64);

impl Render for ValueSplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Drag payload of a Query tab's editor / results divider (its tab id).
#[derive(Clone)]
pub(super) struct EditorSplitDrag(pub(super) u64);

impl Render for EditorSplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

pub(super) fn section_header(label: impl Into<SharedString>, c: Colors) -> gpui::Div {
    h_flex()
        .px_3()
        .py_1()
        .bg(c.header)
        .border_b_1()
        .border_color(c.border)
        .text_color(c.fg_dim)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}

/// The anchor puck drawn at the wheel-press point while autoscroll runs, so the
/// origin the scroll speed is measured from is visible. Purely decorative — it
/// carries no listeners, so it never takes a hitbox and can't eat the click that
/// exits the mode. Positioned in window coordinates (the root div is the window).
fn autoscroll_marker(anchor: gpui::Point<gpui::Pixels>, c: Colors) -> impl IntoElement {
    const R: f32 = 11.;
    div()
        .absolute()
        .left(anchor.x - px(R))
        .top(anchor.y - px(R))
        .w(px(R * 2.))
        .h(px(R * 2.))
        .rounded_full()
        .border_1()
        .border_color(c.border)
        .bg(c.header)
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(4.)).h(px(4.)).rounded_full().bg(c.fg_dim))
}

/// Centered placeholder shown when no tab is open.
fn welcome_pane(c: Colors) -> impl IntoElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .bg(c.center)
        .child(div().text_sm().text_color(c.fg_dim).child("No tab open"))
        .child(
            div()
                .text_xs()
                .text_color(c.fg_dim)
                .child("Open a table or a file from the sidebar, or press + for a new query"),
        )
}

/// A small tree icon (chevron / database / table / view) tinted to `color`.
/// Zed's tab edges (`ui::Tab`): 1px rules between chips — on the left of the
/// ones before the active chip, the right of the ones after it, both sides of
/// the active one — and a rule underneath every chip but the active one, which
/// runs on into the toolbar below. A 1px padding stands in for each missing
/// edge, so all chips line up.
fn tab_edges<E: Styled>(chip: E, idx: usize, active: Option<usize>, n: usize) -> E {
    let selected = active == Some(idx);
    let one = px(1.);
    if idx == 0 {
        if selected {
            chip.pl(one).border_r_1().pb(one)
        } else {
            chip.pl(one).pr(one).border_b_1()
        }
    } else if idx + 1 == n {
        if selected {
            chip.border_l_1().border_r_1().pb(one)
        } else {
            chip.pl(one).pr(one).border_b_1().border_r_1()
        }
    } else if selected {
        chip.border_l_1().border_r_1().pb(one)
    } else if active.is_none_or(|a| idx < a) {
        chip.border_l_1().pr(one).border_b_1()
    } else {
        chip.border_r_1().pl(one).border_b_1()
    }
}

pub(super) fn tree_icon(path: &'static str, color: Hsla) -> impl IntoElement {
    Icon::empty().path(path).text_color(color).small()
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

/// Test-only `debug_selector` for elements that can't carry one (gpui-component's
/// `Input`): a size-full canvas child that records its parent's bounds.
#[cfg(test)]
#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::{size, Bounds, Pixels, TestAppContext, VisualTestContext};

    /// What an editor's laid-out text area leaves of its box: padding and border.
    const INPUT_INSET: Pixels = px(18.);

    /// Close enough: layout rounds to device pixels.
    fn near(a: Pixels, b: Pixels) -> bool {
        (a - b).abs() <= px(1.)
    }

    fn laid_out(cx: &mut VisualTestContext, key: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(key)
            .unwrap_or_else(|| panic!("`{key}` wasn't drawn"))
    }

    /// Where the active tab's SQL editor laid itself out.
    fn input_bounds(
        handle: gpui::WindowHandle<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Bounds<Pixels> {
        handle
            .update(cx, |ws, _, cx| {
                ws.active_tab(cx)
                    .unwrap()
                    .editor()
                    .unwrap()
                    .read(cx)
                    .input_bounds()
            })
            .unwrap()
    }

    /// Every row of the shortcut sheet keeps its keys inside the sheet — a
    /// long description wraps instead of pushing them out (one did, its keys
    /// cut off at the edge).
    #[gpui::test]
    fn shortcut_keys_stay_inside_the_sheet(cx: &mut TestAppContext) {
        let handle = new_workspace(cx);
        cx.update(bind_keys);
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_resize(size(px(1400.), px(900.)));
        handle
            .update(cx, |ws, _, cx| ws.show_modal(Modal::Shortcuts, cx))
            .unwrap();
        cx.run_until_parked();
        let sheet = laid_out(cx, "shortcuts-body");
        for (_, rows) in SHORTCUTS {
            for (what, _) in rows.iter() {
                let keys = cx
                    .debug_bounds(Box::leak(format!("shortcut-keys: {what}").into_boxed_str()))
                    .unwrap_or_else(|| panic!("{what}: not drawn"));
                // The sheet scrolls down, never sideways.
                assert!(
                    keys.right() <= sheet.right() + px(1.),
                    "{what}: {keys:?} past {sheet:?}"
                );
            }
        }
    }

    /// A Query tab is the editor over the results, half each, filling the whole
    /// pane under the toolbar — at every window size. The editor used to sit in
    /// a gpui-component resizable panel and fill it by percentage height, which
    /// taffy leaves unresolved at some fractional sizes: at 1.25 scale (and here
    /// at many heights) the editor collapsed to its one line of text, the rest
    /// of its panel empty. So: sweep heights with fractional device sizes, with
    /// and without the bottom panel, and check every box.
    #[gpui::test]
    fn query_tab_editor_and_results_fill_the_pane(cx: &mut TestAppContext) {
        let handle = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_resize(size(px(1536.), px(816.)));
        handle
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 50, cx);
            })
            .unwrap();
        for bottom in [true, false] {
            handle
                .update(cx, |ws, _, cx| {
                    ws.settings.show_query_log = bottom;
                    ws.settings.show_messages = bottom;
                    cx.notify();
                })
                .unwrap();
            for i in 0..150 {
                let height = px(560. + i as f32 * 1.37);
                cx.simulate_resize(size(px(1536.), height));
                cx.run_until_parked();
                let at = format!("window height {height:?}, bottom panel {bottom}");

                let body = laid_out(cx, "tab-body");
                let split = laid_out(cx, "editor-split");
                let editor = laid_out(cx, "editor-pane");
                let results = laid_out(cx, "results-pane");
                let grid = laid_out(cx, "result-grid");
                let input = input_bounds(handle, cx);

                // The split takes everything under the toolbar…
                assert!(
                    near(split.bottom(), body.bottom()),
                    "split short of the tab: {at}"
                );
                assert!(
                    near(results.bottom(), split.bottom()),
                    "results short: {at}"
                );
                // …half each…
                let room = split.size.height - tabs::SPLIT_HANDLE_H;
                assert!(near(editor.size.height, room / 2.), "editor not half: {at}");
                assert!(
                    near(results.size.height, room / 2.),
                    "results not half: {at}"
                );
                // …and what's in each pane fills it.
                assert!(
                    near(input.size.height + INPUT_INSET, editor.size.height),
                    "editor input collapsed: {at}"
                );
                assert!(
                    near(grid.size.height, results.size.height),
                    "grid short of its pane: {at}"
                );
            }
        }
    }

    /// The value pane under a cell edit, its input filling what's under the
    /// header at every window size. (This platform's 2.0 scale does NOT reproduce
    /// the percentage-height collapse the pane replaced, seen at 1.25 — that one
    /// was checked on screen.)
    #[gpui::test]
    fn value_pane_fills_its_share(cx: &mut TestAppContext) {
        let handle = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_resize(size(px(1536.), px(816.)));
        handle
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 50, cx);
                editable_tab(ws, id, vec!["a", "b"], cx);
                set_loaded(ws, id, 0, 0, CellValue::Text("one\ntwo".into()), cx);
                ws.begin_edit(id, 0, 0, window, cx);
            })
            .unwrap();
        for bottom in [true, false] {
            handle
                .update(cx, |ws, _, cx| {
                    ws.settings.show_query_log = bottom;
                    ws.settings.show_messages = bottom;
                    cx.notify();
                })
                .unwrap();
            for i in 0..150 {
                let height = px(560. + i as f32 * 1.37);
                cx.simulate_resize(size(px(1536.), height));
                cx.run_until_parked();
                let at = format!("window height {height:?}, bottom panel {bottom}");

                let body = laid_out(cx, "tab-body");
                let split = laid_out(cx, "value-split");
                let above = laid_out(cx, "value-above");
                let pane = laid_out(cx, "value-pane");
                let input = handle
                    .update(cx, |ws, _, cx| ws.cell_multi.read(cx).input_bounds())
                    .unwrap();

                assert!(near(split.bottom(), body.bottom()), "split short: {at}");
                assert!(near(pane.bottom(), split.bottom()), "pane short: {at}");
                let room = split.size.height - tabs::SPLIT_HANDLE_H;
                assert!(
                    near(above.size.height, room * tab::VALUE_SPLIT),
                    "wrong share above: {at}"
                );
                // Only the header and the input's own padding are left out.
                assert!(
                    input.size.height > pane.size.height - px(32.) - px(24.),
                    "value input collapsed ({:?} of {:?}): {at}",
                    input.size.height,
                    pane.size.height
                );
            }
        }
    }

    /// Nothing to show under the editor (nothing run yet, or a run whose
    /// statements returned no rows and whose messages were dismissed): the
    /// editor takes the whole tab. A statement without rows shows its message
    /// there instead of an empty table.
    #[gpui::test]
    fn results_pane_only_with_something_to_show(cx: &mut TestAppContext) {
        let handle = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_resize(size(px(1400.), px(850.)));
        let id = handle.update(cx, seed_query_tab).unwrap();
        cx.run_until_parked();
        let split = laid_out(cx, "editor-split");
        let editor = laid_out(cx, "editor-pane");
        assert!(near(editor.size.height, split.size.height));
        assert!(cx.debug_bounds("results-pane").is_none());
        let input = input_bounds(handle, cx);
        assert!(near(input.size.height + INPUT_INSET, editor.size.height));

        // An UPDATE ran: its message, no grid.
        handle
            .update(cx, |ws, _, cx| {
                ws.tab_mut(id, cx).unwrap().messages = vec![tab::RunMessage {
                    tag: "UPDATE".into(),
                    rows: Some(3),
                    elapsed: std::time::Duration::from_millis(4),
                }];
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let results = laid_out(cx, "results-pane");
        let messages = laid_out(cx, "run-messages");
        assert!(near(messages.size.height, results.size.height));
        assert!(cx.debug_bounds("result-grid").is_none());

        // Dismissed: the editor has it all again.
        handle
            .update(cx, |ws, _, cx| ws.dismiss_messages(id, cx))
            .unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_none());

        // A run going on shows its loader there, rows show the grid (and
        // messages from the same run sit above it).
        handle
            .update(cx, |ws, _, cx| {
                ws.begin_run(id, Busy::Running, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("results-pane").is_some());
        handle
            .update(cx, |ws, _, cx| {
                ws.tab_mut(id, cx).unwrap().running = false;
                seed_rows(ws, id, vec!["a"], 3, cx);
                ws.tab_mut(id, cx).unwrap().messages = vec![tab::RunMessage {
                    tag: "DELETE".into(),
                    rows: Some(1),
                    elapsed: std::time::Duration::from_millis(1),
                }];
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let messages = laid_out(cx, "run-messages");
        let grid = laid_out(cx, "result-grid");
        assert!(messages.bottom() <= grid.top() + px(1.));
        assert!(grid.size.height > messages.size.height);
    }

    #[test]
    fn value_size_counts_lines_and_chars() {
        assert_eq!(value_size(""), "NULL");
        assert_eq!(value_size("a"), "1 line · 1 char");
        assert_eq!(value_size("é\nb"), "2 lines · 3 chars");
    }

    /// Dragging the divider moves the split; the panes follow.
    #[gpui::test]
    fn dragged_split_resizes_both_panes(cx: &mut TestAppContext) {
        let handle = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(handle.into(), cx);
        cx.simulate_resize(size(px(1400.), px(850.)));
        let id = handle
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a"], 3, cx);
                id
            })
            .unwrap();
        cx.run_until_parked();
        let split = laid_out(cx, "editor-split");
        handle
            .update(cx, |ws, _, cx| {
                ws.set_editor_split(id, split.size.height / 4., split.size.height, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let editor = laid_out(cx, "editor-pane");
        let results = laid_out(cx, "results-pane");
        let input = input_bounds(handle, cx);
        assert!(editor.size.height < results.size.height / 2.);
        assert!(near(input.size.height + INPUT_INSET, editor.size.height));
        assert!(near(results.bottom(), split.bottom()));
    }
}
