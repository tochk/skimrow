//! The window's view: `impl Render for Workspace` (the layout: sidebar |
//! center over the bottom panel, the frame, the dialog on top), the center
//! pane, the key handlers, and the small view helpers the other view files
//! share. The parts are drawn in `chrome.rs` (title bar, tab strip, status
//! bar), `sidebar_view.rs`, `dialogs.rs`, `conn_view.rs`, `bottom.rs`, and
//! each tab by itself (`tab_view.rs`).

use super::*;
use gpui::{
    anchored, canvas, deferred, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent,
};
use gpui_component::spinner::Spinner;

/// Amber of the "transaction open" markers (tab chip dot, toolbar badge).
pub(super) const TX_AMBER: u32 = 0xf59e0bff;
/// Blue of the "N changes staged" toolbar badge (the edited cells' hue).
pub(super) const PENDING_BLUE: u32 = 0x3b82f6ff;
/// Height of the status bar along the window's bottom edge: Zed's, 22px buttons
/// with 4px above and below.
pub(super) const STATUS_BAR_H: gpui::Pixels = px(30.);

/// A toolbar's icon button: borderless, and out of the Tab order (Tab walks
/// the fields, not the buttons — their keys are on their tooltips).
pub(super) fn tool_button(id: impl Into<gpui::ElementId>, icon: impl Into<Icon>) -> Button {
    Button::new(id).ghost().tab_stop(false).icon(icon)
}

/// The app's loading spinner (gpui-component's default icon isn't bundled).
pub(super) fn spinner() -> Spinner {
    Spinner::new().icon(Icon::empty().path("icons/loader-circle.svg"))
}

/// A spinner's icon for `Button::loading_icon`.
pub(super) fn loader_icon() -> Icon {
    Icon::empty().path("icons/loader-circle.svg")
}

impl Workspace {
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
            .on_action(
                cx.listener(|this, _: &GridToggleBool, window, cx| {
                    this.grid_toggle_bool(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &GridSetNull, _, cx| this.grid_set_null(cx)))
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

/// Test-only `debug_selector` for elements that can't carry one (gpui-component's
/// `Input`): a size-full canvas child that records its parent's bounds.
pub(super) fn tree_icon(path: &'static str, color: Hsla) -> impl IntoElement {
    Icon::empty().path(path).text_color(color).small()
}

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
