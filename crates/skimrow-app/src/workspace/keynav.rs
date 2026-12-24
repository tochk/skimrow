//! Keyboard navigation: the result grid's cell cursor, the schema tree, pane
//! focus (`ctrl-1/2/3`), tab-strip keys, and the bindings for all of them.
//!
//! Where a binding lives matters, because gpui prefers the DEEPEST matching key
//! context and, at one depth, the binding registered LAST:
//! - Arrows in the grid are bound in the widget's own `"Table"` context (after
//!   `gpui_component::init`, so ours win) — the widget binds them there itself,
//!   and anything bound on an outer context would lose to it.
//! - Every other grid key sits on `"Grid"`, a context the grid's wrapper div
//!   carries only while NO cell is being edited. Bare-letter (vim) bindings on
//!   `"Table"` would also match while the inline input is focused inside it and
//!   eat the typed character; a context that is simply absent during an edit
//!   can't.
//! - Keys the single-line inline input binds but doesn't handle (`tab`, `up`,
//!   `down`) fall through to the next match — that is how `tab` reaches
//!   `"GridEdit"` and `down` in the filter box reaches `"TreeFilter"`.
//! - Tab everywhere else is ours (`FocusNextField` on `"skimrow"`), not
//!   gpui-component's `Root` binding: that one walks EVERY tab stop in the
//!   window, behind an open dialog too. Only the filter box, the tree, the
//!   editor / WHERE / ORDER BY / LIMIT and the grid are tab stops (the panes'
//!   buttons opt out), so Tab walks those fields in order — INTO the grid and on
//!   out of it, never cell by cell (only a cell being edited takes Tab: stage +
//!   step sideways); with a dialog up it stays in the dialog (`modal.rs`). Panes
//!   that use Tab themselves win by depth: code-editor indent, and the terminal,
//!   where `NoAction` masks every outer binding so the key reaches the shell.

use super::*;
use gpui::{DismissEvent, KeyBinding, KeyDownEvent, NoAction, Pixels, Point};
use gpui_component::menu::PopupMenu;

actions!(
    skimrow,
    [
        ToggleShortcuts,
        FocusTree,
        FocusFiles,
        FocusEditor,
        FocusGrid,
        NextTab,
        PrevTab,
        CloseTab,
        ApplyEdits,
        GridUp,
        GridDown,
        GridLeft,
        GridRight,
        GridRowStart,
        GridRowEnd,
        GridFirst,
        GridLast,
        GridTop,
        GridBottom,
        GridPageUp,
        GridPageDown,
        GridHalfPageUp,
        GridHalfPageDown,
        GridSelectUp,
        GridSelectDown,
        GridSelectPageUp,
        GridSelectPageDown,
        GridSelectTop,
        GridSelectBottom,
        GridSelectAll,
        GridNextCell,
        GridPrevCell,
        GridEdit,
        GridEditPane,
        GridToggleBool,
        GridSetNull,
        GridCopyCell,
        GridDuplicateRow,
        GridPasteCell,
        GridAddRow,
        GridRemoveRows,
        UndoEdit,
        RedoEdit,
        NewQueryTab,
        RefreshData,
        ExplainQuery,
        ExplainAnalyze,
        ExportResult,
        CopyResult,
        FormatSql,
        PageFirst,
        PagePrev,
        PageNext,
        PageLast,
        ToggleQueryLog,
        ToggleMessages,
        RefreshSchemas,
        TreeUp,
        TreeDown,
        TreeLeft,
        TreeRight,
        TreeFirst,
        TreeLast,
        TreePageUp,
        TreePageDown,
        TreeEscape,
        TreeMenu,
        TreeFocusFilter,
        FilterToTree,
        FocusNextField,
        FocusPrevField,
        AcceptCompletion,
        PalettePrev,
        PaletteNext,
    ]
);

/// Rows a page key moves in the tree (its scroll handle is private, so the
/// real viewport height isn't available).
const TREE_PAGE: usize = 15;

/// `"cmd-<key>"` on macOS, `"ctrl-<key>"` elsewhere: the platform's command
/// modifier.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}
#[cfg(test)]
pub(crate) use primary;

/// `$key` bound under both Ctrl and Cmd, the platform's own modifier LAST: a
/// tooltip or menu shows an action's last-bound keys, and Cmd off macOS reads
/// "Win+…".
macro_rules! ctrl_and_cmd {
    ($key:literal, $action:expr, $context:expr) => {{
        let (other, own) = if cfg!(target_os = "macos") {
            (concat!("ctrl-", $key), concat!("cmd-", $key))
        } else {
            (concat!("cmd-", $key), concat!("ctrl-", $key))
        };
        [
            gpui::KeyBinding::new(other, $action, $context),
            gpui::KeyBinding::new(own, $action, $context),
        ]
    }};
}

/// Register every binding of the workspace: its own keys, the navigation
/// keys, the menus' (`bind_menu_keys`). Must run AFTER `gpui_component::init`:
/// the arrow keys override the widgets' own bindings in the same contexts.
pub fn bind_keys(cx: &mut App) {
    // Ctrl and Cmd both, the platform's own last: tooltips show an action's
    // last-bound keys.
    let mut keys = vec![KeyBinding::new("escape", ClosePalette, None)];
    keys.extend(ctrl_and_cmd!("enter", RunQuery, None));
    keys.extend(ctrl_and_cmd!("shift-p", TogglePalette, None));
    keys.extend(ctrl_and_cmd!("`", ToggleTerminal, None));
    keys.extend(ctrl_and_cmd!("shift-o", ToggleConnections, None));
    keys.extend(ctrl_and_cmd!("shift-e", ToggleScratch, None));
    keys.extend(ctrl_and_cmd!(",", ToggleSettings, None));
    // Stop: Cmd+. is macOS's own "cancel"; the editor's code-actions chord,
    // which skimrow doesn't use (the handler passes it on when nothing runs).
    keys.push(KeyBinding::new(primary!("."), CancelQuery, None));
    cx.bind_keys(keys);
    bind_nav_keys(cx);
    bind_menu_keys(cx);
}

/// The navigation bindings (grid, tree, panes, tabs, toolbar).
fn bind_nav_keys(cx: &mut App) {
    // The Table widget's own key context (gpui-component 0.8 renamed it from
    // "Table"; bindings on the old name silently never fired). It sits INSIDE
    // our "Grid" / "GridEdit" wrapper, so its bindings outrank the wrapper's:
    // every key it binds has to be bound at its depth to be ours — on
    // `TABLE`, or on `GRID_TABLE` / `GRID_EDIT_TABLE` to keep the
    // editing / not-editing split (a descendant predicate matches at the
    // child's depth; registered later, ours win there).
    const TABLE: Option<&str> = Some("DataTable");
    const GRID_TABLE: Option<&str> = Some("Grid > DataTable");
    const GRID_EDIT_TABLE: Option<&str> = Some("GridEdit > DataTable");
    const GRID: Option<&str> = Some("Grid");
    const GRID_EDIT: Option<&str> = Some("GridEdit");
    const GRID_VIM: Option<&str> = Some("Grid && vim");
    const TREE: Option<&str> = Some("SchemaTree");
    const TREE_VIM: Option<&str> = Some("SchemaTree && vim");
    // The Files view's tree: the same keys (their handlers act on the tree
    // that shows), minus the filter box it doesn't have.
    const FILES: Option<&str> = Some("FileTree");
    const FILES_VIM: Option<&str> = Some("FileTree && vim");
    // Undo / redo of the active tab's staged changes: anywhere but a text
    // field, which undoes its own typing, and the terminal (Ctrl+Z suspends,
    // Ctrl+Y yanks there). On the root, not context-less: that would outrank
    // the inputs' own bindings.
    const EDITS: Option<&str> = Some("skimrow && !Input && !Terminal");

    let mut keys = vec![
        // Panes, tabs, apply. Handled on the workspace root, which hands them
        // back to the terminal when that has focus (they are shell keys there).
        KeyBinding::new("f1", ToggleShortcuts, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevTab, None),
        // Field to field (see the module docs).
        KeyBinding::new("tab", FocusNextField, Some("skimrow")),
        // Tab takes the highlighted completion, as in Zed. Same context as the
        // input's own `tab` (indent), so registering later puts it first.
        KeyBinding::new("tab", AcceptCompletion, Some("Input")),
        KeyBinding::new("shift-tab", FocusPrevField, Some("skimrow")),
        // The terminal's own keys: mask every outer binding so they reach the
        // shell (completion, vi's Esc) instead of moving focus / closing things.
        KeyBinding::new("tab", NoAction, Some("Terminal")),
        KeyBinding::new("shift-tab", NoAction, Some("Terminal")),
        KeyBinding::new("escape", NoAction, Some("Terminal")),
        // Grid: the keys the Table widget binds itself. Its `escape` would
        // clear the row highlight out from under the cursor.
        KeyBinding::new("up", GridUp, TABLE),
        KeyBinding::new("down", GridDown, TABLE),
        KeyBinding::new("left", GridLeft, TABLE),
        KeyBinding::new("right", GridRight, TABLE),
        KeyBinding::new("escape", ClosePalette, TABLE),
        // Shift selects rows: from where it started to the cursor's row.
        KeyBinding::new("shift-up", GridSelectUp, TABLE),
        KeyBinding::new("shift-down", GridSelectDown, TABLE),
        // Grid: everything else, only while no cell is being edited.
        KeyBinding::new("home", GridRowStart, GRID_TABLE),
        KeyBinding::new("end", GridRowEnd, GRID_TABLE),
        KeyBinding::new("ctrl-home", GridFirst, GRID),
        KeyBinding::new("cmd-home", GridFirst, GRID),
        KeyBinding::new("ctrl-end", GridLast, GRID),
        KeyBinding::new("cmd-end", GridLast, GRID),
        KeyBinding::new("pageup", GridPageUp, TABLE),
        KeyBinding::new("pagedown", GridPageDown, TABLE),
        KeyBinding::new("shift-pageup", GridSelectPageUp, GRID),
        KeyBinding::new("shift-pagedown", GridSelectPageDown, GRID),
        KeyBinding::new("ctrl-shift-home", GridSelectTop, GRID),
        KeyBinding::new("cmd-shift-home", GridSelectTop, GRID),
        KeyBinding::new("ctrl-shift-end", GridSelectBottom, GRID),
        KeyBinding::new("cmd-shift-end", GridSelectBottom, GRID),
        KeyBinding::new("shift-j", GridSelectDown, GRID_VIM),
        KeyBinding::new("shift-k", GridSelectUp, GRID_VIM),
        // Tab moves between fields (filter → … → grid → next), it doesn't walk
        // the cells (the widget's own `tab` would); the arrows do that.
        KeyBinding::new("tab", FocusNextField, GRID_TABLE),
        KeyBinding::new("shift-tab", FocusPrevField, GRID_TABLE),
        KeyBinding::new("enter", GridEdit, GRID),
        KeyBinding::new("f2", GridEdit, GRID),
        KeyBinding::new("shift-enter", GridEditPane, GRID),
        KeyBinding::new("space", GridToggleBool, GRID),
        KeyBinding::new("backspace", GridSetNull, GRID),
        KeyBinding::new("shift-enter", GridEditPane, GRID_EDIT),
        // While the inline input is open: it declines `tab` (single-line), so
        // the key lands here and stages the edit before moving on.
        KeyBinding::new("tab", GridNextCell, GRID_EDIT_TABLE),
        KeyBinding::new("shift-tab", GridPrevCell, GRID_EDIT_TABLE),
        // Grid, vim navigation (settings toggle).
        KeyBinding::new("u", UndoEdit, GRID_VIM),
        KeyBinding::new("h", GridLeft, GRID_VIM),
        KeyBinding::new("j", GridDown, GRID_VIM),
        KeyBinding::new("k", GridUp, GRID_VIM),
        KeyBinding::new("l", GridRight, GRID_VIM),
        KeyBinding::new("g g", GridTop, GRID_VIM),
        KeyBinding::new("shift-g", GridBottom, GRID_VIM),
        KeyBinding::new("0", GridRowStart, GRID_VIM),
        KeyBinding::new("$", GridRowEnd, GRID_VIM),
        KeyBinding::new("shift-4", GridRowEnd, GRID_VIM),
        KeyBinding::new("ctrl-d", GridHalfPageDown, GRID_VIM),
        KeyBinding::new("ctrl-u", GridHalfPageUp, GRID_VIM),
        KeyBinding::new("i", GridEdit, GRID_VIM),
        KeyBinding::new("y", GridCopyCell, GRID_VIM),
        KeyBinding::new("p", GridPasteCell, GRID_VIM),
        // Schema tree, extras that only our wrapper knows.
        KeyBinding::new("home", TreeFirst, TREE),
        KeyBinding::new("end", TreeLast, TREE),
        KeyBinding::new("pageup", TreePageUp, TREE),
        KeyBinding::new("pagedown", TreePageDown, TREE),
        KeyBinding::new("escape", TreeEscape, TREE),
        KeyBinding::new("shift-f10", TreeMenu, TREE),
        KeyBinding::new("menu", TreeMenu, TREE),
        KeyBinding::new("h", TreeLeft, TREE_VIM),
        KeyBinding::new("j", TreeDown, TREE_VIM),
        KeyBinding::new("k", TreeUp, TREE_VIM),
        KeyBinding::new("l", TreeRight, TREE_VIM),
        KeyBinding::new("g g", TreeFirst, TREE_VIM),
        KeyBinding::new("shift-g", TreeLast, TREE_VIM),
        KeyBinding::new("/", TreeFocusFilter, TREE_VIM),
        KeyBinding::new("home", TreeFirst, FILES),
        KeyBinding::new("end", TreeLast, FILES),
        KeyBinding::new("pageup", TreePageUp, FILES),
        KeyBinding::new("pagedown", TreePageDown, FILES),
        KeyBinding::new("shift-f10", TreeMenu, FILES),
        KeyBinding::new("menu", TreeMenu, FILES),
        KeyBinding::new("h", TreeLeft, FILES_VIM),
        KeyBinding::new("j", TreeDown, FILES_VIM),
        KeyBinding::new("k", TreeUp, FILES_VIM),
        KeyBinding::new("l", TreeRight, FILES_VIM),
        KeyBinding::new("g g", TreeFirst, FILES_VIM),
        KeyBinding::new("shift-g", TreeLast, FILES_VIM),
        KeyBinding::new("down", FilterToTree, Some("TreeFilter")),
        // The command palette's list, from its input.
        KeyBinding::new("up", PalettePrev, Some("Palette")),
        KeyBinding::new("down", PaletteNext, Some("Palette")),
        // Grid rows: Delete stages the selected rows' removal (the − button).
        KeyBinding::new("delete", GridRemoveRows, GRID),
        // The toolbar's buttons (their tooltips show these). No context:
        // handled on the workspace root, handed back inside the terminal.
        KeyBinding::new("f5", RefreshData, None),
        KeyBinding::new("f7", ExplainQuery, None),
        KeyBinding::new("shift-f7", ExplainAnalyze, None),
        KeyBinding::new("alt-home", PageFirst, None),
        KeyBinding::new("alt-pageup", PagePrev, None),
        KeyBinding::new("alt-pagedown", PageNext, None),
        KeyBinding::new("alt-end", PageLast, None),
    ];
    keys.extend(ctrl_and_cmd!("1", FocusTree, None));
    keys.extend(ctrl_and_cmd!("2", FocusEditor, None));
    keys.extend(ctrl_and_cmd!("3", FocusGrid, None));
    keys.extend(ctrl_and_cmd!("w", CloseTab, None));
    keys.extend(ctrl_and_cmd!("s", ApplyEdits, None));
    keys.extend([
        // After F5, so tooltips show this one.
        KeyBinding::new(primary!("r"), RefreshData, None),
        KeyBinding::new(primary!("n"), NewQueryTab, None),
        KeyBinding::new(primary!("shift-s"), ExportResult, None),
        KeyBinding::new(primary!("alt-c"), CopyResult, None),
        // Zed's Format chord (it takes over gpui-component's debug-build
        // inspector toggle).
        KeyBinding::new(primary!("shift-i"), FormatSql, None),
        KeyBinding::new(primary!("shift-l"), ToggleQueryLog, None),
        KeyBinding::new(primary!("shift-m"), ToggleMessages, None),
        KeyBinding::new(primary!("shift-r"), RefreshSchemas, None),
        KeyBinding::new(primary!("shift-b"), FocusFiles, None),
    ]);
    // Undo / redo, per OS (the platform's own redo last: the one a menu or
    // tooltip would show).
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("cmd-z", UndoEdit, EDITS),
            KeyBinding::new("cmd-shift-z", RedoEdit, EDITS),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-z", UndoEdit, EDITS),
            KeyBinding::new("ctrl-shift-z", RedoEdit, EDITS),
            KeyBinding::new("ctrl-y", RedoEdit, EDITS),
        ]);
    }
    // vim's redo. Ctrl+R off macOS is also Refresh, bound with no context,
    // which ranks as deep as the focused element: so this is bound AT the
    // grid's focused element (the widget's `DataTable`) and after it — a tie,
    // the later binding wins. Refresh keeps F5 there.
    keys.push(KeyBinding::new(
        "ctrl-r",
        RedoEdit,
        Some("Grid && vim > DataTable"),
    ));
    // Grid cell clipboard + duplicate row (DataGrip's clone-row chord), per OS:
    // the row menu shows each action's LAST-bound keys, and `cmd` off macOS is
    // the Windows / Super key. Off macOS Ctrl+D stays vim's half page down.
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("cmd-c", GridCopyCell, GRID),
            KeyBinding::new("cmd-v", GridPasteCell, GRID),
            KeyBinding::new("cmd-d", GridDuplicateRow, GRID),
            KeyBinding::new("cmd-a", GridSelectAll, GRID),
            // A Mac keyboard has no Insert, and its Delete is Backspace.
            KeyBinding::new("insert", GridAddRow, GRID),
            KeyBinding::new("cmd-i", GridAddRow, GRID),
            KeyBinding::new("cmd-backspace", GridRemoveRows, GRID),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-c", GridCopyCell, GRID),
            KeyBinding::new("ctrl-v", GridPasteCell, GRID),
            KeyBinding::new("ctrl-d", GridDuplicateRow, Some("Grid && !vim")),
            KeyBinding::new("ctrl-a", GridSelectAll, GRID),
            KeyBinding::new("insert", GridAddRow, GRID),
        ]);
    }
    // Clipboard keys in the terminal, per OS because a menu shows an action's
    // last-bound keys. Off macOS Ctrl+C copies when there's a selection and is
    // the shell's interrupt otherwise (Windows Terminal's rule), Ctrl+V pastes;
    // Zed's Ctrl+Shift / Insert chords work too. Settings can hand Ctrl+C /
    // Ctrl+V back to the shell: the view drops `ctrl_clipboard` from its context.
    const TERMINAL: Option<&str> = Some("Terminal");
    const CTRL_CLIPBOARD: Option<&str> = Some("Terminal && ctrl_clipboard");
    if cfg!(target_os = "macos") {
        keys.extend([
            KeyBinding::new("cmd-c", TerminalCopy, TERMINAL),
            KeyBinding::new("cmd-shift-v", TerminalPaste, TERMINAL),
            KeyBinding::new("cmd-v", TerminalPaste, TERMINAL),
            KeyBinding::new("cmd-a", TerminalSelectAll, TERMINAL),
        ]);
    } else {
        keys.extend([
            KeyBinding::new("ctrl-insert", TerminalCopy, TERMINAL),
            KeyBinding::new("ctrl-shift-c", TerminalCopy, TERMINAL),
            KeyBinding::new("ctrl-c", TerminalCopyOrInterrupt, CTRL_CLIPBOARD),
            KeyBinding::new("shift-insert", TerminalPaste, TERMINAL),
            KeyBinding::new("ctrl-shift-v", TerminalPaste, TERMINAL),
            KeyBinding::new("ctrl-v", TerminalPaste, CTRL_CLIPBOARD),
            KeyBinding::new("ctrl-shift-a", TerminalSelectAll, TERMINAL),
        ]);
    }
    // Arrows + Enter in the tree, twice: `"SchemaTree"` is our wrapper (focused
    // from the keyboard), `"Tree"` the widget inside it (focused by a click),
    // whose own arrow bindings would otherwise win there.
    for ctx in [TREE, FILES, Some("Tree")] {
        keys.extend([
            KeyBinding::new("up", TreeUp, ctx),
            KeyBinding::new("down", TreeDown, ctx),
            KeyBinding::new("left", TreeLeft, ctx),
            KeyBinding::new("right", TreeRight, ctx),
            KeyBinding::new("enter", TreeOpenSelected, ctx),
        ]);
    }
    cx.bind_keys(keys);
}

/// What a row of the shortcut reference shows as its keys.
#[derive(Clone, Copy)]
pub(super) enum Keys {
    /// The keys bound to these actions, " / " between them, looked up in the
    /// key context given (`None`: among the bindings without one) — so the
    /// sheet says what the bindings are, the way this platform spells them.
    Bound(&'static [&'static dyn gpui::Action], Option<&'static str>),
    /// What no one binding says: arrows, mouse gestures, a widget's own keys,
    /// a key with two meanings. `Ctrl` here is `Cmd` on macOS.
    Text(&'static str),
}

/// A titled group of `(what it does, keys)` rows in the shortcut reference.
pub(super) type ShortcutSection = (&'static str, &'static [(&'static str, Keys)]);

/// The keyboard-shortcut reference (F1), by section. A new binding gets a
/// row here: `Keys::Bound` where the keys are one action's.
pub(super) const SHORTCUTS: &[ShortcutSection] = &[
    (
        "GENERAL",
        &[
            ("Keyboard shortcuts", Keys::Bound(&[&ToggleShortcuts], None)),
            ("Command palette", Keys::Bound(&[&TogglePalette], None)),
            (
                "Command palette: previous / next command",
                Keys::Bound(&[&PalettePrev, &PaletteNext], Some("Palette")),
            ),
            (
                "Command palette: run the highlighted one",
                Keys::Text("Enter"),
            ),
            ("Settings", Keys::Bound(&[&ToggleSettings], None)),
            ("Connections", Keys::Bound(&[&ToggleConnections], None)),
            ("Terminal", Keys::Bound(&[&ToggleTerminal], None)),
            (
                "Query log / messages panel",
                Keys::Bound(&[&ToggleQueryLog, &ToggleMessages], None),
            ),
            ("Refresh schemas", Keys::Bound(&[&RefreshSchemas], None)),
            (
                "Copy in the terminal",
                Keys::Text("Ctrl+C with a selection / Ctrl+Shift+C"),
            ),
            ("Paste in the terminal", Keys::Text("Ctrl+V / Ctrl+Shift+V")),
            (
                "Select all in the terminal",
                Keys::Bound(&[&TerminalSelectAll], Some("Terminal")),
            ),
            ("Close dialog / cancel", Keys::Bound(&[&ClosePalette], None)),
            (
                "Quit (not in the terminal)",
                Keys::Bound(&[&menu::Quit], Some("skimrow")),
            ),
        ],
    ),
    (
        "PANES AND TABS",
        &[
            ("Focus schema tree", Keys::Bound(&[&FocusTree], None)),
            (
                "Focus file tree (the connection's folder)",
                Keys::Bound(&[&FocusFiles], None),
            ),
            ("Focus editor / filter", Keys::Bound(&[&FocusEditor], None)),
            ("Focus result grid", Keys::Bound(&[&FocusGrid], None)),
            (
                "Next / previous field",
                Keys::Bound(&[&FocusNextField, &FocusPrevField], Some("skimrow")),
            ),
            (
                "Next / previous tab",
                Keys::Bound(&[&NextTab, &PrevTab], None),
            ),
            ("New query tab", Keys::Bound(&[&NewQueryTab], None)),
            ("Close tab", Keys::Bound(&[&CloseTab], None)),
            ("Scratch editor", Keys::Bound(&[&ToggleScratch], None)),
        ],
    ),
    (
        "QUERY",
        &[
            (
                "Run selection, or statement under cursor",
                Keys::Bound(&[&RunQuery], None),
            ),
            ("Stop the running query", Keys::Bound(&[&CancelQuery], None)),
            ("Accept completion", Keys::Text("Enter / Tab")),
            ("Format SQL", Keys::Bound(&[&FormatSql], None)),
            (
                "Explain / Explain Analyze",
                Keys::Bound(&[&ExplainQuery, &ExplainAnalyze], None),
            ),
            (
                "Apply staged changes / save the file",
                Keys::Bound(&[&ApplyEdits], None),
            ),
            (
                "Refresh data (drops staged changes)",
                Keys::Text("Ctrl+R / F5"),
            ),
            (
                "First / previous / next / last page",
                Keys::Bound(&[&PageFirst, &PagePrev, &PageNext, &PageLast], None),
            ),
            (
                "Export result (format: Settings)",
                Keys::Bound(&[&ExportResult], None),
            ),
            ("Copy result as TSV", Keys::Bound(&[&CopyResult], None)),
        ],
    ),
    (
        "RESULT GRID",
        &[
            ("Move cell", Keys::Text("Arrows")),
            ("Row start / end", Keys::Text("Home / End")),
            ("First / last cell", Keys::Text("Ctrl+Home / Ctrl+End")),
            ("Page up / down", Keys::Text("PgUp / PgDn")),
            (
                "Select rows",
                Keys::Text("Shift+click / Shift+Up / Shift+Down"),
            ),
            ("Select rows with the mouse", Keys::Text("Drag over them")),
            ("Add / take out one row", Keys::Text("Ctrl+click")),
            (
                "Add a range to the selection",
                Keys::Text("Ctrl+Shift+click"),
            ),
            (
                "Select rows by page / to first / to last",
                Keys::Text("Shift+PgUp / PgDn / Ctrl+Shift+Home / End"),
            ),
            (
                "Select all rows",
                Keys::Bound(&[&GridSelectAll], Some("Grid")),
            ),
            ("Copy cell", Keys::Bound(&[&GridCopyCell], Some("Grid"))),
            (
                "Paste into cell (staged)",
                Keys::Bound(&[&GridPasteCell], Some("Grid")),
            ),
            (
                "Set cell to NULL (staged)",
                Keys::Bound(&[&GridSetNull], Some("Grid")),
            ),
            ("Add row", Keys::Bound(&[&GridAddRow], Some("Grid"))),
            (
                "Duplicate selected rows (staged)",
                Keys::Bound(&[&GridDuplicateRow], Some("Grid")),
            ),
            (
                "Remove selected rows (staged)",
                Keys::Bound(&[&GridRemoveRows], Some("Grid")),
            ),
            (
                "Row menu: remove, duplicate, copy, paste, NULL",
                Keys::Text("Right click"),
            ),
            (
                "Undo / redo staged change",
                Keys::Bound(&[&UndoEdit, &RedoEdit], Some("skimrow")),
            ),
        ],
    ),
    (
        "CELL EDITING",
        &[
            ("Edit cell", Keys::Text("Enter / F2 / type")),
            ("Tick / untick a boolean", Keys::Text("Space / Enter")),
            ("Save and move down", Keys::Text("Enter")),
            ("Save and move sideways", Keys::Text("Tab / Shift+Tab")),
            ("Discard edit", Keys::Text("Esc")),
            ("Edit in the value pane", Keys::Text("Shift+Enter")),
            ("Save in the value pane", Keys::Text("Ctrl+Enter")),
        ],
    ),
    (
        "SCHEMA TREE",
        &[
            ("Move", Keys::Text("Up / Down")),
            ("Collapse / expand", Keys::Text("Left / Right")),
            ("Top / bottom", Keys::Text("Home / End")),
            ("Page up / down", Keys::Text("PgUp / PgDn")),
            ("Open table", Keys::Text("Enter")),
            ("Context menu", Keys::Text("Shift+F10")),
            ("Filter box to tree", Keys::Text("Down")),
            ("Clear filter / to filter box", Keys::Text("Esc")),
        ],
    ),
    (
        "FILE TREE",
        &[
            ("Move / collapse / expand", Keys::Text("Arrows")),
            (
                "Open file (into its editor) / open folder",
                Keys::Text("Enter"),
            ),
            (
                "Context menu: open, run, copy path",
                Keys::Text("Shift+F10"),
            ),
        ],
    ),
    (
        "VIM NAVIGATION (IF ENABLED)",
        &[
            ("Move", Keys::Text("h j k l")),
            ("Select rows (grid)", Keys::Text("J / K")),
            ("Top / bottom", Keys::Text("g g / G")),
            ("Row start / end (grid)", Keys::Text("0 / $")),
            ("Half page down / up (grid)", Keys::Text("Ctrl+D / Ctrl+U")),
            ("Edit cell", Keys::Text("i")),
            ("Copy cell", Keys::Text("y")),
            ("Paste into cell", Keys::Text("p")),
            ("Undo / redo staged change", Keys::Text("u / Ctrl+R")),
            ("Tree filter", Keys::Text("/")),
        ],
    ),
];

/// The keys a row of the reference shows.
pub(super) fn shown_keys(keys: Keys, window: &Window) -> String {
    let (actions, context) = match keys {
        Keys::Text(text) => return text.to_string(),
        Keys::Bound(actions, context) => (actions, context),
    };
    let context = context
        .and_then(|c| gpui::KeyContext::parse(c).ok())
        .unwrap_or_default();
    actions
        .iter()
        .filter_map(|&action| {
            window.highest_precedence_binding_for_action_in_context(action, context.clone())
        })
        .map(|binding| {
            use gpui::AsKeystroke as _;
            binding
                .keystrokes()
                .iter()
                .map(|k| gpui_component::kbd::Kbd::format(k.as_keystroke()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

// ---- cell-cursor math -----------------------------------------------------

/// One cursor movement in the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Motion {
    Up,
    Down,
    Left,
    Right,
    /// First / last column of the current row.
    RowStart,
    RowEnd,
    /// The grid's first / last cell.
    First,
    Last,
    /// First / last row, same column.
    Top,
    Bottom,
    PageUp(usize),
    PageDown(usize),
    /// Tab order: sideways, wrapping onto the next / previous row.
    Next,
    Prev,
}

/// Where `m` takes the cursor in a `rows` × `cols` grid. Everything stops at the
/// edges; only the Tab order wraps (and it too stops at the grid's corners).
pub(super) fn step((r, c): (usize, usize), rows: usize, cols: usize, m: Motion) -> (usize, usize) {
    let (last_r, last_c) = (rows.saturating_sub(1), cols.saturating_sub(1));
    let (r, c) = (r.min(last_r), c.min(last_c));
    match m {
        Motion::Up => (r.saturating_sub(1), c),
        Motion::Down => ((r + 1).min(last_r), c),
        Motion::Left => (r, c.saturating_sub(1)),
        Motion::Right => (r, (c + 1).min(last_c)),
        Motion::RowStart => (r, 0),
        Motion::RowEnd => (r, last_c),
        Motion::First => (0, 0),
        Motion::Last => (last_r, last_c),
        Motion::Top => (0, c),
        Motion::Bottom => (last_r, c),
        Motion::PageUp(n) => (r.saturating_sub(n), c),
        Motion::PageDown(n) => ((r + n).min(last_r), c),
        Motion::Next if c < last_c => (r, c + 1),
        Motion::Next if r < last_r => (r + 1, 0),
        Motion::Prev if c > 0 => (r, c - 1),
        Motion::Prev if r > 0 => (r - 1, last_c),
        Motion::Next | Motion::Prev => (r, c),
    }
}

/// Pull a cursor back inside a `rows` × `cols` result; an empty result has
/// nowhere to stand.
pub(super) fn clamp_cursor(
    cursor: Option<(usize, usize)>,
    rows: usize,
    cols: usize,
) -> Option<(usize, usize)> {
    let (r, c) = cursor?;
    (rows > 0 && cols > 0).then(|| (r.min(rows - 1), c.min(cols - 1)))
}

/// The horizontal scroll offset (0 = start, negative = scrolled right) that
/// brings the span `left..left + width` into a `viewport`-wide view, moving no
/// further than it has to. A span wider than the view shows its left edge.
pub(super) fn reveal_offset(
    offset: Pixels,
    left: Pixels,
    width: Pixels,
    viewport: Pixels,
) -> Pixels {
    if viewport <= px(0.) {
        // Not laid out yet; nothing to measure against.
        return offset;
    }
    if left + offset < px(0.) || width >= viewport {
        -left
    } else if left + width + offset > viewport {
        viewport - (left + width)
    } else {
        offset
    }
}

// ---- tree flattening ------------------------------------------------------

/// A visible tree row, in the widget's own order (see `flat_index_of`).
pub(super) struct FlatNode {
    pub(super) id: SharedString,
    pub(super) depth: usize,
    pub(super) folder: bool,
    pub(super) expanded: bool,
}

pub(super) fn flatten(items: &[TreeItem]) -> Vec<FlatNode> {
    fn walk(item: &TreeItem, depth: usize, out: &mut Vec<FlatNode>) {
        out.push(FlatNode {
            id: item.id.clone(),
            depth,
            folder: item.is_folder(),
            expanded: item.is_expanded(),
        });
        if item.is_expanded() {
            for child in &item.children {
                walk(child, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    for item in items {
        walk(item, 0, &mut out);
    }
    out
}

/// A selection movement in the tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TreeMove {
    Up,
    Down,
    First,
    Last,
    PageUp,
    PageDown,
}

/// The row `m` selects in a tree of `len` visible rows. Up/Down wrap around
/// (as the widget's own arrows do); the page keys stop at the ends.
pub(super) fn tree_step(cur: Option<usize>, len: usize, m: TreeMove) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let Some(cur) = cur.map(|c| c.min(last)) else {
        return Some(if matches!(m, TreeMove::Up | TreeMove::Last) {
            last
        } else {
            0
        });
    };
    Some(match m {
        TreeMove::Up if cur == 0 => last,
        TreeMove::Up => cur - 1,
        TreeMove::Down if cur == last => 0,
        TreeMove::Down => cur + 1,
        TreeMove::First => 0,
        TreeMove::Last => last,
        TreeMove::PageUp => cur.saturating_sub(TREE_PAGE),
        TreeMove::PageDown => (cur + TREE_PAGE).min(last),
    })
}

/// Nearest row above `ix` that is one level shallower.
pub(super) fn parent_index(nodes: &[FlatNode], ix: usize) -> Option<usize> {
    let depth = nodes.get(ix)?.depth;
    (0..ix).rev().find(|&i| nodes[i].depth < depth)
}

impl Workspace {
    // ---- panes / tabs ------------------------------------------------------

    pub(super) fn toggle_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.toggle_modal(Modal::Shortcuts, cx);
    }

    /// `ctrl-1`: the schema tree (switching the sidebar back to it), with the
    /// keyboard in it.
    pub(super) fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_sidebar(SidebarView::Schema, cx);
        if self.conn(cx).is_none() {
            return;
        }
        let (focus, state) = {
            let tree = self.tree.read(cx);
            (tree.focus.clone(), tree.state.clone())
        };
        focus.focus(window, cx);
        if state.read(cx).selected_index().is_none() {
            self.tree_move(TreeMove::First, cx);
        }
        cx.notify();
    }

    /// `ctrl-3`: focus the active tab's grid (nothing to stand on without rows).
    pub(super) fn focus_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        if tab.edits.rows.is_empty() || tab.headers.is_empty() || tab.plan.is_some() {
            return;
        }
        let (id, cursor, handle) = (tab.id, tab.cursor, tab.grid_focus.clone());
        if cursor.is_none() {
            self.set_cursor(id, 0, 0, cx);
        }
        handle.focus(window, cx);
        cx.notify();
    }

    /// Put the keyboard on the active tab's grid right after this update —
    /// for the paths that end a cell edit without a `&mut Window` at hand
    /// (the input's own events): the input unmounts with the edit, and focus
    /// would otherwise fall off the grid.
    pub(super) fn focus_grid_soon(&self, cx: &mut Context<Self>) {
        self.with_window(cx, |this, window, cx| {
            let Some(tab) = this.active_tab(cx) else {
                return;
            };
            if tab.plan.is_none() && tab.shows_grid() {
                tab.grid_focus.clone().focus(window, cx);
            }
        });
    }

    /// The focused element dropped out of the drawn frame (gpui's focus-lost
    /// event): its pane closed or was replaced, or a dialog handed focus back
    /// to something that's gone (a disconnect took the tree's filter box).
    /// With focus on nothing drawn, keys would reach no handler at all. A
    /// grid that gave way to messages or EXPLAIN's plan hands the keyboard to
    /// its tab's editor (a Table tab's WHERE box); anything else, to the
    /// workspace.
    pub(super) fn focus_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self
            .active_tab(cx)
            .filter(|t| t.grid_focus.is_focused(window))
            .map(|t| t.main_input().read(cx).focus_handle(cx))
            // Focusing an input needs the window's `Root` (absent in headless
            // tests).
            .filter(|_| window.root::<gpui_component::Root>().flatten().is_some());
        match input {
            Some(input) => input.focus(window, cx),
            None => self.root_focus.focus(window, cx),
        }
    }

    // ---- grid --------------------------------------------------------------

    /// Rows a page key moves: what the grid currently shows, less one for context.
    fn grid_page(&self, cx: &App) -> usize {
        self.active_tab(cx)
            .map(|t| t.table.read(cx).visible_range().rows().len())
            .unwrap_or(0)
            .saturating_sub(1)
            .max(1)
    }

    /// Move the active tab's cell cursor. A no-op mid-edit: the single-line cell
    /// input doesn't handle up/down, so those keys fall through to here and must
    /// not walk off the cell being edited.
    pub(super) fn grid_motion(&mut self, m: Motion, cx: &mut Context<Self>) {
        self.grid_move(m, false, cx);
    }

    /// Shift + a motion: move the cursor and select every row from where the
    /// selection started to its new row.
    pub(super) fn grid_select(&mut self, m: Motion, cx: &mut Context<Self>) {
        self.grid_move(m, true, cx);
    }

    fn grid_move(&mut self, m: Motion, extend: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        // Mid-edit the arrows belong to the input; mid-run the grid is inert
        // (its rows are about to be replaced).
        if tab.editing.is_some() || tab.running {
            return;
        }
        self.step_cursor(m, extend, cx);
    }

    /// Ctrl+A in the grid: select every row. The selection runs from the
    /// anchor to the cursor, so the cursor goes to the nearer end (keeping its
    /// column) and the anchor to the other one.
    pub(super) fn grid_select_all(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        if tab.editing.is_some() || tab.running || tab.edits.rows.is_empty() {
            return;
        }
        let (id, last) = (tab.id, tab.edits.rows.len() - 1);
        let (row, col) = tab.cursor.unwrap_or((0, 0));
        let (anchor, to) = if row <= last / 2 {
            (last, 0)
        } else {
            (0, last)
        };
        self.set_cursor(id, anchor, col, cx);
        self.extend_cursor(id, to, col, cx);
    }

    fn move_cursor(&mut self, m: Motion, cx: &mut Context<Self>) {
        self.step_cursor(m, false, cx);
    }

    fn step_cursor(&mut self, m: Motion, extend: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        let (id, rows, cols) = (tab.id, tab.edits.rows.len(), tab.headers.len());
        if rows == 0 || cols == 0 {
            return;
        }
        let (r, c) = tab.cursor.map_or((0, 0), |cur| step(cur, rows, cols, m));
        if extend {
            self.extend_cursor(id, r, c, cx);
        } else {
            self.set_cursor(id, r, c, cx);
        }
    }

    pub(super) fn grid_page_motion(&mut self, down: bool, half: bool, cx: &mut Context<Self>) {
        let m = self.page_motion(down, half, cx);
        self.grid_motion(m, cx);
    }

    /// Shift+PgUp / PgDn: select a page of rows up / down.
    pub(super) fn grid_page_select(&mut self, down: bool, cx: &mut Context<Self>) {
        let m = self.page_motion(down, false, cx);
        self.grid_select(m, cx);
    }

    fn page_motion(&self, down: bool, half: bool, cx: &App) -> Motion {
        let page = self.grid_page(cx);
        let n = if half { (page / 2).max(1) } else { page };
        if down {
            Motion::PageDown(n)
        } else {
            Motion::PageUp(n)
        }
    }

    /// Tab / Shift+Tab: step sideways. Unlike the arrows this also works from
    /// inside the inline editor, where it stages the edit first.
    pub(super) fn grid_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let was_editing = self.active_tab(cx).is_some_and(|t| t.editing.is_some());
        // `set_cursor` stages the edit in progress.
        self.move_cursor(if forward { Motion::Next } else { Motion::Prev }, cx);
        if was_editing {
            self.focus_grid_soon(cx);
        }
    }

    /// Tab with a completion menu open (SQL editor, WHERE, ORDER BY) takes the
    /// highlighted item, as Enter does; otherwise the key goes on to indent or
    /// to the next field.
    pub(super) fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enter = gpui_component::input::Enter {
            secondary: false,
            shift: false,
        };
        if !self.completion_menu_action(Box::new(enter), window, cx) {
            cx.propagate();
        }
    }

    /// Offer `action` (Enter / Escape) to the completion menu of the focused
    /// SQL input, if one is open; true when the menu took it. Needed for Esc
    /// because a binding with NO context matches at the deepest level in gpui,
    /// so the global `escape` → `ClosePalette` outranks the input's own escape
    /// and the menu would never see it (it could not be closed at all).
    pub(super) fn completion_menu_action(
        &mut self,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focused = self.active_tab(cx).and_then(|t| {
            t.inputs()
                .into_iter()
                .find(|i| i.read(cx).focus_handle(cx).is_focused(window))
                .cloned()
        });
        let handled = focused.is_some_and(|input| {
            input.update(cx, |state, cx| {
                state.route_overlay_action(action, window, cx)
            })
        });
        // The menu marks the event to propagate even when it handles it; the
        // key must not go on to indent / change field / close something too.
        if handled {
            cx.stop_propagation();
        }
        handled
    }

    /// Enter / F2 / `i`: edit the cell under the cursor (a checkbox: toggle it).
    pub(super) fn grid_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, (row, col))) = self.active_tab(cx).and_then(|t| Some((t.id, t.cursor?)))
        else {
            return;
        };
        if self.grid_on_checkbox(cx) {
            return self.toggle_bool(id, row, col, cx);
        }
        self.begin_edit(id, row, col, window, cx);
    }

    /// Whether the cursor is on a checkbox (a boolean cell edits may write).
    fn grid_on_checkbox(&self, cx: &App) -> bool {
        self.active_tab(cx)
            .is_some_and(|t| t.cursor.is_some_and(|(_, col)| edit::is_checkbox(t, col)))
    }

    /// Space on the grid: toggle a checkbox. On any other cell it's a
    /// character like the rest: the key goes on to `grid_key_down`.
    pub(super) fn grid_toggle_bool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.grid_on_checkbox(cx) {
            self.grid_edit(window, cx);
        } else {
            cx.propagate();
        }
    }

    /// Backspace on the grid: the cursor's cell to NULL.
    pub(super) fn grid_set_null(&mut self, cx: &mut Context<Self>) {
        if let Some((id, (row, col))) = self.active_tab(cx).and_then(|t| Some((t.id, t.cursor?))) {
            self.set_cell_null(id, row, col, cx);
        }
    }

    /// Shift+Enter: edit the cell in the value pane — the cursor's cell, or the
    /// one being edited inline, which moves there with what's typed so far.
    /// Nothing on a checkbox.
    pub(super) fn grid_edit_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closed = self.active_tab(cx).is_some_and(|t| t.editing.is_none());
        if closed && !self.grid_on_checkbox(cx) {
            self.grid_edit(window, cx);
        }
        if let Some(id) = self.active_id(cx) {
            self.expand_cell_edit(id, window, cx);
        }
    }

    /// Copy the cursor cell's raw value (never the truncated display text).
    pub(super) fn grid_copy_cell(&mut self, cx: &mut Context<Self>) {
        if let Some((id, (row, col))) = self.active_tab(cx).and_then(|t| Some((t.id, t.cursor?))) {
            self.copy_cell(id, row, col, cx);
        }
    }

    /// Ctrl+V on the grid: the clipboard's text into the cursor's cell.
    pub(super) fn grid_paste_cell(&mut self, cx: &mut Context<Self>) {
        if let Some((id, (row, col))) = self.active_tab(cx).and_then(|t| Some((t.id, t.cursor?))) {
            self.paste_cell(id, row, col, cx);
        }
    }

    /// Insert on the grid: the + button.
    pub(super) fn grid_add_row(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active_id(cx) else { return };
        if !self.refuse_if_running(id, cx) {
            self.add_row(id, cx);
        }
    }

    /// Delete on the grid: the − button — stage the selected rows' removal
    /// (or take it back, when every one of them already is).
    pub(super) fn grid_remove_rows(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab(cx) else {
            return;
        };
        if tab.edit_target.is_none() || tab.cursor.is_none() {
            return;
        }
        let id = tab.id;
        if !self.refuse_if_running(id, cx) {
            self.delete_current_row(id, cx);
        }
    }

    /// The toolbar's Refresh from the keyboard (a tab that has run something).
    pub(super) fn refresh_active(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self
            .active_tab(cx)
            .filter(|t| t.base_sql.is_some())
            .map(|t| t.id)
        {
            self.reload_data(id, cx);
        }
    }

    /// A pager key: the button's move, when the button would be enabled.
    pub(super) fn page_key(&mut self, to: PageMove, cx: &mut Context<Self>) {
        let Some(tab) = self
            .active_tab(cx)
            .filter(|t| matches!(t.kind, TabKind::Table { .. }))
        else {
            return;
        };
        let id = tab.id;
        let (back, more) = tabs::page_moves(tab, cx);
        let on = match to {
            PageMove::First | PageMove::Prev => back,
            PageMove::Next | PageMove::Last => more,
        };
        if tab.running {
            self.refuse_if_running(id, cx);
        } else if on {
            self.go_page(id, to, cx);
        }
    }

    /// Type-to-edit: a printable key on the cursor cell opens the editor with
    /// that character replacing the value. Off under vim navigation, where bare
    /// letters are commands.
    pub(super) fn grid_key_down(
        &mut self,
        tab_id: u64,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.vim_navigation {
            return;
        }
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let Some(typed) = ev
            .keystroke
            .key_char
            .clone()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        else {
            return;
        };
        let Some((row, col)) = self.tab(tab_id, cx).and_then(|t| {
            (t.editing.is_none() && t.grid_focus.is_focused(window))
                .then_some(t.cursor)
                .flatten()
        }) else {
            return;
        };
        self.begin_edit_with(tab_id, row, col, Some(typed), window, cx);
        cx.stop_propagation();
    }

    /// Enter in the inline input: stage the edit and step down a row.
    pub(super) fn commit_and_advance(&mut self, cx: &mut Context<Self>) {
        if self.active_tab(cx).is_none_or(|t| t.editing.is_none()) {
            return;
        }
        self.commit_cell_edit(cx);
        self.move_cursor(Motion::Down, cx);
        self.focus_grid_soon(cx);
    }

    /// Esc on a cell edit: discard it — or stage it, when the user asked for
    /// that in settings. Either way the keyboard goes back to the grid.
    pub(super) fn escape_cell_edit(&mut self, cx: &mut Context<Self>) {
        if self.active_tab(cx).is_none_or(|t| t.editing.is_none()) {
            return;
        }
        if self.settings.esc_saves_edit {
            self.commit_cell_edit(cx);
        } else {
            self.cancel_cell_edit(cx);
        }
        self.focus_grid_soon(cx);
    }

    // ---- schema tree -------------------------------------------------------

    /// The tree keys act on the tree the sidebar shows (the widget's own
    /// `"Tree"` context is the same for both).
    fn files_shown(&self) -> bool {
        self.sidebar == SidebarView::Files
    }

    pub(super) fn tree_move(&mut self, m: TreeMove, cx: &mut Context<Self>) {
        if self.files_shown() {
            return self.files.update(cx, |f, cx| f.step(m, cx));
        }
        self.tree.update(cx, |t, cx| t.step(m, cx));
    }

    /// Left: collapse the selected node, or step out to its parent. Right:
    /// expand it, or step into its first child.
    pub(super) fn tree_expand(&mut self, expand: bool, cx: &mut Context<Self>) {
        if self.files_shown() {
            return self.files.update(cx, |f, cx| f.expand(expand, cx));
        }
        self.tree.update(cx, |t, cx| t.expand(expand, cx));
    }

    /// Esc in the tree: drop the filter if there is one, else step back to the
    /// filter box.
    pub(super) fn tree_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The file tree has no filter box.
        if self.files_shown() {
            return;
        }
        if !self.tree.update(cx, |t, cx| t.clear_filter(window, cx)) {
            self.focus_tree_filter(window, cx);
        }
    }

    pub(super) fn focus_tree_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_shown()
            || self.conn(cx).is_none()
            || window.root::<gpui_component::Root>().flatten().is_none()
        {
            return;
        }
        let input = self.tree.read(cx).filter_input.clone();
        input.update(cx, |i, cx| i.focus(window, cx));
    }

    /// Shift+F10 / Menu key: the selected node's context menu, anchored under
    /// its row.
    pub(super) fn open_tree_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_shown() {
            return self.open_file_menu(window, cx);
        }
        let tree = self.tree.read(cx);
        let Some(meta) = tree.selected_meta(cx).filter(sidebar_view::has_node_menu) else {
            return;
        };
        let Some(bounds) = tree.sel_bounds.get() else {
            return;
        };
        let at: Point<Pixels> = gpui::point(bounds.left() + px(24.), bounds.bottom());
        let weak = cx.weak_entity();
        let focus = tree.focus.clone();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            // Dismissing hands focus back to the tree.
            sidebar_view::node_menu(menu.action_context(focus), &meta, &weak)
        });
        cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.sidebar_menu = None;
            cx.notify();
        })
        .detach();
        menu.focus_handle(cx).focus(window, cx);
        self.sidebar_menu = Some((menu, at));
        cx.notify();
    }

    /// Shift+F10 / Menu key on the file tree: the selected row's menu.
    fn open_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.files.read(cx);
        let Some(meta) = files.selected_row(cx).filter(sidebar_view::has_file_menu) else {
            return;
        };
        let Some(bounds) = files.sel_bounds.get() else {
            return;
        };
        let at: Point<Pixels> = gpui::point(bounds.left() + px(24.), bounds.bottom());
        let weak = cx.weak_entity();
        let focus = files.focus.clone();
        let root = files.root.clone();
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            sidebar_view::file_menu(menu.action_context(focus), &meta, root.as_deref(), &weak)
        });
        cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.sidebar_menu = None;
            cx.notify();
        })
        .detach();
        menu.focus_handle(cx).focus(window, cx);
        self.sidebar_menu = Some((menu, at));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    /// What a tooltip shows for `action` — gpui-component's `Kbd` lookup: the
    /// highest-precedence binding in `context` (none = a key bound globally).
    fn shown_key(window: &Window, action: &dyn gpui::Action, context: &str) -> Option<String> {
        use gpui::AsKeystroke as _;
        let context = gpui::KeyContext::parse(context).unwrap();
        let binding = window.highest_precedence_binding_for_action_in_context(action, context)?;
        Some(gpui_component::kbd::Kbd::format(
            binding.keystrokes().first()?.as_keystroke(),
        ))
    }

    /// How `Kbd` spells `keys` on this platform.
    fn spelled(keys: &'static str) -> String {
        gpui_component::kbd::Kbd::format(&gpui::Keystroke::parse(keys).unwrap())
    }

    /// Every row of the shortcut reference that names actions finds a key for
    /// each, spelled the platform's way (no "Win+…" off macOS).
    #[gpui::test]
    fn the_reference_shows_the_bound_keys(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        cx.update(bind_keys);
        cx.run_until_parked();
        window
            .update(cx, |_, window, _| {
                for (_, rows) in SHORTCUTS {
                    for (what, keys) in rows.iter() {
                        let Keys::Bound(actions, _) = *keys else {
                            continue;
                        };
                        let shown = shown_keys(*keys, window);
                        assert_eq!(shown.split(" / ").count(), actions.len(), "{what}: {shown}");
                        assert!(!shown.contains("Win"), "{what}: {shown}");
                    }
                }
                let shown = |what: &str| {
                    SHORTCUTS
                        .iter()
                        .flat_map(|(_, rows)| rows.iter())
                        .find(|(w, _)| *w == what)
                        .map(|(_, keys)| shown_keys(*keys, window))
                };
                assert_eq!(shown("Command palette"), Some(spelled(primary!("shift-p"))));
                assert_eq!(shown("Close dialog / cancel"), Some(spelled("escape")));
                let tabs = format!("{} / {}", spelled("ctrl-tab"), spelled("ctrl-shift-tab"));
                assert_eq!(shown("Next / previous tab"), Some(tabs));
            })
            .unwrap();
    }

    /// Every toolbar button's tooltip names its key, with this platform's
    /// modifier: Cmd bound off macOS (or Ctrl bound last on it) would show as
    /// "Win+…" / "⌃…".
    #[gpui::test]
    fn toolbar_tooltips_show_the_platform_keys(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        cx.update(bind_keys);
        cx.run_until_parked();
        window
            .update(cx, |_, window, _| {
                let mac = cfg!(target_os = "macos");
                let grid: [(&dyn gpui::Action, &str); 3] = [
                    (&GridAddRow, if mac { "cmd-i" } else { "insert" }),
                    (&GridDuplicateRow, primary!("d")),
                    (
                        &GridRemoveRows,
                        if mac { "cmd-backspace" } else { "delete" },
                    ),
                ];
                for (action, keys) in grid {
                    let shown = shown_key(window, action, "Grid");
                    assert_eq!(shown, Some(spelled(keys)), "{}", action.name());
                }
                let global: [(&dyn gpui::Action, &str); 18] = [
                    (&NewQueryTab, primary!("n")),
                    (&CloseTab, primary!("w")),
                    (&ApplyEdits, primary!("s")),
                    (&RefreshData, primary!("r")),
                    (&ExplainQuery, "f7"),
                    (&ExplainAnalyze, "shift-f7"),
                    (&ExportResult, primary!("shift-s")),
                    (&CopyResult, primary!("alt-c")),
                    (&FormatSql, primary!("shift-i")),
                    (&PageFirst, "alt-home"),
                    (&PagePrev, "alt-pageup"),
                    (&PageNext, "alt-pagedown"),
                    (&PageLast, "alt-end"),
                    (&ToggleQueryLog, primary!("shift-l")),
                    (&ToggleMessages, primary!("shift-m")),
                    (&RefreshSchemas, primary!("shift-r")),
                    (&FocusTree, primary!("1")),
                    (&FocusFiles, primary!("shift-b")),
                ];
                for (action, keys) in global {
                    let shown = shown_key(window, action, "skimrow");
                    assert_eq!(shown, Some(spelled(keys)), "{}", action.name());
                }
                // Under vim Ctrl+D pages: no key to show for duplicate there.
                if !mac {
                    assert_eq!(shown_key(window, &GridDuplicateRow, "Grid vim"), None);
                }
            })
            .unwrap();
    }

    /// Delete on the grid stages the selected rows' removal, like the −
    /// button — and does nothing while the tab runs or isn't editable.
    #[gpui::test]
    fn delete_key_marks_the_selected_rows(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 4, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.set_cursor(id, 1, 0, cx);
                ws.extend_cursor(id, 2, 0, cx);
                ws.tab_mut(id, cx).unwrap().running = true;
                window.dispatch_action(Box::new(GridRemoveRows), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                assert!(
                    ws.tab(id, cx).unwrap().edits.pending().is_empty(),
                    "running"
                );
                ws.tab_mut(id, cx).unwrap().running = false;
                window.dispatch_action(Box::new(GridRemoveRows), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.edits.pending().len(), 2);
                assert_eq!(*tab.edits.deleted(), HashSet::from([1, 2]));
                // Again on the same rows: taken back, like −.
                window.dispatch_action(Box::new(GridRemoveRows), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                assert!(ws.tab(id, cx).unwrap().edits.deleted().is_empty());
                // Not an editable result: nothing to delete from.
                ws.tab_mut(id, cx).unwrap().edit_target = None;
                window.dispatch_action(Box::new(GridRemoveRows), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let id = ws.active_id(cx).unwrap();
                assert!(ws.tab(id, cx).unwrap().edits.pending().is_empty());
            })
            .unwrap();
    }

    /// The keys for the toolbar's add / new-tab buttons reach them.
    #[gpui::test]
    fn toolbar_keys_reach_their_buttons(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                // A fresh workspace opens the connections dialog, which
                // swallows the chords.
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 2, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                window.dispatch_action(Box::new(GridAddRow), cx);
                window.dispatch_action(Box::new(NewQueryTab), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.tabs.len(), 2);
                assert_eq!(ws.tabs[0].read(cx).edits.new_row(), Some(2));
            })
            .unwrap();
    }

    /// The action `keys` runs with `contexts` focused (root first), as gpui
    /// resolves it: the first of the matching bindings by precedence.
    fn action_for(cx: &App, keys: &'static str, contexts: &[&str]) -> Option<String> {
        let stack: Vec<gpui::KeyContext> = contexts
            .iter()
            .map(|c| gpui::KeyContext::parse(c).unwrap())
            .collect();
        let input = [gpui::Keystroke::parse(keys).unwrap()];
        let (bindings, _) = cx
            .key_bindings()
            .borrow()
            .bindings_for_input(&input, &stack);
        bindings.first().map(|b| b.action().name().to_string())
    }

    /// Undo / redo reach the tab's history from the grid or the tree, but
    /// not from a text field (its own typing) or the terminal (shell keys);
    /// vim's Ctrl+R redoes in the grid and still refreshes elsewhere.
    #[gpui::test]
    fn undo_keys_resolve_by_focus(cx: &mut TestAppContext) {
        new_workspace(cx);
        cx.update(bind_keys);
        cx.update(|cx| {
            let undo = primary!("z");
            let grid = ["skimrow", "Grid", "DataTable"];
            let vim_grid = ["skimrow", "Grid vim", "DataTable"];
            let tree = ["skimrow", "SchemaTree vim", "Tree"];
            let input = ["skimrow", "Grid", "Input"];
            let terminal = ["skimrow", "Terminal ctrl_clipboard"];
            let ours = |a: &str| Some(format!("skimrow::{a}"));
            assert_eq!(action_for(cx, undo, &grid), ours("UndoEdit"));
            assert_eq!(action_for(cx, undo, &tree), ours("UndoEdit"));
            assert_ne!(action_for(cx, undo, &input), ours("UndoEdit"));
            assert_eq!(action_for(cx, undo, &terminal), None);
            assert_eq!(action_for(cx, "u", &vim_grid), ours("UndoEdit"));
            assert_eq!(action_for(cx, "u", &grid), None);
            assert_eq!(action_for(cx, "ctrl-r", &vim_grid), ours("RedoEdit"));
            let redo = if cfg!(target_os = "macos") {
                "cmd-shift-z"
            } else {
                assert_eq!(action_for(cx, "ctrl-y", &grid), ours("RedoEdit"));
                assert_eq!(action_for(cx, "ctrl-shift-z", &input), None);
                assert_eq!(action_for(cx, "ctrl-r", &grid), ours("RefreshData"));
                assert_eq!(action_for(cx, "ctrl-r", &tree), ours("RefreshData"));
                "ctrl-shift-z"
            };
            assert_eq!(action_for(cx, redo, &grid), ours("RedoEdit"));
            assert_eq!(action_for(cx, redo, &terminal), None);
        });
    }

    /// The tree keys reach the file tree too — from our wrapper (keyboard
    /// focus) and from the widget inside it (a click) — vim ones only with
    /// vim on, and Esc / `/` (the schema tree's filter box) not at all.
    #[gpui::test]
    fn file_tree_keys_resolve(cx: &mut TestAppContext) {
        new_workspace(cx);
        cx.update(bind_keys);
        cx.update(|cx| {
            let ours = |a: &str| Some(format!("skimrow::{a}"));
            let files = ["skimrow", "FileTree"];
            let clicked = ["skimrow", "FileTree", "Tree"];
            let vim = ["skimrow", "FileTree vim"];
            assert_eq!(action_for(cx, "down", &files), ours("TreeDown"));
            assert_eq!(action_for(cx, "down", &clicked), ours("TreeDown"));
            assert_eq!(action_for(cx, "enter", &clicked), ours("TreeOpenSelected"));
            assert_eq!(action_for(cx, "home", &files), ours("TreeFirst"));
            assert_eq!(action_for(cx, "shift-f10", &files), ours("TreeMenu"));
            assert_eq!(action_for(cx, "j", &vim), ours("TreeDown"));
            assert_eq!(action_for(cx, "j", &files), None);
            assert_eq!(action_for(cx, "/", &vim), None);
        });
    }

    /// The keys act on the active tab's staged changes — not behind a dialog.
    #[gpui::test]
    fn undo_keys_reach_the_active_tab(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 2, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.set_cursor(id, 0, 0, cx);
                ws.delete_current_row(id, cx);
                // The connections dialog a fresh workspace opens is still up.
                window.dispatch_action(Box::new(UndoEdit), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                assert_eq!(
                    ws.tab(id, cx).unwrap().edits.pending().len(),
                    1,
                    "dialog up"
                );
                ws.close_modal(cx);
                window.dispatch_action(Box::new(UndoEdit), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                assert!(ws.tab(id, cx).unwrap().edits.pending().is_empty());
                window.dispatch_action(Box::new(RedoEdit), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let id = ws.active_id(cx).unwrap();
                assert_eq!(ws.tab(id, cx).unwrap().edits.pending().len(), 1);
            })
            .unwrap();
    }

    #[test]
    fn arrows_stop_at_the_edges() {
        // 3 rows × 4 cols.
        assert_eq!(step((0, 0), 3, 4, Motion::Up), (0, 0));
        assert_eq!(step((0, 0), 3, 4, Motion::Left), (0, 0));
        assert_eq!(step((2, 3), 3, 4, Motion::Down), (2, 3));
        assert_eq!(step((2, 3), 3, 4, Motion::Right), (2, 3));
        assert_eq!(step((1, 1), 3, 4, Motion::Down), (2, 1));
        assert_eq!(step((1, 1), 3, 4, Motion::Right), (1, 2));
    }

    #[test]
    fn home_end_and_corners() {
        assert_eq!(step((1, 2), 3, 4, Motion::RowStart), (1, 0));
        assert_eq!(step((1, 2), 3, 4, Motion::RowEnd), (1, 3));
        assert_eq!(step((1, 2), 3, 4, Motion::First), (0, 0));
        assert_eq!(step((1, 2), 3, 4, Motion::Last), (2, 3));
        // vim gg / G keep the column.
        assert_eq!(step((1, 2), 3, 4, Motion::Top), (0, 2));
        assert_eq!(step((1, 2), 3, 4, Motion::Bottom), (2, 2));
    }

    #[test]
    fn pages_clamp() {
        assert_eq!(step((5, 1), 100, 4, Motion::PageDown(20)), (25, 1));
        assert_eq!(step((95, 1), 100, 4, Motion::PageDown(20)), (99, 1));
        assert_eq!(step((5, 1), 100, 4, Motion::PageUp(20)), (0, 1));
    }

    #[test]
    fn tab_order_wraps_rows_but_not_the_grid() {
        assert_eq!(step((0, 2), 3, 4, Motion::Next), (0, 3));
        assert_eq!(step((0, 3), 3, 4, Motion::Next), (1, 0));
        assert_eq!(step((2, 3), 3, 4, Motion::Next), (2, 3));
        assert_eq!(step((1, 0), 3, 4, Motion::Prev), (0, 3));
        assert_eq!(step((0, 0), 3, 4, Motion::Prev), (0, 0));
    }

    #[test]
    fn cursor_clamps_to_the_result() {
        assert_eq!(clamp_cursor(None, 5, 5), None);
        assert_eq!(clamp_cursor(Some((9, 9)), 3, 4), Some((2, 3)));
        assert_eq!(clamp_cursor(Some((1, 1)), 3, 4), Some((1, 1)));
        assert_eq!(clamp_cursor(Some((1, 1)), 0, 4), None);
        assert_eq!(clamp_cursor(Some((1, 1)), 3, 0), None);
        // A stale cursor is pulled in before it moves.
        assert_eq!(step((9, 9), 3, 4, Motion::Left), (2, 2));
    }

    #[test]
    fn reveal_scrolls_only_as_far_as_needed() {
        let p = |v: f32| px(v);
        // Already in view: untouched.
        assert_eq!(reveal_offset(p(-100.), p(180.), p(180.), p(500.)), p(-100.));
        // Off the left edge: its left edge comes to the view's left.
        assert_eq!(reveal_offset(p(-400.), p(180.), p(180.), p(500.)), p(-180.));
        // Off the right edge: its right edge comes to the view's right.
        assert_eq!(reveal_offset(p(0.), p(900.), p(180.), p(500.)), p(-580.));
        // Wider than the view: show where it starts.
        assert_eq!(reveal_offset(p(0.), p(900.), p(800.), p(500.)), p(-900.));
        // Before the first layout there is no viewport to measure against.
        assert_eq!(reveal_offset(p(-40.), p(900.), p(180.), p(0.)), p(-40.));
    }

    #[test]
    fn tree_steps() {
        assert_eq!(tree_step(None, 0, TreeMove::Down), None);
        assert_eq!(tree_step(None, 5, TreeMove::Down), Some(0));
        assert_eq!(tree_step(None, 5, TreeMove::Up), Some(4));
        assert_eq!(tree_step(Some(4), 5, TreeMove::Down), Some(0));
        assert_eq!(tree_step(Some(0), 5, TreeMove::Up), Some(4));
        assert_eq!(tree_step(Some(2), 5, TreeMove::First), Some(0));
        assert_eq!(tree_step(Some(2), 5, TreeMove::Last), Some(4));
        assert_eq!(
            tree_step(Some(2), 50, TreeMove::PageDown),
            Some(2 + TREE_PAGE)
        );
        assert_eq!(tree_step(Some(2), 5, TreeMove::PageDown), Some(4));
        assert_eq!(tree_step(Some(2), 5, TreeMove::PageUp), Some(0));
    }

    #[test]
    fn flatten_follows_expansion_and_finds_parents() {
        let items = vec![TreeItem::new("db", "db").expanded(true).children([
            TreeItem::new("a", "a")
                .expanded(true)
                .children([TreeItem::new("a1", "a1"), TreeItem::new("a2", "a2")]),
            TreeItem::new("b", "b").children([TreeItem::new("b1", "b1")]),
        ])];
        let nodes = flatten(&items);
        let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_ref()).collect();
        // `b` is collapsed, so its child isn't a visible row.
        assert_eq!(ids, ["db", "a", "a1", "a2", "b"]);
        assert_eq!(parent_index(&nodes, 3), Some(1));
        assert_eq!(parent_index(&nodes, 4), Some(0));
        assert_eq!(parent_index(&nodes, 0), None);
        assert!(nodes[4].folder && !nodes[4].expanded);
    }

    /// A 3×2 editable result (`r{row}c{col}` cells) on a fresh Query tab.
    fn seed_grid(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> u64 {
        let id = seed_query_tab(ws, window, cx);
        editable_tab(ws, id, vec!["id", "name"], cx);
        seed_rows(ws, id, vec!["id", "name"], 3, cx);
        id
    }

    #[gpui::test]
    fn shift_arrows_and_ctrl_a_select_rows(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["a", "b"], 5, cx);
                ws.set_cursor(id, 1, 1, cx);
                ws.grid_select(Motion::Down, cx);
                ws.grid_select(Motion::Down, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(edit::selected_rows(tab), vec![1, 2, 3]);
                assert_eq!(tab.cursor, Some((3, 1)));
                ws.grid_select(Motion::Top, cx);
                assert_eq!(edit::selected_rows(ws.tab(id, cx).unwrap()), vec![0, 1]);
                ws.grid_motion(Motion::Down, cx);
                assert_eq!(edit::selected_rows(ws.tab(id, cx).unwrap()), vec![1]);

                ws.grid_select_all(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(edit::selected_rows(tab), vec![0, 1, 2, 3, 4]);
                assert_eq!(tab.cursor, Some((0, 1)), "to the nearer end, same column");
            })
            .unwrap();
    }

    #[gpui::test]
    fn cursor_drives_row_selection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.set_cursor(id, 1, 1, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.cursor, Some((1, 1)));
                assert_eq!(tab.current_row, Some(1));
                assert_eq!(tab.table.read(cx).selected_row(), Some(1));

                ws.grid_motion(Motion::Down, cx);
                ws.grid_motion(Motion::Down, cx); // stops at the last row
                ws.grid_motion(Motion::Left, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.cursor, Some((2, 0)));
                assert_eq!(tab.table.read(cx).selected_row(), Some(2));

                // Out-of-range requests are clamped, never stored.
                ws.set_cursor(id, 99, 99, cx);
                assert_eq!(ws.tab(id, cx).unwrap().cursor, Some((2, 1)));
            })
            .unwrap();
    }

    /// What the one-line editor can't hold or show opens in the value pane.
    #[gpui::test]
    fn big_values_open_in_the_value_pane(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                let long = "x".repeat(grid::CELL_MAX_CHARS + 1);
                for (col, text) in [(0, "two\nlines".to_string()), (1, long)] {
                    set_loaded(ws, id, 0, col, CellValue::Text(text.clone()), cx);
                    ws.begin_edit(id, 0, col, window, cx);
                    assert!(ws.tab(id, cx).unwrap().editing_multi, "{text}");
                    assert_eq!(ws.cell_multi.read(cx).value().as_ref(), text);
                    ws.cancel_cell_edit(cx);
                }
                ws.begin_edit(id, 1, 0, window, cx);
                assert!(!ws.tab(id, cx).unwrap().editing_multi);
            })
            .unwrap();
    }

    /// Shift+Enter moves an inline edit to the pane, what's typed included; the
    /// inline input losing focus there doesn't stage it.
    #[gpui::test]
    fn shift_enter_moves_an_edit_to_the_value_pane(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.set_cursor(id, 0, 1, cx);
                ws.grid_edit(window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("typed", window, cx));
                ws.grid_edit_pane(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert!(tab.editing_multi);
                assert_eq!(tab.editing, Some((0, 1)));
                assert_eq!(ws.cell_multi.read(cx).value().as_ref(), "typed");
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let id = ws.active_id(cx).unwrap();
                assert_eq!(ws.tab(id, cx).unwrap().editing, Some((0, 1)));
                assert!(ws.tab(id, cx).unwrap().edits.pending().is_empty());
                ws.cell_multi
                    .update(cx, |i, cx| i.set_value("typed\nmore", window, cx));
                ws.commit_cell_edit(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.editing, None);
                assert_eq!(tab.edits.pending().len(), 1);
                assert_eq!(
                    *tab.edits.rows.cell(0, 1).unwrap(),
                    CellValue::Text("typed\nmore".into())
                );

                // From the grid, with no edit going: the cursor's cell.
                ws.set_cursor(id, 1, 0, cx);
                ws.grid_edit_pane(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert!(tab.editing_multi);
                assert_eq!(tab.editing, Some((1, 0)));
            })
            .unwrap();
    }

    /// Focus left on something no longer drawn (the schema tree, once the
    /// connection closes) goes back to the workspace: keys would otherwise
    /// reach no handler at all.
    #[gpui::test]
    fn focus_on_something_gone_returns_to_the_workspace(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(&mut vcx, |ws, window, cx| {
                ws.close_modal(cx);
                ws.connection.update(cx, |c, _| c.conn = Some(1));
                ws.tree.read(cx).focus.clone().focus(window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
        window
            .update(&mut vcx, |ws, window, cx| {
                assert!(ws.tree.read(cx).focus.is_focused(window));
                ws.disconnect_now(cx);
            })
            .unwrap();
        vcx.run_until_parked();
        window
            .update(&mut vcx, |ws, window, _| {
                assert!(ws.root_focus.is_focused(window))
            })
            .unwrap();
    }

    #[gpui::test]
    fn enter_stages_and_steps_down(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                // The startup dialog would keep the keyboard.
                ws.close_modal(cx);
                let id = seed_grid(ws, window, cx);
                ws.set_cursor(id, 0, 1, cx);
                ws.grid_edit(window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().editing, Some((0, 1)));
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("changed", window, cx));

                ws.commit_and_advance(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.editing, None);
                assert_eq!(tab.edits.pending().len(), 1);
                assert_eq!(tab.cursor, Some((1, 1)));
            })
            .unwrap();
        // The keyboard lands back on the grid once the update is over.
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                let tab = ws.active_tab(cx).unwrap();
                assert!(tab.grid_focus.is_focused(window));
            })
            .unwrap();
    }

    #[gpui::test]
    fn tab_stages_and_steps_sideways(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("changed", window, cx));
                // Last column: Tab wraps onto the next row.
                ws.grid_tab(true, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!((tab.editing, tab.edits.pending().len()), (None, 1));
                assert_eq!(tab.cursor, Some((1, 0)));

                // Arrows that fall out of the inline input must not move the cell.
                ws.begin_edit(id, 1, 1, window, cx);
                ws.grid_motion(Motion::Down, cx);
                assert_eq!(ws.tab(id, cx).unwrap().editing, Some((1, 1)));
                ws.cancel_cell_edit(cx);
            })
            .unwrap();
    }

    #[gpui::test]
    fn escape_discards_unless_the_setting_says_save(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("changed", window, cx));
                ws.escape_cell_edit(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!((tab.editing, tab.edits.pending().len()), (None, 0));
                // The cursor stays on the cell that was being edited.
                assert_eq!(tab.cursor, Some((0, 1)));

                ws.set_esc_saves(true, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("changed", window, cx));
                ws.escape_cell_edit(cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!((tab.editing, tab.edits.pending().len()), (None, 1));
                assert_eq!(tab.cursor, Some((0, 1)));
            })
            .unwrap();
    }

    #[gpui::test]
    fn typing_replaces_the_value(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.begin_edit_with(id, 2, 1, Some("x".into()), window, cx);
                assert_eq!(ws.tab(id, cx).unwrap().editing, Some((2, 1)));
                assert_eq!(ws.cell_input.read(cx).value().as_ref(), "x");
                // Plain begin_edit loads the stored value instead.
                ws.cancel_cell_edit(cx);
                ws.begin_edit(id, 2, 1, window, cx);
                assert_eq!(ws.cell_input.read(cx).value().as_ref(), "r2c1");
                // (Headless windows have no `Root` to paint a live input into.)
                ws.cancel_cell_edit(cx);
            })
            .unwrap();
    }

    #[gpui::test]
    fn copy_cell_puts_the_raw_value_on_the_clipboard(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.set_cursor(id, 1, 1, cx);
                ws.grid_copy_cell(cx);
                let got = cx.read_from_clipboard().and_then(|c| c.text());
                assert_eq!(got.as_deref(), Some("r1c1"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn tabs_cycle_and_close(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.open_query_tab(window, cx);
                ws.open_query_tab(window, cx);
                ws.open_query_tab(window, cx);
                assert_eq!(ws.active, Some(2));
                ws.cycle_tab(true, window, cx);
                assert_eq!(ws.active, Some(0)); // wraps
                ws.cycle_tab(false, window, cx);
                assert_eq!(ws.active, Some(2));
                ws.close_active_tab(window, cx);
                assert_eq!((ws.tabs.len(), ws.active), (2, Some(1)));
            })
            .unwrap();
    }

    /// Switching tabs mid-edit keeps the edit (only Esc discards one).
    #[gpui::test]
    fn switching_tabs_stages_the_edit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_grid(ws, window, cx);
                ws.begin_edit(id, 0, 1, window, cx);
                ws.cell_input
                    .update(cx, |i, cx| i.set_value("changed", window, cx));
                ws.open_query_tab(window, cx);
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!((tab.editing, tab.edits.pending().len()), (None, 1));
            })
            .unwrap();
    }

    /// Space and Enter toggle a checkbox, Space elsewhere starts typing, and
    /// Backspace clears a cell. A click on the box toggles, twice for a double
    /// one; beside it, it only selects.
    #[gpui::test]
    fn checkbox_keys_and_clicks(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseDownEvent, MouseUpEvent};
        let window = new_workspace(cx);
        cx.update(bind_keys);
        let cx = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(gpui::size(px(1400.), px(850.)));
        let id = window
            .update(cx, |ws, window, cx| {
                ws.modal = None;
                typed_tab(ws, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        // Its value ("" = NULL) and whether anything is being edited.
        let ok = |cx: &mut gpui::VisualTestContext, row: usize| {
            cx.run_until_parked();
            window
                .update(cx, |ws, _, cx| {
                    let value = match cell(ws, id, row, 1, cx) {
                        CellValue::Text(s) => s,
                        CellValue::Null => String::new(),
                    };
                    (value, ws.tab(id, cx).unwrap().editing.is_some())
                })
                .unwrap()
        };
        let is = |value: &str| (value.to_string(), false);

        cx.simulate_keystrokes("space");
        assert_eq!(ok(cx, 0), is("f"));
        cx.simulate_keystrokes("enter");
        assert_eq!(ok(cx, 0), is("t"));
        cx.simulate_keystrokes("x shift-enter");
        assert_eq!(ok(cx, 0), is("t"));
        cx.simulate_keystrokes("backspace");
        assert_eq!(ok(cx, 0), is(""));

        let at = cx.debug_bounds("bool-1-1").expect("drawn").center();
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(ok(cx, 1), is("t"));
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: at,
                button: gpui::MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                position: at,
                button: gpui::MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
            });
            let now = if click_count == 1 { "f" } else { "t" };
            assert_eq!(ok(cx, 1), is(now), "click {click_count}");
        }
        let beside = cx.debug_bounds("bool-3-1").expect("drawn").center();
        cx.simulate_click(beside + gpui::point(px(60.), px(0.)), Modifiers::none());
        assert_eq!(ok(cx, 3), is("t"));
        let cursor = window.update(cx, |ws, _, cx| ws.tab(id, cx).unwrap().cursor);
        assert_eq!(cursor.unwrap(), Some((3, 1)));

        cx.simulate_keystrokes("right space");
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.tab(id, cx).unwrap().editing, Some((3, 2)));
            })
            .unwrap();
    }
}
