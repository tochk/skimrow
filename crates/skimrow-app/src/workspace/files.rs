//! The sidebar's Files view and the File tabs it opens.
//!
//! Each connection has a folder (`ConnectionEntry.folder`; the env connection
//! keeps one in memory). The view shows it as a Zed-style tree: directories
//! listed lazily off the UI thread, collapsible, re-listed when expanded, on
//! Refresh, when the view is shown and when the window is activated again.
//! Opening the view with no folder chosen asks for one (the OS folder dialog).
//!
//! A file opens in a File tab: read off the UI thread (up to Settings' size
//! limit), edited in the editor, saved with Ctrl+S / the toolbar's Save
//! (`\r\n` line ends and a UTF-8 BOM are put back). A `.sql` file runs like a
//! Query tab. Anything that would drop unsaved changes — closing the tab,
//! switching connections, closing the window — asks first (`ask_unsaved`:
//! Save / Don't save / Cancel).
//!
//! A watcher (`FsWatch`) follows the directories the tree shows and those of
//! the open files: a changed directory is listed again, a changed file is
//! read again — into its tab when that has no unsaved edits, else the tab
//! says so and offers Reload (`disk_changed`).

use super::*;
use gpui::{Bounds, FocusHandle, PathPromptOptions, Pixels};
use gpui_component::tree::TreeEvent;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Which tree the sidebar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarView {
    #[default]
    Schema,
    Files,
}

/// Names a listing leaves out (Zed's default scan exclusions).
const HIDDEN: &[&str] = &[".git", ".hg", ".svn", ".DS_Store", "Thumbs.db"];

/// How long the watcher gathers events before acting on them: an editor's
/// save is several (write a temp file, rename it over, touch).
#[cfg_attr(test, allow(dead_code))]
const WATCH_SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

/// One name in a directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DirEntry {
    pub(super) name: String,
    pub(super) dir: bool,
}

/// What a file-tree row stands for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum FileMeta {
    Dir(PathBuf),
    File(PathBuf),
    /// A directory's listing on its way.
    Loading,
    /// The only row of an empty directory.
    Empty,
    /// A listing that failed; a click / Enter tries again.
    Failed {
        dir: PathBuf,
        message: String,
    },
}

/// The Files view's tree, an entity of its own: the folder, what has been
/// listed of it, the widget's retained items, the keyboard moves. It says
/// when the directories it shows change (`FilesEvent`), for the workspace's
/// watcher; the workspace picks the folder and opens the files.
pub(super) struct FileTree {
    /// The folder shown — the current connection's (`Workspace::conn_folder`).
    pub(super) root: Option<PathBuf>,
    /// Listings by directory, sorted (directories first).
    pub(super) dirs: HashMap<PathBuf, Vec<DirEntry>>,
    /// Listings that failed, by directory → why.
    pub(super) failed: HashMap<PathBuf, String>,
    /// Listings in flight.
    pub(super) loads: HashSet<PathBuf>,
    /// Expanded directories (the root always is).
    pub(super) expanded: HashSet<PathBuf>,
    pub(super) state: Entity<TreeState>,
    /// Retained items; the widget shares their expansion state.
    pub(super) items: Vec<TreeItem>,
    pub(super) meta: HashMap<SharedString, FileMeta>,
    /// Last selected row, kept across `set_items` (which drops it).
    pub(super) sel: Option<SharedString>,
    /// Row to select + scroll to once it is listed (the active File tab's).
    pub(super) pending_reveal: Option<SharedString>,
    /// Keyboard focus for the tree (the widget's own handle is private).
    pub(super) focus: FocusHandle,
    /// Where the selected row was last painted (the keyboard menu's anchor).
    pub(super) sel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Bumped whenever the root changes: listings for an older one are dropped.
    pub(super) gen: u64,
    /// Select the first row once there are rows (the keyboard came to the
    /// tree before its listing did).
    pub(super) select_first: bool,
}

/// What the file tree tells the workspace.
pub(super) enum FilesEvent {
    /// The directories it shows changed (the watcher follows them).
    Shown,
}

impl gpui::EventEmitter<FilesEvent> for FileTree {}

/// The watcher and what it watches: each directory the tree shows and each
/// open file's directory, non-recursively (a folder can be huge; inotify
/// would need a watch per directory under it).
pub(super) struct FsWatch {
    watcher: notify::RecommendedWatcher,
    /// Watched directory → the form of it its events may name (the path as
    /// given and, where they differ, its canonical one — macOS reports
    /// `/private/tmp` for `/tmp`), each mapping back to ours.
    dirs: HashMap<PathBuf, Vec<PathBuf>>,
}

impl FsWatch {
    /// Watch exactly `want`.
    fn set(&mut self, want: &HashSet<PathBuf>) {
        use notify::Watcher as _;
        let gone: Vec<PathBuf> = self
            .dirs
            .keys()
            .filter(|d| !want.contains(*d))
            .cloned()
            .collect();
        for dir in gone {
            // Already gone with a deleted directory, on some systems.
            let _ = self.watcher.unwatch(&dir);
            self.dirs.remove(&dir);
        }
        for dir in want {
            if self.dirs.contains_key(dir) {
                continue;
            }
            if self
                .watcher
                .watch(dir, notify::RecursiveMode::NonRecursive)
                .is_ok()
            {
                let mut forms = vec![dir.clone()];
                if let Ok(canon) = std::fs::canonicalize(dir) {
                    if canon != *dir {
                        forms.push(canon);
                    }
                }
                self.dirs.insert(dir.clone(), forms);
            }
        }
    }

    /// An event's path as we name it: a watched directory itself, or an
    /// entry of one. `None` = not ours.
    fn ours(&self, path: &Path) -> Option<PathBuf> {
        let find = |p: &Path| {
            self.dirs
                .iter()
                .find(|(_, forms)| forms.iter().any(|f| f == p))
                .map(|(dir, _)| dir.clone())
        };
        if let Some(dir) = find(path) {
            return Some(dir);
        }
        Some(find(path.parent()?)?.join(path.file_name()?))
    }
}

impl FileTree {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| TreeState::new(cx));
        // The widget's own toggles (a click, its arrows): track them, and
        // list a directory each time it opens so it is never stale for long.
        cx.subscribe(&state, |this, _, event: &TreeEvent, cx| match event {
            TreeEvent::Expanded(id) => {
                if let Some(FileMeta::Dir(dir)) = this.meta.get(id).cloned() {
                    this.expanded.insert(dir.clone());
                    this.load_dir(dir, cx);
                }
            }
            TreeEvent::Collapsed(id) => {
                if let Some(FileMeta::Dir(dir)) = this.meta.get(id).cloned() {
                    this.expanded.remove(&dir);
                    cx.emit(FilesEvent::Shown);
                }
            }
        })
        .detach();
        cx.observe(&state, |this, state, cx| {
            this.sel = state.read(cx).selected_entry().map(|e| e.item().id.clone());
        })
        .detach();
        Self {
            root: None,
            dirs: HashMap::new(),
            failed: HashMap::new(),
            loads: HashSet::new(),
            expanded: HashSet::new(),
            state,
            items: Vec::new(),
            meta: HashMap::new(),
            sel: None,
            pending_reveal: None,
            focus: cx.focus_handle().tab_stop(true),
            sel_bounds: Rc::default(),
            gen: 0,
            select_first: false,
        }
    }

    /// Forget everything listed (the folder changed).
    fn reset(&mut self) {
        self.gen += 1;
        self.root = None;
        self.dirs.clear();
        self.failed.clear();
        self.loads.clear();
        self.expanded.clear();
        self.meta.clear();
        self.items.clear();
        self.sel = None;
        self.pending_reveal = None;
        self.select_first = false;
    }

    /// The root's listing is being read.
    pub(super) fn loading(&self) -> bool {
        self.root.as_ref().is_some_and(|r| self.loads.contains(r))
    }
}

impl FileTree {
    /// Point the tree at `want` (the connection's folder). False = it already
    /// was.
    pub(super) fn set_root(&mut self, want: Option<PathBuf>, cx: &mut Context<Self>) -> bool {
        if self.root == want {
            return false;
        }
        self.reset();
        self.root = want.clone();
        if let Some(root) = want {
            self.expanded.insert(root.clone());
            self.load_dir(root, cx);
        }
        self.sync(cx);
        true
    }

    /// List every open directory again.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        for dir in open_dirs(&root, &self.dirs, &self.expanded) {
            self.load_dir(dir, cx);
        }
    }

    /// The header's Collapse all.
    pub(super) fn collapse(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.expanded.retain(|d| Some(d) == root.as_ref());
        self.sync(cx);
    }

    /// The directories it shows (the root and the open ones under it).
    pub(super) fn shown_dirs(&self) -> Vec<PathBuf> {
        match &self.root {
            Some(root) => open_dirs(root, &self.dirs, &self.expanded),
            None => Vec::new(),
        }
    }

    /// `paths` changed on disk: list the directories it shows among them (or
    /// holding them) again.
    pub(super) fn relist(&mut self, paths: &HashSet<PathBuf>, cx: &mut Context<Self>) {
        let shown: HashSet<PathBuf> = self.shown_dirs().into_iter().collect();
        let mut relist: HashSet<PathBuf> = HashSet::new();
        for path in paths {
            if shown.contains(path) {
                relist.insert(path.clone());
            }
            if let Some(parent) = path.parent().filter(|p| shown.contains(*p)) {
                relist.insert(parent.to_path_buf());
            }
        }
        for dir in relist {
            self.load_dir(dir, cx);
        }
    }

    /// The keyboard came to the tree: something selected (the first row,
    /// once listed).
    pub(super) fn select_something(&mut self, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_index();
        if selected.is_some_and(|ix| self.is_row(ix)) {
            return;
        }
        // Not a "loading…" stand-in: it goes when the listing lands, and the
        // keys would be left on nothing.
        match self.first_row() {
            Some(ix) => self.select(ix, cx),
            None => self.select_first = true,
        }
    }

    /// Whether row `ix` stands for something the keys can act on: a
    /// directory, a file, a failed listing (Enter retries it) — not the
    /// "loading…" / "empty" stand-ins.
    fn is_row(&self, ix: usize) -> bool {
        let nodes = flatten(&self.items);
        nodes.get(ix).is_some_and(|node| {
            matches!(
                self.meta.get(&node.id),
                Some(FileMeta::Dir(_) | FileMeta::File(_) | FileMeta::Failed { .. })
            )
        })
    }

    /// The first row the keys can act on (see `is_row`).
    fn first_row(&self) -> Option<usize> {
        (0..flatten(&self.items).len()).find(|&ix| self.is_row(ix))
    }

    /// Read `dir`'s listing off the UI thread (one at a time per directory).
    pub(super) fn load_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.loads.insert(dir.clone()) {
            return;
        }
        let gen = self.gen;
        let listing = cx.background_spawn({
            let dir = dir.clone();
            async move { list_dir(&dir) }
        });
        cx.spawn(async move |this, cx| {
            let listed = listing.await;
            this.update(cx, |this, cx| {
                if this.gen != gen {
                    return;
                }
                this.loads.remove(&dir);
                match listed {
                    Ok(entries) => {
                        this.failed.remove(&dir);
                        this.dirs.insert(dir, entries);
                    }
                    Err(e) => {
                        this.failed.insert(dir, e);
                    }
                }
                this.sync(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Rebuild the widget's items from what is listed, keeping the selection
    /// (or landing a pending reveal).
    pub(super) fn sync(&mut self, cx: &mut Context<Self>) {
        let (items, meta) = match &self.root {
            Some(root) => build_file_tree(root, &self.dirs, &self.expanded, &self.failed),
            None => (Vec::new(), HashMap::new()),
        };
        self.meta = meta;
        self.items = items.clone();
        let mut reveal = false;
        let sel_id = match &self.pending_reveal {
            Some(id) if tree::flat_index_of(&self.items, id).is_some() => {
                reveal = true;
                self.pending_reveal.take()
            }
            _ => self.sel.clone(),
        };
        cx.emit(FilesEvent::Shown);
        let mut sel_ix = sel_id.and_then(|id| tree::flat_index_of(&self.items, &id));
        if self.select_first {
            if let Some(first) = self.first_row() {
                self.select_first = false;
                sel_ix = sel_ix.filter(|&ix| self.is_row(ix)).or(Some(first));
            }
        }
        self.state.update(cx, |ts, cx| {
            ts.set_items(items, cx);
            ts.set_selected_index(sel_ix, cx);
            if reveal {
                if let Some(ix) = sel_ix {
                    ts.scroll_to_item(ix, ScrollStrategy::Center);
                }
            }
        });
        cx.notify();
    }

    /// Select `path`'s row, opening the directories down to it.
    pub(super) fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if !path.starts_with(&root) {
            return;
        }
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| d.starts_with(&root)) {
            if self.expanded.insert(d.to_path_buf()) || !self.dirs.contains_key(d) {
                self.load_dir(d.to_path_buf(), cx);
            }
            dir = d.parent();
        }
        self.pending_reveal = Some(path_id(path));
        self.sync(cx);
    }

    /// The row the file tree has selected, and what it is.
    pub(super) fn selected_row(&self, cx: &App) -> Option<FileMeta> {
        let state = self.state.read(cx);
        let id = state.selected_entry()?.item().id.clone();
        self.meta.get(&id).cloned()
    }

    pub(super) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.state.update(cx, |ts, cx| {
            let strategy = if ts.selected_index().is_some_and(|old| ix < old) {
                ScrollStrategy::Top
            } else {
                ScrollStrategy::Bottom
            };
            ts.set_selected_index(Some(ix), cx);
            ts.scroll_to_item(ix, strategy);
        });
    }

    pub(super) fn step(&mut self, m: TreeMove, cx: &mut Context<Self>) {
        let len = flatten(&self.items).len();
        let cur = self.state.read(cx).selected_index();
        if let Some(ix) = tree_step(cur, len, m) {
            self.select(ix, cx);
        }
    }

    /// Left: collapse the selected directory, or step out to its parent.
    /// Right: expand it, or step into its first entry.
    pub(super) fn expand(&mut self, expand: bool, cx: &mut Context<Self>) {
        let nodes = flatten(&self.items);
        let Some(ix) = self.state.read(cx).selected_index() else {
            return;
        };
        let Some(node) = nodes.get(ix) else {
            return;
        };
        if node.folder && node.expanded != expand {
            let Some(FileMeta::Dir(dir)) = self.meta.get(&node.id).cloned() else {
                return;
            };
            if expand {
                self.expanded.insert(dir.clone());
                self.load_dir(dir, cx);
            } else {
                self.expanded.remove(&dir);
            }
            self.sel = Some(node.id.clone());
            self.sync(cx);
        } else if expand {
            if node.folder && ix + 1 < nodes.len() {
                self.select(ix + 1, cx);
            }
        } else if let Some(parent) = parent_index(&nodes, ix) {
            self.select(parent, cx);
        }
    }

    /// A failed listing's row: try again.
    pub(super) fn retry_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.failed.remove(&dir);
        self.load_dir(dir, cx);
        self.sync(cx);
    }
}

/// A tree row's id: its path.
pub(super) fn path_id(path: &Path) -> SharedString {
    path.to_string_lossy().into_owned().into()
}

/// The id of a directory's stand-in row (loading / empty / failed).
fn stand_in_id(dir: &Path, what: &str) -> SharedString {
    format!("{}\u{1}{what}", dir.to_string_lossy()).into()
}

/// `dir`'s entries, directories first, then by name (case-insensitively),
/// leaving out `HIDDEN`. A symlink counts as what it points to.
pub(super) fn list_dir(dir: &Path) -> Result<Vec<DirEntry>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut entries: Vec<DirEntry> = read
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if HIDDEN.contains(&name.as_str()) {
                return None;
            }
            let dir = match entry.file_type() {
                Ok(t) if t.is_symlink() => {
                    std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir())
                }
                Ok(t) => t.is_dir(),
                Err(_) => return None,
            };
            Some(DirEntry { name, dir })
        })
        .collect();
    sort_entries(&mut entries);
    Ok(entries)
}

pub(super) fn sort_entries(entries: &mut [DirEntry]) {
    entries.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// The tree's items under `root` (its entries are the top level) and what
/// each row stands for. A directory not listed yet gets a "loading…" child,
/// so the widget draws a chevron and lets it open.
pub(super) fn build_file_tree(
    root: &Path,
    dirs: &HashMap<PathBuf, Vec<DirEntry>>,
    expanded: &HashSet<PathBuf>,
    failed: &HashMap<PathBuf, String>,
) -> (Vec<TreeItem>, HashMap<SharedString, FileMeta>) {
    fn children(
        dir: &Path,
        dirs: &HashMap<PathBuf, Vec<DirEntry>>,
        expanded: &HashSet<PathBuf>,
        failed: &HashMap<PathBuf, String>,
        meta: &mut HashMap<SharedString, FileMeta>,
    ) -> Vec<TreeItem> {
        if let Some(message) = failed.get(dir) {
            let id = stand_in_id(dir, "failed");
            meta.insert(
                id.clone(),
                FileMeta::Failed {
                    dir: dir.to_path_buf(),
                    message: message.clone(),
                },
            );
            return vec![TreeItem::new(id, "Failed to load — retry")];
        }
        let Some(entries) = dirs.get(dir) else {
            let id = stand_in_id(dir, "loading");
            meta.insert(id.clone(), FileMeta::Loading);
            return vec![TreeItem::new(id, "loading…").disabled(true)];
        };
        if entries.is_empty() {
            let id = stand_in_id(dir, "empty");
            meta.insert(id.clone(), FileMeta::Empty);
            return vec![TreeItem::new(id, "(empty)").disabled(true)];
        }
        entries
            .iter()
            .map(|e| {
                let path = dir.join(&e.name);
                let id = path_id(&path);
                if e.dir {
                    let item = TreeItem::new(id.clone(), e.name.clone())
                        .expanded(expanded.contains(&path))
                        .children(children(&path, dirs, expanded, failed, meta));
                    meta.insert(id, FileMeta::Dir(path));
                    item
                } else {
                    meta.insert(id.clone(), FileMeta::File(path));
                    TreeItem::new(id, e.name.clone())
                }
            })
            .collect()
    }
    let mut meta = HashMap::new();
    let items = children(root, dirs, expanded, failed, &mut meta);
    (items, meta)
}

/// The listed directories that show: the root, and every expanded one under
/// an open path from it.
pub(super) fn open_dirs(
    root: &Path,
    dirs: &HashMap<PathBuf, Vec<DirEntry>>,
    expanded: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let mut i = 0;
    while i < out.len() {
        let dir = out[i].clone();
        for e in dirs.get(&dir).into_iter().flatten().filter(|e| e.dir) {
            let path = dir.join(&e.name);
            if expanded.contains(&path) {
                out.push(path);
            }
        }
        i += 1;
    }
    out
}

/// A file's text for the editor, read and decoded: `\r\n` turned into `\n`
/// and a UTF-8 BOM dropped (both written back on save). Refuses what isn't
/// UTF-8 text or is bigger than `max_mb` (Settings).
pub(super) fn read_text(path: &Path, max_mb: u64) -> Result<FileText, ReadError> {
    let meta = std::fs::metadata(path).map_err(ReadError::io)?;
    let max = max_mb.saturating_mul(1024 * 1024);
    if meta.len() > max {
        return Err(ReadError::Other(format!(
            "too large to open ({:.1} MB; the limit is {max_mb} MB, in Settings)",
            meta.len() as f64 / 1048576.,
        )));
    }
    let bytes = std::fs::read(path).map_err(ReadError::io)?;
    let raw =
        String::from_utf8(bytes).map_err(|_| ReadError::Other("not a UTF-8 text file".into()))?;
    let mut file = FileText::decode(&raw);
    file.stat = Some(tab::FileStat::of(&meta));
    Ok(file)
}

/// Why a file couldn't be read.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ReadError {
    /// It isn't there (any more).
    Missing,
    Other(String),
}

impl ReadError {
    fn io(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Other(e.to_string()),
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("no such file"),
            Self::Other(e) => f.write_str(e),
        }
    }
}

/// A file's text as the editor holds it, and how to write it back.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FileText {
    pub(super) text: String,
    pub(super) crlf: bool,
    pub(super) bom: bool,
    /// The file as read (none for text not read from a file).
    pub(super) stat: Option<tab::FileStat>,
}

impl FileText {
    pub(super) fn decode(raw: &str) -> Self {
        let (raw, bom) = match raw.strip_prefix('\u{feff}') {
            Some(rest) => (rest, true),
            None => (raw, false),
        };
        let crlf = raw.contains("\r\n");
        let text = if crlf {
            raw.replace("\r\n", "\n")
        } else {
            raw.to_string()
        };
        Self {
            text,
            crlf,
            bom,
            stat: None,
        }
    }
}

/// The bytes to write for the editor's `text` (`\n` only), with the file's
/// own line ends and BOM.
pub(super) fn encode_text(text: &str, crlf: bool, bom: bool) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    if bom {
        out.push('\u{feff}');
    }
    if crlf {
        out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    } else {
        out.push_str(text);
    }
    out
}

/// `path` relative to `root`, when it is inside it.
pub(super) fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    path.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// One write of `save_files`: the tab, its file, the text written, and the
/// file's stat after it (or why it failed).
type Written = (u64, PathBuf, String, Result<Option<tab::FileStat>, String>);

/// What to do once the unsaved files a step would drop are saved or let go.
#[derive(Clone)]
pub(super) enum AfterUnsaved {
    /// Close these tabs.
    CloseTabs(Vec<u64>),
    /// Switch to this connection (every tab closes).
    Connect {
        cfg: Box<ConnectionConfig>,
        key: Option<String>,
    },
    /// Close the window.
    CloseWindow,
    /// Close the connection (every tab closes).
    Disconnect,
    /// Close the window and end the app.
    Quit,
    /// Install the downloaded update and relaunch.
    Restart,
}

/// The question the unsaved-changes dialog asks: about these File tabs,
/// before `then`.
pub(super) struct Unsaved {
    pub(super) tabs: Vec<u64>,
    pub(super) then: AfterUnsaved,
}

impl Workspace {
    /// The Files view's tree, its entity made and wired up (from `new`).
    pub(super) fn new_file_tree(cx: &mut Context<Self>) -> Entity<FileTree> {
        let files = cx.new(FileTree::new);
        cx.observe(&files, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&files, |this, _, event: &FilesEvent, cx| match event {
            FilesEvent::Shown => this.sync_watches(cx),
        })
        .detach();
        files
    }

    // ---- the folder --------------------------------------------------------

    /// The folder of the current connection (`None` = not chosen, or no
    /// connection picked).
    pub(super) fn conn_folder(&self) -> Option<PathBuf> {
        let key = self.conn_key.as_deref()?;
        if key == session::ENV_CONN_KEY {
            return self.env_folder.clone();
        }
        self.settings
            .connections
            .iter()
            .find(|c| c.id == key)
            .map(|c| c.folder.trim())
            .filter(|f| !f.is_empty())
            .map(PathBuf::from)
    }

    /// Make `folder` the current connection's (saved with it).
    pub(super) fn set_conn_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(key) = self.conn_key.clone() else {
            return;
        };
        if key == session::ENV_CONN_KEY {
            self.env_folder = Some(folder.clone());
        } else if let Some(entry) = self.settings.connections.iter_mut().find(|c| c.id == key) {
            entry.folder = folder.to_string_lossy().into_owned();
            self.save_settings();
        } else {
            return;
        }
        self.status = format!("Folder: {}", folder.display());
        self.sync_file_root(cx);
        cx.notify();
    }

    /// The OS folder dialog; the folder picked becomes the connection's.
    pub(super) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if self.conn_key.is_none() || self.picking_folder {
            return;
        }
        self.picking_folder = true;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open folder".into()),
        });
        let key = self.conn_key.clone();
        cx.spawn(async move |this, cx| {
            let picked = picked.await;
            this.update(cx, |this, cx| {
                this.picking_folder = false;
                match picked {
                    // Meanwhile on another connection: not its folder.
                    Ok(Ok(Some(paths))) if this.conn_key == key => {
                        if let Some(path) = paths.into_iter().next() {
                            this.set_conn_folder(path, cx);
                        }
                    }
                    Ok(Err(e)) => this.status = format!("Couldn't open the folder dialog: {e}"),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// File → Open Folder… / the palette: choose the connection's folder,
    /// with the Files view showing.
    pub(super) fn open_folder(&mut self, cx: &mut Context<Self>) {
        if self.conn_key.is_none() {
            self.status = "Pick a connection first: each has its own folder".into();
        } else {
            self.sidebar = SidebarView::Files;
            self.choose_folder(cx);
        }
        cx.notify();
    }

    /// File → Save File / the palette: save the active File tab.
    pub(super) fn save_active_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_tab(cx) {
            Some(tab) if tab.doc().is_some() => {
                let id = tab.id;
                self.save_file(id, window, cx)
            }
            _ => self.status = "Not a file tab".into(),
        }
    }

    /// Show the schema tree or the files. Opening Files without a folder for
    /// this connection asks for one.
    pub(super) fn show_sidebar(&mut self, view: SidebarView, cx: &mut Context<Self>) {
        let changed = self.sidebar != view;
        self.sidebar = view;
        if view == SidebarView::Files {
            if self.conn_key.is_some() && self.conn_folder().is_none() {
                self.choose_folder(cx);
            } else if changed {
                self.refresh_files(cx);
            }
        }
        cx.notify();
    }

    /// The connection or its folder may have changed: the Files view, when it
    /// shows, follows (it catches up when it's shown next otherwise).
    pub(super) fn follow_conn_folder(&mut self, cx: &mut Context<Self>) {
        if self.sidebar == SidebarView::Files {
            self.sync_file_root(cx);
        }
    }

    /// Point the tree at the current connection's folder; nothing to do when
    /// it already is.
    pub(super) fn sync_file_root(&mut self, cx: &mut Context<Self>) {
        let want = self.conn_folder();
        if !self.files.update(cx, |f, cx| f.set_root(want, cx)) {
            return;
        }
        // The file being worked on, found in the new tree.
        if let Some(path) = self
            .active_tab(cx)
            .and_then(|t| t.file_path())
            .map(Path::to_path_buf)
        {
            self.reveal_file(&path, cx);
        }
    }

    /// List the folder and every open directory again.
    pub(super) fn refresh_files(&mut self, cx: &mut Context<Self>) {
        self.sync_file_root(cx);
        self.files.update(cx, |f, cx| f.refresh(cx));
    }

    /// Select `path`'s row in the Files view (see `FileTree::reveal`).
    pub(super) fn reveal_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.files.update(cx, |f, cx| f.reveal(path, cx));
    }

    // ---- the tree's keys and clicks ---------------------------------------

    /// Enter on the file tree: open the selected file and go to its editor;
    /// on a directory, open / close it.
    pub(super) fn open_selected_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.files.read(cx).selected_row(cx) {
            Some(FileMeta::File(path)) => {
                self.open_file_tab(path, window, cx);
                self.focus_editor(window, cx);
            }
            Some(FileMeta::Dir(dir)) => {
                let open = self.files.read(cx).expanded.contains(&dir);
                self.files.update(cx, |f, cx| f.expand(!open, cx));
            }
            Some(FileMeta::Failed { dir, .. }) => {
                self.files.update(cx, |f, cx| f.retry_dir(dir, cx));
            }
            _ => {}
        }
    }

    /// A click on a file's name: open it and keep the keyboard in the tree
    /// (as the schema tree does); a double click goes on into the editor.
    pub(super) fn click_tree_file(
        &mut self,
        path: PathBuf,
        double: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_tab(path, window, cx);
        if double {
            self.focus_editor(window, cx);
        } else {
            self.files.read(cx).focus.clone().focus(window, cx);
        }
    }

    /// Ctrl+Shift+B / the palette: the Files view, with the keyboard in it.
    pub(super) fn focus_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_sidebar(SidebarView::Files, cx);
        if self.files.read(cx).root.is_none() {
            return;
        }
        self.files.read(cx).focus.clone().focus(window, cx);
        self.files.update(cx, |f, cx| f.select_something(cx));
        cx.notify();
    }

    // ---- File tabs --------------------------------------------------------

    /// Open `path` in a File tab (or go to the one it is open in). Returns the
    /// tab's id.
    pub(super) fn open_file_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let found = self
            .all_tabs(cx)
            .position(|t| t.file_path() == Some(path.as_path()));
        if let Some(idx) = found {
            self.activate_tab(idx, window, cx);
            return self.tabs.get(idx).map(|t| t.read(cx).id);
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let tab = Tab::file(id, path, self.lsp_slot(cx), window, cx);
        self.add_tab(tab, cx);
        self.activate_tab(self.tabs.len() - 1, window, cx);
        self.load_file(id, window, cx);
        self.sync_watches(cx);
        Some(id)
    }

    /// Read a File tab's text off the UI thread into its editor.
    pub(super) fn load_file(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .tab(tab_id, cx)
            .and_then(|t| t.file_path())
            .map(Path::to_path_buf)
        else {
            return;
        };
        let max_mb = self.settings.max_file_mb;
        let read = cx.background_spawn(async move { read_text(&path, max_mb) });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| {
                this.file_loaded(tab_id, read, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn file_loaded(
        &mut self,
        tab_id: u64,
        read: Result<FileText, ReadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab(tab_id, cx) else {
            return;
        };
        match read {
            Ok(file) => {
                let Some(editor) = tab.editor().cloned() else {
                    return;
                };
                editor.update(cx, |e, cx| e.set_value(file.text.clone(), window, cx));
                let mut run = false;
                self.with_tab(tab_id, cx, |t| {
                    if let Some(doc) = t.doc_mut() {
                        doc.saved = Some(file.text);
                        doc.crlf = file.crlf;
                        doc.bom = file.bom;
                        doc.stat = file.stat;
                        doc.dirty = false;
                        run = std::mem::take(&mut doc.run_on_load);
                    }
                });
                if run {
                    self.run_file(tab_id, cx);
                }
            }
            Err(e) => {
                let path = tab.file_path().map(|p| p.display().to_string());
                self.remove_tabs(&[tab_id], cx);
                self.status = format!("Couldn't open {}: {e}", path.unwrap_or_default());
            }
        }
        cx.notify();
    }

    /// A File tab's editor changed: does it still match the disk?
    pub(super) fn file_changed(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(tab_id, cx) else {
            return;
        };
        let Some(saved) = tab.doc().and_then(|d| d.saved.as_deref()) else {
            return;
        };
        let dirty = tab
            .editor()
            .is_some_and(|e| e.read(cx).value().as_ref() != saved);
        let flipped = self.with_tab(tab_id, cx, |t| match t.doc_mut() {
            Some(doc) if doc.dirty != dirty => {
                doc.dirty = dirty;
                true
            }
            _ => false,
        });
        if flipped == Some(true) {
            cx.notify();
        }
    }

    /// Run a `.sql` file's whole text (the tree's "Run file").
    pub(super) fn run_file(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if self.refuse_if_running(tab_id, cx) {
            return;
        }
        let Some(tab) = self.tab(tab_id, cx).filter(|t| t.runs_sql()) else {
            return;
        };
        let Some(full) = tab.editor().map(|e| e.read(cx).value().to_string()) else {
            return;
        };
        let range = util::run_range(&full, 0..full.len(), 0);
        let stmt = full[range.clone()].to_string();
        if stmt.trim().is_empty() {
            self.status = "Nothing to run".into();
            cx.notify();
            return;
        }
        self.with_tab(tab_id, cx, |t| {
            if let Some(pane) = t.pane_mut() {
                pane.last_run = Some((stmt.clone(), range.start));
            }
        });
        self.run_new_query(tab_id, stmt, cx);
    }

    /// The tree's "Run file": open it, and run all of it once it's read.
    pub(super) fn run_file_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.open_file_tab(path, window, cx) else {
            return;
        };
        let loaded = self
            .tab(id, cx)
            .and_then(|t| t.doc())
            .is_some_and(|d| d.saved.is_some());
        if loaded {
            self.run_file(id, cx);
        } else {
            self.with_tab(id, cx, |t| {
                if let Some(doc) = t.doc_mut() {
                    doc.run_on_load = true;
                }
            });
        }
    }

    /// Write these File tabs' text to their files (off the UI thread), then do
    /// `then` — unless a write failed.
    pub(super) fn save_files(
        &mut self,
        ids: Vec<u64>,
        then: Option<AfterUnsaved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut writes = Vec::new();
        for id in ids {
            let Some(tab) = self.tab(id, cx) else {
                continue;
            };
            let Some(path) = tab.file_path().map(Path::to_path_buf) else {
                continue;
            };
            // Nothing read yet: nothing of ours to write.
            let Some(doc) = tab.doc().filter(|d| d.saved.is_some()) else {
                continue;
            };
            let Some(text) = tab.editor().map(|e| e.read(cx).value().to_string()) else {
                continue;
            };
            let bytes = encode_text(&text, doc.crlf, doc.bom);
            self.with_tab(id, cx, |t| {
                if let Some(doc) = t.doc_mut() {
                    doc.saving = true;
                }
            });
            writes.push((id, path, text, bytes));
        }
        if writes.is_empty() {
            if let Some(then) = then {
                self.run_after(then, window, cx);
            }
            return;
        }
        let written = cx.background_spawn(async move {
            writes
                .into_iter()
                .map(|(id, path, text, bytes)| {
                    // What it is on disk now: the watcher's echo of this write
                    // then finds nothing new.
                    let res = std::fs::write(&path, bytes)
                        .map(|()| std::fs::metadata(&path).ok().map(|m| tab::FileStat::of(&m)))
                        .map_err(|e| e.to_string());
                    (id, path, text, res)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = written.await;
            this.update_in(cx, |this, window, cx| {
                this.files_saved(done, then, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn files_saved(
        &mut self,
        done: Vec<Written>,
        then: Option<AfterUnsaved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut saved = Vec::new();
        let mut failed = Vec::new();
        for (id, path, text, res) in done {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let current = self
                .tab(id, cx)
                .and_then(|t| t.editor())
                .map(|e| e.read(cx).value().to_string());
            self.with_tab(id, cx, |t| {
                if let Some(doc) = t.doc_mut() {
                    doc.saving = false;
                    if let Ok(stat) = &res {
                        // Typed on while it was written: still changed.
                        doc.dirty = current.as_deref() != Some(text.as_str());
                        doc.saved = Some(text);
                        doc.stat = *stat;
                        // Ours is what's on disk now.
                        doc.disk_changed = false;
                        doc.missing = false;
                    }
                }
            });
            match res {
                Ok(_) => saved.push(name),
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }
        if failed.is_empty() {
            self.status = format!("Saved {}", saved.join(", "));
            if let Some(then) = then {
                self.run_after(then, window, cx);
            }
        } else {
            self.status = format!("Couldn't save {}", failed.join("; "));
        }
        cx.notify();
    }

    /// Ctrl+S / the Save button on a File tab.
    pub(super) fn save_file(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.save_files(vec![tab_id], None, window, cx);
    }

    // ---- changes on disk ---------------------------------------------------

    /// Start the watcher (`Workspace::new`; never under test — its events
    /// come from another thread, which the test scheduler refuses). Events
    /// are gathered for `WATCH_SETTLE`, then handled together.
    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn start_watcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (tx, rx) = flume::unbounded::<Vec<PathBuf>>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            // Reads (ours too: listing a directory opens it) and metadata
            // alone change nothing we show.
            if matches!(
                event.kind,
                notify::EventKind::Access(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Metadata(_))
            ) {
                return;
            }
            let _ = tx.send(event.paths);
        });
        match watcher {
            Ok(watcher) => {
                self.watch = Some(FsWatch {
                    watcher,
                    dirs: HashMap::new(),
                });
            }
            Err(e) => {
                log(format!("file watcher unavailable: {e}"));
                return;
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = rx.recv_async().await {
                cx.background_executor().timer(WATCH_SETTLE).await;
                let mut paths: Vec<PathBuf> = first;
                while let Ok(more) = rx.try_recv() {
                    paths.extend(more);
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    let Some(watch) = &this.watch else {
                        return;
                    };
                    let ours: HashSet<PathBuf> =
                        paths.iter().filter_map(|p| watch.ours(p)).collect();
                    if !ours.is_empty() {
                        this.disk_changed(&ours, window, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.sync_watches(cx);
    }

    /// Watch what needs watching now: the directories the tree shows and
    /// those of the open files.
    pub(super) fn sync_watches(&mut self, cx: &App) {
        if self.watch.is_none() {
            return;
        }
        let mut want: HashSet<PathBuf> = self.files.read(cx).shown_dirs().into_iter().collect();
        want.extend(
            self.all_tabs(cx)
                .filter_map(|t| t.file_path()?.parent())
                .map(Path::to_path_buf),
        );
        if let Some(watch) = &mut self.watch {
            watch.set(&want);
        }
    }

    /// `paths` changed on disk (the watcher; tests call it directly): list
    /// the directories the tree shows among them (or holding them) again, and
    /// read the open files among them again.
    pub(super) fn disk_changed(
        &mut self,
        paths: &HashSet<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.update(cx, |f, cx| f.relist(paths, cx));
        let ids: Vec<u64> = self
            .all_tabs(cx)
            .filter(|t| t.file_path().is_some_and(|p| paths.contains(p)))
            .map(|t| t.id)
            .collect();
        self.check_files(ids, true, window, cx);
    }

    /// The window is active again: anything may have changed meanwhile (and
    /// a watcher can miss events, e.g. on network drives). Files whose time
    /// and size are unchanged aren't read.
    pub(super) fn recheck_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar == SidebarView::Files {
            self.refresh_files(cx);
        }
        let ids = self
            .all_tabs(cx)
            .filter(|t| t.doc().is_some())
            .map(|t| t.id)
            .collect();
        self.check_files(ids, false, window, cx);
    }

    /// Read these File tabs' files again (off the UI thread) and take in what
    /// changed — `force`: even if their time and size look the same.
    pub(super) fn check_files(
        &mut self,
        ids: Vec<u64>,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let checks: Vec<(u64, PathBuf, Option<tab::FileStat>)> = ids
            .into_iter()
            .filter_map(|id| {
                let tab = self.tab(id, cx)?;
                // Still being read, or written: that will settle it.
                let doc = tab.doc().filter(|d| d.saved.is_some() && !d.saving)?;
                Some((id, tab.file_path()?.to_path_buf(), doc.stat))
            })
            .collect();
        if checks.is_empty() {
            return;
        }
        let max_mb = self.settings.max_file_mb;
        let read = cx.background_spawn(async move {
            checks
                .into_iter()
                .filter_map(|(id, path, stat)| {
                    if !force {
                        let now = std::fs::metadata(&path).ok().map(|m| tab::FileStat::of(&m));
                        if now.is_some() && now == stat {
                            return None;
                        }
                    }
                    Some((id, read_text(&path, max_mb)))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| {
                for (id, file) in read {
                    this.file_on_disk(id, file, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// A File tab's file as it is on disk now: taken in when the tab has no
    /// unsaved edits, else flagged (`disk_changed`, Reload).
    fn file_on_disk(
        &mut self,
        tab_id: u64,
        file: Result<FileText, ReadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab(tab_id, cx) else {
            return;
        };
        let Some(doc) = tab.doc().filter(|d| d.saved.is_some() && !d.saving) else {
            return;
        };
        let Some(editor) = tab.editor().cloned() else {
            return;
        };
        let (name, dirty) = (tab.title.clone(), doc.dirty);
        let same = |file: &FileText| doc.saved.as_deref() == Some(file.text.as_str());
        match file {
            Ok(file) if same(&file) => {
                self.with_tab(tab_id, cx, |t| {
                    if let Some(doc) = t.doc_mut() {
                        doc.stat = file.stat;
                        doc.missing = false;
                        doc.disk_changed = false;
                    }
                });
            }
            Ok(file) if !dirty => {
                editor.update(cx, |e, cx| e.set_value(file.text.clone(), window, cx));
                self.with_tab(tab_id, cx, |t| {
                    if let Some(doc) = t.doc_mut() {
                        doc.saved = Some(file.text);
                        doc.crlf = file.crlf;
                        doc.bom = file.bom;
                        doc.stat = file.stat;
                        doc.missing = false;
                        doc.disk_changed = false;
                    }
                });
                self.status = format!("{name} changed on disk: reloaded");
            }
            Ok(file) => {
                let news = self.with_tab(tab_id, cx, |t| {
                    let doc = t.doc_mut()?;
                    doc.stat = file.stat;
                    doc.missing = false;
                    Some(!std::mem::replace(&mut doc.disk_changed, true))
                });
                if news.flatten() == Some(true) {
                    self.status = format!("{name} changed on disk; your unsaved edits are kept");
                }
            }
            Err(ReadError::Missing) => {
                let news = self.with_tab(tab_id, cx, |t| {
                    let doc = t.doc_mut()?;
                    // Nothing to reload from any more.
                    doc.disk_changed = false;
                    let news = !doc.missing;
                    doc.missing = true;
                    doc.stat = None;
                    Some(news)
                });
                if news.flatten() == Some(true) {
                    self.status = format!("{name} was deleted on disk; Save writes it again");
                }
            }
            // Unreadable for now (too big, not text, locked): keep what we have.
            Err(ReadError::Other(e)) => {
                self.status = format!("{name} changed on disk but couldn't be read: {e}");
            }
        }
        cx.notify();
    }

    /// The "Changed on disk" badge's Reload: the disk's version replaces the
    /// tab's text, unsaved edits and all.
    pub(super) fn reload_file(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.with_tab(tab_id, cx, |t| {
            if let Some(doc) = t.doc_mut() {
                doc.dirty = false;
            }
        });
        self.check_files(vec![tab_id], true, window, cx);
    }

    // ---- unsaved changes ---------------------------------------------------

    /// Those of `ids` that are File tabs with unsaved changes.
    pub(super) fn dirty_files(&self, ids: &[u64], cx: &App) -> Vec<u64> {
        self.all_tabs(cx)
            .filter(|t| ids.contains(&t.id) && t.file_dirty())
            .map(|t| t.id)
            .collect()
    }

    /// Before a step that drops the tabs `ids`: when some hold unsaved file
    /// changes, ask (Save / Don't save / Cancel — the dialog then does `then`)
    /// and return true. False = nothing to lose, go ahead.
    pub(super) fn ask_unsaved(
        &mut self,
        ids: &[u64],
        then: AfterUnsaved,
        cx: &mut Context<Self>,
    ) -> bool {
        let tabs = self.dirty_files(ids, cx);
        if tabs.is_empty() {
            return false;
        }
        self.show_modal(Modal::ConfirmUnsaved(Unsaved { tabs, then }), cx);
        cx.notify();
        true
    }

    /// The dialog's Save: write them, then go on.
    pub(super) fn unsaved_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::ConfirmUnsaved(Unsaved { tabs, then })) = self.modal.take() else {
            return;
        };
        self.save_files(tabs, Some(then), window, cx);
    }

    /// The dialog's Don't save: go on, dropping the changes.
    pub(super) fn unsaved_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::ConfirmUnsaved(Unsaved { then, .. })) = self.modal.take() else {
            return;
        };
        self.run_after(then, window, cx);
    }

    /// Go on with a closing step once its questions are answered — unless
    /// it is one that ends the work still running (Quit, closing the window,
    /// a restart): that is asked about last.
    pub(super) fn run_after(
        &mut self,
        then: AfterUnsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.ask_interrupts(&then, cx) {
            self.finish_closing(then, window, cx);
        }
    }

    /// The closing step itself, every question answered.
    pub(super) fn finish_closing(
        &mut self,
        then: AfterUnsaved,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match then {
            AfterUnsaved::CloseTabs(ids) => {
                self.remove_tabs(&ids, cx);
                if let Some(idx) = self.active {
                    self.activate_tab(idx, window, cx);
                }
            }
            AfterUnsaved::Connect { cfg, key } => self.switch_connection_now(*cfg, key, cx),
            AfterUnsaved::CloseWindow => self.close_window_now(window, cx),
            AfterUnsaved::Disconnect => self.disconnect_now(cx),
            AfterUnsaved::Quit => self.quit_now(window, cx),
            AfterUnsaved::Restart => self.install_and_restart(window, cx),
        }
    }

    /// What quitting, closing the window or restarting would cut short — an
    /// open transaction (rolled back), a running query, changes being
    /// applied. One line per tab.
    pub(super) fn closing_interrupts(&self, cx: &App) -> Vec<String> {
        self.all_tabs(cx)
            .filter_map(|t| {
                let mut what = Vec::new();
                if t.in_transaction {
                    what.push("an open transaction");
                }
                if t.applying.is_some() {
                    what.push("changes being applied");
                } else if t.running {
                    what.push("a running query");
                }
                (!what.is_empty()).then(|| format!("“{}”: {}", t.title, what.join(", ")))
            })
            .collect()
    }

    /// Before quitting, closing the window or restarting: when that would end
    /// an open transaction or a running query, ask (`ConfirmInterrupt`) and
    /// return true. Other closing steps don't ask this.
    pub(super) fn ask_interrupts(&mut self, then: &AfterUnsaved, cx: &mut Context<Self>) -> bool {
        let ends_the_app = matches!(
            then,
            AfterUnsaved::Quit | AfterUnsaved::CloseWindow | AfterUnsaved::Restart
        );
        if !ends_the_app || self.closing_interrupts(cx).is_empty() {
            return false;
        }
        self.show_modal(Modal::ConfirmInterrupt(then.clone()), cx);
        true
    }

    /// The dialog's Quit / Close / Restart: do it.
    pub(super) fn confirm_interrupt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::ConfirmInterrupt(then)) = self.modal.take() else {
            return;
        };
        cx.notify();
        self.finish_closing(then, window, cx);
    }

    /// The window is closing (its × or the OS's): true = go ahead; false =
    /// the unsaved-changes question is up, and closes it once answered.
    pub(super) fn request_close_window(&mut self, cx: &mut Context<Self>) -> bool {
        let all: Vec<u64> = self.all_tabs(cx).map(|t| t.id).collect();
        !self.ask_before_closing(&all, AfterUnsaved::CloseWindow, cx)
    }

    /// Before a step that closes the tabs `ids` (closing them, the window,
    /// quitting, restarting, switching or closing the connection): ask about
    /// their staged changes (`discard.rs`), then their unsaved files, then —
    /// when the app ends — what is still running. True = asked: the dialogs
    /// do `then` once answered. False = nothing to lose, go ahead.
    pub(super) fn ask_before_closing(
        &mut self,
        ids: &[u64],
        then: AfterUnsaved,
        cx: &mut Context<Self>,
    ) -> bool {
        let close = discard::AfterDiscard::Close {
            ids: ids.to_vec(),
            then: then.clone(),
        };
        self.ask_discard(ids, close, cx)
            || self.ask_unsaved(ids, then.clone(), cx)
            || self.ask_interrupts(&then, cx)
    }

    /// Close the window now: what the close paths keep (geometry, tabs,
    /// scratch, a downloaded update), then remove it.
    pub(super) fn close_window_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_window_geometry(window);
        self.flush_session(cx);
        self.install_on_quit(cx);
        session::store::flush_scratch();
        window.remove_window();
    }

    /// Quit (Ctrl+Q / Cmd+Q, the menus, the palette): what the window's ×
    /// does — ask about unsaved files, keep the window's state — then end the
    /// app (on macOS it would otherwise run on without a window).
    pub(super) fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all: Vec<u64> = self.all_tabs(cx).map(|t| t.id).collect();
        if !self.ask_before_closing(&all, AfterUnsaved::Quit, cx) {
            self.quit_now(window, cx);
        }
    }

    fn quit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_window_now(window, cx);
        cx.quit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// A fresh directory under the system temp dir (removed by the caller).
    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "skimrow-files-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(name: &str, dir: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            dir,
        }
    }

    #[test]
    fn listing_puts_directories_first_and_hides_vcs() {
        let dir = temp("list");
        std::fs::create_dir_all(dir.join("migrations")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("b.sql"), "").unwrap();
        std::fs::write(dir.join("A.sql"), "").unwrap();
        std::fs::write(dir.join(".env"), "").unwrap();
        let names: Vec<_> = list_dir(&dir)
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.dir))
            .collect();
        assert_eq!(
            names,
            [
                ("migrations".to_string(), true),
                (".env".to_string(), false),
                ("A.sql".to_string(), false),
                ("b.sql".to_string(), false),
            ]
        );
        assert!(list_dir(&dir.join("nope")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_lists_lazily_with_stand_in_rows() {
        let root = PathBuf::from("/p");
        let mut dirs = HashMap::new();
        dirs.insert(
            root.clone(),
            vec![entry("a", true), entry("e", true), entry("x.sql", false)],
        );
        dirs.insert(root.join("e"), Vec::new());
        let mut expanded = HashSet::new();
        expanded.insert(root.join("e"));
        let mut failed = HashMap::new();
        let (items, meta) = build_file_tree(&root, &dirs, &expanded, &failed);
        assert_eq!(items.len(), 3);
        // Not listed yet: a chevron (a stand-in child), closed.
        assert!(items[0].is_folder() && !items[0].is_expanded());
        assert_eq!(meta[&items[0].children[0].id], FileMeta::Loading);
        // Listed and empty, open.
        assert!(items[1].is_expanded());
        assert_eq!(meta[&items[1].children[0].id], FileMeta::Empty);
        assert_eq!(meta[&items[2].id], FileMeta::File(root.join("x.sql")));
        assert_eq!(meta[&items[0].id], FileMeta::Dir(root.join("a")));

        failed.insert(root.join("a"), "denied".to_string());
        let (items, meta) = build_file_tree(&root, &dirs, &expanded, &failed);
        assert!(matches!(
            &meta[&items[0].children[0].id],
            FileMeta::Failed { message, .. } if message == "denied"
        ));
        assert_eq!(
            open_dirs(&root, &dirs, &expanded),
            [root.clone(), root.join("e")]
        );
    }

    #[test]
    fn line_ends_and_bom_survive_a_round_trip() {
        let file = FileText::decode("\u{feff}select 1;\r\nselect 2;\r\n");
        assert_eq!(file.text, "select 1;\nselect 2;\n");
        assert!(file.crlf && file.bom);
        assert_eq!(
            encode_text(&file.text, file.crlf, file.bom),
            "\u{feff}select 1;\r\nselect 2;\r\n"
        );
        let plain = FileText::decode("a\nb");
        assert!(!plain.crlf && !plain.bom);
        assert_eq!(encode_text("a\nb\n", false, false), "a\nb\n");
    }

    #[test]
    fn non_text_and_huge_files_are_refused() {
        let dir = temp("refuse");
        std::fs::write(dir.join("bin"), [0xff, 0xfe, 0x00, 0x81]).unwrap();
        let err = read_text(&dir.join("bin"), 8).unwrap_err().to_string();
        assert!(err.contains("UTF-8"), "{err}");
        // Over the limit Settings gives (MB).
        std::fs::write(dir.join("big.sql"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
        let err = read_text(&dir.join("big.sql"), 1).unwrap_err().to_string();
        assert!(err.contains("limit is 1 MB"), "{err}");
        assert!(read_text(&dir.join("big.sql"), 2).is_ok());
        assert_eq!(read_text(&dir.join("nope"), 8), Err(ReadError::Missing));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The watcher maps its events back to our paths, also from a directory's
    /// canonical form, and watches exactly what it is given.
    #[test]
    fn watcher_names_events_our_way() {
        let dir = temp("watch");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let mut watch = FsWatch {
            watcher: notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).unwrap(),
            dirs: HashMap::new(),
        };
        let want: HashSet<PathBuf> = [dir.clone(), dir.join("sub"), dir.join("gone")].into();
        watch.set(&want);
        // A directory that isn't there can't be watched (and isn't kept).
        assert_eq!(watch.dirs.len(), 2);
        assert_eq!(watch.ours(&dir.join("a.sql")), Some(dir.join("a.sql")));
        assert_eq!(watch.ours(&dir.join("sub")), Some(dir.join("sub")));
        let canon = std::fs::canonicalize(&dir).unwrap();
        assert_eq!(watch.ours(&canon.join("a.sql")), Some(dir.join("a.sql")));
        assert_eq!(watch.ours(Path::new("/elsewhere/x")), None);
        watch.set(&[dir.clone()].into());
        assert_eq!(watch.dirs.len(), 1);
        assert_eq!(watch.ours(&dir.join("sub").join("x")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A workspace on the env connection (key `env`), sidebar on Files.
    fn env_workspace(cx: &mut TestAppContext) -> gpui::WindowHandle<Workspace> {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, _| {
                ws.conn_key = Some(session::ENV_CONN_KEY.into());
            })
            .unwrap();
        window
    }

    #[gpui::test]
    fn opening_files_without_a_folder_asks_for_one(cx: &mut TestAppContext) {
        let root = temp("ask");
        std::fs::write(root.join("q.sql"), "select 1;").unwrap();
        let window = env_workspace(cx);
        window
            .update(cx, |ws, _, cx| ws.show_sidebar(SidebarView::Files, cx))
            .unwrap();
        assert!(cx.did_prompt_for_paths());
        let picked = root.clone();
        cx.simulate_path_prompt_response(move |opts| {
            assert!(opts.directories && !opts.files);
            Some(vec![picked])
        });
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.files.read(cx).root.as_deref(), Some(root.as_path()));
                assert_eq!(ws.files.read(cx).items.len(), 1);
                assert_eq!(ws.files.read(cx).items[0].label.as_ref(), "q.sql");
            })
            .unwrap();
        // Chosen: showing the view again doesn't ask.
        window
            .update(cx, |ws, _, cx| {
                ws.show_sidebar(SidebarView::Schema, cx);
                ws.show_sidebar(SidebarView::Files, cx);
            })
            .unwrap();
        assert!(!cx.did_prompt_for_paths());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn the_folder_belongs_to_the_connection(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                for (id, folder) in [("a", "/srv/a"), ("b", "")] {
                    ws.settings.connections.push(ConnectionEntry {
                        id: id.into(),
                        name: id.into(),
                        host: "h".into(),
                        port: 5432,
                        dbname: "d".into(),
                        user: "u".into(),
                        ssl_mode: "prefer".into(),
                        params: Vec::new(),
                        init_sql: String::new(),
                        ssh: None,
                        folder: folder.into(),
                    });
                }
                ws.conn_key = Some("a".into());
                assert_eq!(ws.conn_folder(), Some(PathBuf::from("/srv/a")));
                ws.conn_key = Some("b".into());
                assert_eq!(ws.conn_folder(), None);
                ws.set_conn_folder(PathBuf::from("/srv/b"), cx);
                assert_eq!(ws.settings.connections[1].folder, "/srv/b");
                assert_eq!(ws.files.read(cx).root.as_deref(), Some(Path::new("/srv/b")));
                // No connection picked: no folder, and nothing to set it on.
                ws.conn_key = None;
                assert_eq!(ws.conn_folder(), None);
            })
            .unwrap();
    }

    /// Open `name` (written with `text`) from a fresh folder; returns the
    /// folder and the tab id once its text is in.
    fn open_file(
        cx: &mut TestAppContext,
        window: gpui::WindowHandle<Workspace>,
        tag: &str,
        name: &str,
        text: &str,
    ) -> (PathBuf, u64) {
        let root = temp(tag);
        std::fs::write(root.join(name), text).unwrap();
        let id = window
            .update(cx, |ws, window, cx| {
                ws.env_folder = Some(root.clone());
                ws.open_file_tab(root.join(name), window, cx).unwrap()
            })
            .unwrap();
        cx.run_until_parked();
        (root, id)
    }

    /// Replace tab `id`'s text, as typing would. Its change reaches the
    /// workspace once the update is over, so check the outcome in the next.
    fn type_text(
        cx: &mut TestAppContext,
        window: gpui::WindowHandle<Workspace>,
        id: u64,
        text: &'static str,
    ) {
        window
            .update(cx, |ws, window, cx| {
                let editor = ws.tab(id, cx).unwrap().editor().unwrap().clone();
                editor.update(cx, |e, cx| e.replace_all(text, window, cx));
            })
            .unwrap();
    }

    fn dirty(cx: &mut TestAppContext, window: gpui::WindowHandle<Workspace>, id: u64) -> bool {
        window
            .update(cx, |ws, _, cx| ws.tab(id, cx).unwrap().file_dirty())
            .unwrap()
    }

    #[gpui::test]
    fn a_file_opens_edits_and_saves(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "save", "q.sql", "select 1;\r\n");
        let path = root.join("q.sql");
        window
            .update(cx, |ws, window, cx| {
                let tab = ws.tab(id, cx).unwrap();
                assert_eq!(tab.title, "q.sql");
                assert!(tab.runs_sql());
                assert_eq!(
                    tab.editor().unwrap().read(cx).value().as_ref(),
                    "select 1;\n"
                );
                assert!(!tab.file_dirty());
                // Opening it again goes to the same tab.
                assert_eq!(ws.open_file_tab(path.clone(), window, cx), Some(id));
                assert_eq!(ws.tabs.len(), 1);
            })
            .unwrap();
        type_text(cx, window, id, "select 2;\n");
        assert!(dirty(cx, window, id));
        // Typed back as it was: clean again.
        type_text(cx, window, id, "select 1;\n");
        assert!(!dirty(cx, window, id));
        type_text(cx, window, id, "select 2;\n");
        window
            .update(cx, |ws, window, cx| ws.apply_active(window, cx))
            .unwrap();
        cx.run_until_parked();
        // Written back with the file's own CRLF line ends.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "select 2;\r\n");
        assert!(!dirty(cx, window, id));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn closing_a_changed_file_asks_first(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "close", "notes.txt", "a");
        type_text(cx, window, id, "b");
        window
            .update(cx, |ws, window, cx| {
                assert!(!ws.tab(id, cx).unwrap().runs_sql());
                ws.close_tab(id, cx);
                // Still open, the question is up.
                assert!(ws.tab(id, cx).is_some());
                assert!(matches!(ws.modal, Some(Modal::ConfirmUnsaved(_))));
                ws.unsaved_discard(window, cx);
                assert!(ws.tab(id, cx).is_none());
                assert!(!ws.modal_open());
            })
            .unwrap();
        // Not written.
        assert_eq!(
            std::fs::read_to_string(root.join("notes.txt")).unwrap(),
            "a"
        );

        // Save in the dialog: written, then closed.
        let (root2, id) = open_file(cx, window, "close2", "n.sql", "x");
        type_text(cx, window, id, "y");
        window
            .update(cx, |ws, window, cx| {
                ws.close_all_tabs(cx);
                assert!(matches!(ws.modal, Some(Modal::ConfirmUnsaved(_))));
                ws.unsaved_save(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(root2.join("n.sql")).unwrap(), "y");
        window
            .update(cx, |ws, _, _| assert!(ws.tabs.is_empty()))
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    /// Disconnect and Quit close every tab too: changed files are asked
    /// about first.
    #[gpui::test]
    fn disconnect_and_quit_ask_about_changed_files(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "disconnect", "q.sql", "a");
        type_text(cx, window, id, "b");
        window
            .update(cx, |ws, window, cx| {
                ws.connection.update(cx, |c, _| c.conn = Some(1));
                ws.disconnect(cx);
                assert_eq!(ws.conn(cx), Some(1), "nothing closed yet");
                assert!(matches!(ws.modal, Some(Modal::ConfirmUnsaved(_))));
                ws.unsaved_discard(window, cx);
                assert_eq!(ws.conn(cx), None);
                assert!(ws.tabs.is_empty());
            })
            .unwrap();
        let (root2, id) = open_file(cx, window, "quit", "q.sql", "a");
        type_text(cx, window, id, "b");
        window
            .update(cx, |ws, window, cx| {
                ws.quit(window, cx);
                assert!(matches!(
                    &ws.modal,
                    Some(Modal::ConfirmUnsaved(u)) if matches!(u.then, AfterUnsaved::Quit)
                ));
                ws.close_modal(cx);
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    /// Quitting or closing the window with an open transaction or a running
    /// query asks first (they'd be rolled back / stopped); Cancel keeps the
    /// window, the button goes on with the step. Closing a tab doesn't ask.
    #[gpui::test]
    fn quitting_or_closing_asks_about_running_work(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                ws.with_tab(id, cx, |t| t.in_transaction = true);
                assert_eq!(ws.closing_interrupts(cx).len(), 1);

                ws.quit(window, cx);
                assert!(matches!(
                    ws.modal,
                    Some(Modal::ConfirmInterrupt(AfterUnsaved::Quit))
                ));
                ws.close_modal(cx);

                assert!(!ws.request_close_window(cx), "the window stays, asking");
                assert!(matches!(
                    ws.modal,
                    Some(Modal::ConfirmInterrupt(AfterUnsaved::CloseWindow))
                ));
                ws.close_modal(cx);

                // Nothing running: no question.
                ws.with_tab(id, cx, |t| t.in_transaction = false);
                assert!(ws.closing_interrupts(cx).is_empty());
                assert!(ws.request_close_window(cx));
                ws.with_tab(id, cx, |t| t.running = true);
                assert!(!ws.request_close_window(cx));
                ws.close_modal(cx);

                // Closing the tab itself isn't asked about here.
                ws.close_tab(id, cx);
                assert!(ws.modal.is_none() && ws.tabs.is_empty());
            })
            .unwrap();
    }

    /// The question's Close closes the window.
    #[gpui::test]
    fn closing_anyway_closes_the_window(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                ws.with_tab(id, cx, |t| t.in_transaction = true);
                assert!(!ws.request_close_window(cx));
                ws.confirm_interrupt(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            window.update(cx, |_, _, _| ()).is_err(),
            "the window is gone"
        );
    }

    #[gpui::test]
    fn switching_connections_asks_about_changed_files(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "switch", "q.sql", "a");
        type_text(cx, window, id, "b");
        window
            .update(cx, |ws, _, cx| {
                let cfg = ConnectionConfig::new("other", "h", "u", "d");
                ws.switch_connection(cfg, Some("other".into()), cx);
                // Nothing switched yet.
                assert_eq!(ws.conn_key.as_deref(), Some(session::ENV_CONN_KEY));
                assert!(matches!(ws.modal, Some(Modal::ConfirmUnsaved(_))));
                // Cancel (Esc / the backdrop): nothing happens at all.
                ws.close_modal(cx);
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert!(!matches!(ws.modal, Some(Modal::ConfirmUnsaved(_))));
                assert!(ws.tab(id, cx).is_some_and(|t| t.file_dirty()));
                assert_eq!(ws.conn_key.as_deref(), Some(session::ENV_CONN_KEY));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn file_tabs_are_saved_and_restored_with_the_connection(cx: &mut TestAppContext) {
        let root = temp("session");
        std::fs::write(root.join("a.sql"), "select 'a';").unwrap();
        std::fs::write(root.join("b.sql"), "select 'b';").unwrap();
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.conn_key = Some("conn-f".into());
                ws.session_ready = true;
                ws.open_file_tab(root.join("a.sql"), window, cx);
                let saved = ws.snapshot_session(cx);
                assert_eq!(
                    saved.tabs[0].kind,
                    skimrow_config::SavedTabKind::File {
                        path: root.join("a.sql").to_string_lossy().into_owned()
                    }
                );
                // Away (A's set is saved, its tabs close) and back again.
                let cfg = ConnectionConfig::new("f", "127.0.0.1", "d", "u");
                ws.switch_connection(cfg, Some("conn-f".into()), cx);
                assert!(ws.tabs.is_empty());
            })
            .unwrap();
        // While it connects, b.sql is opened and changed: restoring the saved
        // set must keep it (and its changes), in front.
        let b = window
            .update(cx, |ws, window, cx| {
                ws.open_file_tab(root.join("b.sql"), window, cx).unwrap()
            })
            .unwrap();
        cx.run_until_parked();
        type_text(cx, window, b, "select 'B';");
        window
            .update(cx, |ws, window, cx| ws.restore_session(window, cx))
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let titles: Vec<_> = ws.all_tabs(cx).map(|t| t.title.as_str()).collect();
                assert_eq!(titles, ["a.sql", "b.sql"]);
                assert_eq!(
                    ws.tabs[0]
                        .read(cx)
                        .editor()
                        .unwrap()
                        .read(cx)
                        .value()
                        .as_ref(),
                    "select 'a';"
                );
                assert!(!ws.tabs[0].read(cx).file_dirty());
                assert!(ws.tabs[1].read(cx).file_dirty());
                assert_eq!(ws.active_id(cx), Some(b));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn enter_in_the_tree_opens_the_file(cx: &mut TestAppContext) {
        let root = temp("enter");
        std::fs::write(root.join("only.sql"), "select 1;").unwrap();
        let window = env_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                ws.env_folder = Some(root.clone());
                ws.show_sidebar(SidebarView::Files, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                // The tree keys act on the tree that shows.
                ws.tree_move(TreeMove::First, cx);
                ws.open_selected_tree_node(window, cx);
                assert_eq!(ws.active_tab(cx).unwrap().title, "only.sql");
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let tab = ws.active_tab(cx).unwrap();
                assert_eq!(tab.editor().unwrap().read(cx).value().as_ref(), "select 1;");
                // Its row is the selected one.
                assert_eq!(ws.files.read(cx).sel, Some(path_id(&root.join("only.sql"))));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Ctrl+Shift+B before the folder is listed: the keyboard lands on the
    /// first entry once it is — not on the "loading…" row, which goes, which
    /// left nothing selected and the arrows dead.
    #[gpui::test]
    fn the_keyboard_waits_for_the_listing(cx: &mut TestAppContext) {
        let root = temp("first-open");
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("a.sql"), "select 1;").unwrap();
        let window = env_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.env_folder = Some(root.clone());
                ws.focus_files(window, cx);
                let files = ws.files.read(cx);
                assert!(files.loading(), "listed off the UI thread");
                assert!(files.state.read(cx).selected_index().is_none());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.files.read(cx).sel, Some(path_id(&root.join("sub"))));
                // So the arrows work at once.
                ws.tree_expand(true, cx);
                assert!(ws.files.read(cx).expanded.contains(&root.join("sub")));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tell the workspace `paths` changed on disk, as the watcher would.
    fn on_disk(cx: &mut TestAppContext, window: gpui::WindowHandle<Workspace>, paths: &[PathBuf]) {
        let paths: HashSet<PathBuf> = paths.iter().cloned().collect();
        window
            .update(cx, |ws, window, cx| ws.disk_changed(&paths, window, cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn text(cx: &mut TestAppContext, window: gpui::WindowHandle<Workspace>, id: u64) -> String {
        window
            .update(cx, |ws, _, cx| {
                ws.tab(id, cx)
                    .unwrap()
                    .editor()
                    .unwrap()
                    .read(cx)
                    .value()
                    .to_string()
            })
            .unwrap()
    }

    fn doc_flags(
        cx: &mut TestAppContext,
        window: gpui::WindowHandle<Workspace>,
        id: u64,
    ) -> (bool, bool, bool) {
        window
            .update(cx, |ws, _, cx| {
                let doc = ws.tab(id, cx).unwrap().doc().unwrap();
                (doc.dirty, doc.disk_changed, doc.missing)
            })
            .unwrap()
    }

    #[gpui::test]
    fn a_file_changed_on_disk_reloads_unless_edited(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "reload", "q.sql", "select 1;");
        let path = root.join("q.sql");

        // No unsaved edits: the tab takes the new text.
        std::fs::write(&path, "select 2;").unwrap();
        on_disk(cx, window, std::slice::from_ref(&path));
        assert_eq!(text(cx, window, id), "select 2;");
        assert_eq!(doc_flags(cx, window, id), (false, false, false));

        // Unsaved edits are kept; the tab says the disk moved on.
        type_text(cx, window, id, "select 'mine';");
        std::fs::write(&path, "select 3;").unwrap();
        on_disk(cx, window, std::slice::from_ref(&path));
        assert_eq!(text(cx, window, id), "select 'mine';");
        assert_eq!(doc_flags(cx, window, id), (true, true, false));

        // Reload: the disk's version, edits gone.
        window
            .update(cx, |ws, window, cx| ws.reload_file(id, window, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(text(cx, window, id), "select 3;");
        assert_eq!(doc_flags(cx, window, id), (false, false, false));

        // Our own save echoes back from the watcher: nothing to take in.
        type_text(cx, window, id, "select 4;");
        window
            .update(cx, |ws, window, cx| ws.apply_active(window, cx))
            .unwrap();
        cx.run_until_parked();
        on_disk(cx, window, std::slice::from_ref(&path));
        assert_eq!(text(cx, window, id), "select 4;");
        assert_eq!(doc_flags(cx, window, id), (false, false, false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn a_deleted_file_is_written_again_by_save(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "deleted", "q.sql", "select 1;");
        let path = root.join("q.sql");
        std::fs::remove_file(&path).unwrap();
        on_disk(cx, window, std::slice::from_ref(&path));
        // Still open with its text; Save (Ctrl+S) has something to do.
        assert_eq!(text(cx, window, id), "select 1;");
        assert_eq!(doc_flags(cx, window, id), (false, false, true));
        window
            .update(cx, |ws, window, cx| {
                assert!(ws.tab(id, cx).unwrap().file_needs_save());
                ws.apply_active(window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "select 1;");
        assert_eq!(doc_flags(cx, window, id), (false, false, false));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn the_tree_follows_the_disk(cx: &mut TestAppContext) {
        let root = temp("tree-follows");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.sql"), "").unwrap();
        let window = env_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                ws.env_folder = Some(root.clone());
                ws.show_sidebar(SidebarView::Files, cx);
            })
            .unwrap();
        cx.run_until_parked();
        let labels = |cx: &mut TestAppContext| {
            window
                .update(cx, |ws, _, cx| {
                    flatten(&ws.files.read(cx).items)
                        .iter()
                        .map(|n| ws.files.read(cx).meta.get(&n.id).cloned())
                        .filter_map(|m| match m {
                            Some(FileMeta::Dir(p) | FileMeta::File(p)) => {
                                Some(relative_to(&p, &root).unwrap().display().to_string())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        assert_eq!(labels(cx), ["sub", "a.sql"]);
        // A file added at the top, one removed.
        std::fs::write(root.join("b.sql"), "").unwrap();
        std::fs::remove_file(root.join("a.sql")).unwrap();
        on_disk(cx, window, &[root.join("b.sql"), root.join("a.sql")]);
        assert_eq!(labels(cx), ["sub", "b.sql"]);
        // Inside an open directory; a closed one isn't listed (it is when
        // opened).
        window
            .update(cx, |ws, _, cx| {
                ws.files.update(cx, |f, cx| f.step(TreeMove::First, cx));
                ws.files.update(cx, |f, cx| f.expand(true, cx));
            })
            .unwrap();
        cx.run_until_parked();
        std::fs::write(root.join("sub").join("c.sql"), "").unwrap();
        on_disk(cx, window, &[root.join("sub").join("c.sql")]);
        let sub_c = Path::new("sub").join("c.sql").display().to_string();
        assert_eq!(labels(cx), ["sub".to_string(), sub_c, "b.sql".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn coming_back_to_the_window_finds_changes(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let (root, id) = open_file(cx, window, "recheck", "q.sql", "select 1;");
        std::fs::write(root.join("q.sql"), "select 22;").unwrap();
        window
            .update(cx, |ws, window, cx| ws.recheck_disk(window, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(text(cx, window, id), "select 22;");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn the_size_limit_comes_from_settings(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let root = temp("limit");
        std::fs::write(root.join("big.sql"), vec![b'-'; 2 * 1024 * 1024]).unwrap();
        window
            .update(cx, |ws, window, cx| {
                ws.set_max_file_mb(1, cx);
                ws.open_file_tab(root.join("big.sql"), window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, window, cx| {
                assert!(ws.tabs.is_empty());
                assert!(ws.status.contains("limit is 1 MB"), "{}", ws.status);
                // Out of range is clamped.
                ws.set_max_file_mb(0, cx);
                assert_eq!(ws.settings.max_file_mb, 1);
                ws.set_max_file_mb(4, cx);
                ws.open_file_tab(root.join("big.sql"), window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, _| assert_eq!(ws.tabs.len(), 1))
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn unreadable_files_close_their_tab(cx: &mut TestAppContext) {
        let window = env_workspace(cx);
        let root = temp("unreadable");
        std::fs::write(root.join("blob.bin"), [0xff, 0x00, 0xfe]).unwrap();
        window
            .update(cx, |ws, window, cx| {
                ws.open_file_tab(root.join("blob.bin"), window, cx);
                assert_eq!(ws.tabs.len(), 1);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, _| {
                assert!(ws.tabs.is_empty());
                assert!(ws.status.contains("UTF-8"), "{}", ws.status);
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui::test]
    fn expanding_a_directory_lists_it(cx: &mut TestAppContext) {
        let root = temp("expand");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("inner.sql"), "").unwrap();
        let window = env_workspace(cx);
        window
            .update(cx, |ws, _, cx| {
                ws.env_folder = Some(root.clone());
                ws.show_sidebar(SidebarView::Files, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                assert_eq!(ws.files.read(cx).items.len(), 1);
                ws.files.update(cx, |f, cx| f.step(TreeMove::First, cx));
                ws.files.update(cx, |f, cx| f.expand(true, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |ws, _, cx| {
                let sub = &ws.files.read(cx).items[0];
                assert!(sub.is_expanded());
                assert_eq!(sub.children[0].label.as_ref(), "inner.sql");
                // Left: closed again.
                ws.files.update(cx, |f, cx| f.expand(false, cx));
                assert!(!ws.files.read(cx).items[0].is_expanded());
                assert!(!ws.files.read(cx).expanded.contains(&root.join("sub")));
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
