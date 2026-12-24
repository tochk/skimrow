//! The application menu, Zed-style: skimrow · File · Edit · View · Connection ·
//! Query · Data · Help.
//!
//! - Windows / Linux: a ☰ button at the title bar's left. Pressing it opens the
//!   first menu and lays the menu names out next to it; while one is open,
//!   pointing at another name (or Left / Right) switches to it. Esc, a click
//!   outside or picking an item closes it, and the names go away again.
//! - macOS: the same menus in the native menu bar (`cx.set_menus`), refreshed
//!   when what they show changes (`sync_native_menus`).
//!
//! - The command palette (Ctrl+Shift+P) lists the same items (`palette_commands`).
//!
//! `Workspace::app_menus` is the one description of all three: every item is an
//! ACTION, so a menu runs the same handler as its key does, and shows that key
//! (looked up in the context it is bound in — the grid's keys are bound on
//! `"Grid"`, which the menu's own focus never is). Enabled / checked states are
//! read from the workspace when a menu opens.
//!
//! Actions go to where the keyboard was before the menu opened (Edit's Copy
//! copies from that text field). The terminal is the exception: the panes'
//! chords hand themselves back to the shell while it has focus, so with the
//! terminal focused only Edit's items go to it, the rest run from the menu.

use super::*;
use gpui::{
    anchored, deferred, Action, DismissEvent, FocusHandle, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, Subscription,
};
use gpui_component::input as text;
use gpui_component::kbd::Kbd;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::Selectable as _;
use std::hash::{Hash, Hasher};

actions!(
    skimrow,
    [
        About,
        CheckForUpdates,
        RestartToUpdate,
        Quit,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        CloseWindow,
        OpenFolder,
        SaveFile,
        ApplyStaged,
        CloseOtherTabs,
        CloseAllTabs,
        NewConnection,
        EditConnection,
        Disconnect,
        Reconnect,
        LightTheme,
        DarkTheme,
        ReleaseNotes,
        ReportIssue,
        OpenRepository,
    ]
);

/// Connection → Switch To: connect to the saved connection with this id.
#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = skimrow, no_json)]
pub struct SwitchConnection {
    pub id: String,
}

/// The menus, in order (`app_menus` builds them in the same one).
pub(super) const MENU_NAMES: [&str; 8] = [
    "skimrow",
    "File",
    "Edit",
    "View",
    "Connection",
    "Query",
    "Data",
    "Help",
];
const EDIT_MENU: usize = 2;

/// The menus' own keys (`keynav::bind_keys` registers them). Quit is Ctrl+Q
/// off macOS, but not in the terminal (a shell key there).
pub(super) fn bind_menu_keys(cx: &mut App) {
    let mut keys = vec![];
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOtherApps, None),
        ]);
    } else {
        keys.push(KeyBinding::new(
            "ctrl-q",
            Quit,
            Some("skimrow && !Terminal"),
        ));
    }
    cx.bind_keys(keys);
    // macOS keeps running with its window closed: Cmd+Q still has to quit.
    cx.on_action(|_: &Quit, cx| cx.quit());
}

/// One line of a menu.
#[derive(Clone)]
pub(super) enum Entry {
    Item(Item),
    Separator,
    Submenu {
        label: SharedString,
        entries: Vec<Entry>,
        disabled: bool,
    },
    /// macOS's Services menu (the system fills it).
    Services,
}

/// A menu item: a label and the action it runs.
pub(super) struct Item {
    pub(super) label: SharedString,
    pub(super) action: Box<dyn Action>,
    /// The action whose keys it shows, when it stands in for another one's
    /// chord (Save File and Apply Changes are both Ctrl+S = `ApplyEdits`).
    pub(super) hint: Option<Box<dyn Action>>,
    /// The key context its keys are bound in (`None` = bound without one).
    pub(super) keys_in: Option<&'static str>,
    pub(super) checked: bool,
    pub(super) disabled: bool,
}

impl Clone for Item {
    fn clone(&self) -> Self {
        Self {
            label: self.label.clone(),
            action: self.action.boxed_clone(),
            hint: self.hint.as_ref().map(|a| a.boxed_clone()),
            keys_in: self.keys_in,
            checked: self.checked,
            disabled: self.disabled,
        }
    }
}

fn item(label: impl Into<SharedString>, action: impl Action) -> Item {
    Item {
        label: label.into(),
        action: Box::new(action),
        hint: None,
        keys_in: None,
        checked: false,
        disabled: false,
    }
}

impl Item {
    fn enabled(mut self, on: bool) -> Self {
        self.disabled = !on;
        self
    }

    fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    fn keys_in(mut self, context: &'static str) -> Self {
        self.keys_in = Some(context);
        self
    }

    fn hint(mut self, action: impl Action) -> Self {
        self.hint = Some(Box::new(action));
        self
    }
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Entry::Item(item)
    }
}

fn submenu(label: &'static str, entries: Vec<Entry>, enabled: bool) -> Entry {
    Entry::Submenu {
        label: label.into(),
        entries,
        disabled: !enabled,
    }
}

/// A menu of the menu bar.
pub(super) struct AppMenu {
    pub(super) name: &'static str,
    pub(super) entries: Vec<Entry>,
}

/// What the keyboard was in when a menu opened, for Edit's items.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum EditFocus {
    /// Nothing that edits text (Edit's items are off).
    #[default]
    None,
    /// A text field or the SQL editor.
    Input,
    /// The terminal (Copy / Paste / Select All are its own).
    Terminal,
}

/// The title bar's menu (Windows / Linux), and what the native one last got.
#[derive(Default)]
pub(super) struct MenuBar {
    /// The open menu (index into `MENU_NAMES`) and its popup.
    open: Option<(usize, Entity<PopupMenu>)>,
    /// Where the keyboard was when the menu opened: it gets it back after.
    restore: Option<FocusHandle>,
    _dismiss: Option<Subscription>,
    /// A digest of the menus last handed to the native menu bar.
    native: Option<u64>,
}

impl MenuBar {
    pub(super) fn open_menu(&self) -> Option<usize> {
        self.open.as_ref().map(|(ix, _)| *ix)
    }
}

impl Workspace {
    /// The menus as they stand: labels, actions, which are on and checked.
    pub(super) fn app_menus(&self, edit: EditFocus, cx: &App) -> Vec<AppMenu> {
        let mac = cfg!(target_os = "macos");
        let tab = self.active_tab(cx);
        let running = tab.is_some_and(|t| t.running);
        let sql = tab.is_some_and(|t| t.runs_sql()) && !running;
        let has_result = tab.is_some_and(|t| !t.headers.is_empty());
        let editable = tab.is_some_and(|t| t.edit_target.is_some()) && !running;
        let grid = tab.is_some_and(|t| t.shows_grid() && t.cursor.is_some());
        let row = editable && tab.is_some_and(|t| t.current_row.is_some());
        let table_tab = tab.filter(|t| matches!(t.kind, TabKind::Table { .. }));
        let (back, more) = table_tab.map_or((false, false), |t| tabs::page_moves(t, cx));
        let plan =
            |analyze: bool| tab.is_some_and(|t| t.plan.is_some() && t.plan_analyze == analyze);
        let vim = self.settings.vim_navigation;
        let grid_keys = if vim { "Grid vim" } else { "Grid" };
        let connected = self.conn(cx).is_some();
        let busy = self.connection.read(cx).busy();
        let current = self.current_entry();

        // skimrow
        let update = match self.update_state(cx) {
            UpdateState::Ready { .. } => item("Restart to Update", RestartToUpdate),
            UpdateState::Checking => item("Checking for Updates…", CheckForUpdates).enabled(false),
            UpdateState::Downloading { .. } => {
                item("Downloading Update…", CheckForUpdates).enabled(false)
            }
            UpdateState::Installing { .. } => {
                item("Installing Update…", CheckForUpdates).enabled(false)
            }
            _ => item("Check for Updates…", CheckForUpdates),
        };
        let mut app = vec![
            item("About skimrow", About).into(),
            update.into(),
            Entry::Separator,
            item("Settings…", ToggleSettings).into(),
            item("Keyboard Shortcuts", ToggleShortcuts).into(),
            item("Command Palette", TogglePalette).into(),
            Entry::Separator,
        ];
        if mac {
            app.extend([
                Entry::Services,
                Entry::Separator,
                item("Hide skimrow", HideApp).into(),
                item("Hide Others", HideOtherApps).into(),
                item("Show All", ShowAllApps).into(),
                Entry::Separator,
            ]);
        }
        app.push(
            item(if mac { "Quit skimrow" } else { "Quit" }, Quit)
                .keys_in("skimrow")
                .into(),
        );

        // File
        let can_save = tab
            .and_then(|t| t.doc().map(|d| t.file_needs_save() && !d.saving))
            .unwrap_or(false);
        let mut file = vec![
            item("New Query", NewQueryTab).into(),
            item("Scratch", ToggleScratch).into(),
            Entry::Separator,
            item("Open Folder…", OpenFolder)
                .enabled(self.conn_key.is_some())
                .into(),
            item("Save File", SaveFile)
                .hint(ApplyEdits)
                .enabled(can_save)
                .into(),
            Entry::Separator,
            item("Export Result…", ExportResult)
                .enabled(has_result)
                .into(),
            item("Copy Result as TSV", CopyResult)
                .enabled(has_result)
                .into(),
            Entry::Separator,
            item("Close Tab", CloseTab).enabled(tab.is_some()).into(),
            item("Close Other Tabs", CloseOtherTabs)
                .enabled(tab.is_some() && self.tabs.len() > 1)
                .into(),
            item("Close All Tabs", CloseAllTabs)
                .enabled(!self.tabs.is_empty())
                .into(),
        ];
        if !mac {
            file.extend([Entry::Separator, item("Close Window", CloseWindow).into()]);
        }

        // Edit: the focused text field's (or the terminal's) own actions.
        let input = edit == EditFocus::Input;
        let term = edit == EditFocus::Terminal;
        let clip = |label: &'static str, field: Item, terminal: Option<Item>| -> Entry {
            match terminal {
                Some(t) if term => Item {
                    label: label.into(),
                    ..t
                }
                .into(),
                _ => Item {
                    label: label.into(),
                    ..field
                }
                .enabled(input)
                .into(),
            }
        };
        let field = |action: Box<dyn Action>| Item {
            label: SharedString::default(),
            action,
            hint: None,
            keys_in: Some("Input"),
            checked: false,
            disabled: false,
        };
        let terminal = |action: Box<dyn Action>| Item {
            keys_in: Some("Terminal"),
            ..field(action)
        };
        let edit_menu = vec![
            clip("Undo", field(Box::new(text::Undo)), None),
            clip("Redo", field(Box::new(text::Redo)), None),
            Entry::Separator,
            clip("Cut", field(Box::new(text::Cut)), None),
            clip(
                "Copy",
                field(Box::new(text::Copy)),
                Some(terminal(Box::new(TerminalCopy))),
            ),
            clip(
                "Paste",
                field(Box::new(text::Paste)),
                Some(terminal(Box::new(TerminalPaste))),
            ),
            clip(
                "Select All",
                field(Box::new(text::SelectAll)),
                Some(terminal(Box::new(TerminalSelectAll))),
            ),
            Entry::Separator,
            clip("Find", field(Box::new(text::Search)), None),
            clip("Replace", field(Box::new(text::Replace)), None),
            Entry::Separator,
            item("Format SQL", FormatSql)
                .enabled(
                    sql && !term && tab.is_some_and(|t| !matches!(t.kind, TabKind::Table { .. })),
                )
                .into(),
        ];

        // View
        let schema_view = self.sidebar == SidebarView::Schema;
        let theme = self.settings.theme;
        let view = vec![
            submenu(
                "Sidebar",
                vec![
                    item("Schema", FocusTree).checked(schema_view).into(),
                    item("Files", FocusFiles).checked(!schema_view).into(),
                ],
                true,
            ),
            Entry::Separator,
            item("Query Log", ToggleQueryLog)
                .checked(self.settings.show_query_log)
                .into(),
            item("Messages", ToggleMessages)
                .checked(self.settings.show_messages)
                .into(),
            item("Terminal", ToggleTerminal)
                .checked(self.terminal_shown(cx))
                .into(),
            Entry::Separator,
            submenu(
                "Focus",
                vec![
                    item("Editor / Filter", FocusEditor)
                        .enabled(tab.is_some())
                        .into(),
                    item("Result Grid", FocusGrid)
                        .enabled(tab.is_some_and(|t| t.shows_grid()))
                        .into(),
                ],
                tab.is_some(),
            ),
            item("Next Tab", NextTab)
                .enabled(self.tabs.len() > 1)
                .into(),
            item("Previous Tab", PrevTab)
                .enabled(self.tabs.len() > 1)
                .into(),
            Entry::Separator,
            submenu(
                "Theme",
                vec![
                    item("Light", LightTheme)
                        .checked(theme == skimrow_config::Theme::Light)
                        .into(),
                    item("Dark", DarkTheme)
                        .checked(theme == skimrow_config::Theme::Dark)
                        .into(),
                ],
                true,
            ),
        ];

        // Connection
        let saved: Vec<Entry> = self
            .settings
            .connections
            .iter()
            .map(|entry| {
                let on = busy && self.conn_key.as_deref() == Some(entry.id.as_str());
                item(
                    entry.name.clone(),
                    SwitchConnection {
                        id: entry.id.clone(),
                    },
                )
                .checked(on)
                .into()
            })
            .collect();
        let any_saved = !saved.is_empty();
        let connection = vec![
            submenu("Switch To", saved, any_saved),
            item("Manage Connections…", ToggleConnections).into(),
            item("New Connection…", NewConnection).into(),
            item("Edit Current Connection…", EditConnection)
                .enabled(current.is_some())
                .into(),
            Entry::Separator,
            item("Reconnect", Reconnect)
                .enabled(!busy && self.conn_cfg(cx).is_some())
                .into(),
            item("Disconnect", Disconnect).enabled(busy).into(),
            Entry::Separator,
            item("Refresh Schemas", RefreshSchemas)
                .enabled(connected)
                .into(),
        ];

        // Query
        let query = vec![
            item("Run", RunQuery).enabled(sql).into(),
            item("Stop", CancelQuery).enabled(running).into(),
            Entry::Separator,
            item("Explain", ExplainQuery)
                .enabled(sql)
                .checked(plan(false))
                .into(),
            item("Explain Analyze", ExplainAnalyze)
                .enabled(sql)
                .checked(plan(true))
                .into(),
            Entry::Separator,
            item("Refresh Data", RefreshData)
                .enabled(tab.is_some_and(|t| t.base_sql.is_some()) && !running)
                .into(),
        ];

        // Data: the active tab's grid and its staged changes.
        let pages = vec![
            item("First Page", PageFirst).enabled(back).into(),
            item("Previous Page", PagePrev).enabled(back).into(),
            item("Next Page", PageNext).enabled(more).into(),
            item("Last Page", PageLast).enabled(more).into(),
        ];
        let data = vec![
            item("Apply Changes", ApplyStaged)
                .hint(ApplyEdits)
                .enabled(tab.is_some_and(|t| t.edits.has_changes()) && !running)
                .into(),
            item("Undo Change", UndoEdit)
                .keys_in("skimrow")
                .enabled(tab.is_some_and(|t| t.can_undo()) && !running)
                .into(),
            item("Redo Change", RedoEdit)
                .keys_in("skimrow")
                .enabled(tab.is_some_and(|t| t.can_redo()) && !running)
                .into(),
            Entry::Separator,
            item("Add Row", GridAddRow)
                .keys_in(grid_keys)
                .enabled(editable)
                .into(),
            item("Duplicate Rows", GridDuplicateRow)
                .keys_in(grid_keys)
                .enabled(row)
                .into(),
            item("Remove Rows", GridRemoveRows)
                .keys_in(grid_keys)
                .enabled(row)
                .into(),
            Entry::Separator,
            item("Edit Cell", GridEdit)
                .keys_in(grid_keys)
                .enabled(grid && editable)
                .into(),
            item("Edit in Value Pane", GridEditPane)
                .keys_in(grid_keys)
                .enabled(grid && editable)
                .into(),
            item("Copy Cell", GridCopyCell)
                .keys_in(grid_keys)
                .enabled(grid)
                .into(),
            item("Paste into Cell", GridPasteCell)
                .keys_in(grid_keys)
                .enabled(grid && editable)
                .into(),
            item("Set Cell to NULL", GridSetNull)
                .keys_in(grid_keys)
                .enabled(grid && editable)
                .into(),
            Entry::Separator,
            submenu("Page", pages, table_tab.is_some()),
        ];

        // Help
        let mut help = vec![
            item("Keyboard Shortcuts", ToggleShortcuts).into(),
            Entry::Separator,
            item("Release Notes", ReleaseNotes).into(),
            item("Report an Issue", ReportIssue).into(),
            item("View on GitHub", OpenRepository).into(),
        ];
        if !mac {
            help.extend([Entry::Separator, item("About skimrow", About).into()]);
        }

        let entries = [app, file, edit_menu, view, connection, query, data, help];
        MENU_NAMES
            .into_iter()
            .zip(entries)
            .map(|(name, entries)| AppMenu { name, entries })
            .collect()
    }

    /// The command palette's commands: every menu item that is enabled now,
    /// named by its way through the menus ("Query › Run"), once each. Edit's
    /// text-field items stay out (they would act on the palette's own input).
    pub(super) fn palette_commands(&self, cx: &App) -> Vec<(SharedString, Item)> {
        fn walk(path: &str, entries: Vec<Entry>, out: &mut Vec<(SharedString, Item)>) {
            for entry in entries {
                match entry {
                    Entry::Item(item) if !item.disabled => {
                        let seen = out
                            .iter()
                            .any(|(_, other)| other.action.partial_eq(item.action.as_ref()));
                        if !seen {
                            out.push((format!("{path} › {}", item.label).into(), item));
                        }
                    }
                    Entry::Submenu {
                        label,
                        entries,
                        disabled: false,
                    } => walk(&format!("{path} › {label}"), entries, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        for menu in self.app_menus(EditFocus::None, cx) {
            walk(menu.name, menu.entries, &mut out);
        }
        out
    }

    /// The palette's commands that match what's typed in it.
    pub(super) fn palette_matches(&self, cx: &App) -> Vec<(SharedString, Item)> {
        let query = self.palette_input.read(cx).value().to_lowercase();
        self.palette_commands(cx)
            .into_iter()
            .filter(|(label, _)| query.is_empty() || label.to_lowercase().contains(&query))
            .collect()
    }

    /// Highlight the palette's `ix`th match (kept within the list), scrolled
    /// into view.
    pub(super) fn palette_select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let n = self.palette_matches(cx).len();
        let Some(Modal::Palette { selected }) = &mut self.modal else {
            return;
        };
        *selected = ix.min(n.saturating_sub(1));
        self.palette_scroll.scroll_to_item(*selected);
        cx.notify();
    }

    /// Up / Down in the palette: the previous / next match.
    pub(super) fn palette_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(Modal::Palette { selected }) = self.modal else {
            return;
        };
        let to = if down {
            selected + 1
        } else {
            selected.saturating_sub(1)
        };
        self.palette_select(to, cx);
    }

    /// Enter in the palette: run the highlighted match.
    pub(super) fn run_palette_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Palette { selected }) = self.modal else {
            return;
        };
        if let Some((_, item)) = self.palette_matches(cx).into_iter().nth(selected) {
            self.run_palette_command(item.action, window, cx);
        }
    }

    /// Run a palette command: close the palette, then dispatch its action as
    /// a key or a menu would (its handler checks that no dialog is up). From
    /// the workspace's own focus target, whatever has the keyboard: a click
    /// on the list can leave nothing focused, and an action dispatched from
    /// nowhere never reaches the workspace's handlers.
    pub(super) fn run_palette_command(
        &mut self,
        action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_modal(cx);
        let target = self.root_focus.clone();
        window.defer(cx, move |window, cx| {
            target.dispatch_action(action.as_ref(), window, cx)
        });
    }

    /// The saved entry of the connection the workspace is on (or was last
    /// on), by index.
    fn current_entry(&self) -> Option<usize> {
        let key = self.conn_key.as_deref()?;
        self.settings.connections.iter().position(|c| c.id == key)
    }

    /// What `focus` can edit — asked of the frame drawn before the menu, so
    /// it holds while the menu has the keyboard.
    fn edit_focus(&self, focus: Option<&FocusHandle>, window: &Window) -> EditFocus {
        let Some(focus) = focus else {
            return EditFocus::None;
        };
        if window.is_action_available_in(&text::Copy, focus) {
            EditFocus::Input
        } else if window.is_action_available_in(&TerminalCopy, focus) {
            EditFocus::Terminal
        } else {
            EditFocus::None
        }
    }

    // ---- the title bar's menu (Windows / Linux) ----------------------------

    /// The ☰ button, and the menu names while a menu is open.
    pub(super) fn render_app_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.app_menu.open.as_ref();
        let hamburger = Button::new("app-menu")
            .ghost()
            .small()
            .compact()
            .tab_stop(false)
            .icon(Icon::empty().path("icons/menu.svg"))
            .selected(open.is_some())
            .disabled(self.modal_open())
            .when(open.is_none(), |b| b.tooltip("Menu"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if this.app_menu.open.is_some() {
                        this.close_app_menu(window, cx);
                    } else {
                        this.open_app_menu(0, window, cx);
                    }
                }),
            );
        let mut bar = h_flex()
            .id("app-menu-bar")
            .flex_shrink_0()
            .h_full()
            .items_center()
            .gap_0p5()
            .pl_1()
            .child(div().debug_selector(|| "app-menu".into()).child(hamburger))
            // Left / Right the popup didn't use (no submenu there): the next
            // menu over.
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let Some(ix) = this.app_menu.open_menu() else {
                    return;
                };
                if ev.keystroke.modifiers.modified() {
                    return;
                }
                let n = MENU_NAMES.len();
                let to = match ev.keystroke.key.as_str() {
                    "left" => (ix + n - 1) % n,
                    "right" => (ix + 1) % n,
                    _ => return,
                };
                cx.stop_propagation();
                this.open_app_menu(to, window, cx);
            }));
        if let Some((open_ix, popup)) = open {
            for (ix, name) in MENU_NAMES.into_iter().enumerate() {
                let shown = (*open_ix == ix).then(|| popup.clone());
                bar = bar.child(Self::menu_title(ix, name, shown, cx));
            }
        }
        bar
    }

    /// One menu's name in the bar, with its popup under it while it's open.
    fn menu_title(
        ix: usize,
        name: &'static str,
        popup: Option<Entity<PopupMenu>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(("app-menu-title", ix))
            .debug_selector(move || format!("app-menu-{name}"))
            .relative()
            .child(
                Button::new(("app-menu-name", ix))
                    .ghost()
                    .small()
                    .compact()
                    .tab_stop(false)
                    .label(name)
                    .selected(popup.is_some())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            if this.app_menu.open_menu() == Some(ix) {
                                this.close_app_menu(window, cx);
                            } else {
                                this.open_app_menu(ix, window, cx);
                            }
                        }),
                    ),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                let open = this.app_menu.open_menu();
                if *hovered && open.is_some() && open != Some(ix) {
                    this.open_app_menu(ix, window, cx);
                }
            }))
            .children(popup.map(|popup| {
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(div().occlude().top_1().child(popup)),
                )
            }))
    }

    /// Open menu `ix` (in place of the one that's open, if any).
    pub(super) fn open_app_menu(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_open() || ix >= MENU_NAMES.len() {
            return;
        }
        // Switching menus keeps where the keyboard was before the first.
        let restore = match self.app_menu.open {
            Some(_) => self.app_menu.restore.clone(),
            None => window.focused(cx),
        };
        let edit = self.edit_focus(restore.as_ref(), window);
        let Some(menu) = self.app_menus(edit, cx).into_iter().nth(ix) else {
            return;
        };
        let target = restore
            .clone()
            .filter(|_| edit != EditFocus::Terminal || ix == EDIT_MENU);
        let popup = PopupMenu::build(window, cx, move |popup, window, cx| {
            let popup = match target {
                Some(focus) => popup.action_context(focus),
                None => popup,
            };
            fill(popup.min_w(px(220.)), menu.entries, window, cx)
        });
        let dismiss = cx.subscribe_in(
            &popup,
            window,
            |this, popup, _: &DismissEvent, window, cx| {
                if this.app_menu.open.as_ref().is_some_and(|(_, p)| p == popup) {
                    this.close_app_menu(window, cx);
                }
            },
        );
        popup.focus_handle(cx).focus(window, cx);
        self.app_menu.open = Some((ix, popup));
        self.app_menu.restore = restore;
        self.app_menu._dismiss = Some(dismiss);
        cx.notify();
    }

    /// Close the open menu; the keyboard goes back where it was, unless what
    /// the menu ran moved it on purpose.
    pub(super) fn close_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, popup)) = self.app_menu.open.take() else {
            return;
        };
        self.app_menu._dismiss = None;
        let restore = self.app_menu.restore.take();
        let left_on_menu =
            popup.focus_handle(cx).contains_focused(window, cx) || window.focused(cx).is_none();
        if let Some(focus) = restore.filter(|_| left_on_menu) {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    // ---- the native menu bar (macOS) ----------------------------------------

    /// Hand the menus to the native menu bar when what they show changed
    /// (called from `render`). macOS only — and tests, which check the menus
    /// the test platform got.
    pub(super) fn sync_native_menus(&mut self, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "macos", test)) {
            return;
        }
        let menus = self.app_menus(EditFocus::Input, cx);
        let digest = digest(&menus);
        if self.app_menu.native == Some(digest) {
            return;
        }
        self.app_menu.native = Some(digest);
        cx.set_menus(native_menus(menus));
    }

    // ---- what the items do ---------------------------------------------------

    /// skimrow → About: Settings, on its About page.
    pub(super) fn show_about(&mut self, cx: &mut Context<Self>) {
        self.show_settings_page(SettingsPage::About, cx);
    }

    /// Connection → New Connection…: the connections dialog's add form.
    fn new_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_modal(Modal::Connections, cx);
        self.show_add_form(window, cx);
    }

    /// Connection → Edit Current Connection…: its form, filled in.
    fn edit_current_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.current_entry() else {
            return;
        };
        self.show_modal(Modal::Connections, cx);
        self.show_edit_form(idx, window, cx);
    }

    /// Connection → Switch To: connect to saved connection `id` (not again
    /// to the one it's on).
    fn switch_to(&mut self, id: &str, cx: &mut Context<Self>) {
        let on = self.connection.read(cx).busy();
        if on && self.conn_key.as_deref() == Some(id) {
            return;
        }
        if let Some(idx) = self.settings.connections.iter().position(|c| c.id == id) {
            self.connect_saved(idx, cx);
        }
    }

    /// The handlers of the menus' own actions (the rest are the panes').
    pub(super) fn menu_actions(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        // Act on the panes, which a dialog covers (the native menus stay
        // usable while one is up).
        macro_rules! pane {
            ($action:ty, |$this:ident, $window:ident, $cx:ident| $body:expr) => {
                cx.listener(|$this, _: &$action, $window, $cx| {
                    if !$this.modal_open() {
                        $body
                    }
                })
            };
        }
        root.on_action(cx.listener(|this, _: &About, _, cx| this.show_about(cx)))
            .on_action(
                cx.listener(|this, _: &CheckForUpdates, _, cx| this.check_for_updates(true, cx)),
            )
            .on_action(cx.listener(|this, _: &RestartToUpdate, window, cx| {
                this.request_update_restart(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|_, _: &HideApp, _, cx| cx.hide()))
            .on_action(cx.listener(|_, _: &HideOtherApps, _, cx| cx.hide_other_apps()))
            .on_action(cx.listener(|_, _: &ShowAllApps, _, cx| cx.unhide_other_apps()))
            .on_action(pane!(OpenFolder, |this, _window, cx| this.open_folder(cx)))
            .on_action(pane!(SaveFile, |this, window, cx| this
                .save_active_file(window, cx)))
            .on_action(pane!(ApplyStaged, |this, _window, cx| {
                if let Some(id) = this.active_id(cx) {
                    this.request_apply(id, cx)
                }
            }))
            .on_action(pane!(CloseOtherTabs, |this, _window, cx| {
                if let Some(id) = this.active_id(cx) {
                    this.close_other_tabs(id, cx)
                }
            }))
            .on_action(pane!(CloseAllTabs, |this, _window, cx| this.close_all_tabs(cx)))
            .on_action(
                cx.listener(|this, _: &NewConnection, window, cx| this.new_connection(window, cx)),
            )
            .on_action(cx.listener(|this, _: &EditConnection, window, cx| {
                this.edit_current_connection(window, cx)
            }))
            .on_action(pane!(Disconnect, |this, _window, cx| this.disconnect(cx)))
            .on_action(pane!(Reconnect, |this, _window, cx| {
                if !this.connection.read(cx).busy() {
                    this.connect_or_refresh(cx)
                }
            }))
            .on_action(cx.listener(|this, action: &SwitchConnection, _, cx| {
                if !this.modal_open() {
                    this.switch_to(&action.id, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &LightTheme, window, cx| {
                this.set_theme(skimrow_config::Theme::Light, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DarkTheme, window, cx| {
                this.set_theme(skimrow_config::Theme::Dark, window, cx)
            }))
            .on_action(cx.listener(|_, _: &ReleaseNotes, _, cx| open_repo(cx, "/releases")))
            .on_action(cx.listener(|_, _: &ReportIssue, _, cx| open_repo(cx, "/issues/new")))
            .on_action(cx.listener(|_, _: &OpenRepository, _, cx| open_repo(cx, "")))
    }
}

/// A page of the project's GitHub repository, in the browser.
fn open_repo(cx: &mut App, path: &str) {
    cx.open_url(&format!("{}{path}", crate::build_info::REPOSITORY));
}

/// `entries` into `menu` as its items.
fn fill(
    mut menu: PopupMenu,
    entries: Vec<Entry>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for entry in entries {
        menu = match entry {
            Entry::Separator => menu.separator(),
            Entry::Services => menu,
            Entry::Item(item) => menu.item(popup_item(item, window)),
            Entry::Submenu {
                label,
                entries,
                disabled,
            } => {
                let sub = PopupMenu::build(window, cx, move |sub, window, cx| {
                    fill(sub.min_w(px(180.)), entries, window, cx)
                });
                menu.item(PopupMenuItem::submenu(label, sub).disabled(disabled))
            }
        };
    }
    menu
}

/// A menu item that shows its key the way the toolbar's tooltips do: looked
/// up in the context it's bound in, not the menu's own.
fn popup_item(item: Item, window: &Window) -> PopupMenuItem {
    let keys = key_hint(
        item.hint.as_deref().unwrap_or(item.action.as_ref()),
        item.keys_in,
        window,
    );
    let label = item.label;
    PopupMenuItem::element(move |_, _| {
        h_flex()
            .w_full()
            .gap_3()
            .items_center()
            .justify_between()
            .child(label.clone())
            .children(keys.clone())
    })
    .action(item.action)
    .checked(item.checked)
    .disabled(item.disabled)
}

/// The key `action` is bound to in `context` (or without one), as a menu
/// shows it.
pub(super) fn key_hint(action: &dyn Action, context: Option<&str>, window: &Window) -> Option<Kbd> {
    let key = key_for(action, context, window)?;
    Some(
        Kbd::new(key)
            .p_0()
            .flex_nowrap()
            .border_0()
            .bg(gpui::transparent_white()),
    )
}

/// The first keystroke of `action`'s highest-precedence binding in
/// `context` (`None` = among those bound without one).
fn key_for(action: &dyn Action, context: Option<&str>, window: &Window) -> Option<gpui::Keystroke> {
    let context = match context {
        Some(context) => gpui::KeyContext::parse(context).ok()?,
        None => gpui::KeyContext::default(),
    };
    let binding = window.highest_precedence_binding_for_action_in_context(action, context)?;
    use gpui::AsKeystroke as _;
    Some(binding.keystrokes().first()?.as_keystroke().clone())
}

/// The menus as gpui's native menu bar takes them.
fn native_menus(menus: Vec<AppMenu>) -> Vec<gpui::Menu> {
    menus
        .into_iter()
        .map(|m| gpui::Menu {
            name: m.name.into(),
            items: native_items(m.entries),
            disabled: false,
        })
        .collect()
}

fn native_items(entries: Vec<Entry>) -> Vec<gpui::MenuItem> {
    entries
        .into_iter()
        .map(|entry| match entry {
            Entry::Separator => gpui::MenuItem::separator(),
            Entry::Services => {
                gpui::MenuItem::os_submenu("Services", gpui::SystemMenuType::Services)
            }
            Entry::Submenu {
                label,
                entries,
                disabled,
            } => gpui::MenuItem::submenu(gpui::Menu {
                name: label,
                items: native_items(entries),
                disabled,
            }),
            Entry::Item(item) => gpui::MenuItem::Action {
                name: item.label,
                action: item.action,
                os_action: None,
                checked: item.checked,
                disabled: item.disabled,
            },
        })
        .collect()
}

/// A digest of everything the menus show, to skip handing the native menu
/// bar the same menus again.
fn digest(menus: &[AppMenu]) -> u64 {
    fn entries(h: &mut impl Hasher, list: &[Entry]) {
        for entry in list {
            match entry {
                Entry::Separator => 0u8.hash(h),
                Entry::Services => 1u8.hash(h),
                Entry::Item(item) => {
                    2u8.hash(h);
                    item.label.hash(h);
                    item.action.name().hash(h);
                    (item.checked, item.disabled).hash(h);
                }
                Entry::Submenu {
                    label,
                    entries: sub,
                    disabled,
                } => {
                    3u8.hash(h);
                    label.hash(h);
                    disabled.hash(h);
                    entries(h, sub);
                    4u8.hash(h);
                }
            }
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for menu in menus {
        menu.name.hash(&mut h);
        entries(&mut h, &menu.entries);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// Every item's action in `entries`, submenus included.
    fn actions_in(entries: &[Entry], out: &mut Vec<Box<dyn Action>>) {
        for entry in entries {
            match entry {
                Entry::Item(item) => out.push(item.action.boxed_clone()),
                Entry::Submenu { entries, .. } => actions_in(entries, out),
                Entry::Separator | Entry::Services => {}
            }
        }
    }

    /// The item labelled `label` in `menu` (submenus included).
    fn find<'a>(entries: &'a [Entry], label: &str) -> Option<&'a Item> {
        entries.iter().find_map(|entry| match entry {
            Entry::Item(item) if item.label.as_ref() == label => Some(item),
            Entry::Submenu { entries, .. } => find(entries, label),
            _ => None,
        })
    }

    fn menu_item(ws: &Workspace, edit: EditFocus, menu: &str, label: &str, cx: &App) -> Item {
        let menus = ws.app_menus(edit, cx);
        let menu = menus.iter().find(|m| m.name == menu).expect(menu);
        find(&menu.entries, label)
            .unwrap_or_else(|| panic!("{label} not in {}", menu.name))
            .clone()
    }

    /// A workspace drawn once, its startup dialog closed.
    fn drawn(cx: &mut TestAppContext) -> (gpui::WindowHandle<Workspace>, VisualTestContext) {
        let window = new_workspace(cx);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut vcx, |ws, _, cx| ws.close_modal(cx))
            .unwrap();
        vcx.run_until_parked();
        (window, vcx)
    }

    #[gpui::test]
    fn menus_come_in_the_bars_order(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                let names: Vec<_> = ws
                    .app_menus(EditFocus::None, cx)
                    .iter()
                    .map(|m| m.name)
                    .collect();
                assert_eq!(names, MENU_NAMES);
            })
            .unwrap();
    }

    /// Every item runs something: its action has a handler on the way up
    /// from the workspace. (Edit's text and terminal actions are the text
    /// fields' and the terminal's own.)
    #[gpui::test]
    fn every_item_reaches_a_handler(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        window
            .update(&mut cx, |ws, window, cx| {
                let mut all = vec![];
                for menu in ws.app_menus(EditFocus::None, cx) {
                    actions_in(&menu.entries, &mut all);
                }
                assert!(all.len() > 50, "{} items", all.len());
                for action in all {
                    let name = action.name();
                    if name.starts_with("input::") || name.starts_with("skimrow::Terminal") {
                        continue;
                    }
                    assert!(
                        window.is_action_available(action.as_ref(), cx),
                        "nothing handles {name}"
                    );
                }
            })
            .unwrap();
    }

    /// The menus show the same keys as the toolbar: the grid's from its own
    /// context, Save File / Apply Changes as Ctrl+S.
    #[gpui::test]
    fn items_show_their_keys(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        cx.update(|_, cx| bind_keys(cx));
        window
            .update(&mut cx, |ws, window, cx| {
                let shown = |menu: &str, label: &str| {
                    let item = menu_item(ws, EditFocus::Input, menu, label, cx);
                    let action = item.hint.as_deref().unwrap_or(item.action.as_ref());
                    key_for(action, item.keys_in, window).map(|k| Kbd::format(&k))
                };
                let spelled =
                    |keys: &'static str| Some(Kbd::format(&gpui::Keystroke::parse(keys).unwrap()));
                assert_eq!(shown("File", "Save File"), spelled(primary!("s")));
                assert_eq!(shown("Data", "Apply Changes"), spelled(primary!("s")));
                assert_eq!(shown("File", "New Query"), spelled(primary!("n")));
                assert_eq!(shown("Query", "Explain"), spelled("f7"));
                assert_eq!(
                    shown(
                        "skimrow",
                        if cfg!(target_os = "macos") {
                            "Quit skimrow"
                        } else {
                            "Quit"
                        }
                    ),
                    spelled(primary!("q"))
                );
                assert_eq!(
                    shown("Data", "Add Row"),
                    spelled(if cfg!(target_os = "macos") {
                        "cmd-i"
                    } else {
                        "insert"
                    })
                );
                assert_eq!(shown("Data", "Copy Cell"), spelled(primary!("c")));
                assert_eq!(shown("Data", "Undo Change"), spelled(primary!("z")));
                assert_eq!(shown("Edit", "Copy"), spelled(primary!("c")));
            })
            .unwrap();
    }

    /// Edit's items act on what had the keyboard: a text field's own, the
    /// terminal's clipboard, or nothing.
    #[gpui::test]
    fn edit_menu_follows_the_focus(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                let copy = |edit| menu_item(ws, edit, "Edit", "Copy", cx);
                assert!(copy(EditFocus::None).disabled);
                let field = copy(EditFocus::Input);
                assert!(!field.disabled);
                assert_eq!(field.action.name(), "input::Copy");
                let term = copy(EditFocus::Terminal);
                assert!(!term.disabled);
                assert_eq!(term.action.name(), TerminalCopy.name());
                // The terminal can't cut or undo.
                assert!(menu_item(ws, EditFocus::Terminal, "Edit", "Cut", cx).disabled);
                assert!(menu_item(ws, EditFocus::Terminal, "Edit", "Undo", cx).disabled);
            })
            .unwrap();
    }

    /// Items are on only when they can do something, and checked when on.
    #[gpui::test]
    fn items_follow_the_state(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let on = |ws: &Workspace, menu: &str, label: &str, cx: &App| {
                    !menu_item(ws, EditFocus::None, menu, label, cx).disabled
                };
                assert!(!on(ws, "Query", "Run", cx));
                assert!(!on(ws, "File", "Close Tab", cx));
                assert!(!on(ws, "Connection", "Disconnect", cx));
                assert!(!on(ws, "Data", "Apply Changes", cx));
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 3, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                assert!(on(ws, "Query", "Run", cx));
                assert!(on(ws, "File", "Close Tab", cx));
                assert!(on(ws, "Data", "Add Row", cx));
                assert!(!on(ws, "Query", "Stop", cx));
                ws.tab_mut(id, cx).unwrap().running = true;
                assert!(on(ws, "Query", "Stop", cx));
                assert!(!on(ws, "Query", "Run", cx));
                assert!(!on(ws, "Data", "Add Row", cx));
                let checked = |ws: &Workspace, label: &str, cx: &App| {
                    menu_item(ws, EditFocus::None, "View", label, cx).checked
                };
                let log = ws.settings.show_query_log;
                assert_eq!(checked(ws, "Query Log", cx), log);
                ws.toggle_query_log(cx);
                assert_eq!(checked(ws, "Query Log", cx), !log);
                assert!(checked(ws, "Schema", cx) && !checked(ws, "Files", cx));
            })
            .unwrap();
    }

    /// ☰ opens the first menu and shows the names; pointing at another name
    /// or Right switches; Esc closes it and the keyboard goes back. (The ☰
    /// bar is Windows / Linux only: macOS's menus are native.)
    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn hamburger_opens_and_switches_menus(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        let open = |cx: &mut VisualTestContext| {
            window
                .update(cx, |ws, _, _| ws.app_menu.open_menu())
                .unwrap()
        };
        assert!(cx.debug_bounds("app-menu-File").is_none(), "names hidden");
        let burger = cx.debug_bounds("app-menu").expect("☰ drawn");
        cx.simulate_click(burger.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&mut cx), Some(0));
        let file = cx.debug_bounds("app-menu-File").expect("names shown");
        cx.simulate_mouse_move(file.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&mut cx), Some(1));
        cx.simulate_keystrokes("right");
        cx.run_until_parked();
        assert_eq!(open(&mut cx), Some(2));
        cx.simulate_keystrokes("left left left");
        cx.run_until_parked();
        assert_eq!(open(&mut cx), Some(MENU_NAMES.len() - 1), "wraps around");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(open(&mut cx), None);
        assert!(cx.debug_bounds("app-menu-File").is_none());
        window
            .update(&mut cx, |ws, window, _| {
                assert!(ws.root_focus.is_focused(window), "focus is back")
            })
            .unwrap();
        // A press on the open menu's own name closes it.
        cx.simulate_click(burger.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let name = cx.debug_bounds("app-menu-skimrow").expect("names shown");
        cx.simulate_click(name.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&mut cx), None);
    }

    /// Picking an item runs its action and closes the menu (the ☰ bar's
    /// popups: Windows / Linux).
    #[cfg(not(target_os = "macos"))]
    #[gpui::test]
    fn picking_an_item_runs_it(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        window
            .update(&mut cx, |ws, window, cx| ws.open_app_menu(1, window, cx))
            .unwrap();
        cx.run_until_parked();
        // File's first item: New Query.
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        window
            .update(&mut cx, |ws, _, _| {
                assert_eq!(ws.app_menu.open_menu(), None);
                assert_eq!(ws.tabs.len(), 1);
            })
            .unwrap();
    }

    /// The palette lists the menus' items that are on now, each once, and
    /// runs one as its menu would.
    #[gpui::test]
    fn the_palette_runs_the_menus_items(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        window
            .update(&mut cx, |ws, window, cx| {
                let labels = |ws: &Workspace, cx: &App| -> Vec<String> {
                    ws.palette_commands(cx)
                        .into_iter()
                        .map(|(label, _)| label.to_string())
                        .collect()
                };
                let before = labels(ws, cx);
                assert!(before.contains(&"File › New Query".to_string()));
                assert!(
                    !before.contains(&"Query › Run".to_string()),
                    "no tab to run"
                );
                assert!(!before.iter().any(|l| l.starts_with("Edit › Copy")));
                let shortcuts = before.iter().filter(|l| l.ends_with("Keyboard Shortcuts"));
                assert_eq!(shortcuts.count(), 1, "in two menus, listed once");

                ws.open_query_tab(window, cx);
                assert!(labels(ws, cx).contains(&"Query › Run".to_string()));

                ws.toggle_palette(window, cx);
                let (_, log) = ws
                    .palette_commands(cx)
                    .into_iter()
                    .find(|(label, _)| label.as_ref() == "View › Query Log")
                    .unwrap();
                ws.run_palette_command(log.action, window, cx);
                assert!(!ws.modal_open());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |ws, _, _| {
                assert_eq!(
                    ws.settings.show_query_log,
                    !Settings::default().show_query_log
                )
            })
            .unwrap();
    }

    /// The palette opens empty (not with what was typed last time), Up /
    /// Down move its highlight within the list, typing puts it back on the
    /// first match, and Enter runs the highlighted command.
    #[gpui::test]
    fn the_palette_works_from_the_keyboard(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        window
            .update(&mut cx, |ws, window, cx| {
                ws.palette_input
                    .update(cx, |i, cx| i.set_value("typed before", window, cx));
                ws.toggle_palette(window, cx);
                assert_eq!(ws.palette_input.read(cx).value().as_ref(), "");
                assert!(matches!(ws.modal, Some(Modal::Palette { selected: 0 })));
                ws.palette_step(true, cx);
                ws.palette_step(true, cx);
                ws.palette_step(false, cx);
                assert!(matches!(ws.modal, Some(Modal::Palette { selected: 1 })));
                let n = ws.palette_matches(cx).len();
                for _ in 0..n + 3 {
                    ws.palette_step(true, cx);
                }
                assert!(matches!(ws.modal, Some(Modal::Palette { selected }) if selected == n - 1));
                ws.palette_input
                    .update(cx, |i, cx| i.replace_all("query log", window, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |ws, window, cx| {
                assert!(matches!(ws.modal, Some(Modal::Palette { selected: 0 })));
                assert_eq!(ws.palette_matches(cx)[0].0.as_ref(), "View › Query Log");
                ws.palette_step(false, cx);
                ws.run_palette_selected(window, cx);
                assert!(!ws.modal_open());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |ws, _, _| {
                assert_eq!(
                    ws.settings.show_query_log,
                    !Settings::default().show_query_log
                )
            })
            .unwrap();
    }

    /// No menu over a dialog: ☰ does nothing, and one that's open closes.
    #[gpui::test]
    fn dialogs_close_the_menu(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        window
            .update(&mut cx, |ws, window, cx| {
                ws.open_app_menu(3, window, cx);
                ws.toggle_settings(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(&mut cx, |ws, window, cx| {
                assert_eq!(ws.app_menu.open_menu(), None);
                ws.open_app_menu(0, window, cx);
                assert_eq!(ws.app_menu.open_menu(), None);
            })
            .unwrap();
    }

    /// The native menu bar (macOS) gets the same menus, and again only when
    /// what they show changed.
    #[gpui::test]
    fn native_menus_follow_the_state(cx: &mut TestAppContext) {
        let (window, mut cx) = drawn(cx);
        let log_checked = |cx: &mut VisualTestContext| {
            let menus = cx.update(|_, cx| cx.get_menus()).expect("menus set");
            assert_eq!(
                menus.iter().map(|m| m.name.to_string()).collect::<Vec<_>>(),
                MENU_NAMES
            );
            let view = menus.iter().find(|m| m.name.as_ref() == "View").unwrap();
            view.items.iter().find_map(|item| match item {
                gpui::OwnedMenuItem::Action { name, checked, .. } if name == "Query Log" => {
                    Some(*checked)
                }
                _ => None,
            })
        };
        let before = log_checked(&mut cx).expect("Query Log item");
        window
            .update(&mut cx, |ws, _, cx| ws.toggle_query_log(cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(log_checked(&mut cx), Some(!before));
    }

    /// Ctrl+Q quits, except in the terminal, where it's the shell's.
    #[gpui::test]
    fn quit_key_leaves_the_terminal_alone(cx: &mut TestAppContext) {
        cx.update(bind_menu_keys);
        let action = |contexts: &[&str], cx: &mut TestAppContext| {
            let stack: Vec<gpui::KeyContext> = contexts
                .iter()
                .map(|c| gpui::KeyContext::parse(c).unwrap())
                .collect();
            let input = [gpui::Keystroke::parse(primary!("q")).unwrap()];
            cx.update(|cx| {
                let (bindings, _) = cx
                    .key_bindings()
                    .borrow()
                    .bindings_for_input(&input, &stack);
                bindings.first().map(|b| b.action().name().to_string())
            })
        };
        assert_eq!(action(&["skimrow"], cx).as_deref(), Some(Quit.name()));
        if !cfg!(target_os = "macos") {
            assert_eq!(action(&["skimrow", "Terminal"], cx), None);
        }
    }

    /// The same menus twice are the same digest; a changed check isn't.
    #[gpui::test]
    fn digest_sees_what_changed(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                let a = digest(&ws.app_menus(EditFocus::Input, cx));
                assert_eq!(a, digest(&ws.app_menus(EditFocus::Input, cx)));
                ws.settings.show_messages = !ws.settings.show_messages;
                assert_ne!(a, digest(&ws.app_menus(EditFocus::Input, cx)));
            })
            .unwrap();
    }
}
