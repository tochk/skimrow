# Building, releasing and updating

How skimrow is built per OS, released, versioned and self-updated. Part of the agent notes — see `AGENTS.md`.

## Windows builds

Target is **Windows on ARM64** (the dev box is WSL2 aarch64; the host is ARM64).

- **Build natively on Windows only** (locally with MSVC tools, or CI:
  `.github/workflows/build.yml` builds every OS × arch on native runners).
  gpui's build script precompiles its HLSL shaders with `fxc` (Windows SDK) and
  embeds them — but only when building **on** Windows. Cross-compiling from
  Linux leaves gpui without shaders → `Error creating DirectWriteTextSystem`
  on the user's machine. (We used to work around this with a vendored/patched
  gpui + `debug-assertions = true` + a bundled `shaders/` folder; that whole
  path was removed; it's in the git history.) `build.rs` prints a cargo warning
  on a cross build. The Linux cross-compile tooling (llvm-mingw, gnullvm
  `.cargo/config.toml` sections, Makefile `windows*` targets) is gone too.
- Resources: `crates/skimrow-app/build.rs` (embed-resource) GENERATES `skimrow.rc` into
  `OUT_DIR` (absolute forward-slash paths to `resources/`): `skimrow.ico` (app icon) +
  a `VERSIONINFO` block from the build info (Explorer → Properties → Details). NO
  manifest: gpui's build script embeds the Common-Controls v6 one (`TaskDialogIndirect`
  needs it) and a second MANIFEST resource collides (CVT1100 → LNK1123). GUI subsystem
  via `#![cfg_attr(target_os="windows", ...)]`. MSVC's `link.exe` would also auto-embed
  a default manifest → `/MANIFEST:NO` in `.cargo/config.toml` for the msvc targets.
- CI's Package step drops `skimrow.exe` + `sqls.exe` + `LICENSE` + `THIRD-PARTY-NOTICES.md`
  (sqls' and the Lucide icons' licenses) into the artifact; no extra runtime files
  needed. The updater takes only the app and sqls out of a release zip.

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
  uploads `skimrow.app.zip` (plus `LICENSE` / `THIRD-PARTY-NOTICES.md` beside it; the
  script also copies them into `Contents/Resources`). Upload-artifact does NOT preserve the exec bit or bundle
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

- **Updates** (`crates/skimrow-update`, `workspace/update.rs`: the `Updater` entity owns the
  state machine, its timers and the background work, and tells the workspace through
  `UpdaterEvent` — a status line, download progress, "installed: restart"; the workspace
  asks about lost work and saves before a restart), Zed-style: a check 10s after
  start then hourly (`Settings.auto_update`, default on) asks
  `api.github.com/repos/tochk/skimrow/releases/latest` (stable only; unauthenticated, 60/h/IP;
  `User-Agent: skimrow/<version>`, nothing else), downloads this target's asset
  (`skimrow_update::asset_name` — the release.yml zip names; renaming one breaks updating for
  every existing install) into `<cache_dir>/update/<version>/`, checks size + the asset's
  `digest` sha256, unpacks ONLY the expected top-level names (`skimrow[.exe]`, `sqls[.exe]`;
  macOS `skimrow.app.zip` → `ditto -x -k`), then the title bar shows ONE button, **Restart to
  update** (`UpdateState::Ready`). Click → a closing step like Quit
  (`request_update_restart`): the staged-changes question ("Discard and restart"), the
  unsaved-files question, then `ConfirmInterrupt(Restart)` only if a restart would end an
  open transaction or a running query (`closing_interrupts`) → the close-path flushes → `skimrow_update::install` on `background_spawn` → `cx.set_restart_path`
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

- App icon: regen with `python3 scripts/gen-icon.py` (black rounded square + white DB
  cylinder, no letter) → `resources/skimrow.ico`, embedded via build.rs. build.rs has
  `rerun-if-changed` on the .ico so it re-embeds. Windows Explorer may still show the
  OLD icon from its per-path icon cache even when the taskbar/window icon is correct —
  that's host-side staleness (clear with `ie4uinit.exe -show` / delete iconcache), not
  a build problem.
