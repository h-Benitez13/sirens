//! Who wrote to whom, read from a session's mail ring.
//!
//! The ring reply also carries each message's text and subject. They are never read: this
//! module has no field to put them in, so serde discards them while parsing. Only who, to whom,
//! when and whether tuios proved the sender are kept.

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailKind {
    Message,
    Ask,
}

/// One message or ask between two panes. `from` and `to` are window ids; `to` is `human` for
/// mail to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interaction {
    /// Unique across rings: the session plus the ring's message id.
    pub id: String,
    /// The session whose ring held it.
    pub session: String,
    pub kind: MailKind,
    pub from: String,
    pub from_label: String,
    pub to: String,
    pub to_label: String,
    /// Unix nanoseconds.
    pub sent_at: u64,
    /// True when tuios saw the sending connection come from that pane. Otherwise the sender is
    /// only a claim.
    pub proven: bool,
}

impl Interaction {
    pub fn to_human(&self) -> bool {
        self.to == "human"
    }
}

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    session: String,
    #[serde(default)]
    messages: Vec<Row>,
}

// No `text` and no `subject` here, on purpose.
#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    session: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    from_label: String,
    #[serde(default)]
    from_proven: bool,
    #[serde(default)]
    to: String,
    #[serde(default)]
    to_label: String,
    #[serde(default)]
    sent_at: u64,
}

/// Parse the JSON of `read-agent-messages --json`. Session-wide notices and rows that name no
/// sender or recipient are skipped.
pub fn parse_ring(json: &str) -> Result<Vec<Interaction>> {
    let reply: Reply = serde_json::from_str(json).context("mail ring JSON did not parse")?;
    Ok(reply
        .messages
        .into_iter()
        .filter_map(|r| {
            let kind = match r.kind.as_str() {
                "message" => MailKind::Message,
                "ask" => MailKind::Ask,
                _ => return None,
            };
            if r.from.is_empty() || r.to.is_empty() {
                return None;
            }
            let session = if r.session.is_empty() { reply.session.clone() } else { r.session.clone() };
            let id = match &r.id {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Null => return None,
                other => other.to_string(),
            };
            Some(Interaction {
                id: format!("{session}:{id}"),
                session: session.clone(),
                kind,
                from: r.from,
                from_label: r.from_label,
                to: r.to,
                to_label: r.to_label,
                sent_at: r.sent_at,
                proven: r.from_proven,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RING: &str = include_str!("../../tests/ring_fixture.json");

    #[test]
    fn parses_messages_and_asks_and_skips_notices() {
        let v = parse_ring(RING).unwrap();
        assert_eq!(v.iter().filter(|i| i.kind == MailKind::Message).count(), 7);
        assert_eq!(v.iter().filter(|i| i.kind == MailKind::Ask).count(), 1);
        assert_eq!(v.len(), 8, "the notice is skipped");
    }

    #[test]
    fn message_text_and_subject_never_reach_the_parsed_data() {
        let v = parse_ring(RING).unwrap();
        let shown = format!("{v:?}");
        assert!(RING.contains("SECRET-BODY") && RING.contains("SECRET-SUBJECT"), "the fixture must carry bodies");
        assert!(!shown.contains("SECRET"), "a body or subject leaked into: {shown}");
    }

    #[test]
    fn a_missing_proof_flag_means_unproven() {
        let v = parse_ring(r#"{"session":"s","messages":[{"id":1,"kind":"message","from":"a","to":"b","sent_at":5}]}"#).unwrap();
        assert!(!v[0].proven);
    }

    #[test]
    fn ids_are_unique_across_sessions_and_numbers_or_strings_both_work() {
        let a = parse_ring(r#"{"session":"s1","messages":[{"id":7,"kind":"message","from":"a","to":"b"}]}"#).unwrap();
        let b = parse_ring(r#"{"session":"s2","messages":[{"id":"7","kind":"message","from":"a","to":"b"}]}"#).unwrap();
        assert_eq!((a[0].id.as_str(), b[0].id.as_str()), ("s1:7", "s2:7"));
    }

    #[test]
    fn mail_to_the_person_is_marked() {
        let v = parse_ring(RING).unwrap();
        assert_eq!(v.iter().filter(|i| i.to_human()).count(), 1);
    }

    #[test]
    fn a_row_without_an_id_is_skipped_not_a_crash() {
        let v = parse_ring(r#"{"messages":[{"kind":"message","from":"a","to":"b"}]}"#).unwrap();
        assert!(v.is_empty());
    }

    #[test]
    fn bad_json_is_an_error_not_a_panic() {
        assert!(parse_ring("").is_err());
        assert!(parse_ring("[1,2]").is_err());
    }
}
