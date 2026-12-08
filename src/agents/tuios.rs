//! The only place sirens talks to tuios. It shells out to the `tuios` CLI.
//!
//! Slice 1 is read-only plus focusing a pane, so only these verbs may run. The list is
//! enforced here, in code, so a later change cannot quietly add a verb that writes.

use anyhow::{bail, Context, Result};
use std::process::Command;

const ALLOWED: [&str; 4] = ["list-agents", "list-windows", "focus-window", "switch-session"];

fn run(args: &[&str]) -> Result<String> {
    let verb = args.first().copied().unwrap_or("");
    if !ALLOWED.contains(&verb) {
        bail!("tuios verb `{verb}` is not allowed in sirens agents");
    }
    let out = Command::new("tuios")
        .args(args)
        .output()
        .context("cannot run `tuios` (is it on PATH?)")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = err.trim();
        bail!("tuios {verb} failed: {}", if msg.is_empty() { "no message" } else { msg });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run the tuios call a jump needs. Same allowlist as everything else here.
pub fn exec(args: &[String]) -> Result<()> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run(&refs).map(|_| ())
}

/// Every agent in every session, as the JSON `list-agents` prints.
pub fn list_agents() -> Result<String> {
    run(&["list-agents", "--all-sessions", "--json"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbs_that_write_are_refused() {
        for verb in ["send-keys", "new-window", "kill-window", "agent-message", "delegate"] {
            let err = run(&[verb]).unwrap_err().to_string();
            assert!(err.contains("not allowed"), "{verb}: {err}");
        }
    }
}
