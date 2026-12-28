//! Steady keys (R8-5): what is typed in a console page, sent as short taps.
//!
//! A console sends "these keys are down now" reports. The server's operating system
//! starts repeating a key by itself when the report without it is late (about 500 ms on
//! most systems), so a slow network or a lost key-up types a character many times.
//!
//! `Keyboard` reads the page's reports and sends every newly pressed key as down, then
//! up a few milliseconds later, whatever the page's own key-up does. Modifiers stay down
//! as long as they are held. A key the user really holds is repeated here, at a limited
//! rate, and only while the browser says that it is still down (`beat`).
//!
//! Pure: no I/O, the time is given. `web.rs` asks `poll` what to send, and `due` when to
//! ask again. One tap is still two messages, so a network that stalls between them can
//! still repeat a key; `hold` 0 puts both in one write.

use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// Modifiers, 0, up to six keys (USB HID boot keyboard).
pub type Report = [u8; 8];

/// How long a key stays down, unless the connection says otherwise.
pub const HOLD: Duration = Duration::from_millis(10);
/// Shortcuts, function keys, Esc and Del: firmware that looks only now and then must
/// see them too. Far below any repeat delay.
const LONG_HOLD: Duration = Duration::from_millis(50);
/// Between one key's up and the next key's down.
const GAP: Duration = Duration::from_millis(10);
const REPEAT_AFTER: Duration = Duration::from_millis(500);
const REPEAT_EVERY: Duration = Duration::from_millis(50);
/// When nothing has come from the server lately, it may be out of reach, and repeats
/// would pile up on the way and arrive all at once.
const REPEAT_SLOW: Duration = Duration::from_millis(500);
const SERVER_QUIET: Duration = Duration::from_millis(500);
/// The browser repeats a held key at least twice a second.
const BEAT_LASTS: Duration = Duration::from_millis(700);
/// Modifiers are let go after this long without a sign of life from the page.
const SILENCE: Duration = Duration::from_secs(10);
/// More waiting than anyone types; the rest is dropped.
const MAX_WAITING: usize = 256;

const CTRL_ALT_WIN: u8 = 0b1101_1101;

/// One key press. `after`: modifiers that stay down after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tap {
    pub mods: u8,
    /// USB usage; 0 = the modifiers alone.
    pub key: u8,
    pub after: u8,
}

enum Step {
    Mods(u8),
    /// All keys up, sent even if they are believed to be up.
    AllUp,
    Tap(Tap, Option<oneshot::Sender<()>>),
}

/// A report to send now.
pub struct Out {
    pub report: Report,
    /// To be told when the report has been written: the key is up again.
    pub done: Option<oneshot::Sender<()>>,
}

pub struct Keyboard {
    /// Off = the page's reports go on unchanged (the caller does that).
    pub steady: bool,
    pub hold: Duration,
    /// Charon types: the page's keys are followed but not sent.
    pub typing: bool,
    page: Report,
    sent: Report,
    waiting: VecDeque<Step>,
    /// The key that is down: modifiers after it, and who wants to know.
    down: Option<(u8, Option<oneshot::Sender<()>>)>,
    /// Not before this.
    ready: Instant,
    /// The key the user holds, and when it is next repeated.
    held: Option<(u8, Instant)>,
    beat: Option<Instant>,
    beat_seq: u64,
    /// The page's last sign of life, and the server's.
    page_seen: Instant,
    server_seen: Instant,
}

fn mods_only(mods: u8) -> Report {
    [mods, 0, 0, 0, 0, 0, 0, 0]
}

impl Keyboard {
    pub fn new(steady: bool, hold: Duration, now: Instant) -> Self {
        Self {
            steady,
            hold,
            typing: false,
            page: [0; 8],
            sent: [0; 8],
            waiting: VecDeque::new(),
            down: None,
            ready: now,
            held: None,
            beat: None,
            beat_seq: 0,
            page_seen: now,
            server_seen: now,
        }
    }

    /// The page's report of what is down now.
    pub fn page_report(&mut self, r: Report, now: Instant) {
        let old = std::mem::replace(&mut self.page, r);
        self.page_seen = now;
        if self.held.is_some_and(|(k, _)| !r[2..].contains(&k)) {
            self.held = None;
        }
        if self.typing || !self.steady {
            return;
        }
        let mut pressed = false;
        // 0 = no key, 1..=3 = error codes.
        for &key in r[2..].iter().filter(|k| **k > 3 && !old[2..].contains(k)) {
            pressed = true;
            self.held = Some((key, now + REPEAT_AFTER));
            self.tap(
                Tap {
                    mods: r[0],
                    key,
                    after: r[0],
                },
                None,
            );
        }
        if !pressed && r[0] != old[0] {
            self.push(Step::Mods(r[0]));
        }
        // The page lets go of everything though nothing is down: a release of its own,
        // to clear what an earlier connection may have left behind.
        if r == [0; 8] && old == r {
            self.push(Step::AllUp);
        }
    }

    /// Queue a key press. `done` is dropped unanswered if it is never sent.
    pub fn tap(&mut self, tap: Tap, done: Option<oneshot::Sender<()>>) {
        self.push(Step::Tap(tap, done));
    }

    fn push(&mut self, s: Step) {
        if self.waiting.len() < MAX_WAITING {
            self.waiting.push_back(s);
        } else if !matches!(s, Step::Tap(..)) {
            // Letting go is never dropped.
            self.waiting.pop_back();
            self.waiting.push_back(s);
        }
    }

    /// The browser says a key is still down. `seq` counts the page's signals, which may
    /// overtake each other.
    pub fn beat(&mut self, seq: u64, now: Instant) {
        if seq > self.beat_seq {
            self.beat_seq = seq;
            self.beat = Some(now);
            self.page_seen = now;
        }
    }

    /// The browser says a key went up: no repeats until it says that one is down.
    pub fn key_up(&mut self, seq: u64) {
        if seq > self.beat_seq {
            self.beat_seq = seq;
            self.beat = None;
        }
    }

    /// The page lost the keyboard. What was typed before still goes out.
    pub fn blur(&mut self) {
        self.held = None;
        self.beat = None;
        if self.steady {
            self.push(Step::Mods(0));
        }
    }

    /// Stop: nothing that waits is sent, and every key goes up.
    pub fn clear(&mut self) {
        self.held = None;
        self.beat = None;
        self.waiting.clear();
        self.waiting.push_back(Step::AllUp);
        if let Some(d) = &mut self.down {
            d.0 = 0;
        }
    }

    /// Is a key down on the server, as far as is known? (With `steady` off only the
    /// page's reports tell.)
    pub fn anything_down(&self) -> bool {
        self.sent != [0; 8] || !self.steady && self.page != [0; 8]
    }

    /// The page's last report.
    pub fn page(&self) -> Report {
        self.page
    }

    pub fn page_alive(&mut self, now: Instant) {
        self.page_seen = now;
    }

    pub fn server_alive(&mut self, now: Instant) {
        self.server_seen = self.server_seen.max(now);
    }

    fn hold_for(&self, t: &Tap) -> Duration {
        let slow = t.mods & CTRL_ALT_WIN != 0
            || matches!(t.key, 0 | 0x29 | 0x3a..=0x45 | 0x49 | 0x4c | 0x68..=0x73);
        if slow {
            self.hold.max(LONG_HOLD)
        } else {
            self.hold
        }
    }

    fn press(&mut self, t: Tap, done: Option<oneshot::Sender<()>>, now: Instant) -> Out {
        self.ready = now + self.hold_for(&t);
        self.down = Some((t.after, done));
        self.sent = [t.mods, 0, t.key, 0, 0, 0, 0, 0];
        Out {
            report: self.sent,
            done: None,
        }
    }

    /// When the held key is next repeated, if it is.
    fn repeat_at(&self, now: Instant) -> Option<Instant> {
        let (_, at) = self.held.filter(|_| self.steady && !self.typing)?;
        let beat = self.beat.filter(|b| now < *b + BEAT_LASTS)?;
        // Not after the browser's word has run out.
        let at = at.max(self.ready);
        (at < beat + BEAT_LASTS).then_some(at)
    }

    fn silence_at(&self) -> Option<Instant> {
        (self.steady && self.sent != [0; 8] && self.down.is_none())
            .then(|| self.page_seen + SILENCE)
    }

    /// The report to send now, if any. Ask until there is none.
    pub fn poll(&mut self, now: Instant) -> Option<Out> {
        if now < self.ready {
            return None;
        }
        if let Some((after, done)) = self.down.take() {
            self.ready = now + GAP;
            self.sent = mods_only(after);
            return Some(Out {
                report: self.sent,
                done,
            });
        }
        while let Some(step) = self.waiting.pop_front() {
            match step {
                Step::Tap(t, done) => return Some(self.press(t, done, now)),
                Step::Mods(m) if self.sent == mods_only(m) => {}
                Step::Mods(m) => {
                    self.sent = mods_only(m);
                    return Some(Out {
                        report: self.sent,
                        done: None,
                    });
                }
                Step::AllUp => {
                    self.sent = [0; 8];
                    return Some(Out {
                        report: self.sent,
                        done: None,
                    });
                }
            }
        }
        if self.repeat_at(now).is_some_and(|at| at <= now) {
            let key = self.held.map_or(0, |h| h.0);
            let quiet = now.duration_since(self.server_seen) > SERVER_QUIET;
            self.held = Some((key, now + if quiet { REPEAT_SLOW } else { REPEAT_EVERY }));
            let mods = self.page[0];
            let t = Tap {
                mods,
                key,
                after: mods,
            };
            return Some(self.press(t, None, now));
        }
        if self.silence_at().is_some_and(|at| at <= now) {
            self.sent = [0; 8];
            return Some(Out {
                report: self.sent,
                done: None,
            });
        }
        None
    }

    /// When `poll` may have something, if nothing else happens.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        if self.down.is_some() || !self.waiting.is_empty() {
            return Some(self.ready);
        }
        [self.repeat_at(now), self.silence_at()]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.max(self.ready))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u8 = 4;
    const H: u8 = 11;
    const S: u8 = 22;
    const T: u8 = 23;
    const SHIFT: u8 = 2;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    fn r(mods: u8, keys: &[u8]) -> Report {
        let mut r = mods_only(mods);
        r[2..2 + keys.len()].copy_from_slice(keys);
        r
    }

    enum In {
        Page(Report),
        Beat(u64),
        Up(u64),
        Blur,
        Clear,
        Server,
    }

    /// Run `events` (at ms) against a keyboard for `len` ms; what was sent, and when.
    fn run(
        kb: &mut Keyboard,
        start: Instant,
        len: u64,
        events: Vec<(u64, In)>,
    ) -> Vec<(u64, Report)> {
        let mut out = Vec::new();
        let mut events = events.into_iter().peekable();
        for t in 0..len {
            let now = start + ms(t);
            while events.peek().is_some_and(|e| e.0 <= t) {
                match events.next().unwrap().1 {
                    In::Page(r) => kb.page_report(r, now),
                    In::Beat(n) => kb.beat(n, now),
                    In::Up(n) => kb.key_up(n),
                    In::Blur => kb.blur(),
                    In::Clear => kb.clear(),
                    In::Server => kb.server_alive(now),
                }
            }
            let due = kb.due(now);
            let mut any = false;
            while let Some(o) = kb.poll(now) {
                any = true;
                out.push((t, o.report));
            }
            assert!(!any || due.is_some_and(|d| d <= now), "due knew at {t}");
            assert!(kb.due(now).is_none_or(|d| d > now), "no busy loop at {t}");
        }
        out
    }
    fn fresh() -> (Keyboard, Instant) {
        let now = Instant::now();
        (Keyboard::new(true, HOLD, now), now)
    }
    fn reports(v: &[(u64, Report)]) -> Vec<Report> {
        v.iter().map(|x| x.1).collect()
    }

    #[test]
    fn a_key_goes_up_without_waiting_for_the_page() {
        let (mut k, t) = fresh();
        let out = run(
            &mut k,
            t,
            5000,
            vec![(0, In::Page(r(0, &[A]))), (3000, In::Page(r(0, &[])))],
        );
        assert_eq!(out, [(0, r(0, &[A])), (10, r(0, &[]))]);
    }

    #[test]
    fn rollover_keeps_its_order_and_double_letters_are_two_taps() {
        let (mut k, t) = fresh();
        let out = run(
            &mut k,
            t,
            500,
            vec![
                (0, In::Page(r(0, &[T]))),
                (3, In::Page(r(0, &[H, T]))), // sorted by the page, pressed after t
                (5, In::Page(r(0, &[H]))),
                (6, In::Page(r(0, &[]))),
                (7, In::Page(r(0, &[S]))),
                (8, In::Page(r(0, &[]))),
                (9, In::Page(r(0, &[S]))),
                (9, In::Page(r(0, &[S]))), // the same again: nothing new
                (400, In::Page(r(0, &[]))),
            ],
        );
        let up = r(0, &[]);
        assert_eq!(
            reports(&out),
            [
                r(0, &[T]),
                up,
                r(0, &[H]),
                up,
                r(0, &[S]),
                up,
                r(0, &[S]),
                up
            ]
        );
    }

    #[test]
    fn modifiers_stay_down_and_end_where_they_should() {
        let (mut k, t) = fresh();
        let out = run(
            &mut k,
            t,
            3000,
            vec![
                (0, In::Page(r(SHIFT, &[]))),
                (100, In::Page(r(SHIFT, &[A]))),
                (101, In::Page(r(0, &[A]))), // shift up before a's tap has ended
                (102, In::Page(r(0, &[]))),
                (103, In::Page(r(0, &[S]))),
                (104, In::Page(r(0, &[]))),
            ],
        );
        assert_eq!(
            reports(&out),
            [
                r(SHIFT, &[]),
                r(SHIFT, &[A]),
                r(SHIFT, &[]),
                r(0, &[]),
                r(0, &[S]),
                r(0, &[])
            ]
        );
    }

    #[test]
    fn ctrl_alt_del_and_function_keys_are_held_longer() {
        let (mut k, t) = fresh();
        let out = run(
            &mut k,
            t,
            1000,
            vec![
                (0, In::Page(r(5, &[0x4c]))),
                (250, In::Page(r(5, &[]))),
                (255, In::Page(r(0, &[]))),
                (400, In::Page(r(0, &[0x42]))),
                (900, In::Page(r(0, &[]))),
            ],
        );
        assert_eq!(
            out,
            [
                (0, r(5, &[0x4c])),
                (50, r(5, &[])),
                (255, r(0, &[])),
                (400, r(0, &[0x42])),
                (450, r(0, &[])),
            ]
        );
    }

    /// Beats every 33 ms in `from..to`, with the server's picture messages if `server`.
    fn holding(from: u64, to: u64, server: bool) -> Vec<(u64, In)> {
        let mut v = vec![(0, In::Page(r(0, &[A])))];
        for (i, t) in (from..to).step_by(33).enumerate() {
            v.push((t, In::Beat(i as u64 + 1)));
            if server {
                v.push((t, In::Server));
            }
        }
        v
    }
    fn downs(v: &[(u64, Report)]) -> Vec<u64> {
        v.iter().filter(|x| x.1[2] != 0).map(|x| x.0).collect()
    }

    #[test]
    fn a_held_key_repeats_here_and_stops_at_once() {
        let (mut k, t) = fresh();
        let mut e = holding(250, 3000, true);
        e.push((3000, In::Up(10_000)));
        // The page's own report is late: its worker was busy.
        e.push((4500, In::Page(r(0, &[]))));
        let out = run(&mut k, t, 5000, e);
        let d = downs(&out);
        assert_eq!(d[..2], [0, 500]);
        assert!(
            (45..=52).contains(&d.len()),
            "about 20 a second: {}",
            d.len()
        );
        assert!(*d.last().unwrap() <= 3000);
        // Every one is a tap of its own.
        for pair in out.chunks(2) {
            assert_eq!((pair[0].1[2], pair[1].1), (A, r(0, &[])));
        }
    }

    #[test]
    fn no_repeats_without_the_browsers_word() {
        // The page's key-up is lost: only the browser's silence tells.
        let (mut k, t) = fresh();
        assert_eq!(
            downs(&run(&mut k, t, 20_000, vec![(0, In::Page(r(0, &[A])))])),
            [0]
        );
        let (mut k, t) = fresh();
        let d = downs(&run(&mut k, t, 20_000, holding(250, 1000, true)));
        assert!(*d.last().unwrap() < 1000 + 700, "{d:?}");
        // A late "still down" does not outlive the "up" sent after it.
        let (mut k, t) = fresh();
        let e = vec![
            (0, In::Page(r(0, &[A]))),
            (400, In::Up(9)),
            (410, In::Beat(8)),
        ];
        assert_eq!(downs(&run(&mut k, t, 3000, e)), [0]);
    }

    #[test]
    fn repeats_do_not_pile_up_while_the_server_is_silent() {
        let (mut k, t) = fresh();
        let d = downs(&run(&mut k, t, 5000, holding(250, 5000, false)));
        assert!(d.len() <= 11, "{d:?}");
    }

    #[test]
    fn blur_sends_what_was_typed_then_lets_go() {
        let (mut k, t) = fresh();
        let mut e = vec![
            (0, In::Page(r(SHIFT, &[T]))),
            (1, In::Page(r(SHIFT, &[H, T]))),
            (2, In::Beat(1)),
            (3, In::Blur),
        ];
        e.push((600, In::Page(r(0, &[]))));
        let out = reports(&run(&mut k, t, 3000, e));
        assert_eq!(
            out,
            [
                r(SHIFT, &[T]),
                r(SHIFT, &[]),
                r(SHIFT, &[H]),
                r(SHIFT, &[]),
                r(0, &[])
            ]
        );
    }

    #[test]
    fn clear_drops_what_waits_and_always_lets_go() {
        let (mut k, t) = fresh();
        let (tx, mut rx) = oneshot::channel();
        for key in [T, H, S] {
            k.tap(
                Tap {
                    mods: SHIFT,
                    key,
                    after: 0,
                },
                None,
            );
        }
        k.tap(
            Tap {
                mods: 0,
                key: A,
                after: 0,
            },
            Some(tx),
        );
        let out = reports(&run(&mut k, t, 1000, vec![(5, In::Clear)]));
        assert_eq!(out, [r(SHIFT, &[T]), r(0, &[]), r(0, &[])]);
        assert!(rx.try_recv().is_err(), "never sent");
        assert_eq!(
            reports(&run(&mut k, t + ms(1000), 100, vec![(0, In::Clear)])),
            [r(0, &[])]
        );
    }

    #[test]
    fn a_silent_page_loses_its_modifiers() {
        let (mut k, t) = fresh();
        let out = run(&mut k, t, 30_000, vec![(0, In::Page(r(SHIFT, &[])))]);
        assert_eq!(out, [(0, r(SHIFT, &[])), (10_000, r(0, &[]))]);
        // It still counts as held by the page: the next key has it.
        let out = run(
            &mut k,
            t + ms(30_000),
            100,
            vec![(0, In::Page(r(SHIFT, &[A])))],
        );
        assert_eq!(out[0].1, r(SHIFT, &[A]));
    }

    #[test]
    fn a_hold_of_zero_is_down_and_up_at_once() {
        let now = Instant::now();
        let mut k = Keyboard::new(true, Duration::ZERO, now);
        let out = run(
            &mut k,
            now,
            100,
            vec![(0, In::Page(r(0, &[A]))), (0, In::Page(r(0, &[A, S])))],
        );
        assert_eq!(
            out,
            [
                (0, r(0, &[A])),
                (0, r(0, &[])),
                (10, r(0, &[S])),
                (10, r(0, &[]))
            ]
        );
    }

    #[test]
    fn the_pages_keys_are_followed_not_sent_while_charon_types() {
        let (mut k, t) = fresh();
        k.typing = true;
        assert!(run(&mut k, t, 100, vec![(0, In::Page(r(SHIFT, &[A])))]).is_empty());
        k.typing = false;
        // Still held from before: not a new press.
        assert!(run(
            &mut k,
            t + ms(100),
            100,
            vec![(0, In::Page(r(SHIFT, &[A])))]
        )
        .is_empty());
    }
}
