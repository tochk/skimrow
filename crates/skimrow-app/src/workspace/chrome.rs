//! The window's frame around the panes: the title bar (menu, connection,
//! update button, window controls), the tab strip, the status bar.

use super::*;
use gpui::{Action, MouseButton, MouseUpEvent};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_component::{ActiveTheme, Selectable as _};
use view::*;

impl Workspace {
    /// The tab bar, after Zed's: chips on the bar's own shade, the active one
    /// in the content's color with no rule under it (it runs on into the
    /// toolbar below), 1px rules between chips (`tab_edges`), the × on hover —
    /// in its place a dot while the tab holds an open transaction (amber) or
    /// staged changes (blue) — and the new-query / scratch buttons pinned at
    /// the right end. The chips scroll sideways once they overflow (the wheel
    /// scrolls them — gpui turns vertical wheel into horizontal on an x-only
    /// scroller) and `render` keeps the active one in view. A middle click
    /// closes a chip; a double click on the empty bar opens a new query.
    pub(super) fn render_tab_strip(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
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
                tool_button("tab-add", IconName::Plus)
                    .small()
                    .tooltip_with_action("New query", &NewQueryTab, None)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_query_tab(window, cx)
                    })),
            )
            .child(
                tool_button("tab-scratch", IconName::File)
                    .small()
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

    /// Zed-style status bar along the window's bottom edge: toggles for the
    /// bottom panels (lit while open) and — while Messages is hidden — the
    /// latest message, so hiding it doesn't hide what just happened.
    pub(super) fn render_status_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        // An open panel's toggle turns blue, so "on" reads at a glance.
        let blue = cx.theme().blue;
        let toggle = |id: &'static str,
                      icon: &'static str,
                      tip: &'static str,
                      key: &dyn Action,
                      on: bool| {
            tool_button(
                id,
                Icon::empty().path(icon).when(on, |i| i.text_color(blue)),
            )
            .small()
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
    pub(super) fn render_titlebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
    pub(super) fn render_update_button(
        &self,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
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
