//! Tells when the meeting being recorded has ended, so the recording can stop by itself.
//!
//! The app feeds a [`Monitor`] an [`Observation`] every few seconds. Three signals, strongest first:
//! 1. **The call ended.** A meeting app (Zoom, Teams, a browser running Google Meet…) held the
//!    microphone for a while during the recording and has let go of it.
//! 2. **The calendar event is over** and nobody has spoken for a couple of minutes.
//! 3. **Silence.** Nobody has spoken for the configured number of minutes (and no call is going on),
//!    for in-person meetings and computers where the call cannot be seen.
//!
//! The monitor only decides. The app announces the stop, waits a few seconds so the user can keep
//! recording, and stops.

use serde::Serialize;
use std::collections::HashMap;
use std::time::Duration;

/// A meeting app must hold the microphone this long before its release counts as the call ending,
/// so a short voice memo or a dictation does not end the recording.
pub const CALL_MIN: Duration = Duration::from_secs(60);
/// How long the call must stay gone (a device switch or a rejoin takes a few seconds).
pub const CALL_GRACE: Duration = Duration::from_secs(15);
/// After the calendar event ends, this much silence is enough.
pub const AFTER_EVENT_SILENCE: Duration = Duration::from_secs(120);
/// Before anyone has said anything, wait at least this long: people join late.
pub const NOTHING_SAID_MIN: Duration = Duration::from_secs(15 * 60);
/// Longest gap between two observations that still counts as time a call held the microphone
/// (the computer may have slept in between).
const MAX_STEP: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The meeting app let go of the microphone.
    CallEnded,
    /// The calendar event is over and the room went quiet.
    EventEnded,
    /// Nobody has spoken for a while.
    Silence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    pub reason: Reason,
    /// The meeting app whose call ended.
    pub app: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Stop after this long without speech; `None` = only when a call or calendar event ends.
    pub silence: Option<Duration>,
}

#[derive(Debug, Clone, Default)]
pub struct Observation {
    /// Time since the recording started.
    pub at: Duration,
    /// Meeting apps holding the microphone now; `None` when this computer cannot tell (no way to
    /// ask, or asking failed this time). Only an answer can show that a call ended.
    pub call_apps: Option<Vec<String>>,
    /// When speech was last heard (time since the recording started).
    pub last_speech: Option<Duration>,
    pub paused: bool,
    /// The calendar event this recording belongs to has ended.
    pub event_over: bool,
}

#[derive(Debug, Default)]
pub struct Monitor {
    /// How long each meeting app has held the microphone during this recording.
    held: HashMap<String, Duration>,
    /// When each meeting app last held the microphone.
    seen: HashMap<String, Duration>,
    last_at: Option<Duration>,
    call_gone_since: Option<Duration>,
    /// Silence is measured from here at the earliest (start, resume, or "keep recording").
    quiet_from: Duration,
}

impl Monitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one observation. `Some` means the meeting looks over.
    pub fn observe(&mut self, cfg: &Config, o: &Observation) -> Option<Verdict> {
        let step = self.last_at.map_or(Duration::ZERO, |l| o.at.saturating_sub(l)).min(MAX_STEP);
        self.last_at = Some(o.at);
        if o.paused {
            // The user paused on purpose: decide nothing, and start the silence clock afresh.
            self.call_gone_since = None;
            self.quiet_from = o.at;
            return None;
        }

        let on_mic: &[String] = o.call_apps.as_deref().unwrap_or(&[]);
        for app in on_mic {
            *self.held.entry(app.clone()).or_default() += step;
            self.seen.insert(app.clone(), o.at);
        }
        let calls: Vec<(&String, &Duration)> = self.held.iter().filter(|(_, d)| **d >= CALL_MIN).collect();
        if !calls.is_empty() {
            match o.call_apps.as_deref() {
                // The microphone is free: the call ended once it stays free for the grace period.
                Some([]) => {
                    let since = *self.call_gone_since.get_or_insert(o.at);
                    if o.at.saturating_sub(since) >= CALL_GRACE {
                        // Name the call that ended last.
                        let app = calls
                            .iter()
                            .max_by_key(|(a, d)| (self.seen.get(*a).copied(), **d))
                            .map(|(a, _)| (*a).clone());
                        return Some(Verdict { reason: Reason::CallEnded, app });
                    }
                }
                // Any meeting app on the microphone keeps the call going: the same one, or the call
                // it was handed straight over to (Zoom, then Teams), before that one counts as a call.
                Some(_) => self.call_gone_since = None,
                // No answer this time (the system query failed): that is no sign the call ended.
                // The grace period starts again once the microphone is seen free.
                None => self.call_gone_since = None,
            }
        }

        // While a meeting app holds the microphone the call is on, however quiet it is.
        if !on_mic.is_empty() {
            return None;
        }
        let heard = o.last_speech.filter(|t| *t >= self.quiet_from);
        let quiet = o.at.saturating_sub(heard.unwrap_or(self.quiet_from));
        if o.event_over && quiet >= AFTER_EVENT_SILENCE {
            return Some(Verdict { reason: Reason::EventEnded, app: None });
        }
        let limit = cfg.silence?;
        let limit = if heard.is_some() { limit } else { limit.max(NOTHING_SAID_MIN) };
        (quiet >= limit).then_some(Verdict { reason: Reason::Silence, app: None })
    }

    /// The user chose to keep recording: forget the calls seen so far and restart the silence clock.
    pub fn keep_recording(&mut self, at: Duration) {
        self.held.clear();
        self.seen.clear();
        self.call_gone_since = None;
        self.quiet_from = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Run observations every 5 s from `from` to `to` (seconds) and return the first verdict.
    fn run(
        m: &mut Monitor,
        cfg: &Config,
        from: u64,
        to: u64,
        apps: Option<&[&str]>,
        last_speech: Option<u64>,
    ) -> Option<(u64, Verdict)> {
        (from..=to).step_by(5).find_map(|t| {
            let o = Observation {
                at: secs(t),
                call_apps: apps.map(|a| a.iter().map(|s| s.to_string()).collect()),
                last_speech: last_speech.map(secs),
                ..Default::default()
            };
            m.observe(cfg, &o).map(|v| (t, v))
        })
    }

    const FIVE_MIN: Config = Config { silence: Some(Duration::from_secs(5 * 60)) };
    const NO_SILENCE: Config = Config { silence: None };

    #[test]
    fn stops_shortly_after_the_call_app_lets_go_of_the_microphone() {
        let mut m = Monitor::new();
        assert_eq!(run(&mut m, &NO_SILENCE, 0, 30 * MIN, Some(&["Zoom"]), Some(30 * MIN)), None);
        let (t, v) = run(&mut m, &NO_SILENCE, 30 * MIN + 5, 40 * MIN, Some(&[]), Some(30 * MIN)).unwrap();
        assert_eq!(v, Verdict { reason: Reason::CallEnded, app: Some("Zoom".into()) });
        assert!(t >= 30 * MIN + 5 + 15 && t <= 30 * MIN + 30, "after the grace period, not later: {t}");
    }

    #[test]
    fn a_brief_gap_or_a_short_voice_memo_is_not_the_end_of_a_call() {
        let mut m = Monitor::new();
        run(&mut m, &NO_SILENCE, 0, 10 * MIN, Some(&["Microsoft Teams"]), None);
        // A device switch: gone for 10 s, then back.
        assert_eq!(run(&mut m, &NO_SILENCE, 10 * MIN + 5, 10 * MIN + 10, Some(&[]), None), None);
        assert_eq!(run(&mut m, &NO_SILENCE, 10 * MIN + 15, 20 * MIN, Some(&["Microsoft Teams"]), None), None);

        // Slack used the mic for 30 s during an in-person meeting.
        let mut m = Monitor::new();
        run(&mut m, &NO_SILENCE, 0, 30, Some(&["Slack"]), Some(30));
        assert_eq!(run(&mut m, &NO_SILENCE, 35, 20 * MIN, Some(&[]), Some(20 * MIN)), None);
    }

    #[test]
    fn a_call_handed_straight_to_another_app_goes_on() {
        let mut m = Monitor::new();
        run(&mut m, &NO_SILENCE, 0, 30 * MIN, Some(&["Zoom"]), Some(30 * MIN));
        // Straight from Zoom into a Teams call, which has not held the microphone for a minute yet.
        let teams = Some(&["Microsoft Teams"][..]);
        assert_eq!(run(&mut m, &NO_SILENCE, 30 * MIN + 5, 45 * MIN, teams, Some(45 * MIN)), None);
        // When Teams lets go, the call that ended is the Teams one.
        let (_, v) = run(&mut m, &NO_SILENCE, 45 * MIN + 5, 50 * MIN, Some(&[]), Some(45 * MIN)).unwrap();
        assert_eq!(v, Verdict { reason: Reason::CallEnded, app: Some("Microsoft Teams".into()) });
    }

    #[test]
    fn not_being_able_to_tell_is_not_the_end_of_a_call() {
        let mut m = Monitor::new();
        run(&mut m, &NO_SILENCE, 0, 10 * MIN, Some(&["Zoom"]), Some(10 * MIN));
        // Asking the system which apps hold the microphone fails for an hour: the call goes on.
        assert_eq!(run(&mut m, &NO_SILENCE, 10 * MIN + 5, 70 * MIN, None, Some(70 * MIN)), None);
        // Seen free for 10 s, then no answer again: the grace period starts over.
        assert_eq!(run(&mut m, &NO_SILENCE, 70 * MIN + 5, 70 * MIN + 10, Some(&[]), Some(70 * MIN)), None);
        assert_eq!(run(&mut m, &NO_SILENCE, 70 * MIN + 15, 70 * MIN + 30, None, Some(70 * MIN)), None);
        let (t, v) = run(&mut m, &NO_SILENCE, 70 * MIN + 35, 80 * MIN, Some(&[]), Some(70 * MIN)).unwrap();
        assert_eq!(v, Verdict { reason: Reason::CallEnded, app: Some("Zoom".into()) });
        assert_eq!(t, 70 * MIN + 50, "15 s after the microphone was seen free again");
    }

    #[test]
    fn a_quiet_call_is_not_silence() {
        let mut m = Monitor::new();
        // Listening to a long talk with the microphone muted: no speech picked up, call still on.
        assert_eq!(run(&mut m, &FIVE_MIN, 0, 60 * MIN, Some(&["Browser"]), Some(10)), None);
    }

    #[test]
    fn silence_stops_in_person_meetings() {
        let mut m = Monitor::new();
        let (t, v) = run(&mut m, &FIVE_MIN, 0, 30 * MIN, None, Some(10 * MIN)).unwrap();
        assert_eq!(v.reason, Reason::Silence);
        assert_eq!(t, 15 * MIN);
        // Turned off: only a call or a calendar event can end the recording.
        let mut m = Monitor::new();
        assert_eq!(run(&mut m, &NO_SILENCE, 0, 60 * MIN, None, Some(10 * MIN)), None);
    }

    #[test]
    fn nobody_has_spoken_yet_waits_longer() {
        let mut m = Monitor::new();
        let (t, _) = run(&mut m, &FIVE_MIN, 0, 60 * MIN, None, None).unwrap();
        assert_eq!(t, 15 * MIN);
    }

    #[test]
    fn the_end_of_the_calendar_event_shortens_the_wait() {
        let mut m = Monitor::new();
        let cfg = Config { silence: Some(secs(15 * MIN)) };
        let mut verdict = None;
        for t in (0..=40 * MIN).step_by(5) {
            let o = Observation {
                at: secs(t),
                last_speech: Some(secs(29 * MIN)),
                event_over: t >= 30 * MIN,
                ..Default::default()
            };
            if let Some(v) = m.observe(&cfg, &o) {
                verdict = Some((t, v));
                break;
            }
        }
        let (t, v) = verdict.unwrap();
        assert_eq!(v.reason, Reason::EventEnded);
        assert_eq!(t, 31 * MIN, "two minutes after the last words");
    }

    #[test]
    fn pausing_and_keeping_the_recording_restart_the_clocks() {
        let mut m = Monitor::new();
        run(&mut m, &FIVE_MIN, 0, 2 * MIN, None, Some(MIN));
        // Paused for ten minutes: no verdict while paused, and not straight after resuming either.
        for t in (2 * MIN..12 * MIN).step_by(5) {
            let o = Observation { at: secs(t), last_speech: Some(secs(MIN)), paused: true, ..Default::default() };
            assert_eq!(m.observe(&FIVE_MIN, &o), None);
        }
        assert_eq!(run(&mut m, &FIVE_MIN, 12 * MIN, 12 * MIN + 30, None, Some(MIN)), None);

        // The call ended, the user chose to keep recording: the old call no longer counts.
        let mut m = Monitor::new();
        run(&mut m, &NO_SILENCE, 0, 5 * MIN, Some(&["Zoom"]), None);
        assert!(run(&mut m, &NO_SILENCE, 5 * MIN + 5, 6 * MIN, Some(&[]), None).is_some());
        m.keep_recording(secs(6 * MIN));
        assert_eq!(run(&mut m, &NO_SILENCE, 6 * MIN + 5, 30 * MIN, Some(&[]), None), None);
    }

    #[test]
    fn sleep_does_not_count_as_call_time() {
        let mut m = Monitor::new();
        // Two observations an hour apart (the laptop slept) must not make a call out of a 5 s use.
        run(&mut m, &NO_SILENCE, 0, 0, Some(&["Zoom"]), None);
        run(&mut m, &NO_SILENCE, 60 * MIN, 60 * MIN, Some(&["Zoom"]), None);
        assert_eq!(run(&mut m, &NO_SILENCE, 60 * MIN + 5, 70 * MIN, Some(&[]), None), None);
    }
}
