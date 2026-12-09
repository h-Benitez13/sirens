//! What Peek and Recap show for one pane, from `tuios peek-prompt --json` and
//! `tuios agent-log --recap --json`.
//!
//! Both carry text from the pane (its screen, the agent's own words). It is data to draw, never
//! instructions: nothing here acts on it, and the renderer clips it and blanks control
//! characters. Parsing is lenient because tuios does not document every field: a prompt line or
//! option may be a string or an object with a text field, and anything missing is left empty.

use anyhow::{bail, Context, Result};
use serde_json::Value;

/// The prompt an agent is blocked on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Peek {
    /// tuios read the prompt. False when the pane is blocked but no rule reads its screen.
    pub found: bool,
    /// question, approval, ...
    pub kind: String,
    /// Why tuios could not read it, when `found` is false.
    pub reason: String,
    pub lines: Vec<String>,
    pub options: Vec<String>,
    /// The answers the prompt takes (approve, deny, choose, text).
    pub actions: Vec<String>,
}

/// What an agent has been doing, from its harness hooks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recap {
    pub turns: u64,
    pub commands: u64,
    pub files: Vec<String>,
    pub files_total: u64,
    pub folder: String,
    pub last_said: Option<String>,
    pub test: Option<TestRun>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestRun {
    pub cmdline: String,
    pub ok: bool,
    /// Unix nanoseconds.
    pub at: u64,
}

impl Recap {
    /// Nothing recorded: the pane's harness has no tuios hooks, or the agent has not started.
    pub fn is_empty(&self) -> bool {
        self.turns == 0 && self.commands == 0 && self.files.is_empty() && self.last_said.is_none() && self.test.is_none()
    }
}

/// One fetched answer, sent back from the worker thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Inspect {
    Peek(Peek),
    Recap(Recap),
}

fn doc(json: &str, what: &str) -> Result<Value> {
    let v: Value = serde_json::from_str(json).with_context(|| format!("{what} JSON did not parse"))?;
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("no message");
        bail!("{what} failed: {msg}");
    }
    Ok(v)
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// An item of a list that may hold strings or objects. An object gives its first text field,
/// numbered when it carries a number.
fn item(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => {
            let t = ["text", "label", "line", "name", "action", "value"].iter().find_map(|k| o.get(*k)?.as_str())?;
            let n = ["n", "number", "index"].iter().find_map(|k| o.get(*k)?.as_u64());
            Some(match n {
                Some(n) => format!("{n}. {t}"),
                None => t.to_string(),
            })
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn items(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(item).collect()).unwrap_or_default()
}

pub fn parse_peek(json: &str) -> Result<Peek> {
    let v = doc(json, "peek-prompt")?;
    Ok(Peek {
        found: v.get("found").and_then(Value::as_bool).unwrap_or(false),
        kind: text(&v, "kind"),
        reason: text(&v, "reason"),
        lines: items(&v, "lines"),
        options: items(&v, "options"),
        actions: items(&v, "actions"),
    })
}

pub fn parse_recap(json: &str) -> Result<Recap> {
    let v = doc(json, "agent-log --recap")?;
    let r = v.get("recap").context("agent-log printed no recap")?;
    // Seen as one object; take the newest if it is ever a list.
    let test = match r.get("tests") {
        Some(Value::Array(a)) => a.last(),
        other => other,
    }
    .filter(|t| t.is_object())
    .map(|t| TestRun { cmdline: text(t, "cmdline"), ok: t.get("ok").and_then(Value::as_bool).unwrap_or(false), at: num(t, "at") });
    let last_said = Some(text(r, "last_said")).filter(|s| !s.trim().is_empty());
    let files = items(r, "files");
    Ok(Recap {
        turns: num(r, "turns"),
        commands: num(r, "commands"),
        files_total: num(r, "files_total").max(files.len() as u64),
        files,
        folder: text(r, "folder"),
        last_said,
        test,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shapes as tuios 0.13.3 printed them on live panes. The values are made up.
    const PEEK_UNREAD: &str = r#"{"success":true,"found":false,"blocked":true,"answerable":false,
        "kind":"question","reason":"no rule of claude-code reads a prompt on the pane now",
        "lines":[],"options":[],"actions":[],"prompt_id":"","waiting_ms":156448,"untrusted":true}"#;
    const PEEK_READ: &str = r#"{"success":true,"found":true,"blocked":true,"answerable":true,"kind":"approval",
        "reason":"","lines":["Bash command","  npx eslint --fix src/","Do you want to proceed?"],
        "options":[{"n":1,"text":"Yes"},{"n":2,"text":"No"}],"actions":["approve","deny"],"prompt_id":"p1"}"#;
    const RECAP: &str = r#"{"success":true,"recap":{"turns":12,"commands":92,
        "files":["/work/app/src/a.ts","/work/app/src/b.ts"],"files_total":5,"folder":"/work/app",
        "last_said":"Fixed the redirect.","since":1,"state":"working",
        "tests":{"cmdline":"npm test -- auth","ok":true,"at":1796669838176306000}},"entries":[]}"#;
    const RECAP_BARE: &str = r#"{"success":true,"recap":{"turns":0,"commands":0,"files":[],"files_total":0,
        "folder":"/work/app","since":1,"state":"idle"}}"#;

    #[test]
    fn an_unreadable_prompt_keeps_the_reason() {
        let p = parse_peek(PEEK_UNREAD).unwrap();
        assert!(!p.found && p.kind == "question" && p.reason.contains("no rule"));
        assert!(p.lines.is_empty() && p.options.is_empty());
    }

    #[test]
    fn a_read_prompt_takes_strings_and_numbered_objects() {
        let p = parse_peek(PEEK_READ).unwrap();
        assert!(p.found);
        assert_eq!(p.lines.len(), 3);
        assert_eq!(p.options, ["1. Yes", "2. No"]);
        assert_eq!(p.actions, ["approve", "deny"]);
    }

    #[test]
    fn a_recap_reads_every_field_and_its_test() {
        let r = parse_recap(RECAP).unwrap();
        assert_eq!((r.turns, r.commands, r.files.len(), r.files_total), (12, 92, 2, 5));
        assert_eq!(r.last_said.as_deref(), Some("Fixed the redirect."));
        assert!(r.test.as_ref().is_some_and(|t| t.ok && t.cmdline.starts_with("npm test")));
        assert!(!r.is_empty());
    }

    #[test]
    fn a_bare_recap_has_no_test_and_no_words_and_reads_as_empty() {
        let r = parse_recap(RECAP_BARE).unwrap();
        assert!(r.test.is_none() && r.last_said.is_none() && r.is_empty());
    }

    #[test]
    fn a_failed_call_and_bad_json_are_errors_not_panics() {
        assert!(parse_peek(r#"{"success":false,"message":"no such window"}"#).unwrap_err().to_string().contains("no such window"));
        assert!(parse_recap("not json").is_err());
        assert!(parse_recap(r#"{"success":true}"#).is_err());
    }
}
