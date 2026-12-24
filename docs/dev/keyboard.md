# Keyboard navigation

How keys reach their handlers, and the bindings' rules. Part of the agent notes — see `AGENTS.md`.

- **Keyboard navigation** (`workspace/keynav.rs`; EVERY binding of the workspace in
  `bind_keys` — the app's own, the navigation keys, the menus' — called from `main.rs`
  AFTER `gpui_component::init`; every handler is on the workspace
  root via `view.rs::nav_actions`). Grid: arrows / Home / End / Ctrl+Home/End /
  PgUp/PgDn move the cell cursor (NOT Tab — see below), Enter / F2 / typing edits (on a
  checkbox Enter / F2 / Space toggle, typing does nothing), Ctrl+C copies the cell, Backspace
  sets it to NULL.
  Panes: Ctrl+1 tree, Ctrl+2 editor (WHERE on Table tabs), Ctrl+3 grid; Ctrl+Tab /
  Ctrl+Shift+Tab / Ctrl+W tabs; Ctrl+S applies the staged batch. Settings has two
  live checkboxes: "Esc saves cell edit" and "Vim navigation". Mechanics that cost
  time:
  - **Where a binding lives decides whether it fires.** gpui takes the DEEPEST
    matching key context and, at one depth, the LAST-registered binding — and a
    predicate is tested at every depth of the focus path, so `"DataTable && !Input"`
    still matches at the table's depth while an Input inside it has focus. The
    widget's context is **`"DataTable"`** (gpui-component 0.8 renamed it from
    `"Table"` — our bindings on the old name silently never fired, so the widget's
    own arrows / Home / End / PgUp / PgDn / Tab ran instead: the highlight moved,
    our cursor didn't, Tab walked cells). It sits INSIDE our wrapper, so EVERY key
    it binds must be bound at its depth to be ours: arrows, Shift+Up/Down, PgUp/PgDn,
    `escape` on `"DataTable"` (its `escape` would clear the row highlight); Home /
    End / Tab on `"Grid > DataTable"`, edit-time Tab on `"GridEdit > DataTable"` (a
    `>` descendant predicate matches at the child's depth; registered later, ours
    win the tie). Keys it doesn't bind are on `"Grid"`, a context the grid's wrapper
    div carries ONLY while no cell is being edited (`"GridEdit"` while one is,
    `"Grid vim"` with vim on). A bare-letter binding on `"DataTable"` would eat
    characters typed into the inline input.
  - **Unhandled actions fall through to the next binding.** The single-line inline
    input binds `tab`/`up`/`down` but doesn't handle them, so `tab` reaches
    `"GridEdit > DataTable"` (stage + move) and `down` in the filter box reaches `"TreeFilter"`
    (focus tree). Same reason `grid_motion` is a no-op mid-edit: up/down fall out of
    the input into the `"DataTable"` arrows and must not walk off the cell.
  - **Type-to-edit** is an `on_key_down` on the grid wrapper (bindings run first, so
    it only sees unclaimed keys); it reads `keystroke.key_char`. Off under vim. Space is
    bound (`GridToggleBool`), so its handler `cx.propagate()`s off a checkbox: the key then
    gets here and starts typing.
  - **Focus after an edit ends**: the inline input unmounts with the edit and focus
    would fall off the grid. The paths without a `&mut Window` (the input's own
    events) call `focus_grid_soon` (it focuses the grid through `with_window`, right
    after the update). A Blur commit must NOT — clicking into the WHERE box would
    bounce focus back to the grid.
  - **Command palette keys**: Up / Down move its highlight (`PalettePrev` / `PaletteNext`,
    bound on the `"Palette"` context around its input — the single-line input doesn't use
    them), Enter runs the highlighted command (the input's `PressEnter`), typing puts the
    highlight back on the first match. It opens empty each time.
  - **`root_focus` fallback**: gpui dispatches keys along the focus path. With
    nothing focused (no tab open, last tab closed) no binding reached our handlers
    and the keyboard was dead; `render` focuses `root_focus` when `window.focused`
    is `None`. Focus on an element that stops being DRAWN is just as dead (gpui
    dispatches from the window root): gpui's focus-lost event (`cx.on_focus_lost`,
    → `keynav.rs::focus_lost`) moves it — a grid's to its tab's editor / WHERE box,
    anything else to `root_focus`. That's what a closing dialog handing focus back to
    the tree's filter box after a Disconnect used to hit. That handle is tracked by a ZERO-SIZE child of the root, NOT the root
    div: a `track_focus` element claims every mouse-down inside it (focus +
    `prevent_default`), and gpui's Windows `handle_nc_mouse_down_msg` treats a
    default-prevented press as handled — it returns before arming
    `nc_button_pressed`, so min/max/close went dead (the window couldn't be
    closed). Never put `track_focus` on anything that contains the title bar.
  - **Keep the header in step when scrolling horizontally.** The widget's
    `scroll_to_col` defers the scroll to the body's prepaint — a frame after the
    header was laid out — so the header kept showing the old columns. `set_cursor`
    computes the offset itself (`reveal_offset` + `ResultDelegate::col_span`) and
    sets the shared horizontal handle directly.
  - **Tree focus**: `TreeState`'s focus handle is private, so the sidebar body div
    has its own (`SchemaTree.focus`, context `"SchemaTree"`), and our handlers drive
    the selection through `set_selected_index` + a pure `flatten` of the retained
    items; expand/collapse edits `SchemaTree.expanded` and calls `SchemaTree::sync`. Arrows +
    Enter are bound in BOTH `"SchemaTree"` and the widget's `"Tree"` (focused by a
    click), where its own arrows would otherwise win.
  - **Keyboard context menu** (Shift+F10): `ContextMenuExt` only opens on a right
    click, so we build a `PopupMenu` ourselves (`open_tree_menu`), render it
    `deferred(anchored())` from the root, and anchor it to the selected row's
    bounds, captured by a `canvas` in `schema_tree_row`. `sidebar_view.rs::node_menu` builds
    the items for both menus.
  - **A binding with NO context outranks every context binding** (cost a round):
    gpui gives a context-less binding the DEEPEST depth (`keymap.rs::binding_enabled`
    → `contexts.len()`). So `bind_keys`' global `escape` → `ClosePalette` fires before
    the focused Input's own `escape` — which is why Esc could never close a completion
    menu. Handlers of global keys must hand the key on themselves when it isn't theirs
    (`completion_menu_action` offers Esc / Tab to an open menu first).
  - **Tab is ours, not gpui-component's.** Its `Root` binds `tab` → `window.focus_next()`
    over EVERY tab stop in the window — it walked into toolbar buttons (invisible focus)
    and behind open dialogs. We bind `tab`/`shift-tab` → `FocusNextField`/`PrevField` on
    `"skimrow"` (`modal.rs::step_focus`), opt the panes' Buttons out (`.tab_stop(false)`) and
    make the tree + grid handles tab stops, so Tab walks filter box → tree → editor |
    WHERE → ORDER BY → LIMIT → grid → (wraps) — INTO the grid and on OUT of it on the next
    press, never cell by cell (the user's call; landing on the grid puts the cursor on a
    cell). Only a cell being EDITED takes Tab (`"GridEdit"`: stage + step sideways). Panes
    that use Tab win by depth: code-editor indent, `AcceptCompletion` on `"Input"`
    (Tab takes the highlighted completion, Zed-style). `FocusHandle::tab_stop` writes the
    SHARED focus entry and every `track_focus` clones from it, so setting it on our clone
    of a widget's private handle (TableState) takes effect.
  - **Terminal**: the pane/tab/apply chords are shell keys there, so their handlers
    `cx.propagate()` when the terminal has focus — an unhandled action lets the
    keystroke through to the terminal's `on_key_down`. `tab`/`shift-tab`/`escape` are
    bound to `NoAction` in the `"Terminal"` context (`TerminalView`'s root): `NoAction`
    masks every lower binding, so they reach the shell (completion, vi) instead of moving
    focus. Clipboard keys are per OS in `bind_keys`, as a menu shows an action's
    LAST-bound keys (it said "Win+C" with `cmd-c` bound after `ctrl-shift-c`). Off macOS
    Ctrl+C = `TerminalCopyOrInterrupt` (the user's call, Windows Terminal's rule): with a
    selection it copies and DROPS it (so the next Ctrl+C interrupts), without one the handler
    `cx.propagate()`s and `key_down` sends ^C. Ctrl+V pastes (no longer reaches the shell:
    bash's quoted-insert, vim's block select). Ctrl+Shift+C stays a plain copy (no interrupt).
    Both are a Settings checkbox (`Settings.terminal_ctrl_clipboard`, default on, hidden on
    macOS): their bindings ask for `"Terminal && ctrl_clipboard"`, a context identifier
    `TerminalView` adds only while it's on (`set_ctrl_clipboard`, live). Off, they're plain
    shell keys again — e.g. PowerShell's own Ctrl+V paste, which keeps a multi-line paste as
    one block (untested whether PSReadLine asks for bracketed paste).
  - **Dialogs own mouse + keyboard** (`modal.rs`): one `Modal` at a time (opening one
    replaces another); the backdrop `occlude()`s the panes (a press on it closes) and
    starts BELOW the title bar so the window stays movable/closable; the panel tracks a
    focus handle that `sync_modal_focus` (render) pulls focus into and hands back on close
    (unless a palette command moved it); Tab cycles only the dialog's controls (steps
    `focus_next` until focus is inside again); the pane / tab / query chords are swallowed
    while one is up.
  - **Shortcut reference** (F1, keyboard button in the sidebar header, palette,
    Settings → Keyboard → "Show"): `render_shortcuts` draws `keynav::SHORTCUTS` — add a row there whenever
    a binding is added. A row that is one or more actions' keys is `Keys::Bound(actions,
    context)`: the sheet looks the keys up in the bindings and spells them the platform's
    way (`the_reference_shows_the_bound_keys` checks each resolves); `Keys::Text` is for
    what no one binding says (arrows, mouse gestures, a widget's own keys).
  - **Command palette** (Ctrl+Shift+P, `menu.rs::palette_commands`): the menus' items that
    are enabled now, named by their way through the menus ("Query › Run"), once each, with
    their keys. Picking one dispatches its action from the workspace's root focus
    (`run_palette_command`) — so a palette command is a menu item and runs the same handler.
  - **Every toolbar / tab-bar / sidebar / status-bar button has a key** (the user's ask), shown
    in its tooltip by `Button::tooltip_with_action(text, &Action, context)` (gpui-component
    draws the key, muted, at the right — never write keys into the text). The tooltip shows
    the action's HIGHEST-PRECEDENCE = LAST-bound binding, so chords bound under both Ctrl and
    Cmd go through `keynav::ctrl_and_cmd!` (platform's own last; `cmd-*` off macOS reads
    "Win+…") and new ones through `primary!` (one per OS). Both are macros because
    `KeyBinding::new` wants a `&'static str`. Grid-row keys (Insert / Delete / Ctrl+D, on
    `"Grid"`) pass `Some("Grid")` / `Some("Grid vim")` so the lookup finds them without focus
    (under vim Ctrl+D pages → no key shown for duplicate). Chosen chords (Zed / DataGrip /
    pgAdmin, avoiding the editor's own): Ctrl+N new query, Ctrl+. Stop (the editor's
    code-actions chord — handed on when nothing runs), Ctrl+R / F5
    refresh, F7 / Shift+F7 explain, Alt+Home/PgUp/PgDn/End pager (`page_key` obeys
    `tabs::page_moves`, the buttons' rule), Ctrl+Shift+S export, Ctrl+Alt+C copy TSV,
    Ctrl+Shift+I format (Zed's; takes over gpui-component's debug-build inspector),
    Ctrl+Shift+L / M log / messages, Ctrl+Shift+R schemas; Insert (Cmd+I) add row, Delete
    (Cmd+Backspace) stage removal of the selected rows. Save row has none.
    `keynav::tests::toolbar_tooltips_show_the_platform_keys` checks what each tooltip shows.
  - **Dialog close with nothing to hand focus back to** (the connections dialog at startup:
    nothing was focused when it opened) → `root_focus`. Left on the gone panel, keys
    dispatched from the window root only and every chord was dead until a click.
  - Verifying: synthetic `xdotool key` DOES reach the app on WSL X11 once the window
    is activated + focused (`xdotool windowactivate/windowfocus`); the whole feature
    was checked that way with `import -window` screenshots.
