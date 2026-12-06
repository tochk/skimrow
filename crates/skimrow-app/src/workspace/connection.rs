//! The connection, an entity of its own: what the workspace is connected to
//! (or connecting to), the connect itself — passwords read off the UI thread,
//! its phases for the loader, a late or abandoned result closed again — and
//! the `sqls` completion server for it. It reports through `ConnectionEvent`;
//! the workspace does what a connection change means for the rest (saved
//! tabs, the schema tree, the host-key question). The connection form and the
//! connections dialog are in `conn.rs`.

use super::*;
use skimrow_config::secret::ssh_account;
use skimrow_db::{ConnectPhase, Connected, DbError, HostKey, SslMode};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Where a connect is: what the sidebar's loader says once it's slow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConnPhase {
    /// Reading the stored passwords (an OS prompt may be waiting).
    Keychain,
    /// Loading the OS trust store (the verifying SSL modes).
    Certificates,
    SshTunnel,
    /// Reaching the database: TCP, TLS, login, init SQL.
    Server,
    /// Connected; the schema list isn't in yet.
    Schemas,
}

impl From<ConnectPhase> for ConnPhase {
    fn from(phase: ConnectPhase) -> Self {
        match phase {
            ConnectPhase::Certificates => ConnPhase::Certificates,
            ConnectPhase::SshTunnel => ConnPhase::SshTunnel,
            ConnectPhase::Server => ConnPhase::Server,
        }
    }
}

/// A connect in flight, from the click until its schema list is in: the
/// sidebar's and the title bar's loader.
pub(super) struct Connecting {
    /// `Connection::gen` it was started under.
    pub(super) gen: u64,
    pub(super) name: String,
    pub(super) phase: ConnPhase,
    pub(super) since: Instant,
    /// The connect itself; dropping it abandons the connect (the worker stops
    /// dialing). `None` once connected.
    task: Option<gpui::Task<()>>,
}

impl Connecting {
    /// Connected already, only the schema list to come (nothing to cancel).
    pub(super) fn connected(&self) -> bool {
        self.phase == ConnPhase::Schemas
    }

    /// What the loader says (after `LABEL_AFTER`).
    pub(super) fn label(&self) -> String {
        match self.phase {
            ConnPhase::Keychain => "Reading keychain".into(),
            ConnPhase::Certificates => "Loading certificates".into(),
            ConnPhase::SshTunnel => "Opening SSH tunnel".into(),
            ConnPhase::Server => format!("Connecting to {}", self.name),
            ConnPhase::Schemas => "Loading schemas".into(),
        }
    }
}

/// The config `sqls` connects with: at the SSH tunnel's local end, when there
/// is one. Its TLS can't be told the database's real name there, so
/// verify-full checks the certificate chain only (verify-ca).
fn lsp_config(cfg: &ConnectionConfig, local: Option<SocketAddr>) -> ConnectionConfig {
    let mut cfg = cfg.clone();
    if let Some(addr) = local {
        cfg.host = addr.ip().to_string();
        cfg.port = addr.port();
        cfg.ssh = None;
        if cfg.ssl_mode == SslMode::VerifyFull {
            cfg.ssl_mode = SslMode::VerifyCa;
        }
    }
    cfg
}

/// The connection's state.
pub(super) struct Connection {
    db: DbHandle,
    /// What it connects to, or last did: Reconnect (and the sidebar's
    /// button) come back to it.
    pub(super) cfg: Option<ConnectionConfig>,
    /// The open connection.
    pub(super) conn: Option<ConnId>,
    /// The connect in flight (sidebar + title bar loader), until its schema
    /// list is in. Dropping it abandons the connect.
    pub(super) connecting: Option<Connecting>,
    /// Bumped by every connect started or cancelled; a result for an older
    /// one is closed again, never applied.
    gen: u64,
    /// Why the last connect didn't happen (the sidebar shows it with Retry).
    pub(super) error: Option<String>,
    /// Passwords given this session, by account (connection name, or its
    /// SSH account): the keychain isn't asked again.
    pub(super) passwords: HashMap<String, String>,
    /// Running `sqls` LSP handle (schema-aware completion), filled on connect.
    /// Shared with every SQL editor's completion provider.
    pub(super) lsp_slot: LspSlot,
    /// Bumped per `start_lsp`: a server spawned for an older one is dropped.
    lsp_gen: u64,
}

/// What the connection tells the workspace.
pub(super) enum ConnectionEvent {
    /// A line for the status bar.
    Status(String),
    /// Connected to `cfg`; `key` is what the connect was started under.
    Connected {
        conn: ConnId,
        cfg: ConnectionConfig,
        key: Option<String>,
    },
    /// The SSH server's host key is new: trust it, then connect again.
    UnknownHostKey {
        host_key: HostKey,
        cfg: ConnectionConfig,
        key: Option<String>,
    },
}

impl gpui::EventEmitter<ConnectionEvent> for Connection {}

impl Connection {
    pub(super) fn new(db: DbHandle, cfg: Option<ConnectionConfig>) -> Self {
        Self {
            db,
            cfg,
            conn: None,
            connecting: None,
            gen: 0,
            error: None,
            passwords: HashMap::new(),
            lsp_slot: lsp::new_slot(),
            lsp_gen: 0,
        }
    }

    fn say(&self, message: String, cx: &mut Context<Self>) {
        cx.emit(ConnectionEvent::Status(message));
    }

    /// Connected, or connecting.
    pub(super) fn busy(&self) -> bool {
        self.conn.is_some() || self.connecting.is_some()
    }

    /// Close the open connection (switching to another).
    pub(super) fn close(&mut self) {
        if let Some(old) = self.conn.take() {
            self.db.disconnect(old);
        }
    }

    /// Disconnect: close the connection, abandon a connect under way (a late
    /// result is closed), and stop `sqls` (it has a connection of its own).
    pub(super) fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.connecting = None;
        self.gen += 1;
        self.error = None;
        self.close();
        *self.lsp_slot.borrow_mut() = None;
        self.lsp_gen += 1;
        cx.notify();
    }

    /// The schema list is in: the first after a connect ends its loader.
    pub(super) fn schemas_in(&mut self, cx: &mut Context<Self>) {
        if self.connecting.as_ref().is_some_and(|c| c.connected()) {
            self.connecting = None;
            cx.notify();
        }
    }

    /// Connect with `cfg` — abandoning a connect still in flight (the latest
    /// one asked for wins). Stored passwords are read first, off the UI
    /// thread; the sidebar shows the loader (`Connecting`) until the schema
    /// list is in, or the error with Retry.
    /// `key`: what the workspace keys the connection's saved tabs by — handed
    /// back with the outcome, so it can tell whether the user moved on.
    pub(super) fn start(
        &mut self,
        mut cfg: ConnectionConfig,
        key: Option<String>,
        timeout: Option<Duration>,
        cx: &mut Context<Self>,
    ) {
        self.gen += 1;
        let gen = self.gen;
        self.error = None;
        cfg.connect_timeout = timeout;
        self.cfg = Some(cfg.clone());
        self.say(format!("Connecting to {}…", cfg.name), cx);
        let db = self.db.clone();
        // Resolve stored passwords off the UI thread: a macOS Keychain read can
        // block (and pop a system prompt), which would freeze the render loop and
        // make the app appear to hang. `background_spawn` runs it on a worker
        // thread; the connect future awaits the result.
        let pw_task = cfg.password.is_none().then(|| {
            let name = cfg.name.clone();
            cx.background_spawn(async move { skimrow_config::secret::get_password(&name) })
        });
        let ssh_task = cfg
            .ssh
            .as_ref()
            .filter(|ssh| ssh.wants_secret() && ssh.secret.is_none())
            .map(|_| {
                let account = ssh_account(&cfg.name);
                cx.background_spawn(async move { skimrow_config::secret::get_password(&account) })
            });
        let phase = if pw_task.is_some() || ssh_task.is_some() {
            ConnPhase::Keychain
        } else {
            ConnPhase::Server
        };
        let name = cfg.name.clone();
        let task = cx.spawn(async move |this, cx| {
            let mut cfg = cfg;
            if let Some(task) = pw_task {
                cfg.password = task.await;
            }
            if let (Some(task), Some(ssh)) = (ssh_task, &mut cfg.ssh) {
                ssh.secret = task.await;
            }
            let (mut phases, opening) = db.open_watched(cfg.clone());
            // The phases, while it opens; dropped (stopped) with this task.
            let weak = this.clone();
            let _phases = cx.spawn(async move |cx| {
                while let Some(phase) = phases.recv().await {
                    weak.update(cx, |this, cx| this.set_phase(gen, phase.into(), cx))
                        .ok();
                }
            });
            let result = opening.await;
            // Kept, with the resolved passwords: it configures the completion
            // server, or is connected again once a new SSH host key is trusted.
            this.update(cx, |this, cx| {
                this.done(gen, key, result, cfg, cx);
                cx.notify();
            })
            .ok();
        });
        // Replacing a connect in flight drops (abandons) it.
        self.connecting = Some(Connecting {
            gen,
            name,
            phase,
            since: Instant::now(),
            task: Some(task),
        });
        cx.notify();
    }

    fn set_phase(&mut self, gen: u64, phase: ConnPhase, cx: &mut Context<Self>) {
        if let Some(c) = self.connecting.as_mut().filter(|c| c.gen == gen) {
            c.phase = phase;
            cx.notify();
        }
    }

    /// A connect is over. One that was abandoned or replaced meanwhile is
    /// closed again, never applied.
    fn done(
        &mut self,
        gen: u64,
        key: Option<String>,
        result: Result<Connected, DbError>,
        cfg: ConnectionConfig,
        cx: &mut Context<Self>,
    ) {
        if gen != self.gen {
            if let Ok(stale) = result {
                self.db.disconnect(stale.id);
            }
            return;
        }
        // This runs inside that task: let it finish rather than dropping it.
        if let Some(task) = self.connecting.as_mut().and_then(|c| c.task.take()) {
            task.detach();
        }
        match result {
            Ok(connected) => {
                let conn = connected.id;
                log(format!("connected (conn={conn})"));
                self.conn = Some(conn);
                self.say("Connected. Loading schemas…".into(), cx);
                if let Some(c) = &mut self.connecting {
                    c.phase = ConnPhase::Schemas;
                }
                self.start_lsp(&lsp_config(&cfg, connected.local), cx);
                cx.emit(ConnectionEvent::Connected { conn, cfg, key });
            }
            Err(e) => {
                log(format!("connect failed: {e}"));
                self.connecting = None;
                self.say(format!("Connection failed: {e}"), cx);
                self.error = Some(match &e {
                    // Already says what failed.
                    DbError::Connect(why) => why.clone(),
                    e => e.to_string(),
                });
                // The workspace asks whether to trust it.
                if let DbError::UnknownHostKey(host_key) = e {
                    cx.emit(ConnectionEvent::UnknownHostKey { host_key, cfg, key });
                }
            }
        }
    }

    /// The connecting loader's Cancel: abandon the connect (the worker stops
    /// dialing) and say so where it was.
    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.connecting.as_ref().is_none_or(|c| c.connected()) {
            return;
        }
        self.connecting = None;
        self.gen += 1;
        self.error = Some("Cancelled".into());
        self.say("Connect cancelled".into(), cx);
        cx.notify();
    }

    /// (Re)start the bundled `sqls` server for the just-connected database, so
    /// SQL editors get schema-aware completion. Best-effort: if `sqls` isn't
    /// bundled/installed we log and carry on with no completion. Finding it
    /// (a PATH scan) and spawning it happen off the UI thread; a server started
    /// for a connection that has been replaced meanwhile is dropped (killed).
    fn start_lsp(&mut self, cfg: &ConnectionConfig, cx: &mut Context<Self>) {
        // Drop any previous server (kills the process) before starting a new one.
        *self.lsp_slot.borrow_mut() = None;
        self.lsp_gen += 1;
        let gen = self.lsp_gen;
        let cfg = cfg.clone();
        let spawned = cx.background_spawn(async move {
            let Some(exe) = lsp::sqls_path() else {
                return Err("sqls not found; SQL completion disabled".to_string());
            };
            lsp::LspHandle::spawn(&exe, &cfg).map_err(|e| format!("sqls spawn failed: {e}"))
        });
        cx.spawn(async move |this, cx| {
            let spawned = spawned.await;
            this.update(cx, |this, _| match spawned {
                Ok(h) if this.lsp_gen == gen => {
                    *this.lsp_slot.borrow_mut() = Some(h);
                    log("sqls started");
                }
                Ok(_) => {}
                Err(e) => log(e),
            })
            .ok();
        })
        .detach();
    }
}

/// The workspace's side: the connection's entity wired up, what a connection
/// change means for the rest of the app.
impl Workspace {
    pub(super) fn make_connection(
        db: DbHandle,
        cfg: Option<ConnectionConfig>,
        cx: &mut Context<Self>,
    ) -> Entity<Connection> {
        let connection = cx.new(|_| Connection::new(db, cfg));
        cx.observe(&connection, |this, _, cx| {
            // A connect shows a loader with a counter.
            this.tick_wait_labels(cx);
            cx.notify();
        })
        .detach();
        cx.subscribe(&connection, |this, _, event: &ConnectionEvent, cx| {
            match event {
                ConnectionEvent::Status(message) => this.status = message.clone(),
                ConnectionEvent::Connected { conn, cfg, key } => {
                    this.db.set_pool_size(*conn, this.settings.pool_size);
                    // Reopen its saved tabs — not if the user has moved on to
                    // another connection meanwhile.
                    let key = key.clone();
                    this.with_window(cx, move |this, window, cx| {
                        if this.conn(cx).is_some() && this.conn_key == key {
                            this.restore_session(window, cx);
                        }
                    });
                    let (conn, dbname) = (*conn, cfg.dbname.clone());
                    this.tree.update(cx, |t, _| t.connected(conn, dbname));
                    this.load_schemas(cx);
                }
                // Ask whether to trust it — unless the user has moved on.
                ConnectionEvent::UnknownHostKey { host_key, cfg, key } => {
                    if this.conn(cx).is_none() && this.conn_key == *key {
                        this.show_modal(
                            Modal::TrustHostKey(Box::new(TrustHostKey {
                                key: host_key.clone(),
                                cfg: cfg.clone(),
                            })),
                            cx,
                        );
                    }
                }
            }
            cx.notify();
        })
        .detach();
        connection
    }

    /// The open connection.
    pub(super) fn conn(&self, cx: &App) -> Option<ConnId> {
        self.connection.read(cx).conn
    }

    /// What the workspace connects to, or last did.
    pub(super) fn conn_cfg<'a>(&self, cx: &'a App) -> Option<&'a ConnectionConfig> {
        self.connection.read(cx).cfg.as_ref()
    }

    /// The connect in flight.
    pub(super) fn connecting<'a>(&self, cx: &'a App) -> Option<&'a Connecting> {
        self.connection.read(cx).connecting.as_ref()
    }

    /// The SQL editors' completion server (filled once connected).
    pub(super) fn lsp_slot(&self, cx: &App) -> LspSlot {
        self.connection.read(cx).lsp_slot.clone()
    }

    /// Connect with `cfg`, abandoning a connect still in flight (see
    /// `Connection::start`).
    pub(super) fn start_connect(&mut self, cfg: ConnectionConfig, cx: &mut Context<Self>) {
        let key = self.conn_key.clone();
        let timeout = conn::connect_timeout(&self.settings);
        self.connection
            .update(cx, |c, cx| c.start(cfg, key, timeout, cx));
    }

    /// The connecting loader's Cancel.
    pub(super) fn cancel_connect(&mut self, cx: &mut Context<Self>) {
        self.connection.update(cx, |c, cx| c.cancel(cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqls_connects_at_the_tunnel() {
        let mut cfg = ConnectionConfig::new("n", "db.internal", "d", "u");
        cfg.ssl_mode = SslMode::VerifyFull;
        assert_eq!(lsp_config(&cfg, None).host, "db.internal");
        let local = lsp_config(&cfg, Some("127.0.0.1:40001".parse().unwrap()));
        assert_eq!((local.host.as_str(), local.port), ("127.0.0.1", 40001));
        // No host name to check the certificate against there.
        assert_eq!(local.ssl_mode, SslMode::VerifyCa);
        cfg.ssl_mode = SslMode::Require;
        let local = lsp_config(&cfg, Some("127.0.0.1:40001".parse().unwrap()));
        assert_eq!(local.ssl_mode, SslMode::Require);
    }
}
