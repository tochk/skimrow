# SQL editor, completion and error marks

Run / Format in the editors, the `sqls` completion client, and where errors are shown. Part of the agent notes — see `AGENTS.md`.

- **SQL editor extras**: `Format` button/palette → `sqlformat` crate (`skimrow_sql::format_sql`,
  2-space, uppercased keywords) rewrites the editor via `EditorState::replace_all` (needs
  `&mut Window`). It formats ONE STATEMENT AT A TIME (split by `skimrow_sql::statement_spans`, the
  same scanner `statement_range` uses) and re-joins them keeping the original count of blank
  lines between statements, minimum one (the user's ask) — `sqlformat` on the whole text
  puts statements on consecutive lines. A `--` comment on the line a statement ends on is
  kept on that line. **Format keeps the cursor** (the user's ask): `skimrow_sql::map_offset` lines up
  old/new text by their non-whitespace chars (case-insensitive, skipping a few one side
  dropped, e.g. an empty statement's `;`) → `set_selected_range` after `replace_all` (which
  resets to the top). Its line is put back at the same SCREEN row via `set_scroll_offset`:
  the selection's own `scroll_to` clamps against the OLD text's `scroll_size` and stops short
  in a long script, while a set offset is clamped by the next layout of the new text.
  Run / Ctrl+Enter (and Explain) run the **selection** if it holds any SQL (trimmed + final
  `;` dropped, may be several statements — one simple-query submission), else the
  **statement under the cursor**: `skimrow_sql::run_range` → `skimrow_sql::statement_range(sql,
  cursor_byte_offset)`, which splits on top-level `;` honoring
  `'`/`"` quotes, `--`/`/* */` comments, and `$tag$` dollar-quoting (`EditorState::cursor()` /
  `selected_range()` give byte offsets). A multi-statement run is NOT `describe`d
  (`describe_async` skips unless `skimrow_sql::statements` = 1): the prepare always fails on several
  statements, and inside a transaction the run left open (`begin; update …`) that error would
  ABORT it. **Syntax highlight is a feature flag**: gpui-component's `tree-sitter-sql` feature
  (Cargo.toml) provides the grammar for `EditorState::language("sql")`. Don't enable the
  all-or-nothing `tree-sitter-languages` one.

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
    `Connection::start_lsp` (`connection.rs`) finds + spawns sqls on `background_spawn`; `lsp_gen` drops a server started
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
  statement + its byte offset (`EditorPane.last_run`); the token at the position
  (`skimrow_sql::error_span`) gets a diagnostic (red squiggle, hover = message + DETAIL/HINT) —
  editors only (`EditorState::diagnostics_mut`). Table tabs map the position onto
  their generated SQL (`tabs.rs::TableSql`) and redden WHERE or ORDER BY. Diagnostics are
  byte offsets into the text they were made for: `grid::clear_marks` drops them on EVERY
  editor change (stale offsets past the end would hit the same gpui text-run panic), and
  each run clears the previous marks. EXPLAIN runs the statement under the cursor too and
  marks it: `run_explain(prefix, body)` passes `shift` = the prefix's char count, which
  `mark_failure` subtracts from the position.
  **Error banner** (`tab_view.rs::render_run_error`, `Tab.run_error: Option<grid::RunError>`):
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
