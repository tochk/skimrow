//! The dialogs' bodies: the questions (cancel, discard, trust a host key,
//! apply, quit / close / restart, unsaved files), the shortcut sheet and the
//! command palette. The connections dialog is in `conn_view.rs`; the shell
//! they sit in (backdrop, focus trap) in `modal.rs`.

use super::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::ActiveTheme;
use view::*;

impl Workspace {
    /// "Cancel the running query?" — asked by a click on a tab's loader.
    pub(super) fn render_confirm_cancel(
        &self,
        ask: &Confirm,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
    pub(super) fn render_confirm_discard(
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
    pub(super) fn render_trust_host_key(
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
    pub(super) fn render_confirm_apply(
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

    /// "Quit skimrow?" / "Close the window?" / "Restart to update?" — doing
    /// it now would end an open transaction or a running query.
    pub(super) fn render_confirm_interrupt(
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
    pub(super) fn render_confirm_unsaved(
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
    pub(super) fn render_shortcuts(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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

    pub(super) fn render_palette(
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
}
