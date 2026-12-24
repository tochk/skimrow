# AGENTS.md — working notes for skimrow

Guidance for AI agents (and people) working in this repo. Keep it current and
short: details live in `docs/dev/` — read the note for the area you are about
to change first. Choices the maintainer made on purpose are listed in
`docs/decisions.md`; don't undo them without asking.

## What skimrow is

A fast, Zed-style desktop PostgreSQL client built in Rust on **gpui** (Zed's UI
framework). Single active connection at a time; inline-editable result grids;
SQL editor; embedded terminal; command palette; light/dark theme.

## Workspace layout

```
crates/
  skimrow-db/      data layer: async DbHandle (own Tokio runtime thread + channels),
               streaming query exec, schema introspection, inline-edit statements
               (edit.rs, quote.rs), column types + query editability describe
               (actor.rs run_describe), value checks by type (coltype.rs), rustls(ring) TLS, SSH tunnels (ssh.rs). A ConnId owns
               a connection POOL of sessions: pool.rs decides (no I/O, unit-tested),
               actor.rs carries it out (docs/dev/database.md). Feature
               `test-support`: the UI tests' DbHandle doubles.
  skimrow-config/  JSON settings (connections, theme, preferences), saved tabs +
               scratch per connection (tabs.rs), OS-keychain passwords (secret.rs).
  skimrow-sql/     SQL text, no gpui and no database: statement splitting, the
               statement under the cursor, command tags, ORDER BY wrapping /
               reversing, error positions, formatting, quoting, the pool's
               keyword checks. Used by the app and skimrow-db.
  skimrow-update/  self-update, no gpui: GitHub latest-release lookup, download +
               sha256 check, unpack, swap-in install (docs/dev/build-and-release.md).
  skimrow-app/     gpui app (bin `skimrow`): workspace/ (the UI). `Workspace` is the
               window's root entity; its parts are entities of their own, each
               owning its state and reporting through events (see "Parts are
               entities" below). One file per concern, each with its tests:
                 mod.rs     struct def + new(), actions!, selftest, geometry
                            saving, `spawn_db` (the one async-result helper
                            every tab's DB call goes through) and `with_window`
                 connection.rs the connection (entity): connect, its loader,
                            typed passwords, the `sqls` server
                 conn.rs    the connection form (`ConnForm`), switch / save /
                            disconnect, the host-key question
                 tree.rs    the schema tree (entity `SchemaTree`): model, loads,
                            keys; pure build/sync fns
                 files.rs   the Files view's tree (entity `FileTree`), the folder,
                            the watcher, File tabs, the unsaved-changes question
                 bottom.rs  the bottom panel: query log | messages | the terminal
                            (entity `TerminalPanel`)
                 update.rs  the updater (entity `Updater`: check, download,
                            install) + restart / quit-time install
                 tabs.rs    tab accessors/lifecycle + table_query/apply_where
                 tab.rs     Tab (an entity): what each kind of tab owns, how it's built
                 tab_view.rs a tab draws itself: toolbar, editor, results, pager
                 grid.rs    ResultDelegate: the grid widget's delegate (draws a tab's rows)
                 query.rs   run/explain/sort/format, `QueryLog`, `drain_query`
                 session.rs per-connection saved tabs + the `store` disk shim
                            (in-memory under test)
                 staged.rs  a tab's rows + staged changes (`StagedEdits`, no gpui):
                            the editing rules, unit-tested without a window
                 edit.rs    inline editing: wraps staged.rs with cursor, status, apply
                 discard.rs the question before staged changes are dropped
                 undo.rs    per-tab undo / redo (snapshots of `StagedEdits`)
                 select.rs  grid row selection (`RowSel`), Explorer-style mouse
                 autoscroll.rs  middle-click autoscroll of the grid
                 keynav.rs  keyboard navigation, `bind_keys` (EVERY binding of the
                            workspace), the shortcut sheet (`SHORTCUTS`)
                 menu.rs    the application menu (☰ / macOS menu bar) and the
                            command palette, which lists the menus' items
                 modal.rs   dialogs: one-at-a-time `Modal` (a question's data in
                            its variant), focus trap, backdrop
                 settings.rs the Settings dialog (`SettingsPage`) + every setter
                            (`change_settings`)
                 export.rs  CSV/JSON/INSERTs/COPY/TSV export
                 view.rs    impl Render for Workspace (the layout), the center
                            pane, the key handlers, shared view helpers
                            (`tool_button`, `spinner`, `fill` / `weighted`, …)
                 chrome.rs  title bar, tab strip, status bar
                 sidebar_view.rs the sidebar: header, schema / file tree rows, menus
                 dialogs.rs the questions' dialogs, shortcut sheet, palette
                 conn_view.rs the connections dialog (list + form)
                 colors.rs / util.rs   palette / pure SQL+config helpers
                 test_support.rs       shared #[cfg(test)] fixtures
               Child modules see Workspace's private fields (defined in the
               parent module) — methods moved out of mod.rs are `pub(super)`
               so siblings/tests can call them. No visibility bumps beyond that.
               Also lsp.rs (the `sqls` completion client), terminal.rs +
               terminal_view.rs (embedded terminal), main.rs (entry, WSL X11
               guard, theme).
```

The UI talks to the DB only through `DbHandle` channels; it never touches Tokio
(`skimrow_db::QueryStream` names the query-event receiver so the UI needn't).

## Build / run / test

- Source the env every shell: `. "$HOME/.cargo/env"` (cargo not on PATH otherwise).
- Build: `cargo build -p skimrow-app`. Run: `./target/debug/skimrow` (`make run`
  also stages the dev `sqls` next to it).
- On WSL the app forces the X11 backend (gpui Wayland panics under WSLg) — handled
  in `main.rs::is_wsl`.
- Tests: `cargo test --workspace`. Postgres integration tests are gated on env (they
  return early without it, and still show as passed):
  `SKIMROW_TEST_HOST=127.0.0.1 SKIMROW_TEST_USER=zdb SKIMROW_TEST_DB=zdb SKIMROW_TEST_PASSWORD=zdb cargo test --workspace`.
  On the dev box a native Postgres 16 runs (no docker): `sudo pg_ctlcluster 16 main start`
  (role/db/pw all `zdb` — the pre-rename name, kept). SSH-tunnel tests need
  `SKIMROW_TEST_SSH_*` too (`docs/dev/database.md`).
- Lint: `make clippy` (`--workspace --all-targets -D warnings`). Format: `make fmt`
  (`cargo fmt --all`, `rustfmt.toml`).
- CI (`.github/workflows/build.yml`): `fmt`; `test-linux` (clippy + every test against a
  Postgres service); `test-macos`; release builds for every OS × arch. Releases:
  `docs/dev/build-and-release.md`.
- gpui UI tests use `#[gpui::test]` (gpui's `test-support` dev-feature).
- Run dev with a connection via env: `SKIMROW_HOST/USER/DB/PASSWORD`, `SKIMROW_SSL_DISABLE=1`
  (`SKIMROW_NAME` labels it; default "dev"; `SKIMROW_FOLDER` its Files folder).
  `SKIMROW_LOG=1` prints milestones; `SKIMROW_SELFTEST=1` runs a demo query after connect.

## Commits

- **Title only. No body, no description, no bullet list of changes.**
- **NEVER add a `Co-Authored-By:` trailer** (no AI co-author line, ever), and no
  "Generated with …" line in PR descriptions.

## Notes by area (`docs/dev/`)

| Note | Covers |
|---|---|
| `database.md` | the pool, sessions, transaction pinning, cancel, connection setup, connecting on slow networks, the connection form, SSH tunnels |
| `editing.md` | the grid widget as we use it, cell editor, cursor + row selection, staged edits and Apply, undo / redo, column resize, the value pane |
| `tabs-and-results.md` | tabs (`Tab`), toolbar, loader, pager, Table-tab filter bar, what a run shows (messages, row cap), EXPLAIN, export |
| `editor.md` | Run / Format in the SQL editors, `sqls` completion, error marks + banner |
| `workspace.md` | application menu, tab bar, status bar, Settings dialog, schema tree, Files view, saved tabs, settings + window geometry on disk |
| `keyboard.md` | how keys reach handlers, binding rules, Tab order, dialogs' keyboard, the shortcut sheet |
| `terminal.md` | the embedded terminal |
| `gpui.md` | gpui / gpui-component traps: title bar, layout (percentage heights, wide grids), inputs, icons, themes |
| `build-and-release.md` | Windows / macOS builds, releases + build info, self-update, the zdb → skimrow rename, the app icon |
| `gui-testing.md` | driving the GUI on Xvfb, checking Windows builds from WSL |

## Rules that apply everywhere

- **Tests never touch the dev machine's real files.** Settings writes go through
  `Workspace::save_settings` (`#[cfg(not(test))]`); session / scratch I/O through
  `session::store` (in-memory under test); update checks, the file watcher and
  `init_updates` never start under test; tests write files only under
  `std::env::temp_dir()`.
- **The gpui test scheduler aborts on wakeups from other threads**: UI tests use
  `DbHandle::idle()` / `unserved()` (feature `test-support`), never
  `DbHandle::spawn()`. (`gpui.md`)
- **Tabs are entities** (`tab.rs`): read with `tab(id, cx)`, change with
  `with_tab(id, cx, |tab| …)` (or `tab_mut`, dropping the guard before using `cx` again);
  never keep a strong `Entity<Tab>` in a task or callback — a closed tab must be freed
  (its DB session closes on drop). A kind's own state is behind `editor()` / `pane()` /
  `browse()` / `doc()`. (`tabs-and-results.md`)
- **A tab draws itself** (`tab_view.rs`, `impl Render for Tab`); its buttons reach the
  workspace through `Ws` (a weak handle: `ws.listener(…)` where the workspace's own
  elements use `cx.listener(…)`). (`tabs-and-results.md`)
- **Async results find their tab again.** Every DB call goes through `spawn_db`; the
  handler applies its result with `with_run(tab_id, gen, …)`, which drops it when the tab
  was closed, stopped or re-run meanwhile. (`tabs-and-results.md`)
- **Parts are entities**: the connection, the schema tree, the Files tree, the terminal
  and the updater. Each owns its state and its async work, and tells the workspace what
  happened through its events (`ConnectionEvent`, `TreeEvent`, …; status lines too);
  the workspace observes each for redraws and does what touches the rest. Read one with
  `x.read(cx)`, change it through its methods with `x.update(cx, …)`. (`workspace.md`)
- **`render` draws; it doesn't repair state.** A path with no `&mut Window` (an async
  result, a part's event) that needs one — to open a tab, move the keyboard, fill an
  input — uses `with_window`, never a flag for the next frame. A dialog opens through
  `show_modal`; a question whose subject goes closes in `drop_stale_dialog`, called where
  that changes. (`workspace.md`)
- **A dialog carries its data**: a question's subject (the tab, the host key, the
  unsaved files, the staged changes) and its "Don't ask again" box live in its `Modal`
  variant, never in a side field — they go when the dialog does. (`workspace.md`)
- **gpui-component**: `set_value` doesn't emit `InputEvent::Change` (use `replace_all`
  where a subscriber must hear it); switch themes with `colors::change_theme`; spinners
  with `view::spinner()`; a new icon needs its SVG in `assets.rs`. (`gpui.md`)
- **Layout**: no percentage heights for panes — flex weights (`view.rs::fill` /
  `weighted`); `min_w(0)` + `overflow_hidden` on the whole chain down to a wide grid;
  an explicit `.size()` on every resizable panel. (`gpui.md`)
- **Text inputs**: never a newline in a multi-line input's placeholder (crashes on
  Windows); never a newline in a single-line input's text (gpui panics) — multi-line
  cell values go to the value pane. (`gpui.md`, `editing.md`)
- **Keys**: a binding with no context outranks every context binding; the grid
  widget's context is `DataTable`; a tooltip / menu shows an action's LAST-bound key
  (`ctrl_and_cmd!` / `primary!`); every binding is registered in `keynav::bind_keys`
  and gets a row in `keynav::SHORTCUTS` (`Keys::Bound`: its keys read from the binding);
  a menu item needs an action with a root handler — the command palette lists the menus'
  items, so a menu item is a palette command too. (`keyboard.md`)
- **Title bar**: the `Drag` area must not wrap the window controls, and nothing that
  contains the title bar may `track_focus` — either kills min / max / close on Windows.
  (`gpui.md`, `keyboard.md`)
- **Staged edits** live in `Tab.edits` (`staged.rs`): change them through its
  operations, never field by field. They address a loaded row by its key AS LOADED; a
  row's UPDATEs merge into one; Apply inside the tab's open transaction is a savepoint,
  never `BEGIN … COMMIT`. A new entry point that changes staged state goes through
  `undoable`. (`editing.md`)
- **Settings on disk** have one writer (the in-memory copy), are written atomically,
  and a file that can't be read is kept aside, never overwritten; a setting changes
  through `change_settings` (`settings.rs`). (`workspace.md`)
- A background command's "exit 0" from `… | tee | tail` is the tail's exit — grep the
  log for `error:` to confirm a build actually passed.
- **Check the GUI on Xvfb `:99`, never the user's display**, with an isolated
  `XDG_CONFIG_HOME` (running the app writes its config dir); stop it with
  `pkill -x skimrow`. (`gui-testing.md`)
- The app was called **zdb** until v0.8.0: the checkout dir, the local Postgres role
  and `/mnt/c/zdbtest` keep the old name; the old config dir is moved over at startup,
  keychain entries on first read. (`build-and-release.md`)
