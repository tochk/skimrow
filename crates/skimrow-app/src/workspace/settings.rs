//! The Settings dialog (gear in the sidebar header, Ctrl/Cmd+,, skimrow →
//! Settings…): its categories in a list on the left (`SettingsPage`), the chosen
//! one's settings on the right. It reopens on the page last shown (not saved
//! across runs); skimrow → About opens it on About.
//!
//! Keys: opening it puts the keyboard on the list, where Up / Down / Home / End
//! switch pages; Tab walks on into the page's controls (`modal.rs::step_focus`).

use super::*;
use gpui::KeyDownEvent;
use gpui_component::checkbox::Checkbox;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::ActiveTheme;
use view::{section_header, spinner};

/// Width of the category list.
const NAV_W: gpui::Pixels = px(168.);
/// The dialog's height (less in a short window). Fixed, so switching pages
/// doesn't resize it; a longer page scrolls.
const DIALOG_H: gpui::Pixels = px(480.);

/// The dialog's categories, in the list's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SettingsPage {
    #[default]
    General,
    QueriesData,
    Connections,
    Terminal,
    Keyboard,
    Updates,
    About,
}

impl SettingsPage {
    pub(super) const ALL: [SettingsPage; 7] = [
        SettingsPage::General,
        SettingsPage::QueriesData,
        SettingsPage::Connections,
        SettingsPage::Terminal,
        SettingsPage::Keyboard,
        SettingsPage::Updates,
        SettingsPage::About,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            SettingsPage::General => "General",
            SettingsPage::QueriesData => "Queries & Data",
            SettingsPage::Connections => "Connections",
            SettingsPage::Terminal => "Terminal",
            SettingsPage::Keyboard => "Keyboard",
            SettingsPage::Updates => "Updates",
            SettingsPage::About => "About",
        }
    }

    /// The page `delta` places down the list, stopping at either end.
    fn step(self, delta: isize) -> Self {
        let ix = Self::ALL.iter().position(|&p| p == self).unwrap_or(0);
        let to = ix.saturating_add_signed(delta).min(Self::ALL.len() - 1);
        Self::ALL[to]
    }
}

impl Workspace {
    /// Open the dialog (on the page last shown, from its top) or close it.
    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.toggle_modal(Modal::Settings, cx);
        self.settings_scroll.set_offset(gpui::Point::default());
    }

    /// The dialog on `page`, open or not (skimrow → About).
    pub(super) fn show_settings_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.modal = Some(Modal::Settings);
        self.set_settings_page(page, cx);
    }

    /// Show `page` in the dialog, from its top.
    pub(super) fn set_settings_page(&mut self, page: SettingsPage, cx: &mut Context<Self>) {
        self.settings_page = page;
        self.settings_scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    /// Up / Down / Home / End on the category list.
    fn settings_nav_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if ev.keystroke.modifiers.modified() {
            return;
        }
        let page = self.settings_page;
        let to = match ev.keystroke.key.as_str() {
            "up" => page.step(-1),
            "down" => page.step(1),
            "home" => SettingsPage::ALL[0],
            "end" => SettingsPage::ALL[SettingsPage::ALL.len() - 1],
            _ => return,
        };
        cx.stop_propagation();
        if to != page {
            self.set_settings_page(to, cx);
        }
    }

    pub(super) fn render_settings(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = palette(cx);
        let page = self.settings_page;
        // The ring marks where the keys go, while they're what's in use.
        let ring = (self.settings_nav.is_focused(window) && window.last_input_was_keyboard())
            .then(|| cx.theme().ring);

        let mut nav = v_flex()
            .id("settings-nav")
            .track_focus(&self.settings_nav)
            .w(NAV_W)
            .flex_none()
            .p_1()
            .gap(px(2.))
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .on_key_down(
                cx.listener(|this, ev: &KeyDownEvent, _, cx| this.settings_nav_key(ev, cx)),
            );
        for p in SettingsPage::ALL {
            let selected = p == page;
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("settings-page-{p:?}")))
                    .debug_selector(move || format!("settings-page-{p:?}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(match ring {
                        Some(ring) if selected => ring,
                        _ => gpui::transparent_black(),
                    })
                    .cursor_pointer()
                    .text_sm()
                    .text_color(if selected { c.fg } else { c.fg_dim })
                    .when(selected, |d| d.bg(c.active))
                    .when(!selected, |d| d.hover(|s| s.bg(c.hover).text_color(c.fg)))
                    .child(p.label())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_settings_page(p, cx)
                    })),
            );
        }

        let body = match page {
            SettingsPage::General => self.settings_general(c, cx),
            SettingsPage::QueriesData => self.settings_queries(c, cx),
            SettingsPage::Connections => self.settings_connections(c, cx),
            SettingsPage::Terminal => self.settings_terminal(c, cx),
            SettingsPage::Keyboard => self.settings_keyboard(c, cx),
            SettingsPage::Updates => self.settings_updates(c, cx),
            SettingsPage::About => self.settings_about(c, cx),
        };
        let content = v_flex()
            .flex_1()
            .min_w(px(0.))
            .child(section_header(page.label().to_uppercase(), c))
            .child(
                // Flex weights, not a percentage height (see docs/dev/gpui.md's
                // editor-split note): the page takes what's left and scrolls.
                v_flex()
                    .id("settings-body")
                    .flex_grow(1.)
                    .flex_basis(px(0.))
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .child(body),
            );

        let footer = h_flex()
            .flex_none()
            .p_2()
            .justify_end()
            .border_t_1()
            .border_color(c.border)
            .child(
                Button::new("close-settings")
                    .label("Close")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_settings(cx))),
            );

        let height = DIALOG_H.min(window.viewport_size().height - modal::TITLEBAR_H - px(52.));
        self.modal_layer(
            v_flex()
                .mt(px(26.))
                .w(px(720.))
                .max_w(window.viewport_size().width - px(32.))
                .h(height)
                .child(
                    h_flex()
                        .flex_grow(1.)
                        .flex_basis(px(0.))
                        .min_h(px(0.))
                        .items_stretch()
                        .child(nav)
                        .child(content),
                )
                .child(footer),
            cx,
        )
    }

    fn settings_general(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.settings.theme;
        let theme_btn = |label: &'static str, val: skimrow_config::Theme| {
            Button::new(SharedString::from(format!("theme-{label}")))
                .label(label)
                .when(theme == val, |b| b.primary())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.set_theme(val, window, cx)
                }))
        };
        let themes = h_flex()
            .gap_1()
            .child(theme_btn("Light", skimrow_config::Theme::Light))
            .child(theme_btn("Dark", skimrow_config::Theme::Dark));
        let restore = Checkbox::new("restore-tabs")
            .checked(self.settings.restore_tabs)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_restore_tabs(*on, cx)));
        v_flex()
            .child(setting_row("Theme", themes, c))
            .child(setting_row("Restore tabs per connection", restore, c))
            .child(setting_row(
                "Largest file the Files view opens",
                self.render_file_size(c, cx),
                c,
            ))
            .into_any_element()
    }

    fn settings_queries(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        let confirm_apply = Checkbox::new("confirm-apply")
            .checked(self.settings.confirm_apply)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_confirm_apply(*on, cx)));
        let confirm_discard = Checkbox::new("confirm-discard")
            .checked(self.settings.confirm_discard_edits)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_confirm_discard(*on, cx)));
        let confirm_cancel = Checkbox::new("confirm-cancel")
            .checked(self.settings.confirm_query_cancel)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_confirm_query_cancel(*on, cx)));
        let esc_saves = Checkbox::new("esc-saves")
            .checked(self.settings.esc_saves_edit)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_esc_saves(*on, cx)));
        let export_format = h_flex().gap_1().children(export::EXPORT_FORMATS.map(|fmt| {
            Button::new(SharedString::from(format!("export-fmt-{fmt:?}")))
                .label(match fmt {
                    skimrow_config::ExportFormat::Inserts => "INSERTs",
                    skimrow_config::ExportFormat::Copy => "COPY",
                    _ => export::export_label(fmt),
                })
                .when(self.settings.export_format == fmt, |b| b.primary())
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.set_export_format(fmt, cx)),
                )
        }));
        v_flex()
            .child(setting_row(
                "Rows a query loads (Query, Scratch and File tabs)",
                self.render_result_rows(c, cx),
                c,
            ))
            .child(setting_row(
                "Show statements before applying changes",
                confirm_apply,
                c,
            ))
            .child(setting_row(
                "Ask before Refresh, Run, a sort, the pager or closing a tab drop staged changes",
                confirm_discard,
                c,
            ))
            .child(setting_row(
                "Ask before cancelling a query (click on its loader)",
                confirm_cancel,
                c,
            ))
            .child(setting_row("Esc saves cell edit", esc_saves, c))
            .child(setting_row("Export button saves as", export_format, c))
            .into_any_element()
    }

    fn settings_connections(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        v_flex()
            .child(setting_row(
                "Connections per database",
                self.render_pool_size(c, cx),
                c,
            ))
            .child(setting_row(
                "Connect timeout",
                self.render_connect_timeout(c, cx),
                c,
            ))
            .into_any_element()
    }

    fn settings_terminal(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        v_flex()
            .child(self.render_shell_setting(c, cx))
            // macOS copies and pastes with Cmd; Ctrl+C / Ctrl+V are the shell's.
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(setting_row(
                    "Ctrl+C / Ctrl+V copy and paste in the terminal (off: they go to the shell)",
                    Checkbox::new("terminal-ctrl-clipboard")
                        .checked(self.settings.terminal_ctrl_clipboard)
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.set_terminal_ctrl_clipboard(*on, cx)
                        })),
                    c,
                ))
            })
            .into_any_element()
    }

    fn settings_keyboard(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        let vim = Checkbox::new("vim-nav")
            .checked(self.settings.vim_navigation)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_vim_navigation(*on, cx)));
        let shortcuts = Button::new("show-shortcuts")
            .label("Show (F1)")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_shortcuts(cx)));
        v_flex()
            .child(setting_row(
                "Vim navigation (hjkl, gg / G, 0 / $, i, y)",
                vim,
                c,
            ))
            .child(setting_row("Keyboard shortcuts", shortcuts, c))
            .into_any_element()
    }

    fn settings_updates(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        let auto = Checkbox::new("auto-update")
            .checked(self.settings.auto_update)
            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_auto_update(*on, cx)));
        v_flex()
            .child(setting_row("Check for updates automatically", auto, c))
            .child(self.render_update_row(c, cx))
            .into_any_element()
    }

    fn settings_about(&self, c: Colors, cx: &mut Context<Self>) -> gpui::AnyElement {
        let path = skimrow_config::Settings::path().map(|p| p.display().to_string());
        let copy_path = path.clone().map(|path| {
            Button::new("copy-config-path")
                .label("Copy path")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                    this.status = "Config file path copied".into();
                    cx.notify();
                }))
        });
        v_flex()
            .child(self.render_about(c, cx))
            .child(section_header("CONFIG FILE", c))
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(c.fg_dim)
                            .child(path.unwrap_or_else(|| "(unavailable)".into())),
                    )
                    .children(copy_path),
            )
            .into_any_element()
    }

    /// Version + build info (`crate::build_info`): one row per field, the
    /// commit linking to GitHub, and Copy for bug reports.
    fn render_about(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let link = cx.theme().blue;
        let mut list = v_flex().px_3().py_2().gap_1().text_xs();
        for (label, value) in crate::build_info::rows() {
            let value = match (label, crate::build_info::commit_url()) {
                ("Commit", Some(url)) => div()
                    .id("about-commit")
                    .text_color(link)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(value)
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
                _ => div().text_color(c.fg).child(value).into_any_element(),
            };
            list = list.child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(80.))
                            .flex_none()
                            .text_color(c.fg_dim)
                            .child(label),
                    )
                    .child(div().min_w(px(0.)).child(value)),
            );
        }
        h_flex()
            .items_start()
            .border_b_1()
            .border_color(c.border)
            .child(div().flex_1().min_w(px(0.)).child(list))
            .child(
                div()
                    .p_2()
                    .child(
                        Button::new("copy-build-info")
                            .label("Copy")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    crate::build_info::summary(),
                                ));
                                this.status = "Build info copied".into();
                                cx.notify();
                            })),
                    ),
            )
    }

    /// What the updater knows, and the one button that fits (check / restart
    /// to update / download by hand).
    fn render_update_row(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.update_state(cx);
        let text_color = match state {
            UpdateState::Failed { .. } => c.danger,
            _ => c.fg,
        };
        let action = match state {
            UpdateState::Ready { .. } => Button::new("update-row-restart")
                .label("Restart to update")
                .primary()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.request_update_restart(window, cx)
                })),
            UpdateState::Manual { release, .. } => Button::new("update-row-download")
                .label(format!("Download {}", release.version))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_release_page(cx))),
            _ => Button::new("update-row-check")
                .label("Check for updates")
                .disabled(state.busy())
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.check_for_updates(true, cx)),
                ),
        };
        let notes = state.release().filter(|r| !r.page.is_empty()).map(|_| {
            div()
                .id("update-notes")
                .text_xs()
                .text_color(cx.theme().blue)
                .cursor_pointer()
                .hover(|s| s.underline())
                .child("Release notes")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_release_page(cx)))
        });
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_2()
                    .items_center()
                    .when(state.busy(), |d| {
                        d.child(spinner().color(c.fg_dim).xsmall())
                    })
                    .child(
                        div()
                            .min_w(px(0.))
                            .text_sm()
                            .text_color(text_color)
                            .child(state.describe()),
                    )
                    .children(notes),
            )
            .child(action)
    }

    /// The terminal's shell: typed (a command line), picked from the shells
    /// found on this machine, or browsed for. Empty = the platform default,
    /// which the placeholder shows.
    fn render_shell_setting(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.weak_entity();
        let choices = self.shell_choices.clone();
        let current = self.settings.terminal_shell.clone();
        let picker = Button::new("shell-choices")
            .small()
            .icon(Icon::empty().path("icons/chevron-down.svg"))
            .tooltip("Shells on this computer")
            .dropdown_menu(move |mut menu, _, _| {
                for (i, shell) in choices.iter().enumerate() {
                    // The first is the default: picking it empties the field,
                    // so the setting keeps following the platform's default.
                    let (label, value) = if i == 0 {
                        (format!("{shell}  (default)"), String::new())
                    } else {
                        (shell.clone(), shell.clone())
                    };
                    let w = weak.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(current == value)
                            .on_click(move |_, _, cx| {
                                let value = value.clone();
                                w.update(cx, |this, cx| {
                                    this.pending_shell = Some(value);
                                    cx.notify();
                                })
                                .ok();
                            }),
                    );
                }
                menu
            });
        let browse = Button::new("shell-browse")
            .small()
            .icon(Icon::empty().path("icons/folder-open.svg"))
            .tooltip("Browse for the shell's program")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.browse_terminal_shell(cx)));
        v_flex()
            .px_3()
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(c.fg).child("Shell"))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .w(px(280.))
                                    .child(Input::new(&self.shell_input).small()),
                            )
                            .child(picker)
                            .child(browse),
                    ),
            )
            .child(div().text_xs().text_color(c.fg_dim).child(
                "Empty runs the default shown. Arguments go after the program. \
                 Applies to the next terminal (close the running one to switch).",
            ))
    }

    /// `− N +` for the pool size. Tabs inside a transaction hold one more
    /// each (see `skimrow_db::Session`).
    fn render_pool_size(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.settings.pool_size;
        let step = |id: &'static str, icon: &'static str, to: usize, on: bool| {
            Button::new(id)
                .small()
                .icon(Icon::empty().path(icon))
                .disabled(!on)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.set_pool_size(to, cx)),
                )
        };
        h_flex()
            .gap_1()
            .items_center()
            .child(step(
                "pool-less",
                "icons/minus.svg",
                n.saturating_sub(1),
                n > 1,
            ))
            .child(
                div()
                    .w(px(28.))
                    .text_center()
                    .text_sm()
                    .text_color(c.fg)
                    .child(n.to_string()),
            )
            .child(step(
                "pool-more",
                "icons/plus.svg",
                n + 1,
                n < skimrow_config::POOL_SIZE_MAX,
            ))
    }

    /// The connect-timeout stepper: through `util::CONNECT_TIMEOUT_STEPS`
    /// (0 = no limit).
    fn render_connect_timeout(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.settings.connect_timeout_secs;
        let (less, more) = util::timeout_steps(n);
        let step = |id: &'static str, icon: &'static str, to: Option<u64>| {
            Button::new(id)
                .small()
                .icon(Icon::empty().path(icon))
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(to) = to {
                        this.set_connect_timeout(to, cx)
                    }
                }))
        };
        h_flex()
            .gap_1()
            .items_center()
            .child(step("timeout-less", "icons/minus.svg", less))
            .child(
                div()
                    .w(px(64.))
                    .text_center()
                    .text_sm()
                    .text_color(c.fg)
                    .child(if n == 0 {
                        "No limit".to_string()
                    } else {
                        format!("{n}s")
                    }),
            )
            .child(step("timeout-more", "icons/plus.svg", more))
    }

    /// The row-cap stepper: through `util::RESULT_ROWS_STEPS` (0 = all rows).
    fn render_result_rows(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.settings.max_result_rows;
        let (less, more) = util::result_rows_steps(n);
        let step = |id: &'static str, icon: &'static str, to: Option<u64>| {
            Button::new(id)
                .small()
                .icon(Icon::empty().path(icon))
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(to) = to {
                        this.set_max_result_rows(to, cx)
                    }
                }))
        };
        h_flex()
            .gap_1()
            .items_center()
            .child(step("result-rows-less", "icons/minus.svg", less))
            .child(
                div()
                    .w(px(80.))
                    .text_center()
                    .text_sm()
                    .text_color(c.fg)
                    .child(match usize::try_from(n) {
                        Ok(0) => "No limit".to_string(),
                        Ok(n) => util::grouped(n),
                        Err(_) => n.to_string(),
                    }),
            )
            .child(step("result-rows-more", "icons/plus.svg", more))
    }

    /// The largest-file stepper: through `util::FILE_SIZE_STEPS` (MB).
    fn render_file_size(&self, c: Colors, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.settings.max_file_mb;
        let (less, more) = util::file_size_steps(n);
        let step = |id: &'static str, icon: &'static str, to: Option<u64>| {
            Button::new(id)
                .small()
                .icon(Icon::empty().path(icon))
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(to) = to {
                        this.set_max_file_mb(to, cx)
                    }
                }))
        };
        h_flex()
            .gap_1()
            .items_center()
            .child(step("file-size-less", "icons/minus.svg", less))
            .child(
                div()
                    .w(px(64.))
                    .text_center()
                    .text_sm()
                    .text_color(c.fg)
                    .child(format!("{n} MB")),
            )
            .child(step("file-size-more", "icons/plus.svg", more))
    }
}

/// One setting: its label on the left, its control on the right.
fn setting_row(label: &'static str, control: impl IntoElement, c: Colors) -> gpui::Div {
    h_flex()
        .px_3()
        .py_2()
        .gap_3()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(c.border)
        .child(div().text_sm().text_color(c.fg).child(label))
        .child(div().flex_none().child(control))
}

/// Every setting is changed here: in memory, then on disk (`save_settings`).
impl Workspace {
    /// Change the settings with `f`, write them, redraw.
    pub(super) fn change_settings(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Settings),
    ) {
        f(&mut self.settings);
        self.save_settings();
        cx.notify();
    }

    pub(super) fn set_esc_saves(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.esc_saves_edit = on);
    }

    pub(super) fn set_vim_navigation(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.vim_navigation = on);
    }

    pub(super) fn set_terminal_ctrl_clipboard(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(term) = &self.terminal {
            term.view
                .update(cx, |view, cx| view.set_ctrl_clipboard(on, cx));
        }
        self.change_settings(cx, |s| s.terminal_ctrl_clipboard = on);
    }

    pub(super) fn set_restore_tabs(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.restore_tabs = on);
    }

    /// Connections per database (the pool size), kept within
    /// `1..=POOL_SIZE_MAX`; takes effect on the live connection at once.
    pub(super) fn set_pool_size(&mut self, size: usize, cx: &mut Context<Self>) {
        let size = size.clamp(1, skimrow_config::POOL_SIZE_MAX);
        if size == self.settings.pool_size {
            return;
        }
        if let Some(conn) = self.conn {
            self.db.set_pool_size(conn, size);
        }
        self.change_settings(cx, |s| s.pool_size = size);
    }

    /// Settings → the connect timeout (0 = none), from the next connect on.
    pub(super) fn set_connect_timeout(&mut self, secs: u64, cx: &mut Context<Self>) {
        let secs = secs.min(skimrow_config::CONNECT_TIMEOUT_MAX);
        if secs == self.settings.connect_timeout_secs {
            return;
        }
        self.change_settings(cx, |s| s.connect_timeout_secs = secs);
    }

    /// Settings → largest file the Files view opens (MB), kept within
    /// `1..=FILE_SIZE_MAX_MB`. Applies to the next file read.
    pub(super) fn set_max_file_mb(&mut self, mb: u64, cx: &mut Context<Self>) {
        let mb = mb.clamp(1, skimrow_config::FILE_SIZE_MAX_MB);
        if mb == self.settings.max_file_mb {
            return;
        }
        self.change_settings(cx, |s| s.max_file_mb = mb);
    }

    /// Settings → most rows a query run from an editor loads (0 = all).
    /// Applies from the next run.
    pub(super) fn set_max_result_rows(&mut self, rows: u64, cx: &mut Context<Self>) {
        if rows == self.settings.max_result_rows {
            return;
        }
        self.change_settings(cx, |s| s.max_result_rows = rows);
    }

    /// Settings → ask before cancelling a query from its loader.
    pub(super) fn set_confirm_query_cancel(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.confirm_query_cancel = on);
    }

    /// Settings → applying staged edits shows their statements first.
    pub(super) fn set_confirm_apply(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.confirm_apply = on);
    }

    /// Settings → the format the toolbar's Export button saves.
    pub(super) fn set_export_format(
        &mut self,
        fmt: skimrow_config::ExportFormat,
        cx: &mut Context<Self>,
    ) {
        self.change_settings(cx, |s| s.export_format = fmt);
    }

    /// Status bar: show / hide the query log (bottom left).
    pub(super) fn toggle_query_log(&mut self, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.show_query_log = !s.show_query_log);
    }

    /// Status bar: show / hide the messages (bottom right).
    pub(super) fn toggle_messages(&mut self, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.show_messages = !s.show_messages);
    }

    /// Settings → ask before an action drops staged changes.
    pub(super) fn set_confirm_discard(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.confirm_discard_edits = on);
    }

    /// Settings' shell field changed. Takes effect for the next terminal.
    pub(super) fn set_terminal_shell(&mut self, shell: String, cx: &mut Context<Self>) {
        if self.settings.terminal_shell != shell {
            self.change_settings(cx, |s| s.terminal_shell = shell);
        }
    }

    /// Switch the theme live and persist it to settings.json.
    pub(super) fn set_theme(
        &mut self,
        theme: skimrow_config::Theme,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.theme == theme {
            return;
        }
        let mode = match theme {
            skimrow_config::Theme::Light => gpui_component::ThemeMode::Light,
            skimrow_config::Theme::Dark => gpui_component::ThemeMode::Dark,
        };
        super::colors::change_theme(mode, cx);
        if let Some(term) = &self.terminal {
            term.restyle(crate::terminal::TerminalStyle::from_theme(cx), cx);
        }
        self.change_settings(cx, |s| s.theme = theme);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn page(window: gpui::WindowHandle<Workspace>, cx: &mut VisualTestContext) -> SettingsPage {
        window.update(cx, |ws, _, _| ws.settings_page).unwrap()
    }

    #[test]
    fn steps_stop_at_the_ends() {
        assert_eq!(SettingsPage::General.step(-1), SettingsPage::General);
        assert_eq!(SettingsPage::General.step(1), SettingsPage::QueriesData);
        assert_eq!(SettingsPage::About.step(1), SettingsPage::About);
        assert_eq!(SettingsPage::About.step(-1), SettingsPage::Updates);
    }

    /// Opening puts the keys on the category list; Up / Down / Home / End walk
    /// it, a click picks a page, and the dialog reopens where it was left.
    #[gpui::test]
    fn the_list_switches_pages(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        window
            .update(cx, |ws, _, cx| {
                ws.close_modal(cx);
                ws.toggle_settings(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, _| {
                assert!(ws.settings_nav.is_focused(window), "keys on the list");
            })
            .unwrap();
        assert_eq!(page(window, cx), SettingsPage::General);
        cx.simulate_keystrokes("down down");
        assert_eq!(page(window, cx), SettingsPage::Connections);
        cx.simulate_keystrokes("up");
        assert_eq!(page(window, cx), SettingsPage::QueriesData);
        cx.simulate_keystrokes("end down");
        assert_eq!(page(window, cx), SettingsPage::About);
        cx.simulate_keystrokes("home up");
        assert_eq!(page(window, cx), SettingsPage::General);

        let terminal = cx
            .debug_bounds("settings-page-Terminal")
            .expect("list drawn");
        cx.simulate_click(terminal.center(), gpui::Modifiers::none());
        assert_eq!(page(window, cx), SettingsPage::Terminal);

        window
            .update(cx, |ws, _, cx| {
                ws.toggle_settings(cx);
                assert!(!ws.modal_open());
                ws.toggle_settings(cx);
                assert!(ws.is_modal(Modal::Settings));
            })
            .unwrap();
        assert_eq!(page(window, cx), SettingsPage::Terminal, "same page again");
    }

    /// skimrow → About opens the dialog on About, also over another page.
    #[gpui::test]
    fn about_opens_its_page(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                ws.close_modal(cx);
                ws.show_about(cx);
                assert!(ws.is_modal(Modal::Settings));
                assert_eq!(ws.settings_page, SettingsPage::About);
                ws.set_settings_page(SettingsPage::General, cx);
                ws.show_about(cx);
                assert!(ws.is_modal(Modal::Settings), "stays open");
                assert_eq!(ws.settings_page, SettingsPage::About);
            })
            .unwrap();
    }

    /// Every page draws (each builds its own controls).
    #[gpui::test]
    fn every_page_draws(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        for p in SettingsPage::ALL {
            window
                .update(cx, |ws, _, cx| ws.show_settings_page(p, cx))
                .unwrap();
            cx.run_until_parked();
            assert!(cx.debug_bounds("settings-page-General").is_some(), "{p:?}");
        }
    }
}
