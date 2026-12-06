//! The question before an action drops a tab's staged changes: Refresh, Run,
//! a filter, a header sort and the pager read the rows again; closing tabs,
//! the window, quitting, switching or closing the connection forget them.
//! Asked unless Settings says not to (`confirm_discard_edits`; the dialog's
//! "Don't ask again" turns it off). Confirmed, the changes go and the action
//! runs — finding nothing left to ask about. A closing step goes on to the
//! unsaved-files question (`files::ask_unsaved`) when files are among them.

use super::*;

/// What the question stands in the way of.
#[derive(Clone)]
pub(super) enum AfterDiscard {
    Refresh(u64),
    Run(u64),
    /// A Table tab's WHERE / ORDER BY / LIMIT, applied.
    Filter(u64),
    /// A header click: sort by this result column.
    Sort(u64, usize),
    Page(u64, PageMove),
    /// A step that closes the tabs `ids` (`then`: closing them, the window,
    /// quitting, switching or closing the connection) — the unsaved-files
    /// question may follow.
    Close {
        ids: Vec<u64>,
        then: files::AfterUnsaved,
    },
}

impl AfterDiscard {
    /// The dialog's button: "Discard and refresh".
    pub(super) fn button(&self) -> &'static str {
        match self {
            AfterDiscard::Refresh(_) => "Discard and refresh",
            AfterDiscard::Run(_) | AfterDiscard::Filter(_) => "Discard and run",
            AfterDiscard::Sort(..) => "Discard and sort",
            AfterDiscard::Page(..) => "Discard and change page",
            AfterDiscard::Close { then, .. } => match then {
                files::AfterUnsaved::CloseTabs(_) | files::AfterUnsaved::CloseWindow => {
                    "Discard and close"
                }
                files::AfterUnsaved::Quit => "Discard and quit",
                files::AfterUnsaved::Restart => "Discard and restart",
                files::AfterUnsaved::Connect { .. } => "Discard and switch",
                files::AfterUnsaved::Disconnect => "Discard and disconnect",
            },
        }
    }

    /// What it does to the changes, under the question. `tab`: the one tab
    /// that has them, if only one does.
    pub(super) fn detail(&self, tab: Option<&Tab>) -> String {
        let closing = match self {
            AfterDiscard::Close { then, .. } => match then {
                files::AfterUnsaved::CloseTabs(_) => match tab {
                    Some(tab) => format!("Closing “{}”", tab.title),
                    None => "Closing the tabs".to_string(),
                },
                files::AfterUnsaved::CloseWindow => "Closing the window".to_string(),
                files::AfterUnsaved::Quit => "Quitting".to_string(),
                files::AfterUnsaved::Restart => "Restarting".to_string(),
                files::AfterUnsaved::Connect { .. } => "Switching the connection".to_string(),
                files::AfterUnsaved::Disconnect => "Disconnecting".to_string(),
            },
            _ => {
                return "This reads the rows again from the database — the changes aren't \
                        applied."
                    .to_string()
            }
        };
        format!("{closing} drops them — nothing is applied.")
    }
}

/// The question while its dialog is up.
pub(super) struct DiscardAsk {
    /// The tabs whose staged changes would go.
    pub(super) tabs: Vec<u64>,
    pub(super) then: AfterDiscard,
    /// The dialog's "Don't ask again" box (taken on Discard only).
    pub(super) dont_ask: bool,
}

/// What a tab would lose: "3 staged changes and the new row".
pub(super) fn unapplied_label(tab: &Tab) -> String {
    let n = tab.edits.pending().len();
    let changes = match n {
        1 => "1 staged change".to_string(),
        n => format!("{n} staged changes"),
    };
    match (n, tab.edits.new_row().is_some()) {
        (0, _) => "the new row".into(),
        (_, true) => format!("{changes} and the new row"),
        (_, false) => changes,
    }
}

impl Workspace {
    /// Ask before `then` drops the staged changes (or unsaved new row) of the
    /// tabs `ids` — unless none of them has any, or Settings says not to.
    /// True = asked: the dialog does `then` once confirmed.
    pub(super) fn ask_discard(
        &mut self,
        ids: &[u64],
        then: AfterDiscard,
        cx: &mut Context<Self>,
    ) -> bool {
        // A cell still being typed into is a change too.
        if self.active_id(cx).is_some_and(|id| ids.contains(&id)) {
            self.commit_cell_edit(cx);
        }
        if !self.settings.confirm_discard_edits {
            return false;
        }
        let tabs: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|&id| self.tab(id, cx).is_some_and(|t| t.edits.has_unapplied()))
            .collect();
        if tabs.is_empty() {
            return false;
        }
        self.show_modal(
            Modal::ConfirmDiscard(DiscardAsk {
                tabs,
                then,
                dont_ask: false,
            }),
            cx,
        );
        cx.notify();
        true
    }

    /// The dialog's Discard: the changes go, then the action runs — and
    /// "Don't ask again" turns the question off. (Cancel / Esc leave the
    /// setting alone, and the changes staged.)
    pub(super) fn confirm_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::ConfirmDiscard(DiscardAsk {
            tabs,
            then,
            dont_ask,
        })) = self.modal.take()
        else {
            return;
        };
        if dont_ask {
            self.set_confirm_discard(false, cx);
        }
        cx.notify();
        if let AfterDiscard::Close { ids, then } = then {
            // Closing forgets them with the tabs; a file among them with
            // unsaved changes is still asked about (which can keep it open,
            // its staged changes too).
            if !self.ask_unsaved(&ids, then.clone(), cx) {
                self.run_after(then, window, cx);
            }
            return;
        }
        for id in tabs {
            self.drop_staged(id, cx);
        }
        match then {
            AfterDiscard::Refresh(id) => self.reload_data(id, cx),
            AfterDiscard::Run(id) => {
                if self.active_id(cx) == Some(id) {
                    self.run_active_tab(cx);
                }
            }
            AfterDiscard::Filter(id) => self.apply_where(id, cx),
            AfterDiscard::Sort(id, col) => self.toggle_sort(id, col, window, cx),
            AfterDiscard::Page(id, to) => self.go_page(id, to, cx),
            AfterDiscard::Close { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// The open discard question's button.
    fn discard_button(ws: &Workspace) -> &'static str {
        match &ws.modal {
            Some(Modal::ConfirmDiscard(ask)) => ask.then.button(),
            _ => panic!("no discard question"),
        }
    }

    /// A connected Query tab over `widget(id, name)` with one staged change.
    fn staged_query_tab(
        ws: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> u64 {
        ws.connection.update(cx, |c, _| c.conn = Some(1));
        let id = seed_query_tab(ws, window, cx);
        seed_rows(ws, id, vec!["id", "name"], 2, cx);
        editable_tab(ws, id, vec!["id", "name"], cx);
        ws.tab_mut(id, cx).unwrap().base_sql = Some("SELECT * FROM widget".into());
        ws.set_cell_value(id, 0, 1, CellValue::Text("x".into()), cx);
        id
    }

    fn asking(ws: &Workspace) -> bool {
        matches!(ws.modal, Some(Modal::ConfirmDiscard(_)))
    }

    #[gpui::test]
    fn refresh_asks_cancel_keeps_discard_reloads(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_query_tab(ws, window, cx);
                ws.reload_data(id, cx);
                assert!(asking(ws));
                assert!(!ws.tab(id, cx).unwrap().running, "nothing ran yet");
                assert_eq!(ws.tab(id, cx).unwrap().edits.pending().len(), 1);

                ws.close_modal(cx); // Cancel / Esc
                assert_eq!(ws.tab(id, cx).unwrap().edits.pending().len(), 1);
                assert!(ws.settings.confirm_discard_edits);

                ws.reload_data(id, cx);
                assert!(asking(ws));
                ws.confirm_discard(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert!(!tab.edits.has_unapplied());
                assert!(!tab.edits.rows.is_changed(0, 1));
                assert!(tab.running, "reloading");
                assert!(!asking(ws));
            })
            .unwrap();
    }

    /// "Don't ask again" counts only with Discard, and turns the question off
    /// for good (a Settings checkbox): the next action just drops them.
    #[gpui::test]
    fn dont_ask_again_turns_the_question_off(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_query_tab(ws, window, cx);
                ws.run_active_tab(cx);
                assert!(asking(ws));
                ws.set_dont_ask(true, cx);
                ws.confirm_discard(window, cx);
                assert!(!ws.settings.confirm_discard_edits);

                ws.cancel(cx);
                ws.set_cell_value(id, 1, 1, CellValue::Text("y".into()), cx);
                ws.reload_data(id, cx);
                assert!(!asking(ws));
                assert!(!ws.tab(id, cx).unwrap().edits.has_unapplied());
            })
            .unwrap();
    }

    /// A header sort asks too, then sorts — re-reading the rows.
    #[gpui::test]
    fn sort_asks_then_sorts(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_query_tab(ws, window, cx);
                ws.toggle_sort(id, 1, window, cx);
                assert!(asking(ws));
                assert_eq!(ws.tab(id, cx).unwrap().sort_state, None);
                ws.confirm_discard(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.sort_state, Some((1, false)));
                assert!(!tab.edits.has_unapplied());
                assert!(tab.running);
            })
            .unwrap();
    }

    /// Closing a tab with staged changes asks; Cancel keeps it (and them).
    #[gpui::test]
    fn closing_a_tab_asks(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = staged_query_tab(ws, window, cx);
                ws.close_tab(id, cx);
                assert!(asking(ws));
                assert!(ws.tab(id, cx).is_some());
                ws.close_modal(cx);
                assert_eq!(ws.tab(id, cx).unwrap().edits.pending().len(), 1);

                ws.close_all_tabs(cx);
                assert!(asking(ws));
                ws.confirm_discard(window, cx);
                assert!(ws.tabs.is_empty());
            })
            .unwrap();
    }

    /// An unsaved new row counts too; a tab with nothing staged closes
    /// without a question.
    #[gpui::test]
    fn the_new_row_counts_and_nothing_staged_asks_nothing(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 1, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.add_row(id, cx);
                assert_eq!(unapplied_label(ws.tab(id, cx).unwrap()), "the new row");
                ws.close_tab(id, cx);
                assert!(asking(ws));
                ws.close_modal(cx);

                let plain = seed_query_tab(ws, window, cx);
                ws.close_tab(plain, cx);
                assert!(!asking(ws));
                assert!(ws.tab(plain, cx).is_none());
            })
            .unwrap();
    }

    /// Closing the connection, switching it and closing the window close every
    /// tab: they ask first too, and Discard goes on with the step.
    #[gpui::test]
    fn disconnecting_switching_and_closing_the_window_ask(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                staged_query_tab(ws, window, cx);
                assert!(!ws.request_close_window(cx), "the window stays, asking");
                assert!(asking(ws));
                assert_eq!(discard_button(ws), "Discard and close");
                ws.close_modal(cx);

                let other = skimrow_db::ConnectionConfig::new("other", "h", "d", "u");
                ws.switch_connection(other, None, cx);
                assert!(asking(ws));
                assert_eq!(discard_button(ws), "Discard and switch");
                ws.close_modal(cx);
                assert_eq!(ws.conn(cx), Some(1), "Cancel stays connected");

                ws.disconnect(cx);
                assert!(asking(ws));
                ws.confirm_discard(window, cx);
                assert_eq!(ws.conn(cx), None);
                assert!(ws.tabs.is_empty());
            })
            .unwrap();
    }

    /// With nothing staged, closing the window doesn't ask.
    #[gpui::test]
    fn nothing_staged_closes_the_window_at_once(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                seed_query_tab(ws, window, cx);
                assert!(ws.request_close_window(cx));
                assert!(!asking(ws));
            })
            .unwrap();
    }

    #[test]
    fn labels() {
        assert_eq!(AfterDiscard::Refresh(1).button(), "Discard and refresh");
        let quit = AfterDiscard::Close {
            ids: vec![],
            then: files::AfterUnsaved::Quit,
        };
        assert_eq!(quit.button(), "Discard and quit");
        assert_eq!(
            quit.detail(None),
            "Quitting drops them — nothing is applied."
        );
    }
}
