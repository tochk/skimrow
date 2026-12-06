# gpui / gpui-component traps

UI-framework behaviour that fails silently or only at runtime, and the fixes in place. Part of the agent notes — see `AGENTS.md`.

- **UI stack**: `gpui-pre` 0.3.15 (renamed to `gpui` in Cargo.toml; Zed's pre-release gpui,
  which gpui-component pins exactly) + `gpui-pre-platform` (`gpui_platform::application()`;
  platform backends are separate crates now, Linux renders through wgpu) + gpui-component
  0.12.0 (needs Rust 1.100: gpui-pre's macros use `str::trim_prefix`). Things that changed
  under us and fail SILENTLY or only at runtime:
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
    UI tests use `DbHandle::idle()`, or `unserved()` + its helpers (skimrow-db feature
    `test-support`, enabled by skimrow-app's dev-dependency only) to answer on the test's
    own thread (`refuse_all` / `fail_all` / `accept_connects` / `report_phase` /
    `pending_jobs` / `fail_jobs` / `answer_applies` / `answer_queries`; the ones that look without answering
    keep the requests in `Unserved.held`); never `DbHandle::spawn()`, and no reader thread
    that hits EOF. `test_support::unserved_workspace` builds one.

- **Custom (Zed-style) title bar** lives in `chrome.rs::render_titlebar` (not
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
    you DPI-correctly screenshot the right edge — see the DPI trap in `gui-testing.md`). A
    definite width pins the right edge. Also gave `content` + its main wrapper
    `min_w(0)`+`overflow_hidden` so the table can't inflate the column.

- **NEVER put a newline in a multi-line input's placeholder** — it CRASHES the app on Windows
  only (the Settings dialog did; hit on gpui-component 0.5.1, keep obeying it). It lays out an empty multi-line input's
  placeholder line by line but shapes each line with ONE run as long as the whole
  placeholder; DirectWrite's `layout_line` slices `&text[offset..offset + run.len]` → byte
  index out of range. Linux's text system tolerates it, so it never shows up here.

- gpui-component element is `Input` (not TextInput); `.primary()/.danger()` need
  `ButtonVariants`; `cx.theme()` needs `ActiveTheme`; weak self-handle =
  `cx.weak_entity()`.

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
  `scale_factor`). Now `tab_view.rs::editor_split` builds the split from flex WEIGHTS
  (`weighted`/`fill`: grow = share, basis 0, min 0) — no percentages — with our own drag
  handle (`EditorSplitDrag`, `EditorPane.split`, default `tab::EDITOR_SPLIT` = half;
  `tabs::editor_split_at` clamps panes to 60px; double-click = half again). The results pane
  is there only while `Tab::has_output` (rows, plan, error, messages or a run's loader);
  otherwise the editor fills the tab (the user's ask) — see "Query / Scratch results" in `tabs-and-results.md`.
  `view.rs::layout_tests` sweeps window heights (×1.37px steps, bottom panel on/off) and
  checks every box; the test platform's scale is 2.0, and the sweep DOES reproduce the old
  collapse (verified by swapping the old `v_resizable` code back in). Elements that can't take a `debug_selector` (the `Editor`) are measured with `input_bounds()` of its state.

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
  `tab_view.rs::render_tab_body`'s root, the `results` v_flex, and the div wrapping
  `DataTable::new(...)`. One missing link re-breaks it. Same clamp is what keeps the
  title-bar controls on-screen (see the title-bar note above). Not unit-testable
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

- **Live theme switch**: `gpui_component::Theme::change(mode, Some(window), cx)` swaps
  the theme at runtime; persist with `self.settings.save()`. List/row UIs (schema
  tree, connection list) use `.hover(|s| s.bg(c.hover))` where `c.hover = theme
  .list_hover` and `.bg(c.active)` (`theme.list_active`) for the selected row; the
  schema tree is Zed-explorer-style (chevron-right/down + database/table/eye icons +
  a `border_l_1` indent guide on each expanded schema's children).
