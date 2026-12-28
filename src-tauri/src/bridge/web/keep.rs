//! Keeping a console's sign-in alive. The server counts only requests as use, not the
//! open picture, and its page sends none while the console is open: an iLO ends the
//! sign-in after its time limit (30 minutes, unless set otherwise) and the console with
//! it. So Rust reads the session every few minutes, whatever the web view is doing.
//!
//! Only while the console is open, or was a moment ago (the page loads, or connects
//! again): a sign-in nobody uses is left to run out. A session that is gone is not asked
//! for again and never made anew here.

use super::{stopped, ConsoleError, ErrorKind, Inner, SessionState};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

/// How often it is looked at whether a read is due.
const TICK: Duration = Duration::from_secs(5);
/// A read that got no answer is tried again after this, so many times in a row; then it
/// waits for the next regular one.
const RETRY: Duration = Duration::from_secs(30);
const QUICK_TRIES: u32 = 5;
/// One read, connecting included.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// The same when the tab waits for the answer.
const ASK_TIMEOUT: Duration = Duration::from_secs(5);
/// The clock went on this much more than Charon did: the computer was asleep.
const SLEPT: Duration = Duration::from_secs(20);
/// How long a console may be away and still count as open.
const AWAY: Duration = Duration::from_secs(120);

/// When the next read is due. Pure.
struct Plan {
    every: Duration,
    next: Instant,
    failed: u32,
    /// The wall clock at the last look: timers stand still while the computer sleeps.
    wall: SystemTime,
}

impl Plan {
    fn new(every: Duration, now: Instant, wall: SystemTime) -> Self {
        Self {
            every,
            next: now + every,
            failed: 0,
            wall,
        }
    }

    fn due(&mut self, now: Instant, wall: SystemTime) -> bool {
        let passed = wall.duration_since(self.wall).unwrap_or_default();
        self.wall = wall;
        if passed > TICK + SLEPT {
            (self.next, self.failed) = (now, 0);
        }
        now >= self.next
    }

    fn done(&mut self, answered: bool, now: Instant, wall: SystemTime) {
        self.wall = wall;
        self.failed = if answered { 0 } else { self.failed + 1 };
        let quick = (1..=QUICK_TRIES).contains(&self.failed);
        self.next = now + if quick { RETRY } else { self.every };
    }
}

pub(super) async fn run(inner: Arc<Inner>, every: Duration, wall: impl Fn() -> SystemTime) {
    let work = async {
        let mut plan = Plan::new(every, Instant::now(), wall());
        while !inner.gone.load(Ordering::SeqCst) {
            tokio::time::sleep(TICK).await;
            if !plan.due(Instant::now(), wall()) || !open_lately(&inner) {
                continue;
            }
            let answered = read(&inner, READ_TIMEOUT).await != SessionState::Unknown;
            if !answered && plan.failed == 0 {
                tracing::info!("{} sign-in: no answer, trying again", inner.vendor.name());
            }
            plan.done(answered, Instant::now(), wall());
        }
    };
    tokio::select! {
        biased;
        _ = stopped(inner.stop.subscribe()) => {}
        _ = work => {}
    }
}

fn open_lately(inner: &Inner) -> bool {
    inner.input.lock().unwrap().is_some() || inner.seen.lock().unwrap().elapsed() < AWAY
}

async fn read(inner: &Inner, limit: Duration) -> SessionState {
    if inner.gone.load(Ordering::SeqCst) {
        return SessionState::Gone;
    }
    let ask = inner.vendor.session(&inner.up, &inner.login);
    let s = tokio::time::timeout(limit, ask)
        .await
        .unwrap_or(SessionState::Unknown);
    if s == SessionState::Gone && !inner.gone.swap(true, Ordering::SeqCst) {
        tracing::info!("{} sign-in: ended by the server", inner.vendor.name());
    }
    s
}

/// Why the console ended or was refused, once the server was asked whether the sign-in
/// still holds. `told` = what is known already, looked at again after the answer: a
/// notice can come later than the end. `open` = the sign-in may be behind this kind of
/// failure. The outer None = Charon itself is ending the console.
pub(super) async fn why(
    inner: &Inner,
    told: impl Fn() -> Option<ConsoleError>,
    open: fn(ErrorKind) -> bool,
) -> Option<Option<ConsoleError>> {
    let settled = |e: &Option<ConsoleError>| e.as_ref().is_some_and(|e| !open(e.kind));
    let first = told();
    if settled(&first) {
        return Some(first);
    }
    let state = tokio::select! {
        biased;
        _ = stopped(inner.stop.subscribe()) => return None,
        s = read(inner, ASK_TIMEOUT) => s,
    };
    let now = told();
    Some(if settled(&now) {
        now
    } else {
        verdict(inner.vendor.name(), now, state)
    })
}

fn verdict(name: &str, told: Option<ConsoleError>, state: SessionState) -> Option<ConsoleError> {
    match state {
        SessionState::Gone => Some(ConsoleError::new(
            ErrorKind::SessionEnded,
            format!("The {name} ended Charon's sign-in, so the console closed."),
        )),
        SessionState::Valid {
            console: Some(false),
        } => Some(ConsoleError::new(
            ErrorKind::NoPrivilege,
            format!("this {name} account does not have the Remote Console privilege"),
        )),
        _ => told,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn reads_come_every_few_minutes_and_sooner_after_a_failure() {
        let (t0, w0) = (Instant::now(), SystemTime::now());
        let mut p = Plan::new(4 * MIN, t0, w0);
        let mut at = Vec::new();
        for s in (0..3600).step_by(5) {
            let d = Duration::from_secs(s);
            if p.due(t0 + d, w0 + d) {
                at.push(s);
                // No answer from minute 8 to minute 20.
                p.done(!(480..1200).contains(&s), t0 + d, w0 + d);
            }
        }
        assert_eq!(
            at,
            [
                240, 480, 510, 540, 570, 600, 630, 870, 1110, 1350, 1590, 1830, 2070, 2310, 2550,
                2790, 3030, 3270, 3510
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn waking_up_reads_at_once() {
        let (t0, w0) = (Instant::now(), SystemTime::now());
        let mut p = Plan::new(4 * MIN, t0, w0);
        let s = Duration::from_secs(5);
        assert!(!p.due(t0 + s, w0 + s));
        // An hour asleep, of which the timers saw nothing.
        assert!(p.due(t0 + 2 * s, w0 + 60 * MIN));
        p.done(true, t0 + 2 * s, w0 + 60 * MIN);
        assert!(!p.due(t0 + 3 * s, w0 + 60 * MIN + s));
        // The clock set back is no sleep.
        assert!(!p.due(t0 + 4 * s, w0));
    }

    #[test]
    fn each_end_gets_its_own_words() {
        let unclear = || Some(ConsoleError::new(ErrorKind::EndedUnclear, "unclear"));
        let kind = |told, s| verdict("iLO", told, s).map(|e| e.kind);
        let valid = |console| SessionState::Valid { console };
        assert_eq!(
            verdict("iLO", unclear(), SessionState::Gone)
                .unwrap()
                .message,
            "The iLO ended Charon's sign-in, so the console closed."
        );
        assert_eq!(
            kind(None, SessionState::Gone),
            Some(ErrorKind::SessionEnded)
        );
        for told in [None, unclear()] {
            assert_eq!(kind(told, valid(Some(false))), Some(ErrorKind::NoPrivilege));
        }
        for s in [valid(Some(true)), valid(None), SessionState::Unknown] {
            assert_eq!(kind(unclear(), s), Some(ErrorKind::EndedUnclear));
            assert_eq!(kind(None, s), None);
        }
    }
}
