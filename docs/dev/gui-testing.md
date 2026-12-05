# Driving and checking the GUI

Running the app on a virtual display, and checking Windows builds from WSL. Part of the agent notes — see `AGENTS.md`.

- **Drive the GUI on a virtual display, not the user's.** WSLg windows land on the user's
  desktop and `xdotool` moves THEIR mouse. Xvfb is installed: `Xvfb :99 -screen 0
  2400x1600x24 &`, then run skimrow with `DISPLAY=:99` (+ `env -u WAYLAND_DISPLAY`) and an
  isolated `XDG_CONFIG_HOME=/tmp/...` (a `settings.json` there sets theme / window size /
  panels; seed `skimrow/tabs/env.json` + `skimrow/scratch/env.sql` to restore tabs). Screenshot with
  `import -window <id>`. Rendering works (lavapipe). `GPUI_X11_SCALE_FACTOR=1.25` reproduces
  the user's Windows DPI — fractional-scale layout bugs show up here (see the editor-split
  note in `gpui.md`). README screenshots (`docs/screenshots/`) were taken this way at 1440×900 @1.25
  against the demo DB `shop` (`scripts/demo-shop.sql`; how to create it is in its header).

- Driving the app on WSL X11: stop it with `pkill -x skimrow` — `pkill -f target/debug/skimrow`
  matches (and kills) the shell running the command. `import -window` silently crops a
  window that extends past the screen (bottom-panel UI "missing"): `xdotool windowmove`
  it on-screen first. Synthetic hover (tooltips, diagnostic popovers) only registers
  after a synthetic click in the window. Running the app writes the REAL
  `~/.config/skimrow` (env connection's tabs → `tabs/env.json`, scratch → `scratch/env.sql`,
  settings toggled in the UI) — clean up after testing.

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
