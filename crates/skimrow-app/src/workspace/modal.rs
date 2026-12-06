//! Dialogs (connections, settings, shortcut reference, command palette). At
//! most one is open, and while it is it owns the mouse and the keyboard:
//! - Mouse: the backdrop `occlude()`s every pane under it, and a press on it
//!   closes the dialog. It starts BELOW the title bar, so the window can still
//!   be moved / minimized / closed (an occluded title bar would swallow those).
//! - Keyboard: the panel is a focus target. `sync_modal_focus` (render) pulls
//!   focus into it when it opens and hands it back when it closes, Tab cycles
//!   only its own controls (`step_focus`), and the pane / tab / query chords
//!   are swallowed while it is up (`modal_open`, checked by their handlers).

use super::*;
use gpui::{FocusHandle, MouseButton, MouseDownEvent, Pixels, WeakFocusHandle};

/// Height of the custom title bar (`view.rs::render_titlebar`).
pub(super) const TITLEBAR_H: Pixels = px(34.);

/// Upper bound on tab stops walked looking for one inside the dialog.
const MAX_TAB_STEPS: usize = 512;

/// The dialog showing, with what it asks about: a question's data lives in
/// its dialog, and goes when the dialog does (Esc, the backdrop, an answer).
pub(super) enum Modal {
    Connections,
    Settings,
    Shortcuts,
    /// The command palette, and which of the commands it lists is
    /// highlighted (Enter runs it).
    Palette {
        selected: usize,
    },
    /// "Cancel the running query?" — a click on a tab's loader asks it.
    ConfirmCancel(Confirm),
    /// A tab's staged changes as statements, to review before they run.
    ConfirmApply(Confirm),
    /// "Trust this SSH server?" — its host key is new.
    TrustHostKey(Box<TrustHostKey>),
    /// "Quit skimrow?" / "Close the window?" / "Restart to update?" — the
    /// closing step's last question, after the staged-changes and
    /// unsaved-files ones: it would end an open transaction or a running query
    /// (`Workspace::closing_interrupts`).
    ConfirmInterrupt(files::AfterUnsaved),
    /// "Save changes to …?" — before a step drops File tabs with unsaved
    /// changes: the tabs and the step.
    ConfirmUnsaved(files::Unsaved),
    /// "Discard 3 staged changes?" — before an action drops tabs' staged
    /// changes: the tabs and the action.
    ConfirmDiscard(discard::DiscardAsk),
}

/// A yes / no question about one tab, with a "Don't ask again" box (taken
/// on yes only).
pub(super) struct Confirm {
    pub(super) tab: u64,
    pub(super) dont_ask: bool,
}

impl Confirm {
    pub(super) fn new(tab: u64) -> Self {
        Self {
            tab,
            dont_ask: false,
        }
    }
}

/// An SSH server's new host key, and the config to connect with once it is
/// trusted.
pub(super) struct TrustHostKey {
    pub(super) key: skimrow_db::HostKey,
    pub(super) cfg: ConnectionConfig,
}

impl Modal {
    /// Its "Don't ask again" box, if it has one.
    pub(super) fn dont_ask(&mut self) -> Option<&mut bool> {
        match self {
            Modal::ConfirmCancel(c) | Modal::ConfirmApply(c) => Some(&mut c.dont_ask),
            Modal::ConfirmDiscard(ask) => Some(&mut ask.dont_ask),
            _ => None,
        }
    }

    /// The same dialog (whatever it asks about).
    fn same(&self, other: &Modal) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// Dialog focus bookkeeping (see the module docs).
pub(super) struct ModalFocus {
    /// Tracked by the open dialog's panel.
    pub(super) panel: FocusHandle,
    /// Where focus was before the dialog took it.
    restore: Option<WeakFocusHandle>,
}

impl ModalFocus {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            panel: cx.focus_handle(),
            restore: None,
        }
    }
}

impl Workspace {
    pub(super) fn modal_open(&self) -> bool {
        self.modal.is_some()
    }

    pub(super) fn palette_open(&self) -> bool {
        matches!(self.modal, Some(Modal::Palette { .. }))
    }

    /// Whether dialog `m` is up (a question's data aside).
    pub(super) fn is_modal(&self, m: Modal) -> bool {
        self.shows(&m)
    }

    /// Show `m` in place of whatever dialog is up. An open application menu
    /// closes (a key or the menu's own item brought the dialog up).
    pub(super) fn show_modal(&mut self, m: Modal, cx: &mut Context<Self>) {
        self.modal = Some(m);
        if self.app_menu.open_menu().is_some() {
            self.with_window(cx, |this, window, cx| this.close_app_menu(window, cx));
        }
        cx.notify();
    }

    /// Show `m` in place of whatever dialog is up, or close it if it already is.
    pub(super) fn toggle_modal(&mut self, m: Modal, cx: &mut Context<Self>) {
        if self.shows(&m) {
            self.close_modal(cx);
        } else {
            self.show_modal(m, cx);
        }
    }

    fn shows(&self, m: &Modal) -> bool {
        self.modal.as_ref().is_some_and(|open| open.same(m))
    }

    /// Close a question whose subject went meanwhile: the query it asks about
    /// finished, the changes or unsaved files it asks about are gone (applied,
    /// undone, saved, the tab closed), nothing is left to restart into.
    /// Called where those change: a tab's observer, the updater's, closing
    /// tabs.
    pub(super) fn drop_stale_dialog(&mut self, cx: &mut Context<Self>) {
        let stale = match &self.modal {
            Some(Modal::ConfirmCancel(ask)) => !self.tab(ask.tab, cx).is_some_and(|t| t.running),
            Some(Modal::ConfirmApply(ask)) => {
                self.tab(ask.tab, cx).is_none_or(|t| !t.edits.has_changes())
            }
            Some(Modal::ConfirmUnsaved(ask)) => self.dirty_files(&ask.tabs, cx).is_empty(),
            Some(Modal::ConfirmDiscard(ask)) => ask
                .tabs
                .iter()
                .all(|&id| self.tab(id, cx).is_none_or(|t| !t.edits.has_unapplied())),
            Some(Modal::ConfirmInterrupt(files::AfterUnsaved::Restart)) => {
                !matches!(self.update_state(cx), UpdateState::Ready { .. })
            }
            _ => false,
        };
        if stale {
            self.close_modal(cx);
        }
    }

    /// Tick / untick the open dialog's "Don't ask again" box.
    pub(super) fn set_dont_ask(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(dont_ask) = self.modal.as_mut().and_then(Modal::dont_ask) {
            *dont_ask = on;
            cx.notify();
        }
    }

    pub(super) fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.modal.take().is_some() {
            cx.notify();
        }
    }

    /// Called from `render`: keep the keyboard inside an open dialog, and give
    /// it back to where it was once the dialog closes.
    pub(super) fn sync_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inside = self.modal_focus.panel.contains_focused(window, cx);
        if self.modal.is_none() {
            let restore = self.modal_focus.restore.take();
            // A palette command may have moved focus on purpose — only undo
            // focus the dialog itself was holding.
            if inside || window.focused(cx).is_none() {
                match restore.and_then(|h| h.upgrade()) {
                    Some(handle) => handle.focus(window, cx),
                    // Nothing had focus when it opened (the dialog shown at
                    // startup): left on the gone panel, no key would reach
                    // the workspace until a click.
                    None => self.root_focus.focus(window, cx),
                }
            }
            return;
        }
        // Settings keeps the keys on its category list (Up / Down switch
        // pages), also when it replaced another dialog or a click landed on
        // the bare panel.
        let settings = self.is_modal(Modal::Settings);
        if inside {
            if settings && self.modal_focus.panel.is_focused(window) {
                self.settings_nav.focus(window, cx);
            }
            return;
        }
        if self.modal_focus.restore.is_none() {
            self.modal_focus.restore = window.focused(cx).map(|h| h.downgrade());
        }
        // The palette is typed into straight away. (Focusing an input needs the
        // window's `Root`, which headless test windows don't have.)
        if self.palette_open() && window.root::<gpui_component::Root>().flatten().is_some() {
            self.palette_input
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        } else if settings {
            self.settings_nav.focus(window, cx);
        } else {
            self.modal_focus.panel.focus(window, cx);
        }
    }

    /// Tab / Shift+Tab outside the panes that use the key themselves (grid
    /// cells, code-editor indent, the terminal). gpui's tab order spans the whole
    /// window, so with a dialog up we keep stepping until focus lands on one of
    /// ITS controls instead of wandering into the panes behind it.
    pub(super) fn step_focus(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let step = |window: &mut Window, cx: &mut Context<Self>| {
            if forward {
                window.focus_next(cx)
            } else {
                window.focus_prev(cx)
            }
        };
        if self.modal_open() {
            for _ in 0..MAX_TAB_STEPS {
                step(window, cx);
                if self.modal_focus.panel.contains_focused(window, cx) {
                    return;
                }
            }
            // Nothing in it takes focus: keep the keyboard on the panel.
            self.modal_focus.panel.focus(window, cx);
            return;
        }
        step(window, cx);
        // Tabbing into the grid puts the cursor on a cell, so there's
        // something to see (and to move from).
        if let Some((id, true)) = self
            .active_tab(cx)
            .map(|t| (t.id, t.cursor.is_none() && t.grid_focus.is_focused(window)))
        {
            self.set_cursor(id, 0, 0, cx);
        }
    }

    /// The shared dialog shell: a dimmed, occluding backdrop under the title
    /// bar, with `panel` (sized and placed by the caller) styled as a dialog
    /// card on top of it.
    pub(super) fn modal_layer(&self, panel: gpui::Div, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        div()
            .absolute()
            .top(TITLEBAR_H)
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .justify_center()
            .items_start()
            .bg(rgba(0x00000066))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_modal(cx)),
            )
            .child(
                panel
                    .track_focus(&self.modal_focus.panel)
                    // Occluding too: a press on the card must not reach the
                    // backdrop's close handler.
                    .occlude()
                    .bg(c.panel)
                    .border_1()
                    .border_color(c.border)
                    .rounded_md()
                    .shadow_lg()
                    .overflow_hidden(),
            )
    }
}

#[cfg(test)]
impl Workspace {
    /// Whether the open dialog's "Don't ask again" box is ticked.
    pub(super) fn dont_ask_ticked(&mut self) -> bool {
        self.modal
            .as_mut()
            .and_then(Modal::dont_ask)
            .is_some_and(|on| *on)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn one_dialog_at_a_time(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                // No saved connections and no env connection: the manager opens.
                assert!(ws.is_modal(Modal::Connections));
                ws.toggle_settings(cx);
                assert!(ws.is_modal(Modal::Settings));
                // F1 from settings swaps dialogs instead of stacking them.
                ws.toggle_shortcuts(cx);
                assert!(ws.is_modal(Modal::Shortcuts));
                ws.toggle_shortcuts(cx);
                assert!(!ws.modal_open());
                ws.toggle_palette(window, cx);
                ws.close_modal(cx);
                assert!(!ws.modal_open());
            })
            .unwrap();
    }

    /// A question closes as soon as its subject goes — when the change lands,
    /// not on a later frame: the run it would cancel ended, the update it
    /// would restart into went.
    #[gpui::test]
    fn a_question_closes_when_its_subject_goes(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let id = window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                ws.begin_run(id, Busy::Running, cx).unwrap();
                ws.ask_cancel(id, cx);
                assert!(matches!(ws.modal, Some(Modal::ConfirmCancel(_))));
                ws.with_tab(id, cx, |t| t.running = false);
                id
            })
            .unwrap();
        window
            .update(cx, |ws, _, cx| {
                assert!(ws.modal.is_none(), "closed with the run");
                // Still up while the run goes on.
                ws.begin_run(id, Busy::Running, cx).unwrap();
                ws.ask_cancel(id, cx);
            })
            .unwrap();
        window
            .update(cx, |ws, _, _| {
                assert!(matches!(ws.modal, Some(Modal::ConfirmCancel(_))))
            })
            .unwrap();
    }

    /// Settings → connections per database stays within its range.
    #[gpui::test]
    fn pool_size_setting_stays_in_range(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                ws.set_pool_size(0, cx);
                assert_eq!(ws.settings.pool_size, 1);
                ws.set_pool_size(99, cx);
                assert_eq!(ws.settings.pool_size, skimrow_config::POOL_SIZE_MAX);
                ws.set_pool_size(6, cx);
                assert_eq!(ws.settings.pool_size, 6);
            })
            .unwrap();
    }

    /// Closing a dialog that opened with nothing focused (the one shown at
    /// startup) leaves the keyboard on the workspace, not on the gone panel —
    /// where no key would reach anything.
    #[gpui::test]
    fn closing_the_startup_dialog_keeps_the_keyboard(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                assert!(ws.modal_open());
                assert!(ws.modal_focus.panel.is_focused(window));
                ws.close_modal(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, _| {
                assert!(ws.root_focus.is_focused(window))
            })
            .unwrap();
    }

    /// The pane / tab chords do nothing behind a dialog.
    #[gpui::test]
    fn chords_are_ignored_behind_a_dialog(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                ws.open_query_tab(window, cx);
                ws.open_query_tab(window, cx);
                assert_eq!(ws.active, Some(1));
                ws.toggle_settings(cx);
                window.dispatch_action(Box::new(NextTab), cx);
                window.dispatch_action(Box::new(CloseTab), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                assert_eq!((ws.tabs.len(), ws.active), (2, Some(1)));
                ws.close_modal(cx);
                window.dispatch_action(Box::new(NextTab), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _w, _cx| assert_eq!(ws.active, Some(0)))
            .unwrap();
    }
}
