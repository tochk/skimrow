# Embedded terminal

The bottom-panel terminal (`terminal.rs`, `terminal_view.rs`). Part of the agent notes — see `AGENTS.md`.

- **Embedded terminal** (`src/terminal.rs` + `src/terminal_view.rs`; in the workspace the
  `TerminalPanel` entity in `bottom.rs`: the shell's life, the shells found for Settings,
  and its pane, which it draws itself; status lines go to the workspace as
  `TerminalEvent`s). OUR view over
  `alacritty_terminal` + `portable-pty` (gpui-terminal, which pinned gpui 0.2.2, was dropped:
  its palette and key encoding now live in `terminal.rs` / `terminal_view.rs`). It lives in the BOTTOM panel (log | messages | terminal; beside it the log
  and messages shrink to `SIDE_W`, the terminal takes the rest, and the panel may grow to
  1000px), toggled from the status bar / Ctrl+` / palette. Hidden = still running; the
  header's × kills it. Things that cost time / aren't obvious:
  - Behaviour copies Zed: drag / double / triple click =
    `SelectionType::{Simple,Semantic,Lines}`, Shift+click extends, a drag past the top /
    bottom scrolls (`Geometry::drag_scroll`, on pointer moves only), Ctrl+Shift+C or
    Ctrl+Insert / Cmd+C copy and KEEP the selection (Ctrl+C: see `keyboard.md`), input drops it and scrolls to the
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
    `prompt_for_paths`). A pick goes straight into the input
    (`set_shell_field`; Browse's async result via `spawn_in`) → its Change saves. Applies to the next terminal started. `default_shell()` /
    `shell_choices()` scan PATH (`is_file` per dir — a dead mapped drive / UNC entry stalls
    each check on Windows), so `TerminalPanel::new` runs them on `background_spawn`; the
    results land in its `default_shell` / `shell_choices` (`TerminalEvent::ShellsFound`), and
    the workspace sets the placeholder (`InputState::set_placeholder`, through
    `with_window`). `TerminalPanel::start` passes the found default.
  - **Exit**: a thread `child.wait()`s and resolves a oneshot → `TerminalPanel::exited(gen)`
    drops it (its `gen` ignores a replaced one). Needed because on Windows ConPTY's output
    pipe does NOT hit EOF when the shell exits (only when the console is closed), so the
    crate's own Exit event never fires there. `Drop for Terminal` kills the child
    (`clone_killer`) — closing the panel or the app doesn't orphan a shell.
  - **Paste** (`paste_bytes`): wrapped in `ESC[200~ … ESC[201~` when the program enabled
    bracketed paste (any ESC stripped from the text so it can't end the paste and run as
    keys), else newlines → CR. bash's readline then shows the pasted text in inverse until
    the next key: that's readline, not a bug. The PTY writer can be taken once, so it's a
    shared `SharedWriter` (the view types into it, `CursorReport` answers through it).
  - **Sizing**: the view's root is `size_full`; it sits in an absolutely inset box (definite
    size) rather than relying on percentage heights in flex (see the editor-split note in `gpui.md`).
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
