//! The only place sirens talks to tuios. It shells out to the `tuios` CLI.
//!
//! Only these verbs may run. The list is enforced here, in code, so a later change cannot
//! quietly add a verb that writes. `subscribe` only reads: it opens the daemon's event stream.
//! `read-agent-messages` is read-only only while it is called without a window: with `-w` it
//! marks that pane's mail as read, so `ring_args` never builds that flag.
//! `peek-prompt` and `agent-log` only read a pane (its blocked prompt, its activity). Answering
//! a prompt (`respond`) is never allowed: a plugin cannot hold that grant, and the map only reads.

use anyhow::{bail, Context, Result};
use std::process::{Child, Command, Stdio};

const ALLOWED: [&str; 8] = [
    "list-agents",
    "list-windows",
    "focus-window",
    "switch-session",
    "subscribe",
    "read-agent-messages",
    "peek-prompt",
    "agent-log",
];

/// A handle on the `tuios` CLI. `SIRENS_TUIOS` names another binary, which is how the tests
/// run the whole path against a fake.
#[derive(Clone, Debug)]
pub struct Tuios {
    bin: String,
}

impl Tuios {
    pub fn from_env() -> Tuios {
        Tuios { bin: std::env::var("SIRENS_TUIOS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "tuios".into()) }
    }

    #[cfg(test)]
    pub fn with_bin(bin: impl Into<String>) -> Tuios {
        Tuios { bin: bin.into() }
    }

    fn check(args: &[&str]) -> Result<()> {
        let verb = args.first().copied().unwrap_or("");
        if !ALLOWED.contains(&verb) {
            bail!("tuios verb `{verb}` is not allowed in sirens agents");
        }
        Ok(())
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        Self::check(args)?;
        let verb = args[0];
        let out = Command::new(&self.bin)
            .args(args)
            .output()
            .with_context(|| format!("cannot run `{}` (is it on PATH?)", self.bin))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = err.trim();
            bail!("tuios {verb} failed: {}", if msg.is_empty() { "no message" } else { msg });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Every agent in every session, as the JSON `list-agents` prints.
    pub fn list_agents(&self) -> Result<String> {
        self.run(&["list-agents", "--all-sessions", "--json"])
    }

    /// The newest `limit` entries of one session's mail ring, as JSON. Never marks anything read.
    pub fn read_ring(&self, session: &str, limit: usize) -> Result<String> {
        let args = ring_args(session, limit);
        self.exec_out(&args)
    }

    /// The prompt a pane is blocked on, as `peek-prompt` prints it. Changes nothing.
    pub fn peek_prompt(&self, session: &str, window: &str) -> Result<String> {
        self.exec_out(&peek_args(session, window))
    }

    /// A summary of what a pane's agent has been doing, as `agent-log --recap` prints it.
    pub fn recap(&self, session: &str, window: &str) -> Result<String> {
        self.exec_out(&recap_args(session, window))
    }

    fn exec_out(&self, args: &[String]) -> Result<String> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs)
    }

    /// Run the tuios call a jump needs.
    pub fn exec(&self, args: &[String]) -> Result<()> {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs).map(|_| ())
    }

    /// Open the event stream. The caller reads the child's stdout, one JSON object per line.
    /// Resume after a drop with the last seq and boot id seen.
    pub fn subscribe(&self, types: &str, resume: Option<(u64, &str)>) -> Result<Child> {
        let mut args = vec!["subscribe".to_string(), "--types".into(), types.into()];
        if let Some((seq, boot)) = resume {
            args.extend(["--after-seq".into(), seq.to_string(), "--boot-id".into(), boot.into()]);
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        Self::check(&refs)?;
        Command::new(&self.bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("cannot run `{}` (is it on PATH?)", self.bin))
    }
}

/// The arguments for reading a ring. Without `-w` the read changes no pane's unread count, so
/// this never takes a window, and never a thread either.
fn ring_args(session: &str, limit: usize) -> Vec<String> {
    vec!["read-agent-messages".into(), "-s".into(), session.into(), "--json".into(), "--limit".into(), limit.to_string()]
}

fn peek_args(session: &str, window: &str) -> Vec<String> {
    vec!["peek-prompt".into(), "-s".into(), session.into(), "-w".into(), window.into(), "--json".into()]
}

fn recap_args(session: &str, window: &str) -> Vec<String> {
    vec!["agent-log".into(), "--recap".into(), "-s".into(), session.into(), "-w".into(), window.into(), "--json".into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_and_recap_name_the_pane_and_ask_for_json() {
        for args in [peek_args("alpha", "w1"), recap_args("alpha", "w1")] {
            assert!(args.windows(2).any(|w| w == ["-s", "alpha"]) && args.windows(2).any(|w| w == ["-w", "w1"]), "{args:?}");
            assert!(args.contains(&"--json".to_string()));
        }
        assert!(recap_args("a", "b").contains(&"--recap".to_string()));
    }

    #[test]
    fn verbs_that_write_are_refused() {
        let t = Tuios::with_bin("/nonexistent");
        for verb in ["send-keys", "new-window", "kill-window", "agent-message", "delegate", "close-window", "respond", "queue"] {
            let err = t.run(&[verb]).unwrap_err().to_string();
            assert!(err.contains("not allowed"), "{verb}: {err}");
        }
    }

    #[test]
    fn the_allowlist_is_exactly_the_eight_read_and_jump_verbs() {
        assert_eq!(
            ALLOWED,
            [
                "list-agents",
                "list-windows",
                "focus-window",
                "switch-session",
                "subscribe",
                "read-agent-messages",
                "peek-prompt",
                "agent-log"
            ]
        );
    }

    #[test]
    fn reading_a_ring_never_names_a_window_so_it_marks_nothing_read() {
        let args = ring_args("alpha", 50);
        assert_eq!(args[0], "read-agent-messages");
        for bad in ["-w", "--window", "--thread", "--mark-read"] {
            assert!(!args.iter().any(|a| a == bad), "{bad} in {args:?}");
        }
        assert!(args.windows(2).any(|w| w == ["-s", "alpha"]) && args.windows(2).any(|w| w == ["--limit", "50"]));
    }
}
