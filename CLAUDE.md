# CLAUDE.md — working notes for skimrow

Guidance for future Claude sessions working in this repo. Keep it current.

## What skimrow is

A fast, Zed-style desktop PostgreSQL client built in Rust on **gpui** (Zed's UI
framework). Single active connection at a time; inline-editable result grids;
SQL editor; embedded terminal; command palette; light/dark theme.

## Workspace layout

```
crates/
  skimrow-db/      data layer: async DbHandle (own Tokio runtime thread + channels),
               streaming query exec, schema introspection, inline-edit engine
               (edit.rs), query editability describe (actor.rs run_describe),
               rustls(ring) TLS. A ConnId owns a connection POOL (see "DB pool"
               below). Auto-reconnect: dead pooled connections are dropped and
               redialed; a job whose SUBMIT hit a silently-dead socket retries
               once on a fresh one (safe — nothing reached the server;
               mid-stream failures never retry). 10s TCP connect_timeout + 120s
               keepalive in config.rs; the WHOLE dial (SSH tunnel, TCP, TLS,
               login, init SQL) is capped by `ConnectionConfig.connect_timeout`
               (Settings, default 30s → `DbError::Timeout`). See "Slow networks".
  skimrow-config/  JSON settings (connections, theme, keymap) + OS-keychain passwords
               (secret.rs, keyring; per-OS backend).
  skimrow-update/  self-update, no gpui: GitHub latest-release lookup (ureq, rustls/ring,
               OS roots via rustls-native-certs), download + sha256 check, unpack,
               swap-in install, leftover cleanup. Blocking; the app runs it off the
               UI thread. See "Updates" below.
  skimrow-app/     gpui app (bin `skimrow`): workspace/ (the UI — ONE `Workspace` gpui
               entity, split by concern into child modules; each file holds an
               `impl Workspace` block + its own tests):
                 mod.rs     struct def + new(), actions!, palette/terminal/
                            selftest, and `spawn_db` (the one async-result
                            helper every DB call funnels through)
                 conn.rs    connect/switch/save + `ConnForm` (add-form inputs)
                 tabs.rs    tab accessors/lifecycle + table_query/apply_where
                 tree.rs    schema sidebar: `SchemaTree` (all tree state, incl.
                            reset()), model types, pure build/sync fns, loaders
                 files.rs   the sidebar's Files view (the connection's folder
                            as a lazy tree) + File tabs: load / save, and the
                            unsaved-changes question (`ask_unsaved`)
                 query.rs   run/explain/sort/format, `QueryLog`, `drain_query`
                 session.rs per-connection saved tabs: snapshot/restore/debounced
                            save + the `store` disk shim (in-memory under test)
                 edit.rs    inline-edit staging/apply, row add/delete
                 undo.rs    per-tab undo / redo of the staged changes
                 autoscroll.rs  middle-click (wheel-press) autoscroll of the grid
                 select.rs  grid row selection model (`RowSel`) + Explorer-style
                            mouse selection: press / Ctrl+click / drag, edge scroll
                 keynav.rs  keyboard navigation: cell cursor, tree keys, pane
                            focus, tab keys + `bind_nav_keys` (ALL nav bindings)
                 menu.rs    the application menu (☰ in the title bar on Win/Linux,
                            the native menu bar on macOS), its actions, Quit /
                            Disconnect wiring
                 modal.rs   dialogs: one-at-a-time `Modal` state, focus trap,
                            the shared occluding backdrop (`modal_layer`)
                 settings.rs the Settings dialog: category list on the left
                            (`SettingsPage`), one page of settings at a time
                 export.rs  CSV/JSON/INSERTs/TSV export
                 update.rs  updater state machine: auto/manual check, background
                            download, "Restart to update", install on quit
                 view.rs    all render_* + impl Render
                 grid.rs    Tab/TabKind + ResultDelegate
                 colors.rs / util.rs   palette / pure SQL+config helpers
                 test_support.rs       shared #[cfg(test)] fixtures
               Child modules see Workspace's private fields (defined in the
               parent module) — methods moved out of mod.rs are `pub(super)`
               so siblings/tests can call them. No visibility bumps beyond that.
               Also terminal.rs (PTY + theme palette + shell resolution) and
               terminal_view.rs (grid painting, selection, mouse, clipboard; see the
               terminal notes), main.rs (entry, WSL X11 guard, keybindings, theme).
```

The UI talks to the DB only through `DbHandle` channels; it never touches Tokio
(`skimrow_db::QueryStream` names the query-event receiver so the UI needn't).

## Build / run / test

- Source the env every shell: `. "$HOME/.cargo/env"` (cargo not on PATH otherwise).
- Build: `cargo build -p skimrow-app`. Run: `./target/debug/skimrow`.
- On WSL the app forces the X11 backend (gpui Wayland panics under WSLg) — handled
  in `main.rs::is_wsl`.
- Tests: `cargo test`. Postgres integration tests are gated on env:
  `SKIMROW_TEST_HOST=127.0.0.1 SKIMROW_TEST_USER=zdb SKIMROW_TEST_DB=zdb SKIMROW_TEST_PASSWORD=zdb cargo test`.
  A native Postgres 16 runs locally (no docker): `sudo pg_ctlcluster 16 main start`
  (role/db/pw all `zdb` — the pre-rename name, kept).
- Format with `make fmt` (`cargo fmt --all`, config in `rustfmt.toml`); CI's `fmt` job
  runs `cargo fmt --all --check` and fails on anything unformatted.
- gpui UI tests use `#[gpui::test]` and need gpui's `test-support` dev-feature
  (already set in skimrow-app `[dev-dependencies]`).
- Run dev with a connection via env: `SKIMROW_HOST/USER/DB/PASSWORD`, `SKIMROW_SSL_DISABLE=1`
  (`SKIMROW_NAME` labels it; default "dev").
  `SKIMROW_LOG=1` prints milestones; `SKIMROW_SELFTEST=1` runs a demo query after connect.
- **Drive the GUI on a virtual display, not the user's.** WSLg windows land on the user's
  desktop and `xdotool` moves THEIR mouse. Xvfb is installed: `Xvfb :99 -screen 0
  2400x1600x24 &`, then run skimrow with `DISPLAY=:99` (+ `env -u WAYLAND_DISPLAY`) and an
  isolated `XDG_CONFIG_HOME=/tmp/...` (a `settings.json` there sets theme / window size /
  panels; seed `skimrow/tabs/env.json` + `skimrow/scratch/env.sql` to restore tabs). Screenshot with
  `import -window <id>`. Rendering works (lavapipe). `GPUI_X11_SCALE_FACTOR=1.25` reproduces
  the user's Windows DPI — fractional-scale layout bugs show up here (see the editor-split
  note). README screenshots (`docs/screenshots/`) were taken this way at 1440×900 @1.25
  against the demo DB `shop` (`scripts/demo-shop.sql`; how to create it is in its header).

## Windows builds

Target is **Windows on ARM64** (the dev box is WSL2 aarch64; the host is ARM64).

- **Build natively on Windows only** (locally with MSVC tools, or CI:
  `.github/workflows/build.yml` builds every OS × arch on native runners).
  gpui's build script precompiles its HLSL shaders with `fxc` (Windows SDK) and
  embeds them — but only when building **on** Windows. Cross-compiling from
  Linux leaves gpui without shaders → `Error creating DirectWriteTextSystem`
  on the user's machine. (We used to work around this with a vendored/patched
  gpui + `debug-assertions = true` + a bundled `shaders/` folder; that whole
  path was removed — see BUILDING-WINDOWS.md.)
- Resources: `crates/skimrow-app/build.rs` (embed-resource) GENERATES `skimrow.rc` into
  `OUT_DIR` (absolute forward-slash paths to `resources/`): `skimrow.ico` (app icon) +
  a `VERSIONINFO` block from the build info (Explorer → Properties → Details), and
  `skimrow.manifest` (Common-Controls v6 → fixes `TaskDialogIndirect`) ONLY when
  cross-compiling — a native build gets gpui's manifest and a second one collides. GUI subsystem via `#![cfg_attr(target_os="windows", ...)]`.
  MSVC's `link.exe` also auto-embeds a default manifest which collides with ours
  → `/MANIFEST:NO` in `.cargo/config.toml` for the msvc targets.
- CI's Package step drops `skimrow.exe` + `sqls.exe` into the artifact; no extra
  runtime files needed.

## macOS builds

**Always ship the `.app` bundle, never the bare `skimrow` executable.** Finder cannot
launch a Unix executable — double-clicking one makes it open **Terminal** and run
the app from there, and it shows the generic exec icon (no `CFBundleIconFile`).
That was the whole "it starts a terminal first / has no icon" symptom.

- `scripts/package-macos.sh [arch]` assembles `dist/skimrow.app` (must run ON a Mac —
  no macOS SDK on the Linux dev box). Env: `SKIMROW_SKIP_BUILD=1` reuses an existing
  release binary (CI already built one into `target/release`), `SKIMROW_ZIP=1` also
  writes `dist/skimrow-macos-<arch>.zip` via `ditto`.
- The script ad-hoc **codesigns** the bundle (`codesign --force --deep --sign -`):
  Apple Silicon refuses unsigned code, and adding `sqls`/Info.plist invalidates the
  linker's own ad-hoc signature on the bare binary. It then `lsregister -f`s the
  path — macOS caches bundle icons **per path** and otherwise keeps showing the old
  or generic one (same class of trap as the Windows Explorer icon cache).
- Icon: `scripts/gen-icon.py` emits BOTH `resources/skimrow.ico` and `resources/skimrow.icns`.
  The `.icns` is written by a small pure-Python packer (`icns` header + `type/len/PNG`
  entries) because Pillow's own ICNS *writer* shells out to macOS-only `iconutil`,
  and we generate here on Linux. Art is inset to 824/1024 (Apple's icon grid) or it
  looks oversized in the Dock.
- CI (`build.yml` Package step) branches on `goos == darwin`: runs the script and
  uploads `skimrow.app.zip`. Upload-artifact does NOT preserve the exec bit or bundle
  layout, so the inner `ditto` zip is required, not cosmetic.
- Distributing it: ad-hoc signing ≠ notarized, so a downloaded copy needs
  `xattr -dr com.apple.quarantine /Applications/skimrow.app` once (Gatekeeper otherwise says
  "damaged"). Deliberately NOT in the README (the user's call: keep it short).

## Releases + build info

- **Releasing** = `.github/workflows/release.yml`, manual (`workflow_dispatch`) with
  `version` (`0.6.0`, no `v`; a `-rc.1` suffix → pre-release) + `notes` (markdown). The
  web form's text box is ONE line, so multi-line notes go via the CLI:
  `gh workflow run release.yml -f version=0.6.0 -f notes="$(cat notes.md)"`.
  Flow: `prepare` bumps `[workspace.package] version` + `cargo update --workspace`
  (rewrites only the member entries of Cargo.lock), commits
  "Release vX" as github-actions[bot] onto a temp `release/vX` branch → `build.yml`
  runs as a reusable workflow (`workflow_call`, inputs `ref` + `version`) on that
  commit, incl. the fmt / macOS-test gates → `publish` fast-forwards master to it
  (plain push: fails if master moved — re-run), and `gh release create vX --target
  <sha>` makes the tag + release with one flat zip per target (exec bit restored on
  Linux — artifacts drop it) → `cleanup` deletes the temp branch whatever happened.
  Nothing hits master or gets tagged before every build passed. GITHUB_TOKEN pushes
  don't trigger `build.yml`'s `on: push`, so no duplicate runs. A branch protection
  rule on master would block the bump push.
- `build.yml`'s concurrency group is `${{ github.workflow }}-${{ github.ref }}`:
  under `workflow_call` that's the CALLER's name, so a push to master can't cancel a
  release's builds.
- **Build info** (`crates/skimrow-app/build.rs` → `SKIMROW_BUILD_*` rustc envs →
  `src/build_info.rs`): version = `$SKIMROW_VERSION` (the release passes it; the bump
  commit isn't tagged yet when it builds) else `git describe --tags --dirty` else the
  Cargo version; commit + dirty flag, commit date, build date (`SOURCE_DATE_EPOCH`
  honored), target, profile, `rustc -V`. Shown in Settings → About (commit links to
  GitHub via `CARGO_PKG_REPOSITORY`, Copy = the `--version` text) and by
  `skimrow --version`/`-V` (checked first thing in `main`; on Windows it
  `AttachConsole`s the parent console — GUI-subsystem exe). build.rs reruns only when
  git HEAD / the branch ref / tags / the index change, so "dirty" follows `git add`,
  not unsaved edits. CI checks out with `fetch-depth: 0` for describe. A local clone
  without the latest tag describes from an older one (`git fetch --tags`).
- macOS `Info.plist` versions come from the root Cargo.toml (numeric part) in
  `package-macos.sh`.

## Testing Windows builds HERE (WSL interop)

The WSL host can run Windows exes directly:
- Copy build to a Windows path: `cp ... /mnt/c/zdbtest/` (interop dislikes UNC cwd).
- Run + capture stderr (panics show even for GUI subsystem):
  `cmd.exe /c "C:\\zdbtest\\skimrow.exe & echo EXITCODE=%errorlevel%"`.
- Screenshot a specific window (works when occluded) with PowerShell + Win32
  `PrintWindow(hwnd, hdc, 2)`. This is how UI changes are verified visually.
- **DPI SCREENSHOT TRAP (cost hours once):** the host is 125% DPI; the window is
  ~1536×864 *logical* = ~1920×1080 *physical*. A DPI-**unaware** PowerShell calls
  `GetWindowRect` and gets VIRTUALIZED (logical-ish) coords, makes an undersized
  bitmap, and `PrintWindow` then captures only the LEFT ~80% of the window — the
  right edge (e.g. title-bar window controls) is silently cropped out, looking
  like it "didn't render". FIX: call `[shcore]::SetProcessDpiAwareness(2)` at the
  top of the capture script so `GetWindowRect` returns full physical size and the
  bitmap covers the whole window. Don't debug "missing" right-edge UI until the
  capture is DPI-aware. (`/mnt/c/zdbtest/capdpi.ps1` is the DPI-aware version.)
- Windows settings path: `%APPDATA%\skimrow\config\settings.json` (directories crate
  adds the `config` subdir). Keychain = Windows Credential Manager (service `skimrow`).

## Commits

- **Title only. No body, no description, no bullet list of changes.**
- **NEVER add a `Co-Authored-By:` trailer** (no Claude co-author line, ever).

## Gotchas

- **Updates** (`crates/skimrow-update`, `workspace/update.rs`), Zed-style: a check 10s after
  start then hourly (`Settings.auto_update`, default on) asks
  `api.github.com/repos/tochk/skimrow/releases/latest` (stable only; unauthenticated, 60/h/IP;
  `User-Agent: skimrow/<version>`, nothing else), downloads this target's asset
  (`skimrow_update::asset_name` — the release.yml zip names; renaming one breaks updating for
  every existing install) into `<cache_dir>/update/<version>/`, checks size + the asset's
  `digest` sha256, unpacks ONLY the expected top-level names (`skimrow[.exe]`, `sqls[.exe]`;
  macOS `skimrow.app.zip` → `ditto -x -k`), then the title bar shows ONE button, **Restart to
  update** (`UpdateState::Ready`). Click → `ConfirmRestart` only if work would be lost
  (`unsaved_work`: staged edits, open transaction, running query, cell being edited) → the
  close-path flushes → `skimrow_update::install` on `background_spawn` → `cx.set_restart_path`
  + `cx.restart()` (gpui's own: waits for our pid, relaunches; bash / `open` / PowerShell).
  **Quitting installs a Ready update too** (the user's call, as Zed): `install_on_quit` from
  `on_window_should_close`, the Linux title-bar ×, and `cx.on_app_quit`. Settings → Updates has
  the status line + Check for updates; palette has "Check for updates" / "Restart to update".
  - **Dev builds never replace themselves** (`build_info::self_update_allowed`: release profile,
    not dirty, not a `git describe` version — semver would read `0.9.0-3-gabc` as OLDER than
    0.9.0, so `skimrow_update::base_version` compares from the described tag). There and when
    the install isn't writable (Program Files, /usr/bin, a root-owned .app) or the release has
    no asset for this target, the state is `Manual` → a ghost "X available" button opens the
    release page. `SKIMROW_UPDATE_URL` (a JSON shaped like GitHub's answer) overrides the
    endpoint AND lifts the dev gate — for testing only.
  - **The install path is captured at startup** (`init_updates` in `main`, an `OnceLock`): on
    Linux `current_exe()` reads `/proc/self/exe`, which says `… (deleted)` once the binary is
    replaced, so neither it nor gpui's default restart path work afterwards. Tests never call
    `init_updates`, so no test can install anything.
  - Swap = copy each staged file to `<target>.new` in the install dir (same filesystem), then
    `<target>` → `<target>.old` (Windows allows renaming a running exe, not deleting it),
    `.new` → `<target>`, renames retried (Defender locks fresh exes), rolled back on failure.
    `.old` is deleted at once where the OS lets us; `cleanup` at the next start gets the rest,
    and `prune` drops staged versions that aren't newer than the running one.
  - Verify end to end with a release-like build copied out of `target/` (the swap replaces the
    binary it runs!) + `python3 -m http.server` serving `latest.json` (`tag_name`, `html_url`,
    `assets[{name, browser_download_url, size}]`) and the zip, `SKIMROW_UPDATE_URL` pointing at
    it, isolated `XDG_CONFIG_HOME` / `XDG_CACHE_HOME`.

- **The app was called `zdb` until v0.8.0** (renamed to skimrow; the repo checkout dir and
  the local Postgres role / `/mnt/c/zdbtest` kept the old name). Existing installs are carried
  over: `main.rs` calls `skimrow_config::migrate_legacy_config()` once at startup, which
  renames the old `ProjectDirs("zdb")` config dir to the new one ONLY while the new one
  doesn't exist (Windows: `%APPDATA%\zdb\config` → `%APPDATA%\skimrow\config`, empty
  `zdb` parent removed). Never call it from the path helpers — tests reach those and would
  move the dev machine's real config. Keychain: `secret::get_password` falls back to service
  `zdb` and moves the entry over; `delete_password` deletes under both (else a deleted
  connection's old password would come back through the fallback).

- Background-command "exit 0" from `… | tee | tail` is the tail's exit — always
  grep the log for `error:` to confirm a build actually passed.
- **UI stack**: `gpui-pre` 0.3.10 (renamed to `gpui` in Cargo.toml; Zed's pre-release gpui,
  which gpui-component pins exactly) + `gpui-pre-platform` (`gpui_platform::application()`;
  platform backends are separate crates now, Linux renders through wgpu) + gpui-component
  0.8.1. Things that changed under us and fail SILENTLY or only at runtime:
  - **`set_value` no longer emits `InputEvent::Change`.** Use `replace_all` wherever a
    subscriber must hear it (session save, error marks, tree filter, shell setting, Format,
    header sort, the filter boxes' ×); it keeps undo history, so NOT for the cell inputs,
    where undo would bring back another cell's value.
  - **Input split into three states**: `InputState`/`Input` (one line), `TextareaState`/
    `Textarea`, `EditorState`/`Editor`. Only `EditorState` has LSP (`lsp_mut()`) and diagnostics,
    so WHERE / ORDER BY / LIMIT are one-line editors (`grid.rs::one_line_editor`,
    `submit_on_enter`); Tab there would indent, so `render_filter_bar` `capture_action`s
    `IndentInline`/`OutdentInline` into field steps. `Editor` has no `prefix`; layout tests read
    `input_bounds()`, which excludes padding and border.
  - Stock `secondary` got much lighter and the default Button draws a border:
    `colors.rs::change_theme` (ALWAYS use it, not `Theme::change`) keeps the old chrome and
    zebra rows; pane / toolbar Buttons are `.ghost()`.
  - **The test scheduler rejects wakeups from other threads** (it aborts the test process).
    UI tests use `DbHandle::idle()`, or `unserved()` + its helpers to answer on the test's
    own thread (`refuse_all` / `fail_all` / `accept_connects` / `report_phase` /
    `pending_jobs` / `fail_jobs` / `answer_applies` / `answer_queries`; the ones that look without answering
    keep the requests in `Unserved.held`); never `DbHandle::spawn()`, and no reader thread
    that hits EOF. `test_support::unserved_workspace` builds one.
- Driving the app on WSL X11: stop it with `pkill -x skimrow` — `pkill -f target/debug/skimrow`
  matches (and kills) the shell running the command. `import -window` silently crops a
  window that extends past the screen (bottom-panel UI "missing"): `xdotool windowmove`
  it on-screen first. Synthetic hover (tooltips, diagnostic popovers) only registers
  after a synthetic click in the window. Running the app writes the REAL
  `~/.config/skimrow` (env connection's tabs → `tabs/env.json`, scratch → `scratch/env.sql`,
  settings toggled in the UI) — clean up after testing.
- **Custom (Zed-style) title bar** lives in `workspace.rs::render_titlebar` (not
  the gpui-component `TitleBar`). Window opens borderless via
  `gpui_component::TitleBar::title_bar_options()` in `main.rs` (`appears_transparent`
  → gpui sets `hide_title_bar`, killing the native frame on Win/Linux).
  Key lessons baked in:
  - We DON'T use gpui-component's `TitleBar` widget: its min/max/close glyphs take
    color from the ambient `window.text_style()` (no explicit color), which an
    ancestor `.text_color` does NOT reach → they render invisible. Our buttons set
    an explicit `.text_color` on each `Icon::empty().path(...)` (window-{minimize,
    maximize,restore,close}.svg, added to `assets.rs`).
  - Window controls work natively on Windows via `.window_control_area(Min/Max/
    Close/Drag)` hit-test hints (events.rs maps them to HTMINBUTTON/HTCLOSE/
    HTCAPTION); Linux gets `on_click` → `window.{minimize,zoom,remove}_window()`.
  - **The `Drag` area must NOT wrap the control buttons** (cost a debugging round).
    gpui's `on_hit_test_window_control` callback (window.rs) returns the FIRST
    `window_control_hitbox` under the cursor *in paint order*, and a parent paints
    before its children. So tagging the whole title bar `Drag` makes EVERY button
    resolve to `Drag` (the bar wins) → min/max/close clicks do nothing (you can
    only drag). FIX (mirrors gpui-component's own `TitleBar`): put `Drag` on a
    `flex_1` wrapper around the LEFT content only; keep `controls` a sibling
    OUTSIDE any drag area. The flex_1 drag region also pushes controls to the
    right edge (no `justify_between` needed). Symptom is invisible in a screenshot
    (buttons render fine); verify by actually clicking — `/mnt/c/zdbtest/ctl.ps1`
    clicks a control then reports whether the window closed/minimized/resized.
  - The bar width is set EXPLICITLY to `window.viewport_size().width`. `w_full` +
    `justify_between` FAILS: the results table's min-content width inflates the
    column's *layout* width past the window, so `justify_between`/`flex-grow`/
    `absolute right_0` distribute over that inflated width and shove the controls
    off-screen right (the bar still *paints* full-width, so it's invisible unless
    you DPI-correctly screenshot the right edge — see the DPI trap above). A
    definite width pins the right edge. Also gave `content` + its main wrapper
    `min_w(0)`+`overflow_hidden` so the table can't inflate the column.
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
- **NEVER put a newline in a multi-line input's placeholder** — it CRASHES the app on Windows
  only (the Settings dialog did; hit on gpui-component 0.5.1, keep obeying it). It lays out an empty multi-line input's
  placeholder line by line but shapes each line with ONE run as long as the whole
  placeholder; DirectWrite's `layout_line` slices `&text[offset..offset + run.len]` → byte
  index out of range. Linux's text system tolerates it, so it never shows up here.
- **SSH tunnels** (`skimrow-db/src/ssh.rs`, russh with the `ring` backend — its default aws-lc
  needs cmake + nasm on Windows). A connection with `ConnectionConfig.ssh` gets a `Tunnel`
  (owned by its `ConnState`): one SSH session + a listener on a free 127.0.0.1 port, each
  accepted socket carried over its own `direct-tcpip` channel. Everything dials that local
  end — pool dials, CANCEL requests, and `sqls` (`DbHandle::open` returns `Connected.local`;
  `conn.rs::lsp_config` points sqls there, verify-full → verify-ca as it has no real host
  name). Postgres gets it as tokio-postgres `hostaddr` (`to_pg_config_at`): `host` stays the
  real name, so TLS verify-full and the cancel token's TLS still check it. DON'T call
  `Config::port` twice — it APPENDS (two ports for one host = config error).
  - Host keys: looked up in `~/.ssh/known_hosts` (read only) + skimrow's own
    `<config>/skimrow/known_hosts` (`skimrow_config::known_hosts_files`). Unknown =
    `DbError::UnknownHostKey(HostKey)` → `Modal::TrustHostKey` (fingerprint) → Trust writes
    skimrow's file (`skimrow_db::trust_host_key`; a no-op under test) and connects again. A CHANGED
    key is refused with the file + line. russh's `learn_known_hosts_path` starts a new file
    with a blank line, hence our own writer.
  - Auth: `SshAuth::{Key(path; empty = id_ed25519/id_ecdsa/id_rsa), Password (falls back to
    keyboard-interactive), Agent (SSH_AUTH_SOCK; Windows: OpenSSH agent pipe, then Pageant)}`.
    The password / key passphrase is in the keychain under `secret::ssh_account(name)`
    (`"<name> (ssh)"`), resolved off the UI thread in `start_connect` like the DB password;
    `store_entry` stores / renames / deletes both secrets in one background task.
  - A dead session (network drop, sshd restart) is reopened by the next channel open; a
    channel that doesn't open within 10s marks the session stale (a quietly dead socket isn't
    `is_closed()` until keepalives run out). A failed dial reports the tunnel's reason
    (`Tunnel::failure`), not the bare closed socket.
  - Tests: `skimrow-db/tests/ssh.rs`, gated on `SKIMROW_TEST_SSH_{HOST,PORT,USER,KEY}` + the Postgres
    env. An unprivileged sshd works for it (own host key, `UsePAM no`, `StrictModes no`,
    `AuthorizedKeysFile` in /tmp, high port; it can only log in as you, password auth fails).
- **Connection form edits too** (`conn.rs::ConnForm`, pencil button per list row — a SIBLING
  of the row's connect click area). `ConnForm.editing` = the entry id; `fill` loads it (never
  the password: masked input, empty = keep the keychain's). Save updates the entry in place
  (same id → its tabs/scratch stay; list order kept), refuses another entry's name, and a
  rename moves the keychain password to the new name off the UI thread (`store_entry`; a
  reconnect waits for that read). Form + list buttons are right-aligned (Cancel, then primary).
  **Test** (left of them, `conn.rs::test_connection`) checks the form as Save does
  (`read_form`, shared), then `DbHandle::test`: ONE connection (SSH tunnel + setup included)
  asks `version()` and everything closes — no pool, nothing saved. Untyped secrets of an
  edited entry come from its OLD name (cache, else keychain off the UI thread). Result =
  green / red line above the buttons (`ConnForm.test`); `test_gen` drops a late answer after
  a refill or re-test. `Unserved::pass_tests` / `fail_all` answer it in UI tests.
- **Slow networks / connecting** (`conn.rs::start_connect`, `Connecting`, `view.rs::
  connecting_body`). A connect is `Workspace.connecting: Some(Connecting { gen, name, phase,
  since, task })` from the click until the first schema list lands: the sidebar body shows a
  spinner + Cancel, after 5s the PHASE + counter (`ConnPhase::{Keychain, Certificates,
  SshTunnel, Server, Schemas}` — the worker reports the middle three through
  `DbHandle::open_watched`'s `ConnectPhases` receiver; Keychain / Schemas are app-side), and
  the title bar a spinner instead of the grey dot. Connected = phase `Schemas` (no Cancel);
  `load_schemas`' result ends it. Failure / timeout / Cancel → `connect_error` in the sidebar
  with Retry (`connect_or_refresh`) + Connections — no auto-modal (the user's call).
  - **Latest click wins**: `start_connect` bumps `connect_gen` and REPLACES `connecting`,
    dropping the old `task` → its future → `open_watched`'s reply receiver → the worker
    abandons that dial. A stale result that still lands is `disconnect`ed, never applied
    (it used to overwrite `conn` and leak the pool). `connect_done` runs inside that task, so
    it `detach()`es it instead of dropping it.
  - **Deadline**: `Settings.connect_timeout_secs` (default 30, 0 = none; stepper over
    `util::CONNECT_TIMEOUT_STEPS`), set on the config by `start_connect` / `test_connection`
    (`conn::connect_timeout`). Covers every dial — first connect, pool redials, Test, the
    setup trial — via `actor.rs::within`; the keychain read is NOT under it (an OS unlock
    prompt may be waiting). Applies from the next connect.
  - Label-only Buttons show no spinner from `.loading(true)` (gpui-component only swaps an
    EXISTING icon): the form's Test / Save get `.icon(spinner().small())` while busy.
  - Verified on Xvfb through a Python delaying TCP proxy (1.5s per chunk) and a black-hole
    one (accepts, never answers) — `skimrow-db/tests/connect.rs::silent_server` is the same
    trick for the timeout / abandon / worker-not-blocked tests (no Postgres needed except
    the last).
- gpui-component element is `Input` (not TextInput); `.primary()/.danger()` need
  `ButtonVariants`; `cx.theme()` needs `ActiveTheme`; weak self-handle =
  `cx.weak_entity()`.
- Inline editing couples the table delegate to the workspace: `ResultDelegate`
  holds `WeakEntity<Workspace>`, reads editing state in `render_td`, and calls back
  via `weak.update(...)`. Edits accumulate in `pending: Vec<RowEdit>` (optimistically
  shown in the grid, + a blue "N changes staged" toolbar badge). **Apply** = the green ✓
  next to Run / Ctrl+S / the badge → `edit.rs::request_apply`: stages the cell being typed,
  then opens `Modal::ConfirmApply(tab)` listing `pending_statements` (`skimrow_db::edit_statements`
  — the statements WITHOUT the `BEGIN`/`COMMIT`; the batch still runs in one transaction via
  `apply_edits`/`build_batch`). "Don't ask again" (`apply_dont_ask`, reset per opening) counts
  only with Apply and clears `Settings.confirm_apply` (also a Settings checkbox) — then Apply
  runs at once. After success it re-runs `last_sql` (same WHERE/sort/page; `table_page_of`
  knows the page) and forgets `total_rows` if rows were inserted/deleted. There is NO Revert
  button / key any more (the user's call: Refresh discards + reloads, the same thing — it
  was `cancel_pending`, Ctrl+Alt+Z). Edits survive a failed Apply for a retry. There is
  no bottom-panel review pane any more. (Rows don't jump pages after the reload: an empty
  ORDER BY box means primary-key order — see the Table-tab notes.)
- gpui-component `Input` element defaults to CONTENT height (one line). A full-height
  multi-line editor needs its height set: `.h_full()` (a percentage — see the next note for
  when that fails) or, as the Query editor does, flex: `.flex_grow().flex_basis(px(0.))`
  inside a flex column.
- **Percentage heights can silently not resolve (scale-dependent).** The Query/Scratch
  editor used to sit in a gpui-component `v_resizable` panel with `Input::h_full()`; at
  fractional device sizes (the user's 1.25 Windows DPI: 170px → 212.5 device px) taffy left
  the 100% unresolved → the editor collapsed to its one line of text, the rest of its panel
  empty (and sometimes the results stuck at the 100px panel minimum). Fine at scale 1 on
  Linux, so it looked Windows-only. gpui lays out in DEVICE pixels (`taffy.rs` multiplies by
  `scale_factor`). Now `view.rs::editor_split` builds the split from flex WEIGHTS
  (`weighted`/`fill`: grow = share, basis 0, min 0) — no percentages — with our own drag
  handle (`EditorSplitDrag`, `Tab.editor_split`, default `grid::EDITOR_SPLIT` = half;
  `tabs::editor_split_at` clamps panes to 60px; double-click = half again). The results pane
  is there only while `Tab::has_output` (rows, plan, error, messages or a run's loader);
  otherwise the editor fills the tab (the user's ask) — see "Query / Scratch results".
  `view.rs::layout_tests` sweeps window heights (×1.37px steps, bottom panel on/off) and
  checks every box; the test platform's scale is 2.0, and the sweep DOES reproduce the old
  collapse (verified by swapping the old `v_resizable` code back in). Elements that can't take a `debug_selector` (the `Editor`) are measured with `input_bounds()` of its state.
- App icon: regen with `python3 scripts/gen-icon.py` (black rounded square + white DB
  cylinder, no letter) → `resources/skimrow.ico`, embedded via build.rs. build.rs has
  `rerun-if-changed` on the .ico so it re-embeds. Windows Explorer may still show the
  OLD icon from its per-path icon cache even when the taskbar/window icon is correct —
  that's host-side staleness (clear with `ie4uinit.exe -show` / delete iconcache), not
  a build problem.
- **Window geometry is persisted** (`Settings.window: Option<WindowState>` in skimrow-config;
  `skimrow_config::save_window_state` re-reads the file before writing so it never clobbers
  other settings). `main.rs` turns it into `WindowOptions.window_bounds`
  (`Maximized` when the flag is set — gpui stores the RESTORE bounds in that variant),
  dropping bounds that intersect no current display (unplugged monitor → off-screen window).
  Saving has two paths because neither alone is enough: `Workspace::new` registers
  `window.on_window_should_close` (Windows close button / Alt+F4 → WM_CLOSE) and the Linux
  title-bar close button calls `save_window_geometry` before `remove_window()` (that call
  bypasses the OS close path). PLUS `render` calls `track_window_geometry`, which debounces
  a write 500ms after the geometry stops changing — resize renders every frame, and a hard
  exit never reaches any close hook. The disk write is `#[cfg(not(test))]` (tests would
  otherwise stomp the dev machine's real settings.json).
  Verifying on WSL X11: `xdotool windowsize/windowmove` DO work, but synthetic
  `xdotool click`/`key alt+F4` are ignored by the app — don't try to test close paths by
  clicking here; resize + read `~/.config/skimrow/settings.json` instead.
- Resizable panels: gpui-component seeds any `resizable_panel()` WITHOUT an explicit
  `.size()` to `PANEL_MIN_SIZE` (state.rs `sync_panels_count`), then ratio-scales to
  the container. A group where the first panel had no size squeezed the last panel
  off-screen (the bottom query-log pane was clipped below the window). Give
  EVERY panel an explicit `.size()` (the ratios are scaled to fit) — don't leave one
  unsized expecting it to flex-fill.
- **Wide results must be able to scroll horizontally**: a flex item's automatic
  minimum size is its MIN-CONTENT width, and for the grid that's the sum of every
  column width (180px × N). Every ancestor — including gpui-component's
  `resizable_panel` (`flex_grow` + `size_full`, no min-width of its own) — then grows
  to that width, so the Table element believes it fits, its built-in horizontal
  scrollbar never engages, and the off-window columns are simply clipped by the root
  `overflow_hidden` (the "can't scroll right on wide tables" bug). FIX: `min_w(px(0.))`
  + `overflow_hidden` on the WHOLE chain down to the Table — `render_center`'s root,
  `render_tab_body`'s root, the `results` v_flex, and the div wrapping
  `DataTable::new(...)`. One missing link re-breaks it. Same clamp is what keeps the
  title-bar controls on-screen (see the title-bar notes above). Not unit-testable
  (layout lives in gpui's render); verify by running with a 25-column table and
  wheel-scrolling — vertical scroll is unaffected by the clamp.
  The clamp alone still LOOKED broken on Windows: gpui-component defaults to
  `ScrollbarMode::Scrolling`, so the bar appears only *while* scrolling and fades
  after 2s — and horizontal scroll is shift+wheel (gpui's Windows `WM_MOUSEWHEEL`
  handler maps shift→`delta.x`) or a tilt wheel, neither of which anyone tries
  without a visible bar. `main.rs` therefore sets
  `Theme::global_mut(cx).scrollbar_mode = ScrollbarMode::Always` right after
  `Theme::change` (`Theme::change` only rewrites colors, so the setting survives
  the settings modal's live light/dark switch).
- `text_color` on an icon: `Icon::empty().path("icons/<name>.svg").text_color(rgba(..))`
  tints by alpha mask (gpui rasterizes the SVG → coverage → fills with the color), so
  Lucide stroke OR solid-fill SVGs both work. Don't tint an icon the same color as a
  `.danger()`/`.primary()` button background (red-on-red = invisible); use a neutral
  button bg when the glyph itself carries the color (e.g. green play, red minus).
- Icons: gpui-component ships NO SVG files; `IconName` resolves to `icons/<name>.svg`
  loaded via the app's `AssetSource`. Without one, icon buttons render as blank
  squares. We embed the (Lucide, MIT) SVGs we use in `crates/skimrow-app/assets/icons/`
  via `include_bytes!` in `src/assets.rs` and register `.with_assets(Assets)` in
  `main.rs`. Add a new `IconName` → add its SVG there too. (App `.ico` is separate:
  a Win32 resource via build.rs, unrelated to gpui icon rendering.)
- **Seamless inline cell editor** (`render_td`): `Input::new(state).appearance(false)`
  removes the border/background but STILL applies `input_px/py/h` from the input's
  `Size` (Medium → 12px horizontal padding + a min-height), so the edit text shifted
  right + down vs the static `td_text` (which is `px_2` = 8px). FIX: `.small()` sets
  `input_px` to 8px (== `px_2`) and a tiny min-height; wrap with NO extra padding or
  border (those re-introduce the shift), just a subtle `bg(c.active)` to signal edit mode.
  **Cell highlights must fill the CELL, and the table pads the td itself.** The widget's
  `render_cell` (state.rs) applies `table_cell_size(size)` → `table_cell_padding()`
  (Medium = 8px h / 4px v) to the box that wraps our `render_td` element, so a `size_full()`
  highlight paints INSIDE that padding and reads visibly smaller than the cell (short of
  the row height, narrow of the column). FIX: build columns with `Column::p_0()` (a
  per-column `paddings` overrides the size padding) and re-add the padding in OUR elements
  — `td_text` and `render_th` are `size_full().flex().items_center().px_2()`, which also
  vertically centers text in the 32px row and lines the display text up with the input.
  A staged-edit cell is flagged with a blue fill (`EDITED_BG`) + a solid blue left "dirty
  gutter" bar that stays visible over the row-selection tint. That bar is an ABSOLUTE
  overlay child (`absolute left_0 top_0 bottom_0 w(px(2.))`), **not `border_l_2`**: a real
  border participates in layout and shifted the cell's text 2px right, obvious next to
  unedited rows. Hover keeps the blue identity (`EDITED_HOVER`, darker) instead of the
  neutral `c.hover`. **Column separators** are ours too (the widget draws only row
  lines; `TableOptions` has no column-border flag): `col_sep(col_ix, c)` — a 1px
  absolute overlay in `c.grid` (= `theme.table_row_border`, matching the row lines) on
  each cell's LEFT edge, skipped for column 0, added in `render_th` and all three
  `render_td` branches (before the dirty gutter, so that paints over it). Left edge,
  not right: the widget pads the header's inner flex on the right (`offset_pr`), so a
  right-edge rule would sit 8px off from the body's. `edited_cells:
  HashSet<(row,col)>` tracks them, cleared whenever `pending` is. **Row changes tint the
  whole row** (`grid.rs::row_tint`, gutter included, wins over the blue cell marker): light
  red = staged DELETE (`Tab.deleted_rows`, cleared with `edited_cells`), light green = a row
  past the loaded ones (`row >= orig_rows.len()`: the new row / staged INSERTs). − on a row
  already staged for deletion UNSTAGES that DELETE (`delete_current_row`), never twice.
  **Added rows = staged INSERTs, by position** (`edit.rs::insert_slot`): the rows past
  `orig_rows` are the staged INSERTs in staging order, then — always LAST — the unsaved new
  row (`new_row_idx`, at most one: `+` with one open goes back to it). Every path keeps that
  invariant: Save row stages + clears `new_row_idx` (so it can't stage twice), a duplicate is
  inserted BEFORE an open new row, − on an added row removes the row AND its INSERT, editing
  one of its cells REWRITES its INSERT (`insert_values`: non-NULL, writable, deduped
  columns; none = `INSERT … DEFAULT VALUES`). **Duplicate row** (`duplicate_row`, Ctrl+D
  on `"Grid && !vim"` — vim's Ctrl+D pages; Cmd+D on macOS — toolbar copy-plus, palette, row
  menu; the user's design):
  stages the INSERT at once; key columns and non-writable ones start NULL (= left to the
  server), everything else copied as shown (incl. defaulted columns like `created_at`).
  `request_apply` refuses while an added row lacks a key the server can't fill
  (`missing_key`: PK not in `EditTarget.defaulted`) and puts the cursor there. Describe
  (`actor.rs::table_attrs_sql`, falls back without `attidentity`/`attgenerated` on PG < 12)
  fills `EditTarget.{defaulted, generated, identity_always}`; `writable()` = neither of the
  last two — `begin_edit_with` won't open those, and an empty added-row cell of a defaulted
  column draws a dim `DEFAULT`. NULL/DEFAULT text on a tinted row uses `fg_dim` (`fg_null`
  vanished on the green).
  **Row menu** (right click on any cell or the gutter; the user's ask): Remove row / Duplicate
  row act on the WHOLE row, Copy value / Paste value on that row+column. It's the Table
  widget's own `TableDelegate::context_menu(row_ix, …)` (row only), so each cell has a
  RIGHT `on_mouse_down` (`grid.rs::right_click_cursor`) that moves our cursor there first —
  a child's handler runs before the row's, and `set_selected_row` clears the widget's
  `right_clicked_row`, which the row handler then sets again. Items capture (tab, row, col)
  and carry their action only for the shortcut hint (an item's `on_click` wins over its
  action). Paste (`paste_cell`, also Ctrl+V / vim `p` on `"Grid"`) = `set_cell_value`, the
  same path as a finished edit; one trailing line break (a spreadsheet cell) is dropped,
  empty = NULL; `cell_writable` gates it. The remove label follows the row
  (`edit::remove_label`, also the − tooltip). Grid Ctrl+C/V/D are bound PER OS: the menu
  shows an action's last-bound keys, and `cmd-*` off macOS read "Win+C".
  `orig_rows` snapshots
  the loaded values: editing a cell back to its original drops the staged `Update`
  (`remove_pending_update`, which also dedups re-edits of the same cell) and unmarks it.
  **Commit rules**: Enter, Tab, blur, moving to another cell, and switching tabs
  (`activate_tab` commits before `active` moves) all STAGE the edit; only Esc
  discards — unless `Settings.esc_saves_edit` is on, then Esc stages too
  (`keynav.rs::escape_cell_edit`). `cell_input` is ONE shared entity, so a cell→cell move never changes
  the focus handle and emits NO `InputEvent::Blur` — `begin_edit`/`set_current_row`
  therefore call `commit_cell_edit` themselves before repointing `editing`. Esc rides
  the global `escape`→`ClosePalette` action — which runs BEFORE the input's own escape
  (see "binding with no context" under keyboard navigation) — and clears `editing`
  first so the blur from the unmounting input finds nothing to commit.
  When browsing a table from the tree (`table_view.is_some()`) the generated
  `SELECT * FROM …` editor is hidden — the rows fill the center pane.
- **Middle-click autoscroll** (`workspace/autoscroll.rs`): wheel-press over a grid drops
  an anchor and latches the mode; a 60Hz task then scrolls BOTH axes at a speed ∝ the
  cursor's distance from the anchor (dead zone 12px, capped), Windows-style. Any click
  exits, Esc exits, and releasing the wheel after >8px of movement exits (press-drag-
  release reads as a one-shot pan). Key points:
  - It drives the widget's own handles: `TableState::{horizontal,vertical}_scroll_handle`
    are pub; the horizontal one (`VirtualListScrollHandle`) derefs to gpui's `ScrollHandle`,
    the vertical (`UniformListScrollHandle`) keeps it at `.0.borrow().base_handle`. Offsets
    are shared `Rc`s (mutating them + notifying the TableState entity is enough to repaint),
    run from `-max_offset` (scrolled to the end) to `0`, and **`set_offset` does NOT clamp** —
    `clamp_offset` does it, or the grid scrolls into empty space.
  - The press handler sits on the div wrapping `Table` and `stop_propagation()`s; the cursor
    tracking + exits are bound on the WORKSPACE ROOT and only while the mode runs. Root-level
    is required (the pointer leaves the grid), and "only while running" is what keeps the root
    from swallowing the very press that starts it.
  - Verified live on WSL X11: synthetic `xdotool mousemove/click 2` DO reach the app (the
    older "clicks are ignored" note applies to `key`/window-manager paths, not pointer input),
    so screenshot + `compare -metric AE` between frames is a usable check for "is it still
    scrolling". Effective tick rate is ~30Hz, not 60 (timer + render coalescing) — factor that
    in when tuning `SPEED`.
- **Row-number gutter + our own column resize** (`grid.rs`). Grid column 0 is a
  row-number column, so **grid column `i+1` renders result column `i`** — everything the
  `Workspace` stores (`sort_state`, `edit_cols`, `editing`, `edited_cells`) stays in
  RESULT-column space and `render_th`/`render_td` are the only places that map. The gutter
  is `Column::fixed_left()` (stays pinned while scrolling horizontally) and resizable like
  any column. Column widths live in the delegate's `Column`s; `TableState::refresh(cx)`
  rebuilds the widget's cached `col_groups` from them. `set()` carries widths over per
  column NAME so a sort/refresh/edit-reload doesn't undo a drag.
  - The widget's built-in resize handle is **2px** wide and effectively un-grabbable, and its
    `MIN_WIDTH` is 10px, so `make_grid` sets `col_resizable(false)` and we render our own
    `HANDLE_W`(9px) grab zone in `render_th`. Minimum width = the column's DEFAULT width
    (180px data / 56px gutter) — a drag can only widen.
  - `on_drag_move` fires for the whole window while a drag of that payload type is live
    (gpui checks the type, NOT the bounds), and `DragMoveEvent::bounds` is the handle's own
    box, so `new_width = old_width + (cursor.x - handle.right())` self-corrects each frame.
    A `resize_grab` offset recorded on the first move stops the column jumping by wherever
    inside the 9px zone the user grabbed.
  - **The handle needs `right(-8px)`, not `right_0`**: the widget wraps our `render_th` in a
    flex with `pr(cell_padding.right - column.paddings.right)` = 8px (room for its sort
    icon), so our element's right edge is 8px SHORT of the column's real edge — a `right_0`
    handle sits 8px left of the line the user aims at and the drag never starts. It still
    lands inside the cell, so the cell's `overflow_hidden` doesn't clip the hitbox.
  - `col_movable(false)` too: a column move reorders only the widget's `col_groups`, which
    would desync the grid→result index mapping.
  - Verifying with xdotool: `xdotool getwindowgeometry` reports the FRAME origin — the WM
    adds ~(38,59) here. Use `xwininfo -id <win>`'s "Absolute upper-left X/Y" or every
    synthetic click lands ~60px low (looks like "the handle doesn't work").
- **Multi-line / huge cell values** (`grid.rs::display_text`, `view.rs::value_pane`).
  Rows are a fixed 32px, so a value with newlines used to WRAP inside the row: a 3-line
  value showed only its middle line and a 20-line one bled over its neighbours. `td_text`
  is now `whitespace_nowrap` + `overflow_hidden` + `text_ellipsis`, and `display_text`
  flattens the value (`\n`→`⏎`, tab→space) and caps it at `CELL_MAX_CHARS` (300).
  **That cap is DISPLAY-only** — `begin_edit` reads the raw string from `tab.rows`, and
  export/copy read the rows too, so nothing is ever truncated for editing or saving.
  - **Editing a multi-line value in the inline input PANICS gpui**: `text_system.rs`
    asserts "text argument should not contain newlines" when it shapes a single line.
    So `Workspace` has a SECOND editor, `cell_multi` (a `TextareaState`),
    and `Tab.editing_multi` says which one holds the value. `begin_edit` picks by
    `edit.rs::wants_value_pane` (a newline, or longer than the grid displays);
    `commit_cell_edit` reads back from the same one.
  - That editor is the **value pane** under the tab's content (`view.rs::value_split`):
    flex weights + a drag handle like the editor split (`Tab.value_split`, default
    `grid::VALUE_SPLIT`; double-click resets), NOT in the cell (one row tall,
    `overflow_hidden`). It was a fixed 160px strip with `Input::h_full()`, which hit the
    percentage-height trap: on screen the input collapsed to one blank line, with the
    footer collapsed at 1.25 scale. `layout_tests::value_pane_fills_its_share` guards the
    weights, but its 2.0-scale platform does NOT reproduce that collapse (swapping the old
    sizing back in still passes) — check this one on screen.
  - **Any cell can go there**: Shift+Enter (`GridEditPane`, on `"Grid"` and `"GridEdit"`)
    or the ↗ button inside the inline input (`grid.rs::expand_button`) →
    `expand_cell_edit` moves the edit over with what's typed and the cursor's column. It's
    the only way to give a value its first line break. `cell_input`'s Blur handler skips
    `editing_multi`, or that move would stage the edit.
  - The pane takes height from the grid, so `reveal_value_row` scrolls the edited row back
    into view (on open and on a divider drag). The header shows column, row, size (empty =
    "NULL", also the placeholder: an empty value saves as NULL).
  - Enter inserts a newline there, so commit is the Save button or **Ctrl/Cmd+Enter** —
    and `run_active_tab` returns early (committing instead) when `editing_multi` is set,
    because that chord is also `RunQuery` and re-running reloaded the rows mid-edit.
    It must NOT commit on Blur either (clicking its own Cancel button blurs it first);
    Esc discards like any other cell edit.
- **Row selection follows the cell cursor.** The blue full-row highlight is the
  Table widget's OWN state (`TableState.selected_row`); ours is `Tab.cursor`
  (`(row, result col)`) with `Tab.current_row` always equal to its row (drives the
  `-`/delete button). `edit.rs::set_cursor` is the ONE place the cursor moves: it
  clamps, sets all three, and scrolls the cell into view. Don't write
  `current_row`/`cursor` directly or call the widget's `set_selected_row` alone.
  When a result lands (`run_sql`'s handler, the single point every result passes
  through) the cursor is KEPT and clamped to the new rows — none on an empty
  result — so refresh / re-sort / edit-reload keep your place. (It used to be
  cleared there; per-tab + clamped is what stops a stale highlight now.)
  **Several rows** (the user's ask): Shift+click (cell or gutter), Shift+Up/Down
  (vim J/K), Shift+PgUp/PgDn, Ctrl+Shift+Home/End, Ctrl+A select a RANGE = the
  anchor .. the cursor's row; **the mouse works like Explorer** (`select.rs`, the
  user's ask): drag over rows, Ctrl+click (Cmd on macOS) puts one row in / takes it
  out, Ctrl+Shift+click adds a range. `Tab.sel: RowSel` = `anchor` (range start) +
  `kept` (rows picked before the range, Ctrl gestures) + `range_off` (Ctrl+click took
  the cursor's row OUT: selection = `kept` alone; the last selected row can't go
  out). `place_cursor(tab, row, col, Select::{Only, Extend, Grow, AddRange,
  Toggle})` is the one place it changes (`RowSel::moved`, pure + unit-tested);
  `set_cursor` = Only, `extend_cursor` = Extend (drops `kept`, as Explorer's
  Shift). `edit::selected_rows` → sorted `Vec`. Undo steps keep the whole `RowSel`.
  − and Ctrl+D act on the selection: `delete_rows` = DELETE per loaded row not yet
  deleted + added rows / the new row removed with their INSERTs (bottom up), or —
  when EVERY row is already deleted — unstage them all; `duplicate_row` stages one
  INSERT per row in order and selects the copies. A right press inside a
  multi-row selection doesn't move the cursor (it would shrink the selection the
  menu's Remove N / Duplicate N act on); the pressed cell goes to `Tab.menu_cell`
  for Copy / Paste value.
  - **A press selects, on mouse DOWN** (`grid.rs::left_press` → `grid_press`); the
    cells' `on_click` only opens the editor on a double click (its 2nd press is
    ignored by `grid_press`). The press starts `Workspace.row_drag` (not after a Ctrl
    press took its row out). Rows extend it from `render_tr`'s `on_mouse_move` (button
    held) — on the row, so the widget's fake rows under the last one count as the
    last row. The release + the pointer past the grid's top / bottom are watched by a
    zero-size `canvas` in the root (`view.rs`) that registers `window.on_mouse_event`
    listeners while a drag runs: the root's own `on_mouse_*` need the pointer over the
    window, so a release outside it would be missed (a move with no button held also ends
    the drag). Past the edge a 50ms tick moves the cursor a few rows on (from the
    last row shown) — the widget's `set_selected_row` scrolls it into view.
  - The widget knows ONE selected row (= the cursor's). `make_grid` sets
    `select_on_modifier_click(false)`, else its row click re-lit a row Ctrl+click had
    just taken out; `place_cursor` `clear_selection`s the widget then (the cursor
    ring stays). The other selected rows get the fill from `render_tr` as an
    absolute UNDERLAY child (opaque `tokens.table` + the translucent `table_active`),
    skipping the cursor's row: as the row's own `bg` the widget's hover color
    replaced it (the row under the pointer looked deselected), and the translucent
    color let the stripes show through.
- **Undo / redo of staged changes** (`workspace/undo.rs`, the user's ask): Ctrl+Z / Ctrl+Y /
  Ctrl+Shift+Z (Cmd+Z / Cmd+Shift+Z on macOS), vim `u` / Ctrl+R, palette "Undo change" /
  "Redo change" — no toolbar buttons (the user's call). Each tab has its own `Tab.history`;
  one ACTION = one step, however many rows: cell edit (`commit_cell_edit`), paste, add row,
  Save row, duplicate, − / Delete (mark, take back, remove added rows, discard the new row).
  - **Snapshots, not inverse ops**: a step is the tab's whole staged-change state
    (`EditState`: `pending`, `edited_cells`, `deleted_rows`, `new_row_idx`, the added rows,
    and only the CHANGED cells of the loaded rows — the rest equal `orig_rows`). The actions
    keep several structures in step (added rows ↔ INSERTs by position, marks ↔ statements);
    putting all of them back at once can't desync them. Undo stack holds the BEFORE state,
    redo the AFTER; both keep the cursor + selection anchor from before AND after (undo
    lands on the action's spot, redo on its result, e.g. the selected copies).
  - **`Workspace::undoable(tab, label, cx, |this, cx| …)`** wraps each entry point's body:
    stages an open cell edit first (its own step), snapshots, runs, and records only if the
    state CHANGED — so refusals / no-ops leave nothing, and any recorded step clears redo.
    `History.recording` makes a nested wrapped call part of the outer step. A new entry point
    that changes staged state must go through it (or undo will skip over its change).
  - **Forgotten with the rows**: `run_sql`'s success (every new result), `start_query`
    (Refresh / Run / sort / page clear `pending` there) and Apply's success. A failed or
    stopped Apply keeps it (the edits are staged again). Refused while the tab runs.
  - **Bindings**: on `"skimrow && !Input && !Terminal"` — NOT context-less, which would
    outrank the inputs' own `ctrl-z`/`ctrl-y` (`Input` binds them; `!` checks the WHOLE focus
    path), and the terminal keeps Ctrl+Z (suspend) / Ctrl+Y (yank). vim Ctrl+R vs Refresh's
    context-less `ctrl-r`: a context-less binding ranks as deep as the focused element, so the
    redo is bound AT the grid's focused element (`"Grid && vim > DataTable"`) and LATER — a tie
    the later one wins; Refresh keeps F5 there. `keynav::tests::undo_keys_resolve_by_focus`
    checks the resolution per focus with `Keymap::bindings_for_input`.
- The per-tab toolbar (`render_tab_body`): Run toggles to a red Stop while the tab is
  `running`; `+`/duplicate/`-`/refresh are ALWAYS shown and disabled when N/A (`+` needs an
  editable result; duplicate and `-` need a selected row — its glyph is red only when enabled,
  else uncolored so the disabled button dims it; refresh needs the tab's `base_sql`). `reload_data(tab_id)` re-runs
  it keeping filter + sort: a Table tab REBUILDS from its WHERE / ORDER BY boxes (as Run
  does — `base_sql` predates a header sort, which only `run_sql`s), a Query tab re-runs
  `base_sql` under its header sort. (`render_center` = tab strip + active tab body |
  welcome pane.) Groups, divided by 1px rules: Run + Apply ✓ (enabled with staged
  changes) | row actions | pager (Table tabs) | Explain / Explain Analyze / Export + ▾ /
  Copy (/ Format) as ICON buttons, then the staged-changes and transaction badges. Its bg is
  `c.center` (Zed's toolbar = editor color) so the active tab chip runs on into it. Toolbar
  icons get NO explicit
  `text_color` (except the semantic red/green ones): inside a gpui-component `Button`
  the icon inherits the button's text color, which is what dims it when disabled — a
  fixed color made a disabled button look live.
- **Loader** (`grid.rs::Tab::loader`, `view.rs::loading_overlay`): every run shows it from
  the moment it starts — NO delay before it (the user's call; a 150ms one was removed). An
  animated spinner (`view.rs::spinner()` — ALWAYS use it: gpui-component's default
  `IconName::Loader` svg isn't bundled, so a bare `Spinner::new()` is blank), no card. After
  `util::LABEL_AFTER` (5s, the user's call) a label with a ticking counter appears under it,
  `"Running query · 12s"` (`util::wait_label`; the text is `Tab.busy` — `grid::Busy::{Running,
  Explaining, Counting, LoadingTable, Applying(n)}`, set by `begin_run(tab, busy)` — counted
  from `Tab.busy_since`). Multi-step waits (pk lookup → rows, count → last page, apply →
  reload) go through `query.rs::chain_run`, which keeps the first step's `busy_since` so the
  counter doesn't restart. The counters repaint via the spinners' animation frames, plus
  `mod.rs::tick_wait_labels` (1s timer while `waiting()`) for when the OS asks for reduced
  motion (gpui's Spinner then requests no frames). A running tab's CHIP shows a small spinner
  in place of its kind icon (no label there).
  No rows yet → on an OPAQUE pane (`Loader::Blank`); rows/plan from before → over them,
  dimmed (`OverData`). A click on it asks "Cancel the running query?"
  (`Modal::ConfirmCancel(tab_id)` → `confirm_cancel` → `cancel_tab`); `render` drops that
  dialog once the run is over. Its "Don't ask again" box (`cancel_dont_ask`, reset each time
  it opens) counts ONLY with "Cancel query" — it clears `Settings.confirm_query_cancel` (also
  a Settings checkbox); after that a click cancels at once. The overlay is an absolute
  `occlude()`d child of a `relative` wrapper around grid|plan (the Table stays mounted
  underneath — focus/element state intact), so no click/hover/wheel reaches the grid; keys
  are blocked by `tab.running` guards in `grid_motion` and `begin_edit_with`, and +/- are
  disabled while running. **No second run while one is on** (the user's call — it would only
  queue behind the first on the tab's connection): `query.rs::refuse_if_running` guards the
  USER entry points (`run_active_tab` / Ctrl+Enter, `explain_active`, `reload_data`,
  `apply_where` (filter Enter / ×), `toggle_sort`, `go_page`, undo / redo) with a status
  hint ("Query running — Stop it first"); Refresh / Explain buttons are disabled. NOT in
  `begin_run`: `with_table_pk` → `start_query` and Apply → reload chain through it.
  **Apply locks the tab like a run** (`edit.rs::apply_pending`: `Busy::Applying(n)`, OverData
  loader, editing / +/- / Apply / undo locked). `Tab.applying` keeps a copy of the batch:
  Stop (`cancel_tab`) stages it again AT ONCE (the cancel rolls the transaction back); a late
  `Ok` after Stop (the COMMIT beat the cancel) clears the staged edits and reloads — applied
  edits must never stay staged to be sent twice. The cancel dialog words itself per kind
  ("Stop applying the changes?") and shares `confirm_query_cancel`.
- **Status bar + collapsible bottom panels** (`view.rs::render_status_bar`, Zed-style): ghost
  icon toggles (`.selected` + a `theme.blue` icon while open) for QUERY LOG / MESSAGES, persisted as
  `Settings.show_query_log` / `show_messages` (also in the palette), and TERMINAL (not
  persisted — starting a shell at launch unasked would be a side effect). With Messages hidden the
  bar shows the latest status line. Hidden bottom = the `skimrow-root` panel stays in the group with
  `.visible(false)` (its height survives the toggle) and the top panel's 1200px cap is lifted.
  The bar is pinned to `viewport_size().width` like the title bar.
- **Pager** (`view.rs::render_pager`, `query.rs::go_page`): `« ‹ 501–1000 of N › »`. A page
  is the LIMIT box's rows (`tabs::page_size`; no LIMIT = no paging); `Tab.page` → `OFFSET
  page*limit`; applying the boxes / a header sort go back to page 1, refresh stays. It holds
  still while running and over staged edits (a page turn re-reads rows → would drop them).
  "Last" needs the total: `count_rows` runs `SELECT count(*) … [WHERE]` ONLY then (not per
  load — slow on big tables), caching `Tab.total_rows` (forgotten by `apply_where`), which
  also adds "of N". `Tab.first_row` (the OFFSET as of the request) numbers the row gutter
  (`fit_gutter` widens it for 7+ digit numbers) and the label, so page 2 counts from 501.
  **Far pages are read from the end**: OFFSET makes Postgres walk every skipped row, so
  with the total known, a page nearer the end than the start runs with the ORDER BY
  reversed (`util::reverse_order`; bails on `USING`, comments, `$$`) and OFFSET = rows
  AFTER it — the last page has none, instant with an index (10M rows: 1ms vs 700ms).
  `TableSql.reversed` says so; `run_sql` flips the rows back (`table_page_of` →
  `Tab.last_page`, so a reload of `last_sql` after Apply still knows). No ORDER BY = no
  reversal: an unordered table has no "end" to read from, so Last = count + OFFSET.
- **Tab bar = Zed's** (`render_tab_strip`, the user's ask — the old chips "looked cheap"):
  bar + inactive chips in `c.header`, the active chip in `c.center` with NO rule under it
  (runs on into the toolbar), 1px rules between chips via `view.rs::tab_edges` (Zed's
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
- **Table-tab filter bar** (`view.rs::render_filter_bar`) is styled after Zed's
  "Search threads…" box: one full-width strip, muted icon + SQL keyword, BORDERLESS
  `Input` (`appearance(false)`), a clear `×` once non-empty (clears + re-runs; not on LIMIT,
  where empty = every row), mono font. Boxes: WHERE | ORDER BY | LIMIT (default 500, saved
  per tab in the session file as `limit`; older files without it get the default).
  Focus shows as the half's keyword/icon brightening (no border); red = the last run
  failed on that box's text (`Tab.clause_error`, see error marks below).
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
- **Live theme switch**: `gpui_component::Theme::change(mode, Some(window), cx)` swaps
  the theme at runtime; persist with `self.settings.save()`. List/row UIs (schema
  tree, connection list) use `.hover(|s| s.bg(c.hover))` where `c.hover = theme
  .list_hover` and `.bg(c.active)` (`theme.list_active`) for the selected row; the
  schema tree is Zed-explorer-style (chevron-right/down + database/table/eye icons +
  a `border_l_1` indent guide on each expanded schema's children).

- **Center is TABBED (Zed-style)** — `Workspace.tabs: Vec<Tab>` + `active: Option<usize>`
  (`None` = welcome pane). Each `Tab` (id, `TabKind::{Query,Scratch,Table}`, title) OWNS
  its `editor`/`where_input`/`order_input`/`table` Entities + ALL result+edit state (headers/rows/
  orig_rows/base_sql/last_sql/sort_state/edit_target/edit_cols/editing/current_row/
  new_row_idx/pending/edited_cells/running) so switching tabs preserves each one's grid,
  selection, and staged edits. Key rules baked in:
  - **Empty ORDER BY box = primary-key order** (`Tab.table_pk`, `TableSql::new`'s
    `pk_order`): without any order Postgres returns rows as stored and an UPDATE moves a
    row, so after Apply's reload edited rows jumped to another page. The key is looked up
    (`DbHandle::primary_key`, shared session) before a Table tab's FIRST query —
    `tabs.rs::with_table_pk` gates `apply_where` / `reload_data` (and so open, restore,
    pager); it counts as a run (loader, Stop drops it); a failed lookup or a view = no
    key = no ORDER BY. Errors in that implicit clause aren't pinned on the empty box
    (`order_at` only for typed text). Far-page reversal works on it like any order.
  - **Table-tab sorting rebuilds, never rewrites.** A Table tab's SQL is generated by
    `tabs.rs::table_query` from its own parts: `SELECT * FROM "s"."t" [WHERE <where_input>]
    [ORDER BY <order_input>] [LIMIT <limit_input>] [OFFSET page*limit]` (`TableSql`, which
    also records where each box's text starts — error marks — and the `count(*)` form for
    the pager). A header click (`query.rs::toggle_sort`) writes
    `"col" ASC|DESC` into `order_input` and regenerates — so the ORDER BY text field (next
    to WHERE in the table toolbar, Enter re-runs) is the single source of truth, and typing
    in it clears `sort_state` (header arrows off). Do NOT re-parse the previous SQL. Query /
    Scratch tabs sort arbitrary user SQL, so they still use `util::order_by_sql`'s
    `SELECT * FROM (<base>) AS _skimrow ORDER BY …` wrapper (LIMIT hoisted out).
  - The flat result fields were REMOVED from `Workspace`; every result/edit method takes a
    `tab_id` and looks up `tab_mut(id)`. Toolbar/action callers pass `active_id()`.
    `cell_input` stays SHARED on `Workspace` (only the active tab edits one cell at a time;
    `commit/cancel_cell_edit` act on the active tab).
  - **Async query handlers re-look-up the tab by id** — `run_sql`/`describe_async`/
    `apply_pending` capture `tab_id` and do `this.tab_mut(tab_id)` inside the result closure,
    bailing if the tab was closed mid-query. DON'T assume the active tab is still the one
    that issued the query. The per-result selection clear lives here, scoped to that tab's
    widget. Run handlers also capture `Tab.run_gen` (`begin_run` / `current_run`): a result
    for a run that was stopped or superseded is dropped.
  - `ResultDelegate` carries a `tab_id`; `render_th`/`render_td` resolve `ws.tab(tab_id)`
    for editing/sort/edited-cell state (NOT global fields).
  - Tables open focus-if-open-else-new (`open_table_tab`); scratch is a SINGLETON
    auto-saved tab (`focus_scratch_tab`, also `ToggleScratch`/Ctrl+Shift+E); `+` →
    `open_query_tab` ("Query N"). The tab-strip close `x` is a SEPARATE clickable sibling
    of the activate region (nesting two `on_click`s would fire both → activate a
    just-removed tab).
  - **Right-click menu on a tab chip** (Close / Close Others / Close to the Right /
    Close All → `close_tab`/`close_other_tabs`/`close_tabs_right`/`close_all_tabs`).
    `ContextMenuExt::context_menu` hardcodes its element id (`"context-menu"`), and
    gpui keys element state by the id PATH — so N sibling chips with no id'd ancestor
    share ONE `ContextMenuState`: every chip renders the popup + its full-window
    `occlude()` overlay, the same `PopupMenu` entity is rendered N times, and its
    items' interactive state collides → the menu LOOKS fine but clicks do nothing.
    FIX: wrap each chip in a uniquely id'd div (`div().id(format!("tabchip-{id}"))`)
    so each context menu gets its own state. (Tree rows escape this because
    `uniform_list` already pushes a per-item id.)
  - `activate_tab` focuses the tab's input only when `window.root::<gpui_component::Root>()`
    exists — headless `#[gpui::test]` windows have no `Root`, and focusing a code-editor
    input there panics (`root.rs` "window first layer should be a Root").
  - Opening a tab needs `&mut Window`; from windowless async contexts (the selftest) set
    `pending_open` and let `render()` consume it next frame.

- **DB pool** (`skimrow-db/src/actor.rs`). Postgres runs ONE statement at a time per
  connection, and skimrow used to have one connection: every tab, the tree, describe and the
  pager's count queued on it (a 30s count froze every other tab), and `cancel` hit whatever
  that connection happened to be running — often ANOTHER tab's query ("other tabs stop
  loading after a cancel"). Now each `ConnId` has a pool like Go's `database/sql`: a job
  borrows an idle connection, dials one while fewer than the pool size are open, else
  waits; idle ones close after 5 min (the newest stays warm). Size = Settings →
  "Connections per database" (`Settings.pool_size`, default 4, `set_pool_size` live).
  (A connection PER TAB was tried first and rejected by the user — don't go back to it.)
  - Jobs belong to a `Session { conn, id }`: the app uses the tab id (`query.rs::
    tab_session`; tab ids start at 1), introspection `Session::SHARED` (0, what a bare
    `ConnId` converts to). A session's jobs run ONE AT A TIME in order (a tab's query →
    describe → …); the shared session's run side by side. `Tab.db_session` holds a
    `TabSession` whose `Drop` sends `close_session` (any tab-removal path).
  - **Transaction pinning.** A run that leaves a transaction open keeps its connection
    pinned to its session until a later run ends it, or the session closes (connection
    closed → server rolls back). Detected exactly: after a run that MIGHT begin one
    (`may_begin`: mentions BEGIN/START) or ran pinned, `in_transaction` asks
    `SELECT now() <> statement_timestamp()` (inside a block `now()` is the block's start;
    error 25P02 = aborted block, still in it) — tokio-postgres drops the protocol's
    ReadyForQuery status byte, so there's no direct way. Reported to the UI as
    `QueryEvent::Transaction(bool)` (always sent last for queries) → `Tab.in_transaction`
    → amber dot on the chip + "Transaction open" toolbar badge. Pinned connections sit
    OUTSIDE the pool size (`ConnState.pinned`), so a forgotten BEGIN can't starve the rest.
  - **No other session state survives.** `may_change_session` (SET, temp, PREPARE,
    LISTEN, DECLARE, advisory locks — whole-word, any case; a hit in a string just costs a
    round trip) marks the connection dirty — kept across a pinned stretch, so a temp table
    made inside a transaction is caught when it ends — and it's `DISCARD ALL`ed before
    going back to the pool, then `clear_type_cache()` (DISCARD deallocates the statements
    tokio-postgres caches type lookups in).
  - **Exact cancel**: `cancel(session)` bumps the session's `watch` to its last job
    number; the running job sends a cancel request, queued ones fail with
    `DbError::Cancelled`, and the connection is handed back only AFTER the cancel request
    has landed — Postgres applies a cancel to whatever the backend runs when it arrives
    (ignored while idle), so a late one would hit the next borrower.
  - The worker loop alone owns every pool (no locks): jobs report back through its own
    sender (`Command::JobDone` / `Dialed` / `Opened`). **Nothing slow runs ON the loop**:
    `Connect` is spawned (like `Test` / `SetSetup`) and reports back as `Opened` — awaiting it
    inline used to stall every other command, Stop included, for as long as a slow server
    took. The spawned connect `select!`s on `reply.closed()`, so dropping `open`'s future
    abandons the dial; an `Opened` whose caller left is dropped (closes it). Dial failure fails the first waiting job, or
    all of them when no live connection could come back. The TLS connector is built once
    per connection (on `spawn_blocking`, `actor.rs::connector_for`) and reused by every dial
    and cancel (verifying modes load the OS trust store — slow on Windows).
  - **Connection setup** is PER CONNECTION (`ConnectionEntry.params` lines + `init_sql`,
    edited in the connection form; `skimrow_db::ConnSetup`, carried on `ConnectionConfig.setup`;
    the env connection has none). Params: libpq client keys (`application_name`,
    `connect_timeout`, `options`, keepalives…) set the tokio-postgres `Config`; ANY other key
    is a server GUC sent at startup as `-c key=value` in `options` (space/backslash
    backslash-escaped). Per-connection keys (host/port/user/dbname/sslmode…) are rejected.
    `ConnSetup::parse` validates with line numbers — the form's Save and `entry_to_config`
    (settings.json is hand-editable; `connect_saved` reports a bad line) both go through it.
    Init SQL runs in `dial` AND again after `DISCARD ALL` (which resets SETs; startup `-c`
    params survive it, being the session defaults) — failing there retires the connection.
    Editing the LIVE connection's setup only: `DbHandle::set_setup` dials a TRIAL connection
    first (error → shown in the form, nothing saved), then bumps `ConnState.gen`: idle
    connections close now, busy ones as they come back (`Pooled.gen` mismatch), pinned ones
    once their transaction ends. Changing what it connects to (host/port/db/user/ssl/password)
    reconnects instead.
  - UI side, Stop (`query.rs::cancel`) frees the tab at once (`running = false`,
    `run_gen` bumped so the late result is dropped). `describe` is queued AFTER the run.
  Tests: `crates/skimrow-db/tests/sessions.rs` (parallel sessions, pool cap, cancel isolation
  + queued jobs, pinning across runs incl. aborted blocks, no SET/temp leaks incl. via a
  transaction, close rolls back). NOTE when reading `pg_stat_activity` while testing: an
  idle connection shows its LAST statement, which is often the describe's Parse of the
  user SQL or the `now() <> statement_timestamp()` check.

- **Saved tabs per connection** (`workspace/session.rs`, `skimrow-config/src/tabs.rs`).
  Each connection's tab set — order, active index, and per tab: title + kind +
  (Query: editor SQL) / (Table: schema, relation, WHERE, ORDER BY) / (File: path) — is written to
  `<config>/skimrow/tabs/<conn id>.json` (`"version": 1`, temp file + rename) and
  reopened on the next connect to it, so it survives both a restart and an
  A→B→A switch. Rows, cursor, widths and staged edits are NOT stored.
  - **Identity is `ConnectionEntry.id`** (uuid), not the name. `Settings::load`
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
  - Restore needs `&mut Window`: a successful connect sets `pending_restore`,
    `render` consumes it. It replaces any tabs opened while not connected (no merge)
    and is skipped under `SKIMROW_SELFTEST`.
  - **Restored tabs don't query on connect.** A Table tab is built with
    `needs_load`; `render` → `load_restored_tab` runs it when it is the ACTIVE tab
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
    `Modal::ConfirmUnsaved`, Save / Don't save / Cancel; `Workspace.unsaved` holds the
    tabs + the step, dropped by `render` once the dialog is gone — Esc / backdrop =
    Cancel). Wired into every close path: `close_tab` / others / right / all (internal,
    no-questions removal = `remove_tabs`), `switch_connection` (→ `switch_connection_now`
    once answered), `on_window_should_close` (returns false while asking) and the Linux
    title-bar × (`request_close_window` → `close_window_now`, which does what the close
    hooks did, then `remove_window`). Not covered: macOS Cmd+Q (`on_app_quit` can't veto)
    and Restart to update (its dialog lists "unsaved file changes" via `unsaved_work`).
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

- **Keyboard navigation** (`workspace/keynav.rs`; bindings in `bind_nav_keys`, called
  from `main.rs` AFTER `gpui_component::init`; every handler is on the workspace
  root via `view.rs::nav_actions`). Grid: arrows / Home / End / Ctrl+Home/End /
  PgUp/PgDn move the cell cursor (NOT Tab — see below), Enter / F2 / typing edits, Ctrl+C copies the cell.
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
    it only sees unclaimed keys); it reads `keystroke.key_char`. Off under vim.
  - **Focus after an edit ends**: the inline input unmounts with the edit and focus
    would fall off the grid. The paths without a `&mut Window` (the input's own
    events) set `pending_grid_focus`, consumed in `render`. A Blur commit must NOT
    set it — clicking into the WHERE box would bounce focus back to the grid.
  - **`root_focus` fallback**: gpui dispatches keys along the focus path. With
    nothing focused (no tab open, last tab closed) no binding reached our handlers
    and the keyboard was dead; `render` focuses `root_focus` when `window.focused`
    is `None`. That handle is tracked by a ZERO-SIZE child of the root, NOT the root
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
    items; expand/collapse edits `tree.expanded` and calls `sync_tree`. Arrows +
    Enter are bound in BOTH `"SchemaTree"` and the widget's `"Tree"` (focused by a
    click), where its own arrows would otherwise win.
  - **Keyboard context menu** (Shift+F10): `ContextMenuExt` only opens on a right
    click, so we build a `PopupMenu` ourselves (`open_tree_menu`), render it
    `deferred(anchored())` from the root, and anchor it to the selected row's
    bounds, captured by a `canvas` in `schema_tree_row`. `view.rs::node_menu` builds
    the items for both menus.
  - **A binding with NO context outranks every context binding** (cost a round):
    gpui gives a context-less binding the DEEPEST depth (`keymap.rs::binding_enabled`
    → `contexts.len()`). So `main.rs`'s global `escape` → `ClosePalette` fires before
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
    focus. Clipboard keys are per OS in `bind_nav_keys`, as a menu shows an action's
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
    Settings → Keyboard → "Show"): `render_shortcuts` draws `keynav::SHORTCUTS`, a hand-kept
    table — add a row there whenever a binding is added or changed.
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

- **Embedded terminal** (`src/terminal.rs` + `src/terminal_view.rs` + `mod.rs`
  `open/toggle/close_terminal`, `view.rs::terminal_pane`). OUR view over
  `alacritty_terminal` + `portable-pty` (gpui-terminal, which pinned gpui 0.2.2, was dropped:
  its palette and key encoding now live in `terminal.rs` / `terminal_view.rs`). It lives in the BOTTOM panel (log | messages | terminal; beside it the log
  and messages shrink to `SIDE_W`, the terminal takes the rest, and the panel may grow to
  1000px), toggled from the status bar / Ctrl+` / palette. Hidden = still running; the
  header's × kills it. Things that cost time / aren't obvious:
  - Behaviour copies Zed: drag / double / triple click =
    `SelectionType::{Simple,Semantic,Lines}`, Shift+click extends, a drag past the top /
    bottom scrolls (`Geometry::drag_scroll`, on pointer moves only), Ctrl+Shift+C or
    Ctrl+Insert / Cmd+C copy and KEEP the selection (Ctrl+C: see the keyboard notes), input drops it and scrolls to the
    prompt, right click = Copy / Paste / Select All, X11 / Wayland primary selection +
    middle-click paste (Linux), OSC 52 writes the clipboard. A program with mouse tracking
    gets the mouse (SGR or legacy encoding, `mouse_report`) unless Shift is held; in the
    alternate screen the wheel sends arrows (`less`).
  - Move + up listeners are registered window-wide with `window.on_mouse_event` in the
    canvas's paint (a drag continues outside the terminal); hover reports check the canvas's
    hitbox so a dialog over it occludes them. `lay_out` runs BEFORE `term.lock()` in paint:
    `resize` borrows the `RefCell`d `Term` too. `key_down` handles the menu's Esc itself: the
    menu is a child of the `"Terminal"` context, whose `escape` → `NoAction` keeps it from the
    menu's own binding, and unclaimed keys bubble to the view (they'd reach the shell).
  - **Theme**: a `ColorPalette` from the theme (`TerminalStyle::from_theme`: bg =
    `theme.sidebar` like the other bottom panes, fg, `caret`, `theme.selection`, mono font).
    ANSI colors are One Dark / One Light; the light set maps white→grey and bright
    white→near-black (real whites vanish on a light ground). `set_theme` calls
    `Terminal::restyle` for the live switch.
  - **Shell**: `Settings.terminal_shell` = a command line (`terminal::split_command`: quotes
    group, no backslash escapes — Windows paths); empty = `default_shell()`: `pwsh.exe` if on
    PATH else `powershell.exe` (Windows), `$SHELL -l` (macOS: a Finder-launched app has a
    bare PATH, a login shell reads the profile), `$SHELL` / bash / sh (Linux). portable-pty
    resolves PATH itself and starts in HOME / USERPROFILE. Settings row: input (placeholder
    = the default), ▾ of `shell_choices()` (/etc/shells; pwsh/powershell/cmd/wsl/Git Bash on
    Windows; the first = default and picking it EMPTIES the field), Browse (folder icon,
    `prompt_for_paths`). Picks land in `pending_shell` → `render` sets the input (needs the
    window) → its Change saves. Applies to the next terminal started. `default_shell()` /
    `shell_choices()` scan PATH (`is_file` per dir — a dead mapped drive / UNC entry stalls
    each check on Windows), so `Workspace::new` runs them on `background_spawn`; the results
    land in `Workspace.default_shell` / `shell_choices` and `flush_pending_shell` sets the
    placeholder (`InputState::set_placeholder`). `open_terminal` passes the found default.
  - **Exit**: a thread `child.wait()`s and resolves a oneshot → `terminal_exited(gen)` drops
    it (`terminal_gen` ignores a replaced one). Needed because on Windows ConPTY's output
    pipe does NOT hit EOF when the shell exits (only when the console is closed), so the
    crate's own Exit event never fires there. `Drop for Terminal` kills the child
    (`clone_killer`) — closing the panel or the app doesn't orphan a shell.
  - **Paste** (`paste_bytes`): wrapped in `ESC[200~ … ESC[201~` when the program enabled
    bracketed paste (any ESC stripped from the text so it can't end the paste and run as
    keys), else newlines → CR. bash's readline then shows the pasted text in inverse until
    the next key: that's readline, not a bug. The PTY writer can be taken once, so it's a
    shared `SharedWriter` (the view types into it, `CursorReport` answers through it).
  - **Sizing**: the view's root is `size_full`; it sits in an absolutely inset box (definite
    size) rather than relying on percentage heights in flex (see the editor-split note).
  - **Blank terminal on Windows = the ConPTY cursor handshake.** portable-pty opens ConPTY
    with `PSEUDOCONSOLE_INHERIT_CURSOR` (hardcoded), so conhost first sends `ESC[6n` and
    draws NOTHING until the terminal answers. alacritty makes the answer, as
    `Event::PtyWrite`, but our `Events` listener drops every `PtyWrite`. So the
    reader is wrapped in `terminal::CursorReport` (Windows only), which answers each
    `ESC[6n` with `ESC[1;1R` straight into the PTY input. Only that startup query reaches
    us there (conhost answers its programs' queries itself); on Unix a program's query
    wants the real position, which only the view knows, so it isn't answered there.
    Symptom: the header shows `powershell.exe`, `powershell.exe` + `conhost.exe` are
    running, the pane stays empty with the cursor top-left.
  - **Known gaps**: `keystroke_bytes` covers only common keys (no modified arrows / F-keys);
    `Events` drops `PtyWrite`, so programs' cursor / device-attribute queries go unanswered
    (see `CursorReport`; answering them for real would replace it, untestable off Windows);
    glyphs paint one per cell (no ligatures or combining marks).

- **Schema tree = the `gpui_component::tree` widget** (Zed-project-panel style: virtualized
  `uniform_list`, selection highlight, arrow-key nav, per-depth indent guides). Hierarchy:
  database root → schemas → relations → COLUMNS/INDEXES/CONSTRAINTS groups → leaves, plus
  per-schema SEQUENCES/FUNCTIONS groups. Model stays `workspace/mod.rs` `SchemaNode`/`RelNode`
  (lazy `relations`/`detail` via `DbHandle::{relations,relation_detail,schema_objects}`);
  render is `view.rs::render_sidebar` + the `schema_tree_row` free fn (returns a `ListItem`).
  Key mechanics (source-verified against gpui-component `tree.rs` at 0.5.1):
  - **Expansion source of truth = `Workspace.expanded_ids`** (`HashSet<SharedString>` of node
    ids, `'\u{1}'`-joined: `db`, `sch␁s`, `rel␁s␁t`, `cols␁s␁t`, `col␁s␁t␁c`, `load␁<parent>`…).
    `build_tree` (pure fn) rebuilds `Vec<TreeItem>` + `NodeMeta` map from model+expanded+filter;
    `sync_tree` is the single sink (data arrival / filter / refresh / reveal): kicks lazy loads
    (`ensure_loads`, in-flight guard `tree_loads`), `set_items`, restores selection by id
    (`set_items` WIPES `selected_ix`; `flat_index_of` mirrors the widget's private flatten).
  - **Widget toggles flow back via shared state**: `TreeItem`'s expanded flag is an
    `Rc<RefCell<…>>` and `Clone` SHARES it, so the retained `tree_items` see widget-side
    toggles. There is no toggle callback; `cx.observe(&tree_state, on_tree_notify)` fires on
    every select/toggle (they all notify) and `sync_expansion` diffs retained items into
    `expanded_ids`, kicking loads. The observer NEVER calls `set_items` (no rebuild loop).
  - **Unloaded expandables get a disabled "loading…" child** (`NodeMeta::Loading`, drawn with a
    spinner; `is_folder()` == `children.len()>0`, so without one the widget won't expand them).
    `tree.rs::pending_item` makes it — or, once the load FAILED, an error row
    (`NodeMeta::Failed { retry: TreeLoad, message }`, "Failed to load — retry", tooltip = the
    error; click / Enter → `retry_tree_load`). `SchemaTree.failed` (node id → error; `db` =
    the schema list) is what stops the old hot loop: an error used to drop the in-flight id
    and `sync_tree` → `ensure_loads` re-fired at once, forever. `ensure_loads` skips failed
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
    keyboard-navigation notes above.
  - **Filter box** (`filter_input` under the sidebar header): non-empty `tree_filter` keeps
    only matching relations, force-expands db+schemas TRANSIENTLY (`sync_expansion` skips
    db/`sch␁` ids while filtering so `expanded_ids` stays clean), loads all unloaded schemas
    (global search). **Auto-reveal**: `reveal_relation` (from `activate_tab` for Table tabs)
    expands ancestors + sets `pending_reveal`; `sync_tree` consumes it only once the node is
    visible → select + `scroll_to_item(Center)`. **Context menus**: `ContextMenuExt`
    (`gpui_component::menu`) is blanket-impl'd for `ParentElement+Styled` divs; closure-based
    `PopupMenuItem::new(..).on_click(..)` (Open / Copy name / schema Refresh).
  - Rows are uniform `h(px(24.))` (uniform_list measures the first row); `ListItem` hover/
    selected styling uses the same theme tokens as `Colors.hover/active`. pg_catalog queries +
    types (`RelationDetail`/`SchemaObjects`/…) live in `skimrow-db/src/introspect.rs` via `actor.rs`.
  - Tests: pure `flat_index_of`/`build_tree`/`sync_expansion` units + `#[gpui::test]` reveal &
    widget-toggle-kicks-load (simulate a toggle by mutating a retained item's shared Rc then
    notifying the `TreeState`).

- **Result export** (`skimrow-db/src/export.rs`, pure fns `to_csv`/`to_json`/`to_inserts`/
  `to_copy`/`to_tsv` + `ExportFormat`): CSV/JSON/SQL INSERTs/COPY to a file via the native save dialog
  (`cx.prompt_for_new_path`), TSV to the clipboard (`cx.write_to_clipboard`). The format is
  chosen in Settings ONLY (the user's call — a ▾ format menu next to Export was removed): the
  toolbar Export button and the palette's single "Export result" entry = `export_default`
  (`Settings.export_format`, a `skimrow_config::ExportFormat`, CSV by default). Copy (TSV) is its
  own toolbar button + palette entry. `export_active`/`copy_active_tsv`
  read the ACTIVE tab; build the bytes while the tab is borrowed, then drop the borrow before
  touching `self.status` (borrow-conflict trap). INSERT target = the Table tab's relation, else
  `edit_target`, else `result` (`export_table_name`, a free fn). COPY = pg_dump's form
  (`COPY t (cols) FROM stdin;`, text-format rows, `\N`, `\.`): for `psql -f` only — the rows
  aren't SQL, so running the file in skimrow's editor is a syntax error.
  `tests/export.rs` loads it back through psql (skips without psql on PATH). Both SQL formats
  drop the target's GENERATED columns (`sql_export_columns`, as pg_dump does); always-identity
  columns stay (COPY accepts them; an INSERT export of one would need `OVERRIDING SYSTEM
  VALUE` — not emitted).

- **EXPLAIN** (`explain_active`): prefixes the active tab's SQL with `EXPLAIN ` /
  `EXPLAIN (ANALYZE, BUFFERS) ` and runs it (`run_explain`) into `Tab.plan` (shown in place
  of the grid; `Tab.plan_analyze` says which kind). Two toolbar buttons, Explain (list-tree)
  and Explain Analyze (gauge), each a TOGGLE: lit (`.selected`) while its own plan is up, and
  clicked then it closes the plan; the other kind replaces it. Palette has both too.
  ANALYZE actually executes the query.

- **SQL editor extras**: `Format` button/palette → `sqlformat` crate (`util::format_sql`,
  2-space, uppercased keywords) rewrites the editor via `EditorState::replace_all` (needs
  `&mut Window`). It formats ONE STATEMENT AT A TIME (split by `util::statement_spans`, the
  same scanner `statement_range` uses) and re-joins them keeping the original count of blank
  lines between statements, minimum one (the user's ask) — `sqlformat` on the whole text
  puts statements on consecutive lines. A `--` comment on the line a statement ends on is
  kept on that line. **Format keeps the cursor** (the user's ask): `util::map_offset` lines up
  old/new text by their non-whitespace chars (case-insensitive, skipping a few one side
  dropped, e.g. an empty statement's `;`) → `set_selected_range` after `replace_all` (which
  resets to the top). Its line is put back at the same SCREEN row via `set_scroll_offset`:
  the selection's own `scroll_to` clamps against the OLD text's `scroll_size` and stops short
  in a long script, while a set offset is clamped by the next layout of the new text.
  Run / Ctrl+Enter (and Explain) run the **selection** if it holds any SQL (trimmed + final
  `;` dropped, may be several statements — one simple-query submission), else the
  **statement under the cursor**: `util::run_range` → `util::statement_range(sql,
  cursor_byte_offset)`, which splits on top-level `;` honoring
  `'`/`"` quotes, `--`/`/* */` comments, and `$tag$` dollar-quoting (`EditorState::cursor()` /
  `selected_range()` give byte offsets). A multi-statement run is NOT `describe`d
  (`describe_async` skips unless `util::statements` = 1): the prepare always fails on several
  statements, and inside a transaction the run left open (`begin; update …`) that error would
  ABORT it. **Syntax highlight is a feature flag**: gpui-component's `tree-sitter-sql` feature
  (Cargo.toml) provides the grammar for `EditorState::language("sql")`. Don't enable the
  all-or-nothing `tree-sitter-languages` one.

- **Query / Scratch results** (the user's asks): no empty table. `Tab::shows_grid` = a Table
  tab, or a result WITH columns; a run whose statements returned none shows MESSAGES instead
  (`Tab.messages: Vec<grid::RunMessage>`, `view.rs::render_messages`): one line per such
  statement — `UPDATE  3 rows affected  4 ms`, `CREATE TABLE  done`. The driver gives only the
  row count (`CommandComplete(u64)`), so the name comes from the statement's text
  (`util::command_tag`; `util::statements` = `statement_spans` minus blank / comment-only ones,
  matched 1:1 with the `Done` events — counts differ → "Statement"). `drain_query` keeps the
  LAST result set (a `Columns` event clears earlier rows; it used to append them under the
  last headers) and a `Finished` per statement; above a grid the messages keep to a few
  scrolling lines. Cleared by the next result / error (not at run start) or their ×. A grid
  that stops being drawn while focused — messages in its place, or EXPLAIN's plan (F7 from
  the grid) — hands focus to the editor / a Table tab's WHERE (`flush_pending_focus`): gpui
  dispatches keys for a focus that isn't in the rendered frame from the window ROOT, so no
  key would reach anything.
  - **Row cap** (the user's ask): a run from an editor (Query / Scratch / File tabs) loads at
    most `Settings.max_result_rows` rows per result (default 10,000, 0 = all; stepper over
    `util::RESULT_ROWS_STEPS` on Settings → Queries & Data). `query.rs::row_cap` decides —
    NONE for Table tabs (their LIMIT box pages them; emptying it asks for every row on
    purpose) and for EXPLAIN / count. Enforced in the DB layer (`DbHandle::query_capped` →
    `query::run`): rows past the cap are still read off the socket — the statement and any
    later ones in the script run to their end, nothing is cancelled (that would abort an
    open transaction) — but not decoded or sent; their count rides on `QueryEvent::Done.
    dropped`. `Tab.capped_total` (= kept + dropped) drives the "First N of M rows" toolbar
    badge (click → that Settings page) and the status line. Export / Copy take the loaded
    rows only. No LIMIT is injected into the user's SQL (side effects, `FOR UPDATE`, scripts).

- **Schema-aware completion = the bundled `sqls` LSP server, driven in-process** (`src/lsp.rs`).
  NOT a homegrown completer and NOT a hand-rolled protocol server — it's a real LSP client to
  the real `sqls` (Go) subprocess. Key points:
  - gpui-component's `Input` has a built-in `CompletionProvider` trait (lsp_types-typed) + a
    completion popup. We implement `SqlCompletion` and set it on every SQL editor's
    `EditorState` via `state.lsp_mut().completion_provider = Some(Rc::new(...))`.
  - `LspHandle` (mirrors `DbHandle`): spawns `sqls -config <tmpfile>` with a **blocking reader
    thread** (no tokio in skimrow-app) that parses `Content-Length`-framed JSON-RPC and completes a
    `futures_channel::oneshot` per request; the provider `.await`s that in `cx.background_spawn`.
    Reader holds a `Weak<Inner>` so it never keeps the process alive (Drop kills the child →
    stdout EOF → reader exits — avoids a kill/EOF deadlock). Handshake is **pipelined** (don't
    block on the `initialize` reply; sqls processes in order). Full-text `didOpen`/`didChange`
    sync, one URI per tab.
  - `LspSlot = Rc<RefCell<Option<LspHandle>>>` on `Workspace`, shared into every editor's
    provider; `start_lsp` fills it on connect (and switch), `None` = no completion (degrades
    silently). sqls opens its **own** Postgres connection to introspect (a 2nd connection).
  - **Writes never block the UI thread**: a writer thread owns sqls' stdin and `Inner::send`
    just queues the framed message (`mpsc`). sqls stops reading stdin while it introspects
    (over a slow link that's long); the old blocking `write!` then froze the UI on the next
    keystroke once the ~64KiB pipe filled (every keystroke sends the whole document). Also
    `start_lsp` finds + spawns sqls on `background_spawn`; `lsp_gen` drops a server started
    for a connection that's been replaced meanwhile.
  - **Hide the console**: sqls is a console subprocess; spawn sets `CREATE_NO_WINDOW`
    (`0x0800_0000`) via `creation_flags` on Windows, else a console window pops next to the app.
  - **Insertion fix (dup/eaten chars)**: sqls returns bare `label`s (no `insertText`/`textEdit`),
    so gpui-component's menu falls back to its own trigger-offset range and duplicates/eats the
    typed prefix. `with_word_range` rewrites every item with an explicit `textEdit` over
    `word_start(text,cursor)..cursor`, so the editor replaces the typed word deterministically.
    Tested by `word_start`/`with_word_range` units + the `completion_end_to_end` gate.
  - **Password is NOT written to disk**: the temp config has host/port/user/db only; the
    password goes to the subprocess via `PGPASSWORD` env (verified pgx honors it). Matches the
    keychain policy.
  - **Binary**: `scripts/build-sqls.sh` clones sqls and cross-builds all arches with Go
    (`CGO_ENABLED=0`) — must first drop the two CGO-only blank imports (`godror` Oracle,
    `mattn/go-sqlite3`); we only speak Postgres. Official releases are x86-64 only, hence
    build-from-source (native Windows ARM64, the target). skimrow finds `sqls[.exe]` next to its
    own exe, else on PATH; CI's Package step bundles `sqls.exe`.
  - **Version trap**: gpui-component pins `ropey = "=2.0.0-beta.1"` (its text engine —
    already in the tree for every input). Do NOT add a direct `ropey` dep (it's a beta): name
    the type via the re-export `gpui_component::Rope` in the `CompletionProvider` impl.
    `lsp-types = "=0.97.0"` (stable) must match gpui-component's exactly. `background_spawn`
    needs `use gpui::AppContext`.
  - End-to-end test: `lsp::tests::completion_end_to_end`, gated on `SKIMROW_TEST_SQLS` (path to the
    binary) + the `SKIMROW_TEST_*` Postgres env; polls the oneshot with `try_recv` (no executor).
  - **WHERE / ORDER BY complete columns too** (`SqlCompletion::clause`): alone, `id > 3 AND na`
    names no table, so sqls is shown `SELECT * FROM s.t <KW> ` + only the comma-separated item
    being typed (`list_item_start`: sqls loses the columns after `col DESC,`). Names stay
    UNQUOTED when plain (`clause_head`) — sqls resolves nothing for `"s"."t"`. Table names
    are dropped there.
  - **Menu presentation** (`tidy_items`): sqls' markdown docs go (gpui-component shows them in
    a side panel — for a table, a column listing taller than the window); a column's type
    becomes its inline detail (`integer PK`). Each item's `filter_text` is set to the label
    prefix the typed word matches: the menu highlights the first `filter_text.len()` bytes of
    the label, else `query.len()` — and its query runs on across spaces while the menu stays
    open (`WHERE c` vs label `c1`), which PANICKED gpui (`is_char_boundary(run.end)`).
  - **sqls can die** — v0.2.47 overflowed its stack on any `CASE` without `END` (i.e. while
    typing one), after which every request hung and a stale menu froze on screen. Pinned
    v0.2.48 (upstream fix). skimrow also survives it: on stdout EOF the reader fails all pending
    requests (dropped senders = no completions) and marks the handle dead; the next request
    `restart()`s it (not within `RESTART_BACKOFF` of its start), and editors re-`didOpen`
    per server generation.
- **Error marks** (`query.rs::mark_failure`): a failed run is put back where it failed using
  Postgres' 1-based character `position` (`DbError::Postgres`). Editor runs remember the
  statement + its byte offset (`Tab.editor_run`); the token at the position
  (`util::error_span`) gets a diagnostic (red squiggle, hover = message + DETAIL/HINT) —
  editors only (`EditorState::diagnostics_mut`). Table tabs map the position onto
  their generated SQL (`tabs.rs::TableSql`) and redden WHERE or ORDER BY. Diagnostics are
  byte offsets into the text they were made for: `grid::clear_marks` drops them on EVERY
  editor change (stale offsets past the end would hit the same gpui text-run panic), and
  each run clears the previous marks. EXPLAIN runs the statement under the cursor too and
  marks it: `run_explain(prefix, body)` passes `shift` = the prefix's char count, which
  `mark_failure` subtracts from the position.
  **Error banner** (`view.rs::render_run_error`, `Tab.run_error: Option<grid::RunError>`):
  every failed run / explain / count shows message + DETAIL / HINT + SQLSTATE across the top
  of the results (`query.rs::fail_run` sets it; `begin_run` clears it; × dismisses). Its
  `at: Option<ErrorAt>` (editor line/col, or Table box + col via `tabs.rs::clause_spot`)
  drives a "Line L, column C" link → `go_to_error` (cursor there + focus, Root-guarded);
  any edit of that text drops `at` (`forget_error_spot`, from the same Change
  subscriptions that clear the marks). The failing Table box also gets a red tinted pill
  (border always drawn, transparent when fine, so nothing shifts). WHY it exists: the user
  reported "error highlighting doesn't work, at least on Windows". The CI Windows build
  DID render both marks (verified via WSL interop + PrintWindow) — they were just too faint:
  gpui-component's diagnostic is a fixed 1px wavy underline (a 1-char token like `-` gets a
  speck), the Table cue was only the tiny keyword turning red, and with Messages hidden (the
  user's setting) the error text was a grey status-bar line. Don't regress to marks-only.
  Errors show only AFTER a run — NOT checked as-you-type (the user's call, offered
  server-side parse vs a local parser and chose neither): that means server round-trips (an
  error per pause in the server log, and a parse error inside the user's open transaction
  aborts it — needs a separate connection), and local parsers aren't exact Postgres. sqls
  can't do it either: v0.2.48 never sends `publishDiagnostics` and its parser is lenient by
  design (it reads half-typed SQL for completion). Reconsidered later: a local check with
  `libpg_query` (`pg_query` crate — Postgres' own grammar, so exact) + an opt-in server Parse
  is in the README's Plan as a MAYBE — the user isn't sure it's worth doing; don't start it
  unasked.

See the auto-memory under the Claude projects dir for the running phase log.
