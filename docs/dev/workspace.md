# The window around the tabs

Title bar menu, sidebar (schema tree, Files), status bar, tab bar, Settings, saved state. Part of the agent notes — see `AGENTS.md`.

- **How the window is split up.** `Workspace` (`mod.rs`) is the window's root entity: it
  owns the tabs, the dialogs, the settings and the layout. Its parts are entities of their
  own, each owning its state and its async work:
  - `Connection` (`connection.rs`): the connect, its loader, typed passwords, `sqls`.
  - `SchemaTree` (`tree.rs`) and `FileTree` (`files.rs`): the sidebar's two trees — their
    loads / listings, expansion, selection, keyboard moves.
  - `TerminalPanel` (`bottom.rs`): the shell's life and its pane.
  - `Updater` (`update.rs`): check, download, install.
  - Each `Tab` (`tab.rs`), which draws itself (`tab_view.rs`).

  A part tells the workspace what happened through its events (`ConnectionEvent`,
  `TreeEvent`, `FilesEvent`, `TerminalEvent`, `UpdaterEvent`; a line for the status bar is
  one of them); the workspace subscribes in `make_connection` / `new_schema_tree` / … and
  does what touches the rest (open a tab, restore the saved tabs, ask a question). It also
  observes each part, so a change in one redraws the window. What crosses parts stays with
  the workspace: opening a tab from a tree row, the folder (saved with the connection), the
  file watcher (it follows both the Files tree and the open File tabs).
- **Dialogs carry their data** (`modal.rs::Modal`): one dialog at a time, and a question's
  subject is in its variant — `ConfirmCancel(Confirm { tab, dont_ask })`, `ConfirmApply(…)`,
  `TrustHostKey(TrustHostKey { key, cfg })`, `ConfirmUnsaved(Unsaved)`,
  `ConfirmDiscard(DiscardAsk)`. The answer takes it out (`self.modal.take()`); Esc / the
  backdrop drop it with the dialog. A question whose subject went meanwhile (the run
  ended, the changes were applied, the file saved, the update failed) closes when that
  happens: `drop_stale_dialog`, from the tabs' and the updater's observers and
  `remove_tabs`. Dialogs open through `show_modal` (which also closes an open ☰ menu).
- **What `render` does — and doesn't.** It draws; it doesn't repair state. Paths with no
  `&mut Window` (an async result, a part's event) get one from `with_window` (`mod.rs`:
  the step runs right after the current update) instead of setting a flag for the next
  frame; the window title follows the connection (`observe_in`), the geometry the
  window's bounds (`observe_window_bounds`). Focus on something no longer
  drawn moves on gpui's focus-lost event (`focus_lost`). What's left in `render` depends
  on what is drawn: the open dialog's focus trap, `root_focus` when nothing has the
  keyboard, the active tab's chip scrolled into view (needs the last layout), and the
  native menu bar sent when its digest changed.

- **Application menu** (`workspace/menu.rs`, the user's ask: Zed's menu, nothing removed from the
  toolbar / sidebar / status bar): skimrow · File · Edit · View · Connection · Query · Data · Help.
  Win/Linux: a ☰ at the title bar's left (OUTSIDE the `Drag` area, like the window controls);
  a press opens the first menu and lays the names out where "skimrow" was, pointing at another
  name or Left / Right switches, Esc / outside / an item closes it. macOS: the same menus via
  `cx.set_menus`, re-sent from `render` only when their digest changes (`sync_native_menus`; it
  also runs under test so tests can read `cx.get_menus()`). No Alt-key access (the user's call).
  - `Workspace::app_menus(EditFocus, cx)` is the ONE description (labels, enabled, checked, read
    from state when a menu opens). Every item is an ACTION, so it runs the key's handler. A new
    entry point needs an action + a root handler (`menu_actions`, or the panes' own) —
    `every_item_reaches_a_handler` fails otherwise.
  - Items are `PopupMenuItem::element`s with our own key hint (`key_for`: the binding in the
    context the key is bound in, `Item::keys_in`), not the popup's lookup: that resolves from the
    action context's focus, so the grid's keys ("Grid") vanished unless the grid had focus. Save
    File / Apply Changes run their own actions but show `ApplyEdits`' Ctrl+S (`Item::hint`).
  - Actions go to the focus from before the menu (`action_context`): Edit's Undo / Cut / Copy /
    Find are the focused text field's own `input::*` (enabled per `is_action_available_in`), or
    the terminal's clipboard actions. With the TERMINAL focused, only Edit gets it as context;
    the other menus dispatch from the popup itself — the panes' chords `propagate()` while the
    terminal has focus (they're shell keys there) and would do nothing. `close_app_menu` puts
    focus back only if it's still on the popup (an item may have moved it on purpose).
  - Mouse: the popup's dismiss-on-press-outside runs in the CAPTURE phase and its `DismissEvent`
    is delivered after the whole event, so a press on the open menu's own name sees it still
    open and closes it (no reopen), and a dismiss from a replaced popup is ignored (entity
    compare). Left / Right: the popup `propagate()`s `SelectLeft/Right` when there's no submenu
    → the unhandled key falls through to the bar's `on_key_down` (gpui-component's action types
    are `pub(crate)`). The ☰ is disabled while a dialog is up; one opening closes the menu.
  - **Quit** (`files.rs::quit`): Ctrl+Q on `"skimrow && !Terminal"` (Cmd+Q on macOS, plus a global
    `cx.on_action` for when no window is left), the palette, skimrow → Quit, File → Close Window
    (Win/Linux, same thing): asks about unsaved files (`AfterUnsaved::Quit`), then
    `close_window_now` + `cx.quit()`.
  - **Disconnect** (`conn.rs::disconnect`, new with the menu): like switching away — session
    flushed, tabs closed (unsaved files asked about), pool + sqls dropped, a connect under way
    abandoned — but `cfg` / `conn_key` stay: the sidebar then shows Reconnect (Retry's button,
    relabelled) and Connection → Reconnect reconnects + restores the tabs.
  - About = Settings on its About page (`show_settings_page`).

- **Tab bar = Zed's** (`render_tab_strip`, the user's ask — the old chips "looked cheap"):
  bar + inactive chips in `c.header`, the active chip in `c.center` with NO rule under it
  (runs on into the toolbar), 1px rules between chips via `chrome.rs::tab_edges` (Zed's
  `ui::Tab` position logic: left edge before the active chip, right edge after it, both on
  it, 1px padding for each missing edge), bar's bottom rule = an absolute overlay UNDER the
  chips. The × shows on hover only (`group_hover` → `visible`); otherwise that slot holds a
  dot: amber = open transaction, blue = staged changes (Zed's "modified" dot). Middle click
  closes (skipped while autoscroll runs — its release would land there); a double click on
  the empty bar end (`tab-strip-end`, the LAST child so chip scroll indices stay theirs)
  opens a query. `+` / scratch are pinned at the bar's right end (`border_l`).

- **Tab strip scrolls**: the chips sit in an `overflow_x_scroll`
  container (a vertical wheel scrolls it — gpui maps it onto an x-only scroller), the
  buttons outside it, never scrolled away. The active chip is revealed by
  `tabs.rs::reveal_active_chip`, NOT `ScrollHandle::scroll_to_item`: gpui applies that in
  prepaint BEFORE refreshing the scroller's own bounds, so on the first frame with chips it
  measured against the empty (0-wide) strip and scrolled a chip too far (the restored active
  tab started hidden). We reveal one frame after the active tab changes (`strip_seen` /
  `strip_revealed`), from chip + strip bounds of the same finished layout, and only on a
  change — scrolling the strip by hand isn't undone.

- **Status bar + collapsible bottom panels** (`chrome.rs::render_status_bar`, Zed-style): ghost
  icon toggles (`.selected` + a `theme.blue` icon while open) for QUERY LOG / MESSAGES, persisted as
  `Settings.show_query_log` / `show_messages` (also in the palette), and TERMINAL (not
  persisted — starting a shell at launch unasked would be a side effect). With Messages hidden the
  bar shows the latest status line. Hidden bottom = the `skimrow-root` panel stays in the group with
  `.visible(false)` (its height survives the toggle) and the top panel's 1200px cap is lifted.
  The bar is pinned to `viewport_size().width` like the title bar.

- **Settings dialog** (`workspace/settings.rs`, gear in the sidebar header or Ctrl/Cmd+,; the
  user's ask): categories on the left (`SettingsPage::ALL`: General · Queries & Data ·
  Connections · Terminal · Keyboard · Updates · About), the chosen page on the right in a
  fixed-height dialog (flex weights, the page scrolls). A new setting goes on ONE page's
  `settings_*` fn. `Workspace.settings_page` is session-only: it reopens where it was left.
  Opening it puts the keyboard on the list (`settings_nav`, a tab stop; `sync_modal_focus`
  special-cases Settings, also when it replaced another dialog or a click hit the bare
  panel): Up / Down / Home / End switch pages (`on_key_down`, no bindings — nothing binds
  them on `"skimrow"`), Tab goes on into the page. The selected entry gets a ring only while
  `window.last_input_was_keyboard()`.

- **Schema tree = the `gpui_component::tree` widget** (Zed-project-panel style: virtualized
  `uniform_list`, selection highlight, arrow-key nav, per-depth indent guides). Hierarchy:
  database root → schemas → relations → COLUMNS/INDEXES/CONSTRAINTS groups → leaves, plus
  per-schema SEQUENCES/FUNCTIONS groups. Model stays `workspace/mod.rs` `SchemaNode`/`RelNode`
  (lazy `relations`/`detail` via `DbHandle::{relations,relation_detail,schema_objects}`);
  render is `sidebar_view.rs::render_sidebar` + the `schema_tree_row` free fn (returns a `ListItem`).
  Key mechanics (source-verified against gpui-component `tree.rs` at 0.5.1):
  - **Expansion source of truth = `SchemaTree.expanded`** (`HashSet<SharedString>` of node
    ids, `'\u{1}'`-joined: `db`, `sch␁s`, `rel␁s␁t`, `cols␁s␁t`, `col␁s␁t␁c`, `load␁<parent>`…).
    `build_tree` (pure fn) rebuilds `Vec<TreeItem>` + `NodeMeta` map from model+expanded+filter;
    `SchemaTree::sync` is the single sink (data arrival / filter / refresh / reveal): kicks lazy loads
    (`ensure_loads`, in-flight guard `SchemaTree.loads`), `set_items`, restores selection by id
    (`set_items` WIPES `selected_ix`; `flat_index_of` mirrors the widget's private flatten).
  - **Widget toggles flow back via shared state**: `TreeItem`'s expanded flag is an
    `Rc<RefCell<…>>` and `Clone` SHARES it, so the retained `SchemaTree.items` see widget-side
    toggles. There is no toggle callback; `cx.observe(&tree_state, on_tree_notify)` fires on
    every select/toggle (they all notify) and `sync_expansion` diffs retained items into
    `expanded`, kicking loads. The observer NEVER calls `set_items` (no rebuild loop).
  - **Unloaded expandables get a disabled "loading…" child** (`NodeMeta::Loading`, drawn with a
    spinner; `is_folder()` == `children.len()>0`, so without one the widget won't expand them).
    `tree.rs::pending_item` makes it — or, once the load FAILED, an error row
    (`NodeMeta::Failed { retry: TreeLoad, message }`, "Failed to load — retry", tooltip = the
    error; click / Enter → `retry_tree_load`). `SchemaTree.failed` (node id → error; `db` =
    the schema list) is what stops the old hot loop: an error used to drop the in-flight id
    and `sync` → `ensure_loads` re-fired at once, forever. `ensure_loads` skips failed
    ids; an explicit load (error row, a schema's Refresh, global Refresh = clears all) retries.
    Load results for a connection that's been replaced are ignored (`this.conn != Some(conn)`).
    `load_schemas` runs one at a time (`schemas_loading`; the sidebar Refresh button spins);
    a loaded schema being refreshed shows a spinner in place of its chevron.
  - **Two click targets kept**: the widget's row handler is `on_mouse_down` (not click) —
    the relation name area has its own `on_mouse_down` that `cx.stop_propagation()`s, selects
    manually, and opens via `click_tree_relation`: like Zed's project panel, one click opens
    and KEEPS the keyboard in the tree (it refocuses `tree.focus` — the stopped propagation
    skips the widget's focus-on-click, and `activate_tab` would leave focus in WHERE, so the
    arrows "stopped working"); a double-click / Enter (`TreeOpenSelected`) goes into the
    tab's grid. All tree keys, and
    how the tree gets keyboard focus despite its private `FocusHandle`, are in the
    keyboard-navigation notes (`keyboard.md`).
  - **Filter box** (`filter_input` under the sidebar header): non-empty `SchemaTree.filter` keeps
    only matching relations, force-expands db+schemas TRANSIENTLY (`sync_expansion` skips
    db/`sch␁` ids while filtering so `expanded` stays clean), loads all unloaded schemas
    (global search). **Auto-reveal**: `reveal_relation` (from `activate_tab` for Table tabs)
    expands ancestors + sets `pending_reveal`; `sync` consumes it only once the node is
    visible → select + `scroll_to_item(Center)`. **Context menus**: `ContextMenuExt`
    (`gpui_component::menu`) is blanket-impl'd for `ParentElement+Styled` divs; closure-based
    `PopupMenuItem::new(..).on_click(..)` (Open / Copy name / schema Refresh).
  - Rows are uniform `h(px(24.))` (uniform_list measures the first row); `ListItem` hover/
    selected styling uses the same theme tokens as `Colors.hover/active`. pg_catalog queries +
    types (`RelationDetail`/`SchemaObjects`/…) live in `skimrow-db/src/introspect.rs` via `actor.rs`.
  - Tests: pure `flat_index_of`/`build_tree`/`sync_expansion` units + `#[gpui::test]` reveal &
    widget-toggle-kicks-load (simulate a toggle by mutating a retained item's shared Rc then
    notifying the `TreeState`).

- **Files view + File tabs** (`workspace/files.rs`, the user's ask). Each connection has a
  folder: `ConnectionEntry.folder` (empty = none; also a Folder row + Browse in the
  connection form), the env connection one in memory (`Workspace.env_folder`, seeded from
  `SKIMROW_FOLDER`); `conn_folder()` looks it up by `conn_key`, so Files works while a
  connect is under way or failed. The sidebar's view switch (`SidebarView`, not persisted)
  sits under its header; the schema Refresh button shows only on Schema. **Opening Files
  with no folder chosen asks for one** (`show_sidebar` → `choose_folder` → the OS folder
  dialog, `prompt_for_paths`); cancelled, the pane offers "Open folder…". Linux needs the
  xdg-desktop-portal for that dialog — Xvfb has none, so there it only reports the error
  in the status bar (drive it with `SKIMROW_FOLDER` + the env connection instead).
  - Tree = the same gpui-component `Tree` widget as the schema tree, but its toggles come
    from `TreeEvent::{Expanded, Collapsed}` (gpui-component 0.8 emits them; the schema tree
    predates that and still diffs shared item state). Directories are listed lazily on
    `background_spawn` (`list_dir`: directories first, `.git`/`.hg`/`.svn`/`.DS_Store`/
    `Thumbs.db` hidden, symlinks as their target) and re-listed on expand, Refresh, showing
    the view, window activation and watcher events (below). `files.gen` drops a listing for an older
    root; `render` calls `sync_file_root` while Files shows, which resets the tree when
    the connection's folder changes. An unlisted directory gets a disabled "loading…"
    child so it has a chevron (`is_folder` = has children); a failed listing a retry row.
  - Keys: the wrapper div is `"FileTree"` (bindings mirror `"SchemaTree"`'s, minus the
    filter box's); the widget's own `"Tree"` context is SHARED by both trees, so the Tree*
    handlers dispatch on `Workspace.sidebar`. Ctrl+Shift+B = `FocusFiles` (Ctrl+Shift+E is
    Scratch; Cmd+Shift+F is the editor's Replace on macOS), Ctrl+1 switches back to Schema.
    A click on a file opens it and keeps the keyboard in the tree, double click / Enter
    goes into its editor; activating a File tab reveals its row (`reveal_file`).
  - File tabs: `TabKind::File { path, sql }` + `Tab.doc: FileDoc`. Read off the UI thread
    (`load_file`; `set_value` needs the window, hence `spawn_in` / `update_in`); `\r\n` and a
    UTF-8 BOM are taken out for the editor and put back on save (`FileText` /
    `encode_text`); non-UTF-8 or bigger than `Settings.max_file_mb` (default 8, stepper over
    `util::FILE_SIZE_STEPS`) is refused — the tab closes, the status says why.
    Dirty = editor text != `doc.saved`, compared on every Change (undo back = clean; the
    chip shows the blue dot). `.sql` = a Query tab plus Save; anything else gets only Save
    (Run / Explain / Format refuse it: `Tab::runs_sql`). **Ctrl+S saves a dirty file,
    else applies staged edits** (one action, `apply_active`, so the Save button's tooltip
    shows `ApplyEdits`' key). The tree menu's "Run file" runs the whole text, after the
    read if needed (`doc.run_on_load`).
  - **Unsaved changes are asked about** (`ask_unsaved(ids, AfterUnsaved)` →
    `Modal::ConfirmUnsaved(Unsaved)`, Save / Don't save / Cancel; the variant holds the
    tabs + the step, gone with the dialog — Esc / backdrop = Cancel). Wired into every close path: `close_tab` / others / right / all (internal,
    no-questions removal = `remove_tabs`), `switch_connection` (→ `switch_connection_now`
    once answered), `on_window_should_close` (returns false while asking) and the Linux
    title-bar × (`request_close_window` → `close_window_now`, which does what the close
    hooks did, then `remove_window`). Restart to update is one too (`AfterUnsaved::Restart`).
    Quit, closing the window and Restart end the app, so after those two questions
    they ask a last one when an open transaction (rolled back) or a running query
    would end: `ask_interrupts` → `Modal::ConfirmInterrupt(step)` ("Quit skimrow?",
    Cancel / Quit). Closing tabs, switching or closing the connection don't.
    Not covered: macOS Cmd+Q (`on_app_quit` can't veto).
  - **Watcher** (`FsWatch`, `notify` 8 — the version gpui-component already pulls in): the
    directories the tree SHOWS (`open_dirs`) + each open file's directory, NON-recursively
    (`sync_watches`, called when listings land, on collapse, tab open / close / restore).
    Recursive would mean an inotify watch per directory of a possibly huge folder.
    Events are filtered on the watcher thread: `Access` and metadata-only ones are dropped —
    inotify's mask has OPEN, so without that our own `read_dir` / file reads would echo
    back forever. The rest go through a flume channel and are gathered for `WATCH_SETTLE`
    (150ms; an editor's save is several events) before `disk_changed`: shown directories
    among the paths (or holding them) are re-listed, open files among them re-read
    (`check_files(force)`). `FsWatch::ours` maps an event path back to ours, also from a
    watched directory's canonical form (macOS FSEvents reports `/private/tmp` for `/tmp`).
    A re-read file is taken in when the tab has no unsaved edits ("reloaded" in the
    status); with edits they're kept and the toolbar shows an amber **Changed on disk** +
    Reload (`doc.disk_changed`; Save writes ours over it). Deleted = **Deleted on disk**
    (`doc.missing`; Save / Ctrl+S write it again — `file_needs_save`). Our own save echoes
    back as an event; the re-read text equals `doc.saved`, so nothing happens. Window
    activation runs `recheck_disk` (a watcher can miss events, e.g. network drives), which
    skips files whose `FileStat` (mtime + size) is unchanged.
    **Never started under test** (`#[cfg(not(test))]` in `Workspace::new`): its events come
    from another thread, which the test scheduler aborts on. Tests call `disk_changed` with
    paths themselves; `watcher_names_events_our_way` is a plain `#[test]` with a real
    watcher. On Xvfb inotify works — verify live by writing files under the folder.
    Under lavapipe a focused editor's cursor blink alone costs ~40-80% CPU (full software
    repaints) — not the watcher; check with `top` before suspecting an event loop.
  - `restore_session` KEEPS File tabs open before it ran (opened while connecting; they
    may be dirty) and puts them after the restored set; other tabs are replaced as before.
  - Tests write real files only under `std::env::temp_dir()`; the folder dialog is answered
    with `cx.simulate_path_prompt_response`. An editor's Change reaches the workspace after
    the update that typed — check dirtiness in the NEXT `window.update`.

- **Saved tabs per connection** (`workspace/session.rs`, `skimrow-config/src/tabs.rs`).
  Each connection's tab set — order, active index, and per tab: title + kind +
  (Query: editor SQL) / (Table: schema, relation, WHERE, ORDER BY) / (File: path) — is written to
  `<config>/skimrow/tabs/<conn id>.json` (`"version": 1`, temp file + rename) and
  reopened on the next connect to it, so it survives both a restart and an
  A→B→A switch. Rows, cursor, widths and staged edits are NOT stored.
  - **Identity is `ConnectionEntry.id`** (uuid), not the name. `Settings::load_or_recover`
    backfills entries from older files and writes them back once; the add form
    re-saving an existing NAME keeps that entry's id (`conn::conn_id_for`). The
    keychain is still keyed by name. The env (`SKIMROW_HOST`) connection has no entry
    and uses the fixed key `session::ENV_CONN_KEY`. `Workspace.conn_key` holds
    whichever applies; ids are checked to be a plain file stem before they are
    joined into a path (settings.json is hand-editable).
  - **`session_ready` is the clobber guard.** It turns true only in
    `restore_session`, and `flush_session`/`mark_session_dirty` do nothing before
    that — so a failed connect (tabs closed, nothing restored) can't overwrite the
    saved set with an empty one. `switch_connection` flushes the old connection
    FIRST, then clears the flag, then closes the tabs. Same reason the checkbox
    turned on mid-session doesn't start saving: restore never ran for this connect.
  - Restore needs `&mut Window`: `ConnectionEvent::Connected` runs it through
    `with_window` (if the user hasn't moved on meanwhile). It replaces any tabs opened while not connected (no merge)
    and is skipped under `SKIMROW_SELFTEST`.
  - **Restored tabs don't query on connect.** A Table tab is built with
    `TableBrowse.needs_load`; `load_restored_tab` (from `activate_tab` / `remove_tabs`, wherever the active tab
    changes) runs it when it is the ACTIVE tab
    (render, not `activate_tab`, because `close_tab` & co. move `active` directly).
    A Query tab gets its text back and is never auto-run (it may be a `DELETE`).
  - Saves: `mark_session_dirty` (tab open/close/activate + `InputEvent::Change` on
    the Query editor / WHERE / ORDER BY) debounces one write 500ms out; explicit
    flushes on connection switch and both window-close paths. `last_saved` skips
    writes that would change nothing.
  - **Scratch is per connection** (`<config>/skimrow/scratch/<conn id>.sql`), always
    saved regardless of the checkbox — on every keystroke, by ONE writer thread
    (`store::scratch_writer`, coalesces a burst to its latest text per file; keeps the disk
    off the UI thread). Both window-close paths call `store::flush_scratch` (waits ≤2s). The global `scratch.sql` remains the scratch
    for the not-connected state and seeds a connection that has none yet.
    `Tab::scratch` captures its key at creation — safe because every tab is closed
    on a connection switch.
  - "Query N" = highest N in use + 1 (`next_query_n`), not the tab count, so a
    restored "Query 3" never gets a twin.
  - Settings → "Restore tabs per connection" (`Settings.restore_tabs`, default ON —
    hence the manual `Default` impl; struct-level `#[serde(default)]` takes missing
    fields from it). Off = no restore, no save, files left alone.
  - All disk I/O goes through `session::store`, which is a thread-local map under
    `#[cfg(test)]` — tests must never touch the dev machine's config dir.

- **Settings on disk** (`skimrow-config/src/lib.rs`): ONE writer — the workspace's
  in-memory `Settings`, through `Workspace::save_settings` (`#[cfg(not(test))]`: tests
  must never write the dev machine's real file). A second writer (the old
  `save_window_state`, which re-read the file) wrote back stale copies. Writes are atomic
  (`write_atomic`: temp file + rename). At startup `Settings::load_or_recover` reads it; a
  file that can't be read or parsed is moved aside to `settings.broken-<unix time>.json`
  and the app starts with defaults, saying so in the status line (`Workspace::show_notice`)
  — before, the first geometry write overwrote it, losing every saved connection.
- **Window geometry is persisted** (`Settings.window: Option<WindowState>`, saved through
  the settings like any other field: `save_window_geometry` / `save_geometry`). `main.rs` turns it into `WindowOptions.window_bounds`
  (`Maximized` when the flag is set — gpui stores the RESTORE bounds in that variant),
  dropping bounds that intersect no current display (unplugged monitor → off-screen window).
  Saving has two paths because neither alone is enough: `Workspace::new` registers
  `window.on_window_should_close` (Windows close button / Alt+F4 → WM_CLOSE) and the Linux
  title-bar close button calls `save_window_geometry` before `remove_window()` (that call
  bypasses the OS close path). PLUS `render` calls `track_window_geometry`, which debounces
  a write 500ms after the geometry stops changing — resize renders every frame, and a hard
  exit never reaches any close hook.
  Verifying on WSL X11: `xdotool windowsize/windowmove` DO work, but synthetic
  `xdotool click`/`key alt+F4` are ignored by the app — don't try to test close paths by
  clicking here; resize + read `~/.config/skimrow/settings.json` instead.
