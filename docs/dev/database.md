# Database: pool, sessions, connecting, SSH

The data layer (`crates/skimrow-db`) and the connect flow around it. Part of the agent notes — see `AGENTS.md`.

- **DB pool** (`skimrow-db/src/pool.rs` decides, `actor.rs` carries it out). `Pool` holds
  the bookkeeping and makes every decision — which job starts on which connection, how many
  to dial, what a returned connection becomes, which idle ones close — with no I/O; it's
  generic over the connection and the job, and unit-tested with stand-ins. `ConnState::pump`
  turns its `Plan` into spawned runs and dials; their results come back as `Command`s and
  go into `Pool::dialed` / `job_done`. Postgres runs ONE statement at a time per
  connection, and skimrow used to have one connection: every tab, the tree, describe and the
  pager's count queued on it (a 30s count froze every other tab), and `cancel` hit whatever
  that connection happened to be running — often ANOTHER tab's query ("other tabs stop
  loading after a cancel"). Now each `ConnId` has a pool like Go's `database/sql`: a job
  borrows an idle connection, dials one while fewer than the pool size are open, else
  waits; idle ones close after 5 min (the newest stays warm). Size = Settings →
  "Connections per database" (`Settings.pool_size`, default 4, `set_pool_size` live).
  (A connection PER TAB was tried first and rejected by the user — don't go back to it.)
  - Jobs belong to a `Session { conn, id }`: the app uses the tab id (`query.rs::
    tab_session`; tab ids start at 1), introspection `Session::SHARED` (0, what a bare
    `ConnId` converts to). A session's jobs run ONE AT A TIME in order (a tab's query →
    describe → …); the shared session's run side by side. `Tab.db_session` holds a
    `TabSession` whose `Drop` sends `close_session` (any tab-removal path).
  - **Transaction pinning.** A run that leaves a transaction open keeps its connection
    pinned to its session until a later run ends it, or the session closes (connection
    closed → server rolls back). Detected exactly: after a run that MIGHT begin one
    (`skimrow_sql::may_begin`: mentions BEGIN/START) or ran pinned, `in_transaction` asks
    `SELECT now() <> statement_timestamp()` (inside a block `now()` is the block's start;
    error 25P02 = aborted block, still in it) — tokio-postgres drops the protocol's
    ReadyForQuery status byte, so there's no direct way. Reported to the UI as
    `QueryEvent::Transaction(bool)` (always sent last for queries) → `Tab.in_transaction`
    → amber dot on the chip + "Transaction open" toolbar badge. Pinned connections sit
    OUTSIDE the pool size (`Pool.pinned`), so a forgotten BEGIN can't starve the rest.
    A job on a pinned session knows it (`Ran.in_transaction` → `execute`): Apply then
    runs as a savepoint inside the user's transaction, never `BEGIN … COMMIT` (see
    `editing.md`).
  - **No other session state survives.** `skimrow_sql::may_change_session` (SET, temp, PREPARE,
    LISTEN, DECLARE, advisory locks — whole-word, any case; a hit in a string just costs a
    round trip) marks the connection dirty — kept across a pinned stretch, so a temp table
    made inside a transaction is caught when it ends — and it's `DISCARD ALL`ed before
    going back to the pool, then `clear_type_cache()` (DISCARD deallocates the statements
    tokio-postgres caches type lookups in).
  - **Exact cancel**: `cancel(session)` bumps the session's `watch` to its last job
    number; the running job sends a cancel request, queued ones fail with
    `DbError::Cancelled`, and the connection is handed back only AFTER the cancel request
    has landed — Postgres applies a cancel to whatever the backend runs when it arrives
    (ignored while idle), so a late one would hit the next borrower.
  - The worker loop alone owns every pool (no locks): jobs report back through its own
    sender (`Command::JobDone` / `Dialed` / `Opened`). **Nothing slow runs ON the loop**:
    `Connect` is spawned (like `Test` / `SetSetup`) and reports back as `Opened` — awaiting it
    inline used to stall every other command, Stop included, for as long as a slow server
    took. The spawned connect `select!`s on `reply.closed()`, so dropping `open`'s future
    abandons the dial; an `Opened` whose caller left is dropped (closes it). Dial failure fails the first waiting job, or
    all of them when no live connection could come back. The TLS connector is built once
    per connection (on `spawn_blocking`, `actor.rs::connector_for`) and reused by every dial
    and cancel (verifying modes load the OS trust store — slow on Windows).
  - **Connection setup** is PER CONNECTION (`ConnectionEntry.params` lines + `init_sql`,
    edited in the connection form; `skimrow_db::ConnSetup`, carried on `ConnectionConfig.setup`;
    the env connection has none). Params: libpq client keys (`application_name`,
    `connect_timeout`, `options`, keepalives…) set the tokio-postgres `Config`; ANY other key
    is a server GUC sent at startup as `-c key=value` in `options` (space/backslash
    backslash-escaped). Per-connection keys (host/port/user/dbname/sslmode…) are rejected.
    `ConnSetup::parse` validates with line numbers — the form's Save and `entry_to_config`
    (settings.json is hand-editable; `connect_saved` reports a bad line) both go through it.
    Init SQL runs in `dial` AND again after `DISCARD ALL` (which resets SETs; startup `-c`
    params survive it, being the session defaults) — failing there retires the connection.
    Editing the LIVE connection's setup only: `DbHandle::set_setup` dials a TRIAL connection
    first (error → shown in the form, nothing saved), then bumps `Pool.gen`: idle
    connections close now, busy ones as they come back (`Pooled.gen` mismatch), pinned ones
    once their transaction ends. Changing what it connects to (host/port/db/user/ssl/password)
    reconnects instead.
  - UI side, Stop (`query.rs::cancel`) frees the tab at once (`running = false`,
    `run_gen` bumped so the late result is dropped). `describe` is queued AFTER the run.
  Tests: `crates/skimrow-db/tests/sessions.rs` (parallel sessions, pool cap, cancel isolation
  + queued jobs, pinning across runs incl. aborted blocks, no SET/temp leaks incl. via a
  transaction, close rolls back). NOTE when reading `pg_stat_activity` while testing: an
  idle connection shows its LAST statement, which is often the describe's Parse of the
  user SQL or the `now() <> statement_timestamp()` check.

- **Slow networks / connecting** (`connection.rs`: the `Connection` entity, `start`,
  `Connecting`; `sidebar_view.rs::connecting_body`). A connect is `Connection.connecting:
  Some(Connecting { gen, name, phase, since, task })` from the click until the first schema list lands: the sidebar body shows a
  spinner + Cancel, after 5s the PHASE + counter (`ConnPhase::{Keychain, Certificates,
  SshTunnel, Server, Schemas}` — the worker reports the middle three through
  `DbHandle::open_watched`'s `ConnectPhases` receiver; Keychain / Schemas are app-side), and
  the title bar a spinner instead of the grey dot. Connected = phase `Schemas` (no Cancel);
  `load_schemas`' result ends it (`TreeEvent::SchemasLoaded` → `Connection::schemas_in`).
  Connected, the entity emits `ConnectionEvent::Connected`; the workspace sets the pool size,
  restores the saved tabs and loads the schema tree. Failure / timeout / Cancel →
  `Connection.error` in the sidebar
  with Retry (`connect_or_refresh`) + Connections — no auto-modal (the user's call).
  - **Latest click wins**: `Connection::start` bumps its `gen` and REPLACES `connecting`,
    dropping the old `task` → its future → `open_watched`'s reply receiver → the worker
    abandons that dial. A stale result that still lands is `disconnect`ed, never applied
    (it used to overwrite `conn` and leak the pool). `Connection::done` runs inside that task, so
    it `detach()`es it instead of dropping it.
  - **Deadline**: `Settings.connect_timeout_secs` (default 30, 0 = none; stepper over
    `util::CONNECT_TIMEOUT_STEPS`), set on the config by `Connection::start` / `test_connection`
    (`conn::connect_timeout`). Covers every dial — first connect, pool redials, Test, the
    setup trial — via `actor.rs::within`; the keychain read is NOT under it (an OS unlock
    prompt may be waiting). Applies from the next connect.
  - Label-only Buttons show no spinner from `.loading(true)` (gpui-component only swaps an
    EXISTING icon): the form's Test / Save get `.icon(spinner().small())` while busy.
  - Verified on Xvfb through a Python delaying TCP proxy (1.5s per chunk) and a black-hole
    one (accepts, never answers) — `skimrow-db/tests/connect.rs::silent_server` is the same
    trick for the timeout / abandon / worker-not-blocked tests (no Postgres needed except
    the last).

- **Connection form edits too** (`conn.rs::ConnForm`, pencil button per list row — a SIBLING
  of the row's connect click area). `ConnForm.editing` = the entry id; `fill` loads it (never
  the password: masked input, empty = keep the keychain's). Save updates the entry in place
  (same id → its tabs/scratch stay; list order kept), refuses another entry's name, and a
  rename moves the keychain password to the new name off the UI thread (`store_entry`; a
  reconnect waits for that read). Form + list buttons are right-aligned (Cancel, then primary).
  **Test** (left of them, `conn.rs::test_connection`) checks the form as Save does
  (`read_form`, shared), then `DbHandle::test`: ONE connection (SSH tunnel + setup included)
  asks `version()` and everything closes — no pool, nothing saved. Untyped secrets of an
  edited entry come from its OLD name (cache, else keychain off the UI thread). Result =
  green / red line above the buttons (`ConnForm.test`); `test_gen` drops a late answer after
  a refill or re-test. `Unserved::pass_tests` / `fail_all` answer it in UI tests.

- **SSH tunnels** (`skimrow-db/src/ssh.rs`, russh with the `ring` backend — its default aws-lc
  needs cmake + nasm on Windows). A connection with `ConnectionConfig.ssh` gets a `Tunnel`
  (owned by its `ConnState`): one SSH session + a listener on a free 127.0.0.1 port, each
  accepted socket carried over its own `direct-tcpip` channel. Everything dials that local
  end — pool dials, CANCEL requests, and `sqls` (`DbHandle::open` returns `Connected.local`;
  `connection.rs::lsp_config` points sqls there, verify-full → verify-ca as it has no real host
  name). Postgres gets it as tokio-postgres `hostaddr` (`to_pg_config_at`): `host` stays the
  real name, so TLS verify-full and the cancel token's TLS still check it. DON'T call
  `Config::port` twice — it APPENDS (two ports for one host = config error).
  - Host keys: looked up in `~/.ssh/known_hosts` (read only) + skimrow's own
    `<config>/skimrow/known_hosts` (`skimrow_config::known_hosts_files`). Unknown =
    `DbError::UnknownHostKey(HostKey)` → `Modal::TrustHostKey` (fingerprint) → Trust writes
    skimrow's file (`skimrow_db::trust_host_key`; a no-op under test) and connects again. A CHANGED
    key is refused with the file + line. russh's `learn_known_hosts_path` starts a new file
    with a blank line, hence our own writer.
  - Auth: `SshAuth::{Key(path; empty = id_ed25519/id_ecdsa/id_rsa), Password (falls back to
    keyboard-interactive), Agent (SSH_AUTH_SOCK; Windows: OpenSSH agent pipe, then Pageant)}`.
    The password / key passphrase is in the keychain under `secret::ssh_account(name)`
    (`"<name> (ssh)"`), resolved off the UI thread in `start_connect` like the DB password;
    `store_entry` stores / renames / deletes both secrets in one background task.
  - A dead session (network drop, sshd restart) is reopened by the next channel open; a
    channel that doesn't open within 10s marks the session stale (a quietly dead socket isn't
    `is_closed()` until keepalives run out). A failed dial reports the tunnel's reason
    (`Tunnel::failure`), not the bare closed socket.
  - Tests: `skimrow-db/tests/ssh.rs`, gated on `SKIMROW_TEST_SSH_{HOST,PORT,USER,KEY}` + the Postgres
    env. An unprivileged sshd works for it (own host key, `UsePAM no`, `StrictModes no`,
    `AuthorizedKeysFile` in /tmp, high port; it can only log in as you, password auth fails).
