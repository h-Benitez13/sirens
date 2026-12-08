//! The agent graph model, built from `tuios list-agents --all-sessions --json`.
//!
//! Only the fields the map needs are read. Everything else in the JSON is ignored,
//! and message bodies are never part of this payload.

use anyhow::{Context, Result};
use serde::Deserialize;

/// Identity of an agent pane across sessions.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub session: String,
    pub window: String,
}

impl Key {
    /// First eight characters of the window id, for display.
    pub fn short(&self) -> &str {
        self.window.get(..8).unwrap_or(&self.window)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Working,
    Idle,
    Done,
    NeedsInput,
    Other(String),
}

impl State {
    fn parse(s: &str) -> State {
        match s {
            "working" => State::Working,
            "idle" => State::Idle,
            "done" => State::Done,
            "needs_input" => State::NeedsInput,
            other => State::Other(other.to_string()),
        }
    }

    pub fn label(&self) -> &str {
        match self {
            State::Working => "working",
            State::Idle => "idle",
            State::Done => "done",
            State::NeedsInput => "needs input",
            State::Other(s) => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub id: String,
    pub kind: String,
    pub description: String,
    pub running: bool,
}

#[derive(Debug, Clone)]
pub struct Agent {
    pub key: Key,
    pub name: String,
    pub state: State,
    pub parent: Option<Key>,
    pub subagents: Vec<Subagent>,
    /// When the pane entered its current state, unix nanoseconds (`agent_state_at`). How long
    /// an agent has waited on you is measured from here.
    pub state_since: Option<u64>,
}

impl Agent {
    pub fn running_subagents(&self) -> impl Iterator<Item = &Subagent> {
        self.subagents.iter().filter(|s| s.running)
    }

    pub fn finished_subagents(&self) -> usize {
        self.subagents.iter().filter(|s| !s.running).count()
    }
}

#[derive(Deserialize)]
struct Payload {
    #[serde(default)]
    agents: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    session: String,
    window_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    parent: Option<ParentRef>,
    #[serde(default)]
    subagent_list: Vec<SubRow>,
    #[serde(default)]
    agent_state_at: Option<u64>,
}

#[derive(Deserialize)]
struct ParentRef {
    session: String,
    window: String,
}

#[derive(Deserialize)]
struct SubRow {
    #[serde(default)]
    id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    state: String,
}

/// Parse the JSON printed by `tuios list-agents --all-sessions --json`.
pub fn parse(json: &str) -> Result<Vec<Agent>> {
    let payload: Payload = serde_json::from_str(json).context("list-agents JSON did not parse")?;
    Ok(payload
        .agents
        .into_iter()
        .map(|r| Agent {
            key: Key { session: r.session, window: r.window_id },
            name: r.name,
            state: State::parse(&r.state),
            parent: r.parent.map(|p| Key { session: p.session, window: p.window }),
            subagents: r
                .subagent_list
                .into_iter()
                .map(|s| Subagent {
                    id: s.id,
                    kind: s.kind,
                    description: s.description,
                    running: s.state == "running",
                })
                .collect(),
            // 0 is what an unset clock looks like: treat it as unknown.
            state_since: r.agent_state_at.filter(|&t| t > 0),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/agents_fixture.json");

    #[test]
    fn parses_every_row_in_the_fixture() {
        let agents = parse(FIXTURE).unwrap();
        assert_eq!(agents.len(), 17);
    }

    #[test]
    fn roots_have_no_parent_and_children_name_one() {
        let agents = parse(FIXTURE).unwrap();
        assert!(agents.iter().filter(|a| a.parent.is_none()).count() >= 6);
        let child = agents.iter().find(|a| a.parent.is_some()).unwrap();
        assert!(agents.iter().any(|a| Some(&a.key) == child.parent.as_ref()));
    }

    #[test]
    fn the_time_a_state_began_is_read_and_zero_means_unknown() {
        let json = r#"{"agents":[
            {"session":"s","window_id":"a","state":"needs_input","agent_state_at":1796757902407395000},
            {"session":"s","window_id":"b","state":"idle","agent_state_at":0},
            {"session":"s","window_id":"c","state":"idle"}]}"#;
        let a = parse(json).unwrap();
        assert_eq!(a[0].state_since, Some(1796757902407395000));
        assert_eq!(a[1].state_since, None);
        assert_eq!(a[2].state_since, None);
    }

    #[test]
    fn unknown_state_is_kept_not_dropped() {
        assert_eq!(State::parse("blocked"), State::Other("blocked".into()));
    }

    #[test]
    fn finished_subagents_are_counted_not_listed_as_running() {
        let agents = parse(FIXTURE).unwrap();
        let a = agents.iter().find(|a| a.subagents.len() > 1).unwrap();
        assert_eq!(a.running_subagents().count() + a.finished_subagents(), a.subagents.len());
    }
}
