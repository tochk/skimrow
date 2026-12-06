//! skimrow settings: a JSON file (Zed-style) of saved connections, theme and
//! preferences, stored in the OS config directory, plus each connection's
//! saved tabs and scratch query (`tabs.rs`).
//!
//! Passwords are intentionally not stored here — they live in the OS keychain
//! (`secret.rs`), or come from an environment variable for the dev connection.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub mod secret;
mod tabs;

pub use tabs::{
    load_scratch_for, load_tabs, load_tabs_from, save_scratch_for, save_tabs, save_tabs_to,
    scratch_path_for, tabs_path, SavedTab, SavedTabKind, SavedTabs, TABS_VERSION,
};

/// The app's name: its config directory and keychain service.
pub(crate) const APP_NAME: &str = "skimrow";
/// The name it had before (zdb). Its config directory and keychain entries are
/// carried over: [`migrate_legacy_config`], [`secret::get_password`].
pub(crate) const LEGACY_NAME: &str = "zdb";

/// The OS config directory of the app (`~/.config/skimrow`,
/// `%APPDATA%\skimrow\config`, `~/Library/Application Support/skimrow`).
pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", APP_NAME).map(|d| d.config_dir().to_path_buf())
}

/// The OS cache directory of the app (`~/.cache/skimrow`,
/// `%LOCALAPPDATA%\skimrow\cache`, `~/Library/Caches/skimrow`): downloaded
/// updates.
pub fn cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", APP_NAME).map(|d| d.cache_dir().to_path_buf())
}

/// Move the pre-rename config directory (settings, saved tabs, scratch, trusted
/// host keys) to the new one, once: only while the new one doesn't exist yet.
/// Called at startup by the app ONLY — never from the path helpers, which tests
/// reach. Returns the new directory when something was moved.
pub fn migrate_legacy_config() -> Option<PathBuf> {
    let old = directories::ProjectDirs::from("", "", LEGACY_NAME)?;
    let new = config_dir()?;
    match migrate_dir(old.config_dir(), &new) {
        Ok(true) => Some(new),
        Ok(false) => None,
        Err(e) => {
            eprintln!(
                "could not move {} to {}: {e}",
                old.config_dir().display(),
                new.display()
            );
            None
        }
    }
}

/// Rename `old` to `new` when `old` exists and `new` doesn't. On Windows the
/// config dir is `<app>\config`, so an `old` parent named after the old app is
/// removed too if that left it empty.
fn migrate_dir(old: &Path, new: &Path) -> std::io::Result<bool> {
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(old, new)?;
    if let Some(parent) = old.parent() {
        if parent.file_name().is_some_and(|n| n == LEGACY_NAME) {
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub connections: Vec<ConnectionEntry>,
    pub theme: Theme,
    /// Last window geometry, restored on the next launch. `None` until the app
    /// has been closed once.
    pub window: Option<WindowState>,
    /// Esc in a cell editor stages the edit (like Enter) instead of discarding it.
    pub esc_saves_edit: bool,
    /// Vim-style navigation keys (`hjkl`, `gg`/`G`, …) in the grid and schema tree.
    pub vim_navigation: bool,
    /// Reopen each connection's tabs (see `tabs.rs`) when connecting to it.
    pub restore_tabs: bool,
    /// Most Postgres connections the app opens per database for running
    /// queries (its connection pool). A tab inside a transaction holds one
    /// more until it ends.
    pub pool_size: usize,
    /// Longest opening a database connection may take, in seconds (SSH
    /// tunnel, TCP, TLS, login, init SQL together); 0 = no limit.
    pub connect_timeout_secs: u64,
    /// A click on a running query's loader asks before cancelling it.
    pub confirm_query_cancel: bool,
    /// Bottom-panel visibility, toggled from the status bar.
    pub show_query_log: bool,
    pub show_messages: bool,
    /// The format the toolbar's Export button saves in.
    pub export_format: ExportFormat,
    /// Applying staged edits first shows their statements for review.
    pub confirm_apply: bool,
    /// Ask before an action drops a tab's staged edits: Refresh, Run, a
    /// filter, a header sort and the pager read the rows again, closing the
    /// tab forgets them.
    pub confirm_discard_edits: bool,
    /// The embedded terminal's shell: a command line (program, then any
    /// arguments; quote a path with spaces). Empty = the platform default.
    pub terminal_shell: String,
    /// In the terminal (Windows / Linux), Ctrl+C copies a selection and Ctrl+V
    /// pastes. Off: both go to the shell as they are (interrupt; the shell's own
    /// Ctrl+V, e.g. PowerShell's paste).
    pub terminal_ctrl_clipboard: bool,
    /// Look for a new release at startup and hourly, download it in the
    /// background and offer "Restart to update" (release builds only).
    pub auto_update: bool,
    /// Largest file (MB) the Files view opens in a tab: the editor holds all
    /// of it, and completion sends the whole text on every keystroke.
    pub max_file_mb: u64,
    /// Most rows a query run from an editor (Query / Scratch / File tabs)
    /// loads into its grid; the rest are counted, not kept. 0 = all of them.
    /// Table tabs page with their own LIMIT box instead.
    pub max_result_rows: u64,
}

/// `Settings::pool_size` range the UI allows.
pub const POOL_SIZE_MAX: usize = 32;

/// Largest `Settings::connect_timeout_secs` the UI allows.
pub const CONNECT_TIMEOUT_MAX: u64 = 600;

/// `Settings::max_file_mb` range the UI allows.
pub const FILE_SIZE_MAX_MB: u64 = 512;

impl Default for Settings {
    fn default() -> Self {
        Self {
            connections: Vec::new(),
            theme: Theme::default(),
            window: None,
            esc_saves_edit: false,
            vim_navigation: false,
            restore_tabs: true,
            pool_size: 4,
            connect_timeout_secs: 30,
            confirm_query_cancel: true,
            show_query_log: true,
            show_messages: true,
            export_format: ExportFormat::default(),
            confirm_apply: true,
            confirm_discard_edits: true,
            terminal_shell: String::new(),
            terminal_ctrl_clipboard: true,
            auto_update: true,
            max_file_mb: 8,
            max_result_rows: 10_000,
        }
    }
}

/// Saved window geometry (logical pixels, global coordinates). `maximized`
/// reopens maximized while keeping the restore size in the other fields.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionEntry {
    /// Stable identity (a UUID) that per-connection files are keyed by. Empty in
    /// files written before it existed; `Settings::load` fills it in.
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub dbname: String,
    pub user: String,
    /// One of: disable, prefer, require, verify-ca, verify-full.
    #[serde(default = "default_ssl")]
    pub ssl_mode: String,
    /// Extra parameters every connection of its pool is opened with, one
    /// `key=value` per entry (see `skimrow_db::ConnSetup::parse`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    /// SQL (typically `SET`s) run on every connection of its pool.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub init_sql: String,
    /// Reach the database through this SSH server; `host`/`port` are then the
    /// database as that server sees it. `None` = directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshEntry>,
    /// The folder the sidebar's Files view shows for this connection (its SQL
    /// files, say); empty = none chosen yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

/// The SSH server a saved connection goes through. Its password or key
/// passphrase is in the keychain (`secret::ssh_account`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshEntry {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub auth: SshAuthKind,
    /// The private key for `key` (`~` = home); empty = the default ones.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_file: String,
}

/// How a saved SSH server is logged in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SshAuthKind {
    /// A private key file, with its passphrase if it has one.
    #[default]
    Key,
    Password,
    /// The keys of a running SSH agent.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// White scheme (default).
    #[default]
    Light,
    /// Black scheme.
    Dark,
}

/// A file format results export to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Csv,
    Json,
    /// `INSERT` statements (a `.sql` file).
    Inserts,
    /// `COPY … FROM stdin` + the rows, for `psql -f` (a `.sql` file).
    Copy,
}

/// A fresh connection id.
pub fn new_conn_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn default_port() -> u16 {
    5432
}

fn default_ssh_port() -> u16 {
    22
}

fn default_ssl() -> String {
    "prefer".to_string()
}

impl Settings {
    /// Path to the settings file (`<config dir>/skimrow/settings.json`), if the OS
    /// exposes a config directory.
    pub fn path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("settings.json"))
    }

    /// Load the settings at startup: defaults when there is no file yet. A
    /// file that can't be read or parsed (say, a typo in a hand edit) is NOT
    /// left to be written over — it holds the saved connections: it is moved
    /// aside (`settings.broken-<unix time>.json`) and the message says so,
    /// for the app to show.
    pub fn load_or_recover() -> (Self, Option<String>) {
        match Self::path() {
            Some(path) => Self::load_or_recover_from(&path),
            None => (Self::default(), None),
        }
    }

    /// [`Settings::load_or_recover`] from `path`.
    pub fn load_or_recover_from(path: &Path) -> (Self, Option<String>) {
        if !path.exists() {
            return (Self::default(), None);
        }
        match Self::load_from(path) {
            Ok(mut settings) => {
                // Connections saved before ids existed get one now, written
                // back so the id (and the files keyed by it) stays stable.
                if settings.ensure_conn_ids() {
                    let _ = settings.save_to(path);
                }
                (settings, None)
            }
            Err(e) => {
                let notice = match set_aside(path) {
                    Ok(kept) => format!(
                        "Couldn't read the settings ({e:#}). They're kept in {}; \
                         starting with the defaults.",
                        kept.display()
                    ),
                    Err(moved) => format!(
                        "Couldn't read the settings ({e:#}), nor keep a copy of them \
                         ({moved}); starting with the defaults."
                    ),
                };
                (Self::default(), Some(notice))
            }
        }
    }

    /// Give every connection without an id a fresh one. Returns whether any
    /// entry changed.
    pub fn ensure_conn_ids(&mut self) -> bool {
        let mut changed = false;
        for conn in &mut self.connections {
            if conn.id.is_empty() {
                conn.id = new_conn_id();
                changed = true;
            }
        }
        changed
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let settings =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        Ok(settings)
    }

    /// Write settings to the default path, creating the directory if needed.
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("no config directory available")?;
        self.save_to(&path)
    }

    /// Write the whole file (atomically: see [`write_atomic`]). The app has
    /// ONE writer, its in-memory copy, which every change — the window's
    /// geometry too — goes through; a second one would write back what it
    /// read at some earlier point.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        write_atomic(path, &serde_json::to_string_pretty(self)?)
    }
}

/// Move a settings file that can't be read out of the way, keeping it: renamed
/// to `<stem>.broken-<unix time>.json` beside it, else copied there.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stem = path
        .file_stem()
        .map_or_else(|| "settings".into(), |s| s.to_string_lossy());
    let kept = path.with_file_name(format!("{stem}.broken-{stamp}.json"));
    if std::fs::rename(path, &kept).is_err() {
        std::fs::copy(path, &kept)?;
    }
    Ok(kept)
}

/// Write `text` to `path` through a sibling temp file renamed into place, so
/// a crash mid-write can't leave a truncated file behind. Creates the
/// directory if needed.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// The known_hosts file skimrow records SSH host keys the user trusted in
/// (`<config dir>/skimrow/known_hosts`).
pub fn known_hosts_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("known_hosts"))
}

/// Where an SSH server's host key is looked up: the user's own
/// `~/.ssh/known_hosts` (only read), then skimrow's.
pub fn known_hosts_files() -> Vec<PathBuf> {
    let user = directories::BaseDirs::new().map(|d| d.home_dir().join(".ssh").join("known_hosts"));
    user.into_iter().chain(known_hosts_path()).collect()
}

/// Path of the global scratch query file (`<config dir>/skimrow/scratch.sql`):
/// the scratch tab's while not connected, and the seed of a connection's own
/// (see `tabs.rs`).
pub(crate) fn scratch_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("scratch.sql"))
}

/// Load the global scratch query (empty string if absent).
pub(crate) fn load_scratch() -> String {
    scratch_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// Persist the global scratch query (best effort).
pub(crate) fn save_scratch(text: &str) {
    if let Some(path) = scratch_path() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("skimrow-mig-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saving_replaces_the_file_whole() {
        let root = temp("save");
        let path = root.join("settings.json");
        let mut settings = Settings {
            pool_size: 7,
            ..Default::default()
        };
        settings.save_to(&path).unwrap();
        settings.pool_size = 9;
        settings.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).unwrap().pool_size, 9);
        assert!(!root.join("settings.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_file_means_the_defaults() {
        let root = temp("no-file");
        let (settings, notice) = Settings::load_or_recover_from(&root.join("settings.json"));
        assert!(settings.connections.is_empty());
        assert!(notice.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file that doesn't parse holds the saved connections: it is kept
    /// aside, so the next save (with the defaults) can't destroy them.
    #[test]
    fn a_broken_file_is_kept_aside() {
        let root = temp("broken");
        let path = root.join("settings.json");
        let text = r#"{ "connections": [ { "name": "prod", } ] }"#;
        std::fs::write(&path, text).unwrap();

        let (settings, notice) = Settings::load_or_recover_from(&path);
        assert!(settings.connections.is_empty());
        let notice = notice.expect("a notice");
        let kept: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p != &path)
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        let name = kept[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("settings.broken-") && name.ends_with(".json"));
        assert!(notice.contains(&name), "{notice}");
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), text);

        settings.save_to(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_moves_the_legacy_dir_once() {
        let root = temp("move");
        let old = root.join("zdb");
        let new = root.join("skimrow");
        std::fs::create_dir_all(old.join("tabs")).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();
        std::fs::write(old.join("tabs").join("a.json"), "{}").unwrap();

        assert!(migrate_dir(&old, &new).unwrap());
        assert!(!old.exists());
        assert!(new.join("settings.json").is_file());
        assert!(new.join("tabs").join("a.json").is_file());
        // Nothing left to move.
        assert!(!migrate_dir(&old, &new).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_never_overwrites_the_new_dir() {
        let root = temp("keep");
        let old = root.join("zdb");
        let new = root.join("skimrow");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("settings.json"), "old").unwrap();
        std::fs::write(new.join("settings.json"), "new").unwrap();

        assert!(!migrate_dir(&old, &new).unwrap());
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "new"
        );
        assert!(old.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_windows_layout_drops_the_empty_legacy_parent() {
        // %APPDATA%\zdb\config -> %APPDATA%\skimrow\config
        let root = temp("win");
        let old = root.join("zdb").join("config");
        let new = root.join("skimrow").join("config");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();

        assert!(migrate_dir(&old, &new).unwrap());
        assert!(new.join("settings.json").is_file());
        assert!(!root.join("zdb").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_without_a_legacy_dir_does_nothing() {
        let root = temp("none");
        assert!(!migrate_dir(&root.join("zdb"), &root.join("skimrow")).unwrap());
        assert!(!root.join("skimrow").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn round_trip() {
        let settings = Settings {
            connections: vec![ConnectionEntry {
                id: "abc".into(),
                name: "local".into(),
                host: "127.0.0.1".into(),
                port: 5433,
                dbname: "app".into(),
                user: "me".into(),
                ssl_mode: "require".into(),
                params: vec!["application_name=x".into()],
                init_sql: "SET search_path TO app".into(),
                ssh: Some(SshEntry {
                    host: "bastion".into(),
                    port: 2222,
                    user: "ops".into(),
                    auth: SshAuthKind::Agent,
                    key_file: String::new(),
                }),
                folder: "/home/me/app/sql".into(),
            }],
            theme: Theme::Light,
            window: Some(WindowState {
                x: 10.,
                y: 20.,
                width: 1200.,
                height: 800.,
                maximized: true,
            }),
            esc_saves_edit: true,
            vim_navigation: true,
            restore_tabs: false,
            pool_size: 7,
            connect_timeout_secs: 0,
            confirm_query_cancel: false,
            show_query_log: false,
            show_messages: true,
            export_format: ExportFormat::Inserts,
            confirm_apply: false,
            confirm_discard_edits: false,
            terminal_shell: r#""C:\Program Files\Git\bin\bash.exe" -l"#.into(),
            terminal_ctrl_clipboard: false,
            auto_update: false,
            max_file_mb: 32,
            max_result_rows: 0,
        };
        let json = serde_json::to_string_pretty(&settings).unwrap();
        assert!(json.contains(r#""export_format": "inserts""#));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.connections.len(), 1);
        assert_eq!(back.connections[0].port, 5433);
        assert_eq!(back.theme, Theme::Light);
        assert_eq!(back.window.unwrap().width, 1200.);
        assert!(back.esc_saves_edit && back.vim_navigation);
        assert!(!back.restore_tabs);
        assert!(!back.terminal_ctrl_clipboard);
        assert!(!back.auto_update);
        assert_eq!(back.pool_size, 7);
        assert_eq!(back.connect_timeout_secs, 0);
        assert_eq!(back.max_file_mb, 32);
        assert_eq!(back.max_result_rows, 0);
        assert_eq!(back.connections[0].id, "abc");
        assert_eq!(back.connections[0].params, ["application_name=x"]);
        assert_eq!(back.connections[0].init_sql, "SET search_path TO app");
        assert_eq!(back.connections[0].folder, "/home/me/app/sql");
        let ssh = back.connections[0].ssh.as_ref().unwrap();
        assert_eq!((ssh.host.as_str(), ssh.port), ("bastion", 2222));
        assert_eq!(ssh.auth, SshAuthKind::Agent);
        assert!(json.contains(r#""auth": "agent""#));
        assert!(!back.show_query_log && back.show_messages);
        assert!(!back.confirm_query_cancel);
        assert_eq!(back.export_format, ExportFormat::Inserts);
        assert!(!back.confirm_apply);
        assert!(!back.confirm_discard_edits);
        assert_eq!(
            back.terminal_shell,
            r#""C:\Program Files\Git\bin\bash.exe" -l"#
        );
    }

    #[test]
    fn copy_export_format_round_trips() {
        let json = serde_json::to_string(&ExportFormat::Copy).unwrap();
        assert_eq!(json, r#""copy""#);
        assert_eq!(
            serde_json::from_str::<ExportFormat>(&json).unwrap(),
            ExportFormat::Copy
        );
    }

    #[test]
    fn conn_ids_are_backfilled_once() {
        // A file from before connection ids: the entry loads with an empty one.
        let json = r#"{ "connections": [
            { "name": "x", "host": "h", "dbname": "d", "user": "u" },
            { "id": "keep", "name": "y", "host": "h", "dbname": "d", "user": "u" }
        ] }"#;
        let mut s: Settings = serde_json::from_str(json).unwrap();
        assert!(s.connections[0].id.is_empty());
        assert!(s.ensure_conn_ids());
        let id = s.connections[0].id.clone();
        assert!(!id.is_empty());
        assert_eq!(s.connections[1].id, "keep");
        // Already filled: nothing changes, so nothing is rewritten.
        assert!(!s.ensure_conn_ids());
        assert_eq!(s.connections[0].id, id);
    }

    #[test]
    fn window_state_absent_in_old_files() {
        // Settings written before window persistence existed must still load.
        let s: Settings = serde_json::from_str(r#"{ "theme": "dark" }"#).unwrap();
        assert_eq!(s.window, None);
        // …and so must ones written before the keyboard toggles: both default off.
        assert!(!s.esc_saves_edit && !s.vim_navigation);
        // Tab restore and the terminal's Ctrl+C / Ctrl+V are on unless the file
        // says otherwise.
        assert!(s.restore_tabs && s.terminal_ctrl_clipboard);
        assert_eq!(s.pool_size, 4);
        assert_eq!(s.connect_timeout_secs, 30);
        // Both bottom panels showing; cancelling from the loader asks first.
        assert!(s.show_query_log && s.show_messages);
        assert!(s.confirm_query_cancel);
        // Export goes to CSV; Apply shows the statements first; dropping
        // staged edits asks first.
        assert_eq!(s.export_format, ExportFormat::Csv);
        assert!(s.confirm_apply);
        assert!(s.confirm_discard_edits);
        // The terminal runs the platform's default shell.
        assert!(s.terminal_shell.is_empty());
        // Updates are looked for unless turned off.
        assert!(s.auto_update);
        // Editor queries load at most 10,000 rows.
        assert_eq!(s.max_result_rows, 10_000);
    }

    #[test]
    fn defaults_fill_missing_fields() {
        // Only host/dbname/user/name given; port and ssl_mode default.
        let json = r#"{ "connections": [
            { "name": "x", "host": "h", "dbname": "d", "user": "u" }
        ] }"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.connections[0].port, 5432);
        assert_eq!(s.connections[0].ssl_mode, "prefer");
        // No connection setup unless the file has one, and no SSH.
        assert!(s.connections[0].params.is_empty() && s.connections[0].init_sql.is_empty());
        assert!(s.connections[0].ssh.is_none());
        assert_eq!(s.theme, Theme::Light); // default is white scheme
                                           // Files from before the setting: the 8 MB it used to be fixed at.
        assert_eq!(s.max_file_mb, 8);
    }

    #[test]
    fn save_and_load_file() {
        let dir = std::env::temp_dir().join(format!("skimrow-cfg-{}", std::process::id()));
        let path = dir.join("settings.json");
        let s = Settings {
            theme: Theme::Light,
            ..Default::default()
        };
        s.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.theme, Theme::Light);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ssh_defaults_fill_missing_fields() {
        let json = r#"{ "connections": [
            { "name": "x", "host": "db", "dbname": "d", "user": "u",
              "ssh": { "host": "bastion", "user": "ops" } }
        ] }"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        let ssh = s.connections[0].ssh.as_ref().unwrap();
        assert_eq!(ssh.port, 22);
        assert_eq!(ssh.auth, SshAuthKind::Key);
        assert!(ssh.key_file.is_empty());
        // No folder chosen yet.
        assert!(s.connections[0].folder.is_empty());
        // Written back without the empty key file and folder.
        let back = serde_json::to_string(&s).unwrap();
        assert!(!back.contains("key_file"), "{back}");
        assert!(!back.contains("folder"), "{back}");
    }
}
