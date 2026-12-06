//! The connections dialog: the saved connections' list, and the form that
//! adds or edits one (its state is `conn::ConnForm`).

use super::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::ActiveTheme;
use view::*;

impl Workspace {
    pub(super) fn render_conn_manager(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
}
