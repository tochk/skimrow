//! The bottom panel, left to right: the query log | Messages (the latest
//! status line) | the terminal. The terminal is an entity of its own
//! (`TerminalPanel`): its shell's life, the shells found on this machine,
//! and its pane. Hidden, it keeps running; it goes when its shell exits or
//! the pane's close button ends it.

use super::*;
use gpui::FocusHandle;
use view::section_header;

/// Width of the query log while Messages shares the bottom panel with it.
const LOG_W: gpui::Pixels = px(520.);
/// The query log's / Messages' width beside the terminal.
const SIDE_W: gpui::Pixels = px(360.);

/// The embedded terminal: the running shell (if any), whether its pane shows,
/// and the shells found on this machine for Settings.
pub(super) struct TerminalPanel {
    term: Option<crate::terminal::Terminal>,
    open: bool,
    /// Bumped per spawned shell, so a late "exited" from a replaced one is
    /// ignored.
    gen: u64,
    /// The platform's default shell, once found (off the UI thread: on
    /// Windows it's a PATH scan, which a dead network drive on PATH can stall
    /// for seconds), and the shells Settings' picker offers.
    default_shell: Option<String>,
    shell_choices: Vec<String>,
    /// Where the keyboard goes when the terminal's view goes away under it
    /// (the workspace's fallback focus).
    fallback: FocusHandle,
}

/// What the terminal tells the workspace.
pub(super) enum TerminalEvent {
    /// A line for the status bar ("Terminal exited").
    Status(String),
    /// The shells on this machine are known (Settings' shell field names the
    /// default).
    ShellsFound,
}

impl gpui::EventEmitter<TerminalEvent> for TerminalPanel {}

impl TerminalPanel {
    pub(super) fn new(fallback: FocusHandle, cx: &mut Context<Self>) -> Self {
        let shells = cx.background_spawn(async {
            (
                crate::terminal::default_shell(),
                crate::terminal::shell_choices(),
            )
        });
        cx.spawn(async move |this, cx| {
            let (default, choices) = shells.await;
            this.update(cx, |this, cx| {
                this.default_shell = Some(default);
                this.shell_choices = choices;
                cx.emit(TerminalEvent::ShellsFound);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            term: None,
            open: false,
            gen: 0,
            default_shell: None,
            shell_choices: Vec::new(),
            fallback,
        }
    }

    /// Whether its pane shows.
    pub(super) fn shown(&self) -> bool {
        self.open && self.term.is_some()
    }

    /// Whether the terminal holds the keyboard — the panes' chords are shell
    /// keys there and must be left to it.
    pub(super) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.shown() && self.focus(cx).is_some_and(|f| f.is_focused(window))
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        let term = self.term.as_ref()?;
        Some(term.view.read(cx).focus_handle().clone())
    }

    pub(super) fn default_shell(&self) -> Option<&str> {
        self.default_shell.as_deref()
    }

    pub(super) fn shell_choices(&self) -> &[String] {
        &self.shell_choices
    }

    fn say(&self, message: String, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Status(message));
    }

    /// Start a shell (`shell`: Settings' command line, empty = the default),
    /// or show / hide the running one.
    pub(super) fn toggle(
        &mut self,
        shell: &str,
        ctrl_clipboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focus) = self.focus(cx) else {
            return self.start(shell, ctrl_clipboard, window, cx);
        };
        self.open = !self.open;
        if self.open {
            focus.focus(window, cx);
        } else if focus.is_focused(window) {
            // Its view unmounts: don't leave the keyboard on it.
            self.fallback.focus(window, cx);
        }
        cx.notify();
    }

    fn start(
        &mut self,
        shell: &str,
        ctrl_clipboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let style = crate::terminal::TerminalStyle::from_theme(cx);
        // The default shell as found at startup (`spawn` looks for it itself
        // if that isn't done yet).
        let command = match (shell.trim(), &self.default_shell) {
            ("", Some(default)) => default.clone(),
            (shell, _) => shell.to_string(),
        };
        match crate::terminal::spawn(&command, style, cx) {
            Ok((term, exited)) => {
                self.gen += 1;
                let gen = self.gen;
                cx.spawn(async move |this, cx| {
                    // Sent, or dropped with the watcher: the shell is gone
                    // either way.
                    let _ = exited.await;
                    this.update(cx, |this, cx| this.exited(gen, cx)).ok();
                })
                .detach();
                term.view
                    .update(cx, |view, cx| view.set_ctrl_clipboard(ctrl_clipboard, cx));
                term.view.read(cx).focus_handle().clone().focus(window, cx);
                self.say(format!("Terminal: {}", term.command), cx);
                self.term = Some(term);
                self.open = true;
            }
            Err(e) => {
                let shell = match command.as_str() {
                    "" => crate::terminal::default_shell(),
                    s => s.to_string(),
                };
                self.say(
                    format!("Terminal failed to start {shell}: {e} (shell: Settings)"),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The shell of terminal `gen` exited (typed `exit`, or killed).
    fn exited(&mut self, gen: u64, cx: &mut Context<Self>) {
        if gen != self.gen || self.term.is_none() {
            return;
        }
        self.term = None;
        self.open = false;
        self.say("Terminal exited".into(), cx);
        cx.notify();
    }

    /// The pane's close button: end the shell.
    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus(cx).is_some_and(|f| f.is_focused(window)) {
            self.fallback.focus(window, cx);
        }
        self.term = None;
        self.open = false;
        self.say("Terminal closed".into(), cx);
        cx.notify();
    }

    /// Repaint in the theme's colors (it was switched).
    pub(super) fn restyle(&mut self, cx: &mut Context<Self>) {
        if let Some(term) = &self.term {
            term.restyle(crate::terminal::TerminalStyle::from_theme(cx), cx);
        }
    }

    /// Settings → Ctrl+C / Ctrl+V copy and paste (off: they go to the shell).
    pub(super) fn set_ctrl_clipboard(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(term) = &self.term {
            term.view
                .update(cx, |view, cx| view.set_ctrl_clipboard(on, cx));
        }
    }
}

/// The terminal's pane: what it runs in the header, with a button that ends
/// it; the view itself in the theme's colors (see `terminal.rs`).
impl Render for TerminalPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(term) = &self.term else {
            return div().into_any_element();
        };
        let c = palette(cx);
        let header = section_header("TERMINAL", c)
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(FontWeight::NORMAL)
                    .child(term.command.clone()),
            )
            .child(
                div()
                    .id("terminal-close")
                    .flex_none()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .child(Icon::empty().path("icons/close.svg").xsmall())
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Close terminal (ends the shell)")
                            .build(window, cx)
                    })
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.close(window, cx)),
                    ),
            );
        // The view fills its box with `size_full`; an absolutely inset box has
        // a definite size for those percentages to resolve against at any
        // scale (see the editor-split note in docs/dev/gpui.md).
        let body = div()
            .flex_1()
            .min_h(px(0.))
            .relative()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(term.view.clone()),
            );
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_hidden()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

/// The workspace's side: the terminal's entity wired up, and the panel drawn.
impl Workspace {
    pub(super) fn new_terminal(
        fallback: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalPanel> {
        let terminal = cx.new(|cx| TerminalPanel::new(fallback, cx));
        cx.observe(&terminal, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&terminal, |this, terminal, event: &TerminalEvent, cx| {
            match event {
                TerminalEvent::Status(message) => this.status = message.clone(),
                // Settings' shell field names the default it runs.
                TerminalEvent::ShellsFound => {
                    let Some(default) = terminal.read(cx).default_shell().map(str::to_string)
                    else {
                        return;
                    };
                    let input = this.shell_input.clone();
                    this.with_window(cx, move |_, window, cx| {
                        input.update(cx, |i, cx| i.set_placeholder(default, window, cx));
                    });
                }
            }
            cx.notify();
        })
        .detach();
        terminal
    }

    /// Ctrl+` / the status-bar button: start a terminal, or show / hide the
    /// running one (hidden, its shell keeps running).
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = self.settings.terminal_shell.clone();
        let ctrl_clipboard = self.settings.terminal_ctrl_clipboard;
        self.terminal
            .update(cx, |t, cx| t.toggle(&shell, ctrl_clipboard, window, cx));
    }

    /// Whether the terminal's pane shows.
    pub(super) fn terminal_shown(&self, cx: &App) -> bool {
        self.terminal.read(cx).shown()
    }

    /// Whether the terminal holds the keyboard (see `TerminalPanel::focused`).
    pub(super) fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        self.terminal.read(cx).focused(window, cx)
    }

    /// Whether the bottom panel shows at all: the query log, Messages or the
    /// terminal is toggled on in the status bar.
    pub(super) fn bottom_visible(&self, cx: &App) -> bool {
        self.settings.show_query_log || self.settings.show_messages || self.terminal_shown(cx)
    }

    /// The bottom panel, left to right: query log | messages | terminal. The
    /// last one shown takes the width that's left; the others keep a fixed one.
    pub(super) fn render_bottom(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = palette(cx);
        let terminal = self.terminal_shown(cx).then(|| self.terminal.clone());
        let show_right = self.settings.show_messages;

        let mut log_list = v_flex().p_1().gap(px(1.));
        for e in self.log.entries.iter().rev() {
            let glyph = if e.ok { "✓" } else { "✗" };
            log_list = log_list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(if e.ok { c.fg } else { c.danger })
                    .truncate()
                    .child(format!("{glyph}  {}", oneline(&e.sql))),
            );
        }
        // Next to the right pane it keeps a fixed width; alone it takes the
        // whole panel.
        let log_panel = v_flex()
            .h_full()
            .overflow_hidden()
            .map(|d| {
                if terminal.is_some() {
                    d.w(SIDE_W).flex_none().border_r_1().border_color(c.border)
                } else if show_right {
                    d.w(LOG_W).flex_none().border_r_1().border_color(c.border)
                } else {
                    d.flex_1().min_w(px(0.))
                }
            })
            .child(section_header("QUERY LOG", c))
            .child(
                div()
                    .id("log-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(log_list),
            );

        let right = v_flex()
            .h_full()
            .overflow_hidden()
            .map(|d| {
                if terminal.is_some() {
                    d.w(SIDE_W).flex_none().border_r_1().border_color(c.border)
                } else {
                    d.flex_grow(1.)
                }
            })
            .child(section_header("MESSAGES", c))
            .child(
                div()
                    .id("messages-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(c.fg)
                    .child(self.status.clone()),
            );

        h_flex()
            .size_full()
            .overflow_hidden()
            .bg(c.messages)
            .border_t_1()
            .border_color(c.border)
            .when(self.settings.show_query_log, |d| d.child(log_panel))
            .when(show_right, |d| d.child(right))
            .children(terminal)
    }
}
