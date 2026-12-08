//! Turning the `tuios subscribe` stream into "something changed" signals.
//!
//! Events say *that* something changed, not what the picture is now: `agent-state` has no
//! name or parent and `window-created` has no parent. So an event only starts a re-read of
//! `list-agents`, and a burst of them is folded into one read by the `Coalescer`.

use serde_json::Value;
use std::time::{Duration, Instant};

/// The event types worth asking for. `agent-activity` is chatty (every tool call), so it is
/// filtered again in `classify`.
pub const TYPES: &str = "window-created,window-closed,window-exit,window-retitled,\
agent-state,agent-activity,agent-message,session-created,session-closed";

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    /// The first line: the stream is open.
    Ack,
    /// Something the map shows may have changed.
    Change,
    /// A message arrived in this session. Its text is not in the event; read the ring.
    Mail(String),
    /// tuios could not replay everything we missed. Read the state again.
    Gap,
    /// Not worth a read.
    Ignore,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub seq: Option<u64>,
    pub boot: Option<String>,
    /// A state change may mean an ask was sent (asks make no event of their own), so
    /// `agent-state` names the session whose mail ring is worth a look.
    pub ring: Option<String>,
}

/// Read one line of the stream. `None` if it is not JSON.
pub fn classify(line: &str) -> Option<Line> {
    let v: Value = serde_json::from_str(line).ok()?;
    let seq = v.get("seq").and_then(Value::as_u64);
    let boot = v.get("boot_id").and_then(Value::as_str).map(str::to_string);
    let session = v.get("session").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let ring = if v.get("type").and_then(Value::as_str) == Some("agent-state") { session } else { None };
    let kind = match v.get("type").and_then(Value::as_str)? {
        "subscribed" => Kind::Ack,
        "gap" => Kind::Gap,
        "agent-message" => match v.get("session").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => Kind::Mail(s.to_string()),
            _ => Kind::Change, // no session named: read everything
        },
        "window-created" | "window-closed" | "window-exit" | "window-retitled" | "agent-state"
        | "session-created" | "session-closed" => Kind::Change,
        // Every tool call and prompt arrives as agent-activity. Only a subagent starting or
        // stopping changes what the map shows.
        "agent-activity" => match v.pointer("/entry/kind").and_then(Value::as_str) {
            Some("subagent_start" | "subagent_stop") => Kind::Change,
            _ => Kind::Ignore,
        },
        _ => Kind::Ignore,
    };
    Some(Line { kind, seq, boot, ring })
}

/// Folds a burst of signals into one read: wait for a quiet moment, but never longer than
/// `cap` after the first signal, so a steady trickle still updates the screen.
pub struct Coalescer {
    quiet: Duration,
    cap: Duration,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Coalescer {
    pub fn new(quiet: Duration, cap: Duration) -> Self {
        Coalescer { quiet, cap, first: None, last: None }
    }

    /// A signal arrived.
    pub fn note(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// Read at once, whatever the quiet period says (after a gap or a reconnect).
    pub fn now(&mut self, now: Instant) {
        self.first = Some(now.checked_sub(self.cap).unwrap_or(now));
        self.last = Some(now.checked_sub(self.quiet).unwrap_or(now));
    }

    /// When the read is due. `None` if nothing is waiting.
    pub fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        Some((last + self.quiet).min(first + self.cap))
    }

    /// True once, when the read is due. Starts a new burst afterwards.
    pub fn take_if_due(&mut self, now: Instant) -> bool {
        match self.deadline() {
            Some(d) if now >= d => {
                self.first = None;
                self.last = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(line: &str) -> Kind {
        classify(line).unwrap().kind
    }

    #[test]
    fn the_first_line_is_an_ack_carrying_seq_and_boot_id() {
        let l = classify(r#"{"boot_id":"6c35","seq":129881,"type":"subscribed"}"#).unwrap();
        assert_eq!((l.kind, l.seq, l.boot), (Kind::Ack, Some(129881), Some("6c35".into())));
    }

    #[test]
    fn lifecycle_and_state_events_are_changes() {
        for t in ["window-created", "window-closed", "window-exit", "window-retitled", "agent-state", "session-created", "session-closed"] {
            let line = format!(r#"{{"type":"{t}","seq":5,"boot_id":"b","session":"s","window":"w"}}"#);
            assert_eq!(kind(&line), Kind::Change, "{t}");
        }
    }

    #[test]
    fn only_subagent_start_and_stop_count_among_agent_activity() {
        let act = |k: &str| format!(r#"{{"type":"agent-activity","seq":1,"entry":{{"kind":"{k}","tool":"Bash"}}}}"#);
        assert_eq!(kind(&act("subagent_start")), Kind::Change);
        assert_eq!(kind(&act("subagent_stop")), Kind::Change);
        for noise in ["tool", "tool_done", "prompt"] {
            assert_eq!(kind(&act(noise)), Kind::Ignore, "{noise}");
        }
    }

    #[test]
    fn an_activity_line_with_no_entry_is_ignored_not_a_crash() {
        assert_eq!(kind(r#"{"type":"agent-activity","seq":1}"#), Kind::Ignore);
    }

    #[test]
    fn a_message_event_names_the_session_whose_ring_to_read() {
        let l = classify(r#"{"type":"agent-message","seq":9,"boot_id":"b","session":"alpha","window":"w"}"#).unwrap();
        assert_eq!(l.kind, Kind::Mail("alpha".into()));
        assert_eq!(kind(r#"{"type":"agent-message","seq":9}"#), Kind::Change, "no session: read everything");
    }

    #[test]
    fn state_events_carry_their_session_for_the_ask_trigger() {
        let l = classify(r#"{"type":"agent-state","seq":3,"session":"beta","window":"w"}"#).unwrap();
        assert_eq!((l.kind, l.ring.as_deref()), (Kind::Change, Some("beta")));
        let m = classify(r#"{"type":"window-created","seq":3,"session":"beta"}"#).unwrap();
        assert_eq!(m.ring, None, "only agent-state is an ask hint");
    }

    #[test]
    fn a_gap_line_is_a_gap() {
        assert_eq!(kind(r#"{"type":"gap","reason":"evicted","boot_id":"b"}"#), Kind::Gap);
    }

    #[test]
    fn other_types_are_ignored_and_still_report_their_seq() {
        let l = classify(r#"{"type":"bell","seq":77,"boot_id":"b"}"#).unwrap();
        assert_eq!((l.kind, l.seq), (Kind::Ignore, Some(77)));
    }

    #[test]
    fn text_that_is_not_json_is_skipped() {
        assert!(classify("not json").is_none());
        assert!(classify("").is_none());
        assert!(classify(r#"{"no":"type"}"#).is_none());
    }

    const QUIET: Duration = Duration::from_millis(150);
    const CAP: Duration = Duration::from_millis(500);

    #[test]
    fn nothing_is_due_before_a_signal() {
        let mut c = Coalescer::new(QUIET, CAP);
        assert_eq!(c.deadline(), None);
        assert!(!c.take_if_due(Instant::now()));
    }

    #[test]
    fn a_burst_of_twenty_is_one_read() {
        let (mut c, t0) = (Coalescer::new(QUIET, CAP), Instant::now());
        for i in 0..20 {
            c.note(t0 + Duration::from_millis(i * 5)); // 20 signals in 100 ms
        }
        assert!(!c.take_if_due(t0 + Duration::from_millis(200)), "still inside the quiet period");
        assert!(c.take_if_due(t0 + Duration::from_millis(100 + 150)));
        assert!(!c.take_if_due(t0 + Duration::from_secs(5)), "one burst, one read");
    }

    #[test]
    fn a_steady_trickle_is_cut_off_at_the_cap() {
        let (mut c, t0) = (Coalescer::new(QUIET, CAP), Instant::now());
        for i in 0..40 {
            c.note(t0 + Duration::from_millis(i * 50)); // never quiet for 150 ms
        }
        assert_eq!(c.deadline(), Some(t0 + CAP));
        assert!(c.take_if_due(t0 + CAP));
    }

    #[test]
    fn a_second_burst_after_a_read_starts_fresh() {
        let (mut c, t0) = (Coalescer::new(QUIET, CAP), Instant::now());
        c.note(t0);
        assert!(c.take_if_due(t0 + QUIET));
        c.note(t0 + Duration::from_secs(10));
        assert_eq!(c.deadline(), Some(t0 + Duration::from_secs(10) + QUIET));
    }

    #[test]
    fn now_makes_the_read_due_immediately() {
        let (mut c, t0) = (Coalescer::new(QUIET, CAP), Instant::now() + Duration::from_secs(1));
        c.now(t0);
        assert!(c.take_if_due(t0));
    }
}
