//! A connection's pool: its bookkeeping and every decision, with no I/O —
//! which queued job starts on which connection, how many connections to dial,
//! what becomes of a connection a job hands back, which idle ones to close.
//! The actor (`actor.rs`) carries the decisions out — it spawns the runs and
//! the dials — and reports what happened back. Generic over the connection
//! and the job, so the tests below drive it with stand-ins: no runtime, no
//! Postgres.
//!
//! The rules:
//! - A session's jobs run one at a time, in order; the shared session's run
//!   side by side.
//! - A session inside a transaction keeps ("pins") its connection until the
//!   transaction is over. Pinned connections don't count against the pool
//!   size: a long transaction never starves the other tabs.
//! - At most `size` other connections are open: idle, busy or being dialed.
//! - A connection opened under an older setup (`set_setup`) is closed when it
//!   comes back, instead of going back to the pool.

use crate::DbError;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Idle pooled connections beyond the last one close after this long unused.
pub(crate) const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// What the pool needs of a connection.
pub(crate) trait PoolConn {
    /// The server or the network closed it.
    fn is_closed(&self) -> bool;
}

/// What the pool needs of a job.
pub(crate) trait PoolJob {
    /// Answer it with `err` instead of running it.
    fn fail(self, err: DbError);
}

/// A pooled connection and the setup it was opened with.
pub(crate) struct Pooled<C> {
    pub(crate) client: C,
    /// `Pool::gen` when it was dialed. One from an older setup is closed
    /// instead of going back to the pool.
    pub(crate) gen: u64,
}

/// A job waiting for its turn.
pub(crate) struct Queued<J> {
    pub(crate) session: u64,
    /// Its number within the session (cancel cuts at one).
    pub(crate) n: u64,
    pub(crate) job: J,
    /// The automatic second attempt after a connection turned out dead at
    /// submit; one that still can't submit reports failure instead of looping.
    pub(crate) retried: bool,
}

/// How a job left its connection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Ran {
    /// It ran on the session's pinned connection.
    pub(crate) was_pinned: bool,
    /// A transaction is open on the connection now.
    pub(crate) in_transaction: bool,
    /// Something during the pinned stretch may have changed session state;
    /// reset before the connection is shared again.
    pub(crate) dirty: bool,
}

/// A job to start now, on `client`.
pub(crate) struct Start<C, J> {
    pub(crate) queued: Queued<J>,
    pub(crate) client: Pooled<C>,
    /// What the connection was like before (its transaction, if pinned).
    pub(crate) before: Ran,
    /// Its session's cancel signal: jobs numbered up to the value stop.
    pub(crate) cancelled: watch::Receiver<u64>,
}

/// What `Pool::plan` decided: jobs to start, and connections to dial.
pub(crate) struct Plan<C, J> {
    pub(crate) starts: Vec<Start<C, J>>,
    pub(crate) dial: usize,
}

/// A session's bookkeeping.
struct SessionState<C> {
    /// Number of the last job given to it.
    last_job: u64,
    /// Its jobs running now (at most one, except for the shared session).
    running: usize,
    /// Cancel signal for its running jobs: those numbered up to the value
    /// stop. Dropping it (connection closed) stops them too.
    cancelled: watch::Sender<u64>,
    /// Its connection while a transaction is open on it, and whether that
    /// needs a reset once the transaction is over.
    pinned: Option<(Pooled<C>, bool)>,
    /// Closed by the caller; forgotten once its last job is back.
    closed: bool,
}

impl<C> SessionState<C> {
    fn new() -> Self {
        Self {
            last_job: 0,
            running: 0,
            cancelled: watch::channel(0).0,
            pinned: None,
            closed: false,
        }
    }
}

/// The shared session's id (`Session::SHARED`): its jobs run side by side.
const SHARED: u64 = 0;

/// One connection's pool.
pub(crate) struct Pool<C, J> {
    /// Bumped whenever the setup changes; connections carry the value they
    /// were opened with.
    gen: u64,
    /// Most connections open at once (pinned ones aside).
    size: usize,
    /// Connections open now: idle, busy, pinned or being dialed.
    open: usize,
    dialing: usize,
    /// Of `open`, the ones pinned to a session (outside the pool size).
    pinned: usize,
    /// Idle connections, each with when it was last given back.
    idle: Vec<(Pooled<C>, Instant)>,
    /// Jobs not started yet, in arrival order.
    queue: VecDeque<Queued<J>>,
    sessions: HashMap<u64, SessionState<C>>,
}

impl<C: PoolConn, J: PoolJob> Pool<C, J> {
    /// A pool of `size` holding `first`, the connection the connect opened.
    pub(crate) fn new(first: C, size: usize, now: Instant) -> Self {
        Self {
            gen: 0,
            size: size.max(1),
            open: 1,
            dialing: 0,
            pinned: 0,
            idle: vec![(
                Pooled {
                    client: first,
                    gen: 0,
                },
                now,
            )],
            queue: VecDeque::new(),
            sessions: HashMap::new(),
        }
    }

    /// The current setup's number (a dial reports it back).
    pub(crate) fn gen(&self) -> u64 {
        self.gen
    }

    pub(crate) fn submit(&mut self, session: u64, job: J) {
        let s = self
            .sessions
            .entry(session)
            .or_insert_with(SessionState::new);
        // Reused after a close: numbering goes on, so the close's cancel
        // doesn't reach the new jobs.
        s.closed = false;
        s.last_job += 1;
        self.queue.push_back(Queued {
            session,
            n: s.last_job,
            job,
            retried: false,
        });
    }

    /// Whether `q` may start now: one job at a time per session (the shared
    /// session's run side by side).
    fn runnable(&self, q: &Queued<J>) -> bool {
        q.session == SHARED || self.sessions.get(&q.session).is_none_or(|s| s.running == 0)
    }

    fn is_pinned(&self, session: u64) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(|s| s.pinned.is_some())
    }

    /// An idle connection that is still alive.
    fn take_idle(&mut self) -> Option<Pooled<C>> {
        while let Some((pooled, _)) = self.idle.pop() {
            if !pooled.client.is_closed() {
                return Some(pooled);
            }
            self.open -= 1;
        }
        None
    }

    /// Every job that can get a connection now, and how many connections to
    /// dial for the ones that can't (up to the pool size). The caller starts
    /// them and dials; each dial comes back through `dialed`.
    pub(crate) fn plan(&mut self) -> Plan<C, J> {
        let mut starts = Vec::new();
        let mut waiting: usize = 0;
        let mut i = 0;
        while i < self.queue.len() {
            if !self.runnable(&self.queue[i]) {
                i += 1;
                continue;
            }
            let session = self.queue[i].session;
            let pinned = self
                .sessions
                .get_mut(&session)
                .and_then(|s| s.pinned.take());
            let before = Ran {
                was_pinned: pinned.is_some(),
                in_transaction: pinned.is_some(),
                dirty: pinned.as_ref().is_some_and(|(_, dirty)| *dirty),
            };
            match pinned.map(|(c, _)| c).or_else(|| self.take_idle()) {
                Some(client) => {
                    let queued = self.queue.remove(i).expect("index in range");
                    let s = self
                        .sessions
                        .entry(queued.session)
                        .or_insert_with(SessionState::new);
                    s.running += 1;
                    let cancelled = s.cancelled.subscribe();
                    starts.push(Start {
                        queued,
                        client,
                        before,
                        cancelled,
                    });
                }
                None => {
                    waiting += 1;
                    i += 1;
                }
            }
        }
        let room = (self.size + self.pinned).saturating_sub(self.open);
        let dial = waiting.saturating_sub(self.dialing).min(room);
        self.open += dial;
        self.dialing += dial;
        Plan { starts, dial }
    }

    /// A dial `plan` asked for is over: the connection joins the pool — not
    /// when it was opened under a setup replaced meanwhile (the next `plan`
    /// dials again) — or the error goes to the jobs waiting.
    pub(crate) fn dialed(&mut self, gen: u64, result: Result<C, DbError>, now: Instant) {
        self.dialing -= 1;
        match result {
            Ok(client) if gen == self.gen => self.idle.push((Pooled { client, gen }, now)),
            Ok(_) => self.open -= 1,
            Err(e) => {
                self.open -= 1;
                self.dial_failed(e);
            }
        }
    }

    /// A dial failed: the first job waiting for a pool connection gets the
    /// error — all of them when no connection is left that could come back.
    fn dial_failed(&mut self, err: DbError) {
        let live = self.open - self.dialing;
        let mut failed = false;
        let mut i = 0;
        while i < self.queue.len() {
            let q = &self.queue[i];
            if self.runnable(q) && !self.is_pinned(q.session) && (live == 0 || !failed) {
                let q = self.queue.remove(i).expect("index in range");
                q.job.fail(err.clone());
                failed = true;
            } else {
                i += 1;
            }
        }
    }

    /// Fail and drop every queued job of `session`.
    fn drop_queued(&mut self, session: u64) {
        let (gone, kept) = std::mem::take(&mut self.queue)
            .into_iter()
            .partition(|q| q.session == session);
        self.queue = kept;
        for q in gone {
            q.job.fail(DbError::Cancelled);
        }
    }

    /// Stop `session`'s running job and drop its queued ones.
    pub(crate) fn cancel(&mut self, session: u64) {
        if let Some(s) = self.sessions.get(&session) {
            s.cancelled.send_replace(s.last_job);
        }
        self.drop_queued(session);
    }

    /// The caller is done with `session`: cancel it, and close its pinned
    /// connection (which rolls its transaction back).
    pub(crate) fn close(&mut self, session: u64) {
        self.cancel(session);
        let Some(s) = self.sessions.get_mut(&session) else {
            return;
        };
        s.closed = true;
        if s.pinned.take().is_some() {
            self.open -= 1;
            self.pinned -= 1;
        }
        if s.running == 0 {
            self.sessions.remove(&session);
        }
    }

    /// A job's connection came back (`None`: it died), as the job left it
    /// (`ran`); `retry` is a job to queue again at the front.
    pub(crate) fn job_done(
        &mut self,
        session: u64,
        client: Option<Pooled<C>>,
        ran: Ran,
        retry: Option<Queued<J>>,
        now: Instant,
    ) {
        if ran.was_pinned {
            // Counted again below if it stays pinned.
            self.pinned -= 1;
        }
        let closed = self.sessions.get(&session).is_none_or(|s| s.closed);
        let over = self.open - self.pinned > self.size;
        match client.filter(|c| !c.client.is_closed()) {
            None => self.open -= 1,
            // An open transaction keeps its connection even under an older
            // setup; it is retired once the transaction is over.
            Some(c) if ran.in_transaction && !closed => {
                if let Some(s) = self.sessions.get_mut(&session) {
                    s.pinned = Some((c, ran.dirty));
                    self.pinned += 1;
                }
            }
            // A closed session's transaction, over the (lowered) pool size, or
            // opened under an older setup: close it (the server rolls a
            // transaction back).
            Some(c) if ran.in_transaction || over || c.gen != self.gen => self.open -= 1,
            Some(c) => self.idle.push((c, now)),
        }
        if let Some(s) = self.sessions.get_mut(&session) {
            s.running -= 1;
            if s.closed && s.running == 0 {
                self.sessions.remove(&session);
            }
        }
        if let Some(q) = retry {
            self.queue.push_front(q);
        }
    }

    /// Close connections idle longer than `IDLE_TIMEOUT`, keeping the newest
    /// one warm.
    pub(crate) fn reap(&mut self, now: Instant) {
        let newest = self.idle.iter().map(|(_, at)| *at).max();
        let before = self.idle.len();
        self.idle.retain(|(c, at)| {
            !c.client.is_closed() && (Some(*at) == newest || now - *at < IDLE_TIMEOUT)
        });
        self.open -= before - self.idle.len();
    }

    /// A new setup. `trial` is a connection already opened with it: the idle
    /// connections make way for it, and busy ones are closed as they come back
    /// (pinned ones once their transaction is over).
    pub(crate) fn set_setup(&mut self, trial: C, now: Instant) {
        self.gen += 1;
        self.open -= self.idle.len();
        self.idle.clear();
        if self.open - self.pinned < self.size {
            self.open += 1;
            let pooled = Pooled {
                client: trial,
                gen: self.gen,
            };
            self.idle.push((pooled, now));
        }
    }

    /// A new pool size (at least 1): idle connections over it close now, busy
    /// ones as they come back.
    pub(crate) fn set_size(&mut self, size: usize) {
        self.size = size.max(1);
        while self.open - self.pinned > self.size && self.idle.pop().is_some() {
            self.open -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// A stand-in connection: a name, and whether it's closed.
    #[derive(Debug)]
    struct Conn(&'static str, Rc<Cell<bool>>);

    impl Conn {
        fn new(name: &'static str) -> Self {
            Conn(name, Rc::new(Cell::new(false)))
        }
    }

    impl PoolConn for Conn {
        fn is_closed(&self) -> bool {
            self.1.get()
        }
    }

    /// A stand-in job: a name, and where its failure is written down.
    struct Job(&'static str, Rc<RefCell<Vec<String>>>);

    impl PoolJob for Job {
        fn fail(self, err: DbError) {
            self.1.borrow_mut().push(format!("{}: {err}", self.0));
        }
    }

    /// A pool of `size` with its first connection idle, plus the failure log
    /// its jobs write to.
    fn pool(size: usize) -> (Pool<Conn, Job>, Rc<RefCell<Vec<String>>>, Instant) {
        let now = Instant::now();
        (Pool::new(Conn::new("first"), size, now), Rc::default(), now)
    }

    fn job(name: &'static str, log: &Rc<RefCell<Vec<String>>>) -> Job {
        Job(name, log.clone())
    }

    /// The names of the jobs `plan` starts, and the connections they get.
    fn started(plan: &Plan<Conn, Job>) -> Vec<(&'static str, &'static str)> {
        plan.starts
            .iter()
            .map(|s| (s.queued.job.0, s.client.client.0))
            .collect()
    }

    /// Hand a started job's connection back as it left it.
    fn finish(p: &mut Pool<Conn, Job>, start: Start<Conn, Job>, ran: Ran, now: Instant) {
        p.job_done(start.queued.session, Some(start.client), ran, None, now);
    }

    #[test]
    fn a_job_starts_on_an_idle_connection_and_more_are_dialed() {
        let (mut p, log, _) = pool(3);
        for (session, name) in [(1, "a"), (2, "b"), (3, "c"), (4, "d")] {
            p.submit(session, job(name, &log));
        }
        let plan = p.plan();
        assert_eq!(started(&plan), [("a", "first")]);
        // Three waiting, room for two more connections.
        assert_eq!(plan.dial, 2);
        // Dials under way count: asking again dials nothing more.
        assert_eq!(p.plan().dial, 0);
    }

    #[test]
    fn a_session_runs_one_job_at_a_time_the_shared_one_side_by_side() {
        let (mut p, log, now) = pool(4);
        p.submit(1, job("a1", &log));
        p.submit(1, job("a2", &log));
        p.submit(SHARED, job("s1", &log));
        p.submit(SHARED, job("s2", &log));
        let plan = p.plan();
        assert_eq!(started(&plan), [("a1", "first")]);
        // a2 waits for a1, so only the shared session's two need connections.
        assert_eq!(plan.dial, 2);
        p.dialed(0, Ok(Conn::new("c2")), now);
        p.dialed(0, Ok(Conn::new("c3")), now);
        let names: Vec<_> = started(&p.plan()).into_iter().map(|(j, _)| j).collect();
        assert_eq!(names, ["s1", "s2"], "side by side");
        let a1 = plan.starts.into_iter().next().unwrap();
        finish(&mut p, a1, Ran::default(), now);
        assert_eq!(started(&p.plan()), [("a2", "first")]);
    }

    #[test]
    fn an_open_transaction_pins_its_connection_outside_the_pool_size() {
        let (mut p, log, now) = pool(1);
        p.submit(1, job("begin", &log));
        let start = p.plan().starts.pop().unwrap();
        let in_tx = Ran {
            in_transaction: true,
            ..Ran::default()
        };
        finish(&mut p, start, in_tx, now);
        assert_eq!((p.open, p.pinned), (1, 1));
        // Another tab still gets a connection: one is dialed beside the pin.
        p.submit(2, job("other", &log));
        let plan = p.plan();
        assert!(plan.starts.is_empty());
        assert_eq!(plan.dial, 1);
        // The pinned session's next job runs on its own connection, told so.
        p.submit(1, job("insert", &log));
        let start = p.plan().starts.pop().unwrap();
        assert_eq!(start.client.client.0, "first");
        assert!(start.before.was_pinned && start.before.in_transaction);
        // COMMIT releases the pin. The pool of 1 is taken by the dial for the
        // other tab, so this connection closes rather than going back.
        let committed = Ran {
            was_pinned: true,
            ..Ran::default()
        };
        finish(&mut p, start, committed, now);
        assert_eq!((p.pinned, p.open, p.idle.len()), (0, 1, 0));
    }

    #[test]
    fn closing_a_session_drops_its_pinned_connection() {
        let (mut p, log, now) = pool(2);
        p.submit(1, job("begin", &log));
        let start = p.plan().starts.pop().unwrap();
        let in_tx = Ran {
            in_transaction: true,
            ..Ran::default()
        };
        finish(&mut p, start, in_tx, now);
        p.close(1);
        assert_eq!((p.open, p.pinned), (0, 0));
        assert!(p.sessions.is_empty());
    }

    #[test]
    fn a_returned_connection_is_closed_when_it_must_not_be_reused() {
        // Closed by the server: gone.
        let (mut p, log, now) = pool(2);
        p.submit(1, job("a", &log));
        let start = p.plan().starts.pop().unwrap();
        start.client.client.1.set(true);
        finish(&mut p, start, Ran::default(), now);
        assert_eq!((p.open, p.idle.len()), (0, 0));

        // A closed session's transaction: closed (the server rolls it back).
        let (mut p, log, now) = pool(2);
        p.submit(1, job("a", &log));
        let start = p.plan().starts.pop().unwrap();
        p.close(1);
        let in_tx = Ran {
            in_transaction: true,
            ..Ran::default()
        };
        finish(&mut p, start, in_tx, now);
        assert_eq!((p.open, p.pinned), (0, 0));
        assert!(p.sessions.is_empty(), "forgotten once its job is back");

        // Over a lowered pool size: closed.
        let (mut p, log, now) = pool(2);
        p.submit(1, job("a", &log));
        p.submit(2, job("b", &log));
        let mut plan = p.plan();
        assert_eq!(plan.dial, 1);
        p.dialed(0, Ok(Conn::new("second")), now);
        let b = p.plan().starts.pop().unwrap();
        p.set_size(1);
        assert_eq!(p.open, 2, "both busy: nothing to close yet");
        finish(&mut p, plan.starts.remove(0), Ran::default(), now);
        finish(&mut p, b, Ran::default(), now);
        assert_eq!((p.open, p.idle.len()), (1, 1));
    }

    #[test]
    fn a_new_setup_replaces_idle_connections_and_retires_busy_ones() {
        let (mut p, log, now) = pool(3);
        p.submit(1, job("a", &log));
        p.submit(2, job("b", &log));
        let plan = p.plan();
        assert_eq!(plan.dial, 1);
        p.set_setup(Conn::new("trial"), now);
        assert_eq!(p.gen(), 1);
        assert_eq!(p.idle.len(), 1);
        assert_eq!(p.idle[0].0.client.0, "trial");
        // A dial that started before the change: dropped, not pooled.
        p.dialed(0, Ok(Conn::new("stale")), now);
        assert_eq!(p.idle.len(), 1);
        // The busy one was opened under the old setup: closed on return.
        let busy = plan.starts.into_iter().next().unwrap();
        let open = p.open;
        finish(&mut p, busy, Ran::default(), now);
        assert_eq!(p.open, open - 1);
        assert!(p.idle.iter().all(|(c, _)| c.client.0 == "trial"));
    }

    #[test]
    fn a_failed_dial_fails_one_waiting_job_or_all_with_nothing_left() {
        let (mut p, log, now) = pool(3);
        p.submit(1, job("a", &log));
        p.submit(2, job("b", &log));
        p.submit(3, job("c", &log));
        let plan = p.plan();
        assert_eq!(plan.dial, 2);
        // "first" is busy with "a": one failure per failed dial.
        p.dialed(0, Err(DbError::Connect("refused".into())), now);
        assert_eq!(log.borrow().len(), 1);
        assert!(log.borrow()[0].starts_with("b:"), "{:?}", log.borrow());
        // No connection left that could come back: every waiting job fails.
        let a = plan.starts.into_iter().next().unwrap();
        p.job_done(a.queued.session, None, Ran::default(), None, now);
        p.dialed(0, Err(DbError::Connect("refused".into())), now);
        assert_eq!(log.borrow().len(), 2);
        assert!(p.queue.is_empty());
    }

    #[test]
    fn cancel_signals_the_running_job_and_drops_the_queued_ones() {
        let (mut p, log, _) = pool(1);
        p.submit(1, job("running", &log));
        p.submit(1, job("queued", &log));
        let start = p.plan().starts.pop().unwrap();
        assert_eq!(*start.cancelled.borrow(), 0);
        p.cancel(1);
        assert!(*start.cancelled.borrow() >= start.queued.n, "it stops");
        assert_eq!(log.borrow().len(), 1);
        assert!(log.borrow()[0].starts_with("queued:"));
        assert!(p.queue.is_empty());
    }

    #[test]
    fn a_job_that_never_reached_the_server_goes_back_to_the_front() {
        let (mut p, log, now) = pool(2);
        p.submit(1, job("a", &log));
        p.submit(2, job("b", &log));
        let mut plan = p.plan();
        let a = plan.starts.remove(0);
        let retry = Queued {
            retried: true,
            ..a.queued
        };
        p.job_done(1, None, Ran::default(), Some(retry), now);
        assert_eq!(p.queue.front().map(|q| q.job.0), Some("a"));
        assert!(p.queue.front().unwrap().retried);
    }

    #[test]
    fn idle_connections_close_after_the_timeout_but_one_stays_warm() {
        let (mut p, log, start) = pool(3);
        p.submit(1, job("a", &log));
        p.submit(2, job("b", &log));
        let mut plan = p.plan();
        p.dialed(0, Ok(Conn::new("second")), start);
        let b = p.plan().starts.pop().unwrap();
        let later = start + IDLE_TIMEOUT;
        finish(&mut p, plan.starts.remove(0), Ran::default(), later);
        finish(&mut p, b, Ran::default(), later + Duration::from_secs(1));
        p.reap(later + IDLE_TIMEOUT / 2);
        assert_eq!((p.open, p.idle.len()), (2, 2), "not old enough");
        p.reap(later + IDLE_TIMEOUT * 2);
        assert_eq!((p.open, p.idle.len()), (1, 1), "the newest stays");
        assert_eq!(p.idle[0].0.client.0, "second");
    }
}
