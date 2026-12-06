//! Updates, Zed-style: look for a new release a little after startup and then
//! hourly, download it in the background, and offer ONE title-bar button —
//! "Restart to update" — that installs it and relaunches. Quitting installs a
//! downloaded update too, so the next start is the new version either way.
//!
//! The work itself (GitHub's API, download, unpack, the file swap) is
//! `skimrow_update`, blocking, run on `background_spawn`. Development builds
//! never replace themselves (`build_info::self_update_allowed`): a manual check
//! there only names the latest release. An install the user can't write to
//! (Program Files, /usr/bin, a read-only bundle) gets a button to the release
//! page instead.

use super::*;
use skimrow_update::{InstallTarget, Release, Staged};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Where the running app is installed — found at startup by [`init_updates`],
/// before anything could replace it.
static INSTALL: OnceLock<InstallTarget> = OnceLock::new();

/// The first automatic check waits a little: the connect goes first.
const FIRST_CHECK: Duration = Duration::from_secs(10);
/// Then once an hour, like Zed.
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);

/// Called from `main` at startup (release builds): locate the install, delete
/// what the last update left there, and drop staged versions that are
/// installed by now. Must run before an update could replace the binary: on
/// Linux the running executable's path reads `… (deleted)` after that.
pub fn init_updates() {
    if !crate::build_info::self_update_allowed() {
        return;
    }
    match InstallTarget::current() {
        Ok(target) => {
            skimrow_update::cleanup(&target);
            let _ = INSTALL.set(target);
        }
        Err(e) => log(format!("updates: {e:#}")),
    }
    if let Some(cache) = update_cache() {
        skimrow_update::prune(&cache, crate::build_info::VERSION);
    }
}

fn install_target() -> Option<&'static InstallTarget> {
    INSTALL.get()
}

/// Downloads and staged updates, `<cache>/update/<version>/`.
fn update_cache() -> Option<PathBuf> {
    skimrow_config::cache_dir().map(|dir| dir.join("update"))
}

/// What GitHub is told: the app and version, nothing about the user.
fn user_agent() -> String {
    format!("skimrow/{}", crate::build_info::VERSION)
}

#[derive(Clone, Debug)]
pub(super) enum UpdateState {
    /// Not looked yet.
    Idle,
    Checking,
    UpToDate,
    Downloading {
        release: Release,
        /// Bytes so far (the download thread counts them).
        done: Arc<AtomicU64>,
    },
    /// Downloaded and unpacked: the title bar offers "Restart to update".
    Ready {
        release: Release,
        staged: Staged,
    },
    /// Newer, but this copy can't replace itself (`why`): the button opens the
    /// release page.
    Manual {
        release: Release,
        why: String,
    },
    /// Swapping the files in (then the app restarts / quits).
    Installing {
        release: Release,
    },
    Failed {
        message: String,
        /// The release it failed to get, if it got that far.
        release: Option<Release>,
    },
}

impl UpdateState {
    /// The release it knows about, if any.
    pub(super) fn release(&self) -> Option<&Release> {
        match self {
            Self::Downloading { release, .. }
            | Self::Ready { release, .. }
            | Self::Manual { release, .. }
            | Self::Installing { release } => Some(release),
            Self::Failed { release, .. } => release.as_ref(),
            Self::Idle | Self::Checking | Self::UpToDate => None,
        }
    }

    /// Something is in flight (a check, a download, an install).
    pub(super) fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing { .. }
        )
    }

    /// One line for Settings → ABOUT.
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Idle if !crate::build_info::self_update_allowed() => {
                "Development build: it doesn't update itself".into()
            }
            Self::Idle => "Not checked yet".into(),
            Self::Checking => "Checking for updates…".into(),
            Self::UpToDate => format!("Up to date ({})", crate::build_info::VERSION),
            Self::Downloading { release, done } => {
                let done = done.load(Ordering::Relaxed);
                match release.asset.as_ref().map(|a| a.size).filter(|s| *s > 0) {
                    Some(size) => format!(
                        "Downloading {} · {}%",
                        release.version,
                        (done * 100 / size).min(100)
                    ),
                    None => format!("Downloading {} · {} KB", release.version, done / 1024),
                }
            }
            Self::Ready { release, .. } => format!("{} is ready to install", release.version),
            Self::Manual { release, why } => format!("{} is available ({why})", release.version),
            Self::Installing { release } => format!("Installing {}…", release.version),
            Self::Failed { message, .. } => format!("Update failed: {message}"),
        }
    }
}

/// The updater, an entity of its own: the state machine above, its timers,
/// the work on background threads. It reports through `UpdaterEvent`; the
/// workspace observes it for redraws, and owns what touches the rest of the
/// app (asking before a restart loses work, saving before it).
pub(super) struct Updater {
    state: UpdateState,
    /// Settings → "Check for updates automatically" (the workspace keeps it in
    /// step, `Workspace::set_auto_update`).
    auto: bool,
    /// The once-a-second progress tick is scheduled.
    ticker: bool,
}

/// What the updater tells the workspace.
pub(super) enum UpdaterEvent {
    /// A line for the status bar: a manual check's answers, a failed install.
    Status(String),
    /// A second of download went by (Settings' progress line).
    Progress,
    /// The new version is installed at this path: restart into it.
    Installed(PathBuf),
}

impl gpui::EventEmitter<UpdaterEvent> for Updater {}

impl Updater {
    pub(super) fn new(auto: bool) -> Self {
        Self {
            state: UpdateState::Idle,
            auto,
            ticker: false,
        }
    }

    pub(super) fn state(&self) -> &UpdateState {
        &self.state
    }

    /// A message for the status bar.
    fn say(&self, message: String, cx: &mut Context<Self>) {
        cx.emit(UpdaterEvent::Status(message));
    }

    /// The automatic check, a little after startup and then hourly while
    /// it's on (release builds).
    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn start_checks(&mut self, cx: &mut Context<Self>) {
        if !crate::build_info::self_update_allowed() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut wait = FIRST_CHECK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = CHECK_EVERY;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.auto {
                            this.check(false, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Settings → check automatically. Turning it on looks now.
    pub(super) fn set_auto(&mut self, on: bool, cx: &mut Context<Self>) {
        self.auto = on;
        if on && crate::build_info::self_update_allowed() {
            self.check(false, cx);
        }
    }

    /// Ask GitHub for the latest release. `manual` (Settings / the menus)
    /// reports in the status line; the automatic check is quiet until there's
    /// a button to show.
    pub(super) fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        match &self.state {
            UpdateState::Ready { release, .. } => {
                if manual {
                    let message = format!(
                        "skimrow {} is downloaded: Restart to update (title bar)",
                        release.version
                    );
                    self.say(message, cx);
                }
                return;
            }
            state if state.busy() => {
                if manual {
                    self.say(state.describe(), cx);
                }
                return;
            }
            _ => {}
        }
        self.state = UpdateState::Checking;
        if manual {
            self.say("Checking for updates…".into(), cx);
        }
        cx.notify();
        let url = skimrow_update::endpoint(crate::build_info::REPOSITORY);
        let ua = user_agent();
        let task = cx.background_spawn(async move {
            skimrow_update::fetch_latest(&url, &ua, skimrow_update::asset_name())
                .map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.on_checked(manual, result, cx))
                .ok();
        })
        .detach();
    }

    /// The check's answer.
    pub(super) fn on_checked(
        &mut self,
        manual: bool,
        result: Result<Release, String>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.state, UpdateState::Checking) {
            return;
        }
        cx.notify();
        let release = match result {
            Ok(release) => release,
            Err(message) => {
                if manual {
                    self.say(format!("Update check failed: {message}"), cx);
                }
                self.state = UpdateState::Failed {
                    message,
                    release: None,
                };
                return;
            }
        };
        if !skimrow_update::is_newer(crate::build_info::VERSION, &release.version) {
            if manual {
                let message = format!("skimrow is up to date ({})", crate::build_info::VERSION);
                self.say(message, cx);
            }
            self.state = UpdateState::UpToDate;
            return;
        }
        match install_blocker(&release) {
            Some(why) => {
                if manual {
                    let message = format!("skimrow {} is available ({why})", release.version);
                    self.say(message, cx);
                }
                self.state = UpdateState::Manual { release, why };
            }
            None => self.start_download(release, manual, cx),
        }
    }

    fn start_download(&mut self, release: Release, manual: bool, cx: &mut Context<Self>) {
        let Some(cache) = update_cache() else { return };
        let done = Arc::new(AtomicU64::new(0));
        self.state = UpdateState::Downloading {
            release: release.clone(),
            done: done.clone(),
        };
        if manual {
            self.say(format!("Downloading skimrow {}…", release.version), cx);
        }
        self.tick_progress(cx);
        let ua = user_agent();
        let job = release.clone();
        let task = cx.background_spawn(async move {
            skimrow_update::prepare(&job, &cache, &ua, &done).map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.on_downloaded(release, manual, result, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The download (and unpack) is done.
    pub(super) fn on_downloaded(
        &mut self,
        release: Release,
        manual: bool,
        result: Result<Staged, String>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.state, UpdateState::Downloading { .. }) {
            return;
        }
        cx.notify();
        match result {
            Ok(staged) => {
                if manual {
                    let message = format!(
                        "skimrow {} is downloaded: Restart to update (title bar)",
                        release.version
                    );
                    self.say(message, cx);
                }
                self.state = UpdateState::Ready { release, staged };
            }
            Err(message) => {
                if manual {
                    self.say(format!("Update download failed: {message}"), cx);
                }
                self.state = UpdateState::Failed {
                    message,
                    release: Some(release),
                };
            }
        }
    }

    /// Once a second while downloading: `Progress` (Settings' progress line).
    fn tick_progress(&mut self, cx: &mut Context<Self>) {
        if self.ticker {
            return;
        }
        self.ticker = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let go_on = this
                .update(cx, |this, cx| {
                    let on = matches!(this.state, UpdateState::Downloading { .. });
                    this.ticker = on;
                    if on {
                        cx.emit(UpdaterEvent::Progress);
                    }
                    on
                })
                .unwrap_or(false);
            if !go_on {
                break;
            }
        })
        .detach();
    }

    /// Swap the downloaded version in, off the UI thread; `Installed` once
    /// it's in. False = nothing to install.
    pub(super) fn install(&mut self, cx: &mut Context<Self>) -> bool {
        let UpdateState::Ready { release, staged } = &self.state else {
            return false;
        };
        let (release, staged) = (release.clone(), staged.clone());
        cx.notify();
        let Some(target) = install_target().cloned() else {
            self.state = UpdateState::Failed {
                message: "can't tell where skimrow is installed".into(),
                release: Some(release),
            };
            return false;
        };
        self.state = UpdateState::Installing {
            release: release.clone(),
        };
        let task = cx.background_spawn(async move {
            skimrow_update::install(&staged, &target)
                .map(|()| target.app)
                .map_err(|e| format!("{e:#}"))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(app) => cx.emit(UpdaterEvent::Installed(app)),
                Err(message) => {
                    this.say(format!("Update failed: {message}"), cx);
                    this.state = UpdateState::Failed {
                        message,
                        release: Some(release),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        true
    }

    /// Quitting installs a downloaded update too (as Zed does), so the next
    /// start is the new version. A failure is dropped — the staged copy stays
    /// in the cache, and the next start's check finds it and offers the
    /// button again.
    pub(super) fn install_on_quit(&mut self) {
        let UpdateState::Ready { release, staged } = &self.state else {
            return;
        };
        let Some(target) = install_target() else {
            return;
        };
        match skimrow_update::install(staged, target) {
            Ok(()) => {
                self.state = UpdateState::Installing {
                    release: release.clone(),
                }
            }
            Err(e) => log(format!("installing the update on quit: {e:#}")),
        }
    }
}

/// Why this copy can't replace itself with `release`, if it can't.
fn install_blocker(release: &Release) -> Option<String> {
    if !crate::build_info::self_update_allowed() {
        return Some("development builds don't update themselves".into());
    }
    if release.asset.is_none() {
        return Some("no download for this platform".into());
    }
    let Some(target) = install_target() else {
        return Some("can't tell where skimrow is installed".into());
    };
    if let Err(e) = target.check_writable() {
        return Some(format!("{e:#}"));
    }
    if update_cache().is_none() {
        return Some("no cache directory to download into".into());
    }
    None
}

/// The workspace's side: what the updater's buttons do to the rest of the app.
impl Workspace {
    /// The updater, its entity made and wired up (from `new`).
    pub(super) fn new_updater(auto: bool, cx: &mut Context<Self>) -> Entity<Updater> {
        let updater = cx.new(|_| Updater::new(auto));
        cx.observe(&updater, |this, _, cx| {
            // Nothing left to restart into (installing, or it failed).
            this.drop_stale_dialog(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&updater, |this, _, event: &UpdaterEvent, cx| match event {
            UpdaterEvent::Status(message) => {
                this.status = message.clone();
                cx.notify();
            }
            // Only Settings shows the progress.
            UpdaterEvent::Progress => {
                if this.is_modal(Modal::Settings) {
                    cx.notify();
                }
            }
            UpdaterEvent::Installed(app) => {
                // The path found at startup: once replaced, the running
                // binary's own path no longer names it (Linux).
                cx.set_restart_path(app.clone());
                cx.restart();
            }
        })
        .detach();
        updater
    }

    pub(super) fn update_state<'a>(&self, cx: &'a App) -> &'a UpdateState {
        self.updater.read(cx).state()
    }

    pub(super) fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        self.updater.update(cx, |u, cx| u.check(manual, cx));
    }

    /// What a restart would cut short that the closing questions don't ask
    /// about (staged changes and unsaved files come first): an open
    /// transaction, a running query, changes being applied. One line per tab.
    pub(super) fn restart_interrupts(&self, cx: &App) -> Vec<String> {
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

    /// The title-bar button (and skimrow → Restart to Update): install and
    /// relaunch. A closing step like Quit: staged changes and unsaved files
    /// are asked about first (`ask_before_closing`), then what is still
    /// running (`restart_now`).
    pub(super) fn request_update_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.update_state(cx), UpdateState::Ready { .. }) {
            self.status = "No update is downloaded yet".into();
            cx.notify();
            return;
        }
        let all: Vec<u64> = self.all_tabs(cx).map(|t| t.id).collect();
        if !self.ask_before_closing(&all, files::AfterUnsaved::Restart, cx) {
            self.restart_now(window, cx);
        }
    }

    /// Past the staged-changes and unsaved-files questions: ask about an open
    /// transaction or a running query (a restart ends them), else restart.
    pub(super) fn restart_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.restart_interrupts(cx).is_empty() {
            self.show_modal(Modal::ConfirmRestart, cx);
            return;
        }
        self.install_and_restart(window, cx);
    }

    /// Save what the close paths save (geometry, tabs, scratch), then have
    /// the updater swap the new version in and relaunch it.
    pub(super) fn install_and_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.update_state(cx), UpdateState::Ready { .. }) {
            return;
        }
        self.close_modal(cx);
        self.save_window_geometry(window);
        self.flush_session(cx);
        session::store::flush_scratch();
        self.updater.update(cx, |u, cx| u.install(cx));
    }

    /// Every close path: a downloaded update goes in (see the updater's).
    pub(super) fn install_on_quit(&mut self, cx: &mut App) {
        self.updater.update(cx, |u, _| u.install_on_quit());
    }

    /// Settings → check for updates automatically. Turning it on looks now.
    pub(super) fn set_auto_update(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_settings(cx, |s| s.auto_update = on);
        self.updater.update(cx, |u, cx| u.set_auto(on, cx));
    }

    /// The release page (notes, manual download) of the release it knows about.
    pub(super) fn open_release_page(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.update_state(cx).release().map(|r| r.page.clone()) {
            if !page.is_empty() {
                cx.open_url(&page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::test_support::*;
    use gpui::TestAppContext;

    fn release(version: &str) -> Release {
        Release {
            version: skimrow_update::Version::parse(version).unwrap(),
            page: format!("https://github.com/tochk/skimrow/releases/tag/v{version}"),
            asset: Some(skimrow_update::Asset {
                name: "skimrow-linux-x64.zip".into(),
                url: "https://example.invalid/skimrow.zip".into(),
                size: 100,
                sha256: None,
            }),
        }
    }

    fn staged(version: &str) -> Staged {
        Staged {
            version: skimrow_update::Version::parse(version).unwrap(),
            dir: PathBuf::from("/nonexistent/staged"),
            files: vec![skimrow_update::APP_FILE.into()],
        }
    }

    /// Run `f` on the workspace's updater.
    fn on_updater<R>(
        ws: &Workspace,
        cx: &mut App,
        f: impl FnOnce(&mut Updater, &mut Context<Updater>) -> R,
    ) -> R {
        ws.updater.update(cx, f)
    }

    fn set_state(ws: &Workspace, state: UpdateState, cx: &mut App) {
        on_updater(ws, cx, |u, _| u.state = state);
    }

    /// The workspace's status line, once the updater's events are in.
    fn status(window: gpui::WindowHandle<Workspace>, cx: &mut TestAppContext) -> String {
        cx.run_until_parked();
        window.update(cx, |ws, _, _| ws.status.clone()).unwrap()
    }

    #[gpui::test]
    fn an_older_or_equal_release_is_up_to_date(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                set_state(ws, UpdateState::Checking, cx);
                on_updater(ws, cx, |u, cx| u.on_checked(true, Ok(release("0.0.1")), cx));
                assert!(matches!(ws.update_state(cx), UpdateState::UpToDate));
            })
            .unwrap();
        let status = status(window, cx);
        assert!(status.contains("up to date"), "{status}");
    }

    #[gpui::test]
    fn a_dev_build_only_points_at_the_release(cx: &mut TestAppContext) {
        // Tests are a debug build: never replaces itself, offers the page.
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                set_state(ws, UpdateState::Checking, cx);
                on_updater(ws, cx, |u, cx| {
                    u.on_checked(false, Ok(release("999.0.0")), cx)
                });
                match ws.update_state(cx) {
                    UpdateState::Manual { release, why } => {
                        assert_eq!(release.version.major, 999);
                        assert!(why.contains("development"), "{why}");
                    }
                    other => panic!("expected Manual, got {other:?}"),
                }
            })
            .unwrap();
        // The automatic check reports nothing in the status line.
        assert!(!status(window, cx).contains("999"));
    }

    #[gpui::test]
    fn a_failed_check_is_kept_for_settings(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                set_state(ws, UpdateState::Checking, cx);
                on_updater(ws, cx, |u, cx| {
                    u.on_checked(true, Err("offline".into()), cx)
                });
                assert!(matches!(ws.update_state(cx), UpdateState::Failed { .. }));
                assert!(ws.update_state(cx).describe().contains("offline"));
                // A late answer for a check nobody waits on is dropped.
                on_updater(ws, cx, |u, cx| {
                    u.on_checked(true, Ok(release("999.0.0")), cx)
                });
                assert!(matches!(ws.update_state(cx), UpdateState::Failed { .. }));
            })
            .unwrap();
        assert!(status(window, cx).contains("offline"));
    }

    #[gpui::test]
    fn a_finished_download_offers_the_restart(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                let downloading = UpdateState::Downloading {
                    release: release("1.2.3"),
                    done: Arc::new(AtomicU64::new(42)),
                };
                assert_eq!(downloading.describe(), "Downloading 1.2.3 · 42%");
                set_state(ws, downloading, cx);
                on_updater(ws, cx, |u, cx| {
                    u.on_downloaded(release("1.2.3"), false, Ok(staged("1.2.3")), cx)
                });
                assert!(matches!(ws.update_state(cx), UpdateState::Ready { .. }));
                // A manual check now just points at the button.
                ws.check_for_updates(true, cx);
                assert!(matches!(ws.update_state(cx), UpdateState::Ready { .. }));
            })
            .unwrap();
        let status = status(window, cx);
        assert!(status.contains("Restart to update"), "{status}");
    }

    #[gpui::test]
    fn a_failed_download_keeps_the_release(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                let downloading = UpdateState::Downloading {
                    release: release("1.2.3"),
                    done: Arc::new(AtomicU64::new(0)),
                };
                set_state(ws, downloading, cx);
                on_updater(ws, cx, |u, cx| {
                    u.on_downloaded(release("1.2.3"), true, Err("disk full".into()), cx)
                });
                match ws.update_state(cx) {
                    UpdateState::Failed { release, message } => {
                        assert_eq!(message, "disk full");
                        assert!(release.is_some(), "the page stays reachable");
                    }
                    other => panic!("expected Failed, got {other:?}"),
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn restart_asks_first_when_work_would_be_lost(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let id = seed_query_tab(ws, window, cx);
                ws.tab_mut(id, cx).unwrap().in_transaction = true;
                let ready = UpdateState::Ready {
                    release: release("1.2.3"),
                    staged: staged("1.2.3"),
                };
                set_state(ws, ready, cx);
                let lost = ws.restart_interrupts(cx);
                assert_eq!(lost.len(), 1);
                assert!(lost[0].contains("open transaction"), "{lost:?}");
                ws.request_update_restart(window, cx);
                assert!(ws.is_modal(Modal::ConfirmRestart));
                // Nothing was installed or restarted: still ready.
                assert!(matches!(ws.update_state(cx), UpdateState::Ready { .. }));
            })
            .unwrap();
    }

    /// Restarting is a closing step like Quit: staged changes get the same
    /// question ("Discard and restart"), and once that's answered the
    /// restart goes on — no second dialog listing them again.
    #[gpui::test]
    fn restart_asks_about_staged_changes_like_quit(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.close_modal(cx);
                let id = seed_query_tab(ws, window, cx);
                seed_rows(ws, id, vec!["id", "name"], 2, cx);
                editable_tab(ws, id, vec!["id", "name"], cx);
                ws.set_cell_value(id, 0, 1, CellValue::Text("x".into()), cx);
                let ready = UpdateState::Ready {
                    release: release("1.2.3"),
                    staged: staged("1.2.3"),
                };
                set_state(ws, ready, cx);
                assert!(ws.restart_interrupts(cx).is_empty(), "staged ≠ interrupted");

                ws.request_update_restart(window, cx);
                match &ws.modal {
                    Some(Modal::ConfirmDiscard(ask)) => {
                        assert_eq!(ask.then.button(), "Discard and restart")
                    }
                    _ => panic!("expected the discard question"),
                }
                assert!(matches!(ws.update_state(cx), UpdateState::Ready { .. }));

                ws.confirm_discard(window, cx);
                assert!(!ws.is_modal(Modal::ConfirmRestart));
                // On to the install (which can't find one under test).
                assert!(matches!(ws.update_state(cx), UpdateState::Failed { .. }));
            })
            .unwrap();
    }

    #[gpui::test]
    fn no_install_without_a_known_install_dir(cx: &mut TestAppContext) {
        // Tests never locate an install (`init_updates` isn't called), so the
        // restart and the quit hook can't touch anything on disk.
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                let ready = UpdateState::Ready {
                    release: release("1.2.3"),
                    staged: staged("1.2.3"),
                };
                set_state(ws, ready, cx);
                ws.install_on_quit(cx);
                assert!(matches!(ws.update_state(cx), UpdateState::Ready { .. }));
                ws.request_update_restart(window, cx);
                assert!(matches!(ws.update_state(cx), UpdateState::Failed { .. }));
            })
            .unwrap();
    }

    #[gpui::test]
    fn restart_without_a_download_says_so(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, window, cx| {
                ws.request_update_restart(window, cx);
                assert!(!ws.is_modal(Modal::ConfirmRestart));
                assert!(ws.status.contains("No update"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn auto_update_toggle_is_saved_and_checks_nothing_in_a_dev_build(cx: &mut TestAppContext) {
        let window = new_workspace(cx);
        window
            .update(cx, |ws, _w, cx| {
                assert!(ws.settings.auto_update);
                ws.set_auto_update(false, cx);
                assert!(!ws.settings.auto_update);
                assert!(!ws.updater.read(cx).auto);
                ws.set_auto_update(true, cx);
                assert!(ws.settings.auto_update && ws.updater.read(cx).auto);
                assert!(matches!(ws.update_state(cx), UpdateState::Idle));
            })
            .unwrap();
    }
}
