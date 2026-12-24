# The results grid and inline editing

The grid widget as we use it, the cell cursor and row selection, and staged edits (Apply, undo). Part of the agent notes — see `AGENTS.md`.

- **Rows + staged changes = `Tab.edits: StagedEdits`** (`workspace/staged.rs`, no gpui in
  it: its tests are plain `#[test]`s). `GridRows` = the rows as LOADED (an `Rc`, never
  changed) + an overlay of the cells edits changed + the rows added after the loaded ones.
  Cloning one is three refcounts: the grid delegate (`ResultDelegate.rows`, handed over by
  `refresh_table` after an edit, `set` for a new result) and every undo step hold their own
  copy without copying the result, and a change copies only the overlay (`Rc::make_mut`).
  The blue cell marks ARE the overlay's changed cells (no separate set to keep in step).
  `GridRows` compares the loaded rows by IDENTITY — undo compares whole states after every
  action. `StagedEdits` adds `pending` (the `RowEdit`s), the loaded rows staged for
  deletion and the new-row flag; its operations — `set_cell`, `open_new_row`,
  `save_new_row`, `duplicate`, `remove_row(s)`, `take_pending` / `restore_pending` /
  `commit` / `discard` — keep them in step, and take an `EditCtx` (the target + `edit_cols`).
  `edit.rs`'s `Workspace` methods wrap them with the cursor, the status line and the grid
  refresh. Read cells with `tab.edits.rows.cell(row, col)`; export copies the rows out once
  (`to_vec`).
- Inline editing: `ResultDelegate` reads its tab's editing state in `render_td` (through
  its weak tab handle) and calls the workspace back via `weak.update(...)`. Edits accumulate in `Tab.edits` (optimistically
  shown in the grid, + a blue "N changes staged" toolbar badge). **Apply** = the green ✓
  next to Run / Ctrl+S / the badge → `edit.rs::request_apply`: stages the cell being typed,
  then opens `Modal::ConfirmApply(tab)` listing `pending_statements` (`skimrow_db::edit_statements`
  — the statements WITHOUT their wrapping; the batch runs atomically via `apply_edits`).
  **What the batch is** (`skimrow-db/src/edit.rs`): staged edits address a loaded row by
  its primary key AS LOADED (`StagedEdits::row_key` reads the loaded rows), and `edit_statements` merges each
  row's UPDATEs into one (at its first one's place) and drops the UPDATEs of a row that is
  also deleted — so editing a key cell back finds its UPDATE, and a changed key can't
  strand the row's other edits. It runs as `BEGIN … COMMIT`, or — when the tab's session
  has a transaction open (the actor knows: its connection is pinned) — as `SAVEPOINT
  skimrow_apply … RELEASE` inside it, undone with `ROLLBACK TO SAVEPOINT` on failure; a
  `BEGIN … COMMIT` there would commit the user's own uncommitted work. `ApplyOutcome`
  says which; the dialog and the status line say so too. Values are quoted by
  `skimrow_sql::quote_str` (Postgres' `quote_literal` rule: `E'…'` when a backslash is in
  the value — `standard_conforming_strings` may be off). An UPDATE / DELETE matching no
  row is NOT an error (the user's call). "Don't ask again" (`Confirm.dont_ask` in the dialog's `Modal::ConfirmApply`, new per opening) counts
  only with Apply and clears `Settings.confirm_apply` (also a Settings checkbox) — then Apply
  runs at once. After success it re-runs `last_sql` (same WHERE/sort/page; `table_page_of`
  knows the page) and forgets `total_rows` if rows were inserted/deleted. There is NO Revert
  button / key any more (the user's call: Refresh discards + reloads, the same thing — it
  was `cancel_pending`, Ctrl+Alt+Z). Edits survive a failed Apply for a retry. There is
  no bottom-panel review pane any more. (Rows don't jump pages after the reload: an empty
  ORDER BY box means primary-key order — see the Table-tab notes in `tabs-and-results.md`.)

- **Column types** (`Tab.col_types`, `skimrow_db::ColumnType`: bool, the integers, the
  floats, numeric, other) come with the describe that fills `edit_cols`
  (`query.rs::describe_async`), for read-only results too (`DescribedResult.source` =
  `None` there, and `edit_cols` stays empty: a filled entry means editable). They arrive
  just after the rows, so a bool shows `t` / `f` for a moment; several statements run at
  once have no describe and keep it. A domain counts as its base type.
- **Booleans are checkboxes** where edits may write them (`edit.rs::is_checkbox`), `true` /
  `false` anywhere else; copy and export keep Postgres' `t` / `f`. An empty box with a dim
  `NULL` / `DEFAULT` = no value. `toggle_bool` (a click on the box, Space, Enter / F2)
  stages `t` / `f`, as the server prints them, so a box ticked back drops its edit; NULL
  becomes true. The text editor never opens on one (`begin_edit_with` returns); paste takes
  what Postgres reads as a boolean (`parse_bool`) and refuses the rest. `grid.rs::bool_box`
  is ours: gpui-component's `Checkbox` takes the focus from the grid.
- **Set to NULL** (`set_cell_null`: Backspace, row menu, Data menu) works on any writable
  cell, the cursor's one — for a checkbox the only way back to NULL. In an added row it
  leaves the column to its default, like any empty cell there.
- **Invalid numbers are red and stop Apply**: `StagedEdits::is_invalid` checks the changed
  and added cells against `ColumnType::accepts`, computed from the staged value on every
  draw (nothing stored, so undo can't leave a stale mark). `request_apply` goes to
  `first_invalid` and names the type; rows staged for deletion don't count, an unsaved new
  row does. The check must never be stricter than ANY server version: forms only newer ones
  read (`0xFF`, `1_000`) pass, numeric precision and NOT NULL are the server's.
  `skimrow-db/tests/describe.rs` compares it with a real server.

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
  right-edge rule would sit 8px off from the body's. The marked cells are the
  overlay's changed cells (`GridRows::is_changed`). **Row changes tint the
  whole row** (`grid.rs::row_tint`, gutter included, wins over the blue cell marker): light
  red = staged DELETE (`StagedEdits::is_deleted`), light green = a row
  past the loaded ones (`GridRows::is_added`: the new row / staged INSERTs). − on a row
  already staged for deletion UNSTAGES that DELETE (`delete_current_row`), never twice.
  **Added rows = staged INSERTs, by position** (`StagedEdits::insert_slot`): the rows past
  the loaded ones are the staged INSERTs in staging order, then — always LAST — the unsaved
  new row (`StagedEdits::new_row()`, at most one: `+` with one open goes back to it). Every
  path keeps that invariant: Save row stages + clears the new-row flag (so it can't stage
  twice), a duplicate is inserted BEFORE an open new row, − on an added row removes the row
  AND its INSERT, editing one of its cells REWRITES its INSERT (`EditCtx::insert_values`: non-NULL, writable, deduped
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
  row act on the WHOLE row, Copy value / Paste value / Set to NULL on that row+column. It's the Table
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
  The loaded rows never change: editing a cell back to its loaded value drops the staged
  `Update` (`StagedEdits::set_cell`, which also replaces a re-edit of the same cell) and
  unmarks it.
  **Commit rules**: Enter, Tab, blur, moving to another cell, and switching tabs
  (`activate_tab` commits before `active` moves) all STAGE the edit; only Esc
  discards — unless `Settings.esc_saves_edit` is on, then Esc stages too
  (`keynav.rs::escape_cell_edit`). `cell_input` is ONE shared entity, so a cell→cell move never changes
  the focus handle and emits NO `InputEvent::Blur` — `begin_edit`/`set_cursor`
  therefore call `commit_cell_edit` themselves before repointing `editing`. Esc rides
  the global `escape`→`ClosePalette` action — which runs BEFORE the input's own escape
  (see "binding with no context" in `keyboard.md`) — and clears `editing`
  first so the blur from the unmounting input finds nothing to commit.
  When browsing a table from the tree (`table_view.is_some()`) the generated
  `SELECT * FROM …` editor is hidden — the rows fill the center pane.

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
  - **Snapshots, not inverse ops**: a step is a clone of the tab's `StagedEdits` (cheap: it
    shares the loaded rows and copies only the overlay). The actions
    keep several structures in step (added rows ↔ INSERTs by position, marks ↔ statements);
    putting all of them back at once can't desync them. Undo stack holds the BEFORE state,
    redo the AFTER; both keep the cursor + selection anchor from before AND after (undo
    lands on the action's spot, redo on its result, e.g. the selected copies).
  - **`Workspace::undoable(tab, label, cx, |this, cx| …)`** wraps each entry point's body:
    stages an open cell edit first (its own step), snapshots, runs, and records only if the
    state CHANGED — so refusals / no-ops leave nothing, and any recorded step clears redo.
    `History.recording` makes a nested wrapped call part of the outer step. A new entry point
    that changes staged state must go through it (or undo will skip over its change).
  - **Forgotten with the rows**: `run_sql`'s success (every new result: a fresh
    `StagedEdits`), `query.rs::drop_staged` — Refresh / Run / a filter / page (`start_query`)
    and a header sort: the staged changes go, the grid shows the loaded rows at once (the
    user's call: a sort re-reads the database and drops them, like Refresh; before, it kept
    the statements and left the marks on the old row positions) — and Apply's success
    (`commit()`: the rows as shown become the loaded ones until the reload). A failed or
    stopped Apply keeps it (the edits are staged again). Refused while the tab runs.
- **Asked before they're dropped** (`workspace/discard.rs`, the user's ask): Refresh, Run, a
  filter's Enter, a header sort, the pager, closing a tab (any close: ×, Ctrl+W, middle
  click, Close Others / Right / All), closing the window, Quit, and switching or closing
  the connection first ask "Discard 3 staged changes?" when the tab has
  staged changes or an unsaved new row — `ask_discard(ids, AfterDiscard, cx)` at the top of
  each entry point (after `refuse_if_running`). The dialog (`Modal::ConfirmDiscard`, the
  question in `Workspace.discard`): Cancel / "Discard and refresh" (… run, sort, change
  page, close), no Apply button (the user's call: the toolbar has one). Confirmed, the tabs'
  changes go (`drop_staged`) and the action runs again — finding nothing left to ask about.
  Every CLOSING step goes through `files::ask_before_closing(ids, AfterUnsaved)`: the
  discard question (`AfterDiscard::Close { ids, then }`), then the unsaved-files question,
  then `run_after(then)` — so the button / wording follow the step ("Discard and quit" …),
  and a Cancel of the files question keeps the tabs and their staged changes. The window's
  OS close (`on_window_should_close`) returns false while asking; the dialog closes it. A cell being typed into is staged first, so it counts. Settings
  → Queries & Data "Ask before … drop staged changes" (`Settings.confirm_discard_edits`,
  default on); "Don't ask again" counts only with Discard and clears it. Off, the actions
  just drop them. Not covered: macOS Cmd+Q through `on_app_quit` (can't veto) and Restart
  to update (its own dialog lists staged changes). `render` closes the dialog once its tabs
  have nothing left to lose.
  - **Bindings**: on `"skimrow && !Input && !Terminal"` — NOT context-less, which would
    outrank the inputs' own `ctrl-z`/`ctrl-y` (`Input` binds them; `!` checks the WHOLE focus
    path), and the terminal keeps Ctrl+Z (suspend) / Ctrl+Y (yank). vim Ctrl+R vs Refresh's
    context-less `ctrl-r`: a context-less binding ranks as deep as the focused element, so the
    redo is bound AT the grid's focused element (`"Grid && vim > DataTable"`) and LATER — a tie
    the later one wins; Refresh keeps F5 there. `keynav::tests::undo_keys_resolve_by_focus`
    checks the resolution per focus with `Keymap::bindings_for_input`.

- **Row-number gutter + our own column resize** (`grid.rs`). Grid column 0 is a
  row-number column, so **grid column `i+1` renders result column `i`** — everything the
  `Workspace` stores (`sort_state`, `edit_cols`, `editing`, the changed cells) stays in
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

- **Multi-line / huge cell values** (`grid.rs::display_text`, `tab_view.rs::value_pane`).
  Rows are a fixed 32px, so a value with newlines used to WRAP inside the row: a 3-line
  value showed only its middle line and a 20-line one bled over its neighbours. `td_text`
  is now `whitespace_nowrap` + `overflow_hidden` + `text_ellipsis`, and `display_text`
  flattens the value (`\n`→`⏎`, tab→space) and caps it at `CELL_MAX_CHARS` (300).
  **That cap is DISPLAY-only** — `begin_edit` reads the raw string from `Tab.edits.rows`, and
  export/copy read the rows too, so nothing is ever truncated for editing or saving.
  - **Editing a multi-line value in the inline input PANICS gpui**: `text_system.rs`
    asserts "text argument should not contain newlines" when it shapes a single line.
    So `Workspace` has a SECOND editor, `cell_multi` (a `TextareaState`),
    and `Tab.editing_multi` says which one holds the value. `begin_edit` picks by
    `edit.rs::wants_value_pane` (a newline, or longer than the grid displays);
    `commit_cell_edit` reads back from the same one.
  - That editor is the **value pane** under the tab's content (`tab_view.rs::value_split`):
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
