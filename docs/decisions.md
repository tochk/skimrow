# Decisions

Choices the maintainer made on purpose. Don't undo or "fix" them without asking;
the linked notes (`docs/dev/`) have the details and the reasons.

## Behaviour

- **Apply**: an UPDATE / DELETE that matches no row is not an error. (`editing.md`)
- **No Revert button or key**: Refresh discards the staged edits and reloads,
  which is the same thing. (`editing.md`)
- **A header sort re-reads the rows and drops the staged edits**, like
  Refresh — it doesn't refuse, and doesn't keep them. (`editing.md`)
- **Dropping staged edits asks first** — Refresh, Run, a filter, a sort, the
  pager, closing a tab, closing the window, Quit, switching or closing the
  connection — with Cancel / Discard (no Apply button) and a Settings checkbox to
  turn it off. The pager isn't disabled over staged edits any more: it asks.
  (`editing.md`)
- **Quit, closing the window and Restart to update ask before they end an open
  transaction or a running query** ("Quit skimrow?", Cancel / Quit), after the
  staged-edits and unsaved-files questions. Closing a tab, switching or closing
  the connection don't. macOS Cmd+Q from the app menu can't be stopped and isn't
  treated as a bug. (`workspace.md`)
- **Booleans are checkboxes** in editable cells, true / false in read-only ones;
  a click on the box toggles it, beside it only selects. NULL becomes true, and
  only "Set to NULL" goes back. Copy and export keep `t` / `f`. (`editing.md`)
- **A number its column can't take** turns red and blocks Apply; what only some
  server versions accept is left to the server. (`editing.md`)
- **Undo / redo of staged edits** by key and palette only, no toolbar buttons.
  (`editing.md`)
- **No second run while one is on** in a tab: it would only queue behind the
  first. (`tabs-and-results.md`)
- **Loader**: shown from the moment a run starts (no delay), with a label and a
  counter after 5 s. (`tabs-and-results.md`)
- **A Table tab with an empty LIMIT box loads every row** — no cap there (the
  editor tabs' row cap doesn't apply). (`tabs-and-results.md`)
- **Editor results**: no empty table — statements without rows show messages;
  results load at most `Settings.max_result_rows` rows, and no LIMIT is ever
  injected into the user's SQL. (`tabs-and-results.md`)
- **Export format** is chosen in Settings only (no format menu next to Export).
  (`tabs-and-results.md`)
- **Errors** are shown after a run only, not checked as you type. Checking with
  `libpg_query` is a "maybe" in the README's Plan — don't start it unasked.
  (`editor.md`)
- **Format** keeps the blank lines between statements (at least one) and keeps
  the cursor where it was. (`editor.md`)
- **Connecting**: a failure shows in the sidebar with Retry, no dialog pops up.
  (`database.md`)
- **Connection pool, not a connection per tab** — the per-tab design was tried
  and rejected. (`database.md`)
- **Quitting installs a downloaded update**, like Zed. (`build-and-release.md`)

## Keyboard and mouse

- **Tab** walks the panes and steps into and out of the grid, never cell by
  cell (only a cell being edited takes Tab). (`keyboard.md`)
- **Every toolbar / tab-bar / sidebar / status-bar button has a key**, shown in
  its tooltip. (`keyboard.md`)
- **Terminal Ctrl+C** copies a selection (and drops it), else interrupts —
  Windows Terminal's rule; Ctrl+V pastes. A Settings checkbox turns both off.
  (`keyboard.md`)
- **Grid rows select like Explorer**: Shift for a range, Ctrl+click to toggle,
  drag over rows. − and Ctrl+D act on the whole selection. (`editing.md`)
- **Row menu** on a right click: remove / duplicate the row(s), copy / paste
  the value, set it to NULL (Backspace). Duplicate stages its INSERT at once. (`editing.md`)
- **Application menu** as in Zed, with nothing removed from the toolbar,
  sidebar or status bar; no Alt-key access. (`workspace.md`)

## Look

- **Tab bar** looks like Zed's. (`workspace.md`)
- **Settings** dialog: categories on the left, one page at a time.
  (`workspace.md`)
- **Files view**: a folder per connection in the sidebar, with File tabs.
  (`workspace.md`)
- **Query / Scratch tabs**: the editor fills the tab until there's output.
  (`gpui.md`, `tabs-and-results.md`)

## Docs

- **README stays short**: e.g. the macOS quarantine (`xattr`) step is
  deliberately not in it. (`build-and-release.md`)
