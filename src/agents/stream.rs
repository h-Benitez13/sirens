//! The live link to tuios: a reader thread for `tuios subscribe` and a loader thread that folds
//! bursts into one `list-agents` read. Nothing here polls. The loader sleeps until a signal
//! arrives or a coalesced read comes due.

use super::events::{classify, Coalescer, Kind, TYPES};
use super::model::Agent;
use super::tuios::Tuios;
use super::Source;
use crossterm::event::Event;
use std::io::{BufRead, BufReader};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Everything the main loop reacts to.
pub enum Msg {
    Input(Event),
    /// A fresh `list-agents`, or why it could not be read.
    Agents(Result<Vec<Agent>, String>),
    Link(Link),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Link {
    /// A saved file: nothing updates it.
    Static,
    Live,
    Reconnecting,
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub quiet: Duration,
    pub cap: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

impl Timing {
    pub const LIVE: Timing = Timing {
        quiet: Duration::from_millis(150),
        cap: Duration::from_millis(500),
        backoff_min: Duration::from_secs(1),
        backoff_max: Duration::from_secs(10),
    };
}

/// What the reader tells the loader.
enum Sig {
    /// Something may have changed: read after a quiet moment.
    Change,
    /// Events may have been missed: read now.
    Resync,
    Up,
    Down,
}

/// Keeps the two threads running. Dropping it stops them and kills the `tuios subscribe` child.
pub struct Stream {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = self.child.lock()
            && let Some(mut c) = slot.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub fn start(tuios: Tuios, source: Source, tx: Sender<Msg>, timing: Timing) -> Stream {
    let stop = Arc::new(AtomicBool::new(false));
    let child = Arc::new(Mutex::new(None));
    let (sig_tx, sig_rx) = channel();

    {
        let (stop, child) = (stop.clone(), child.clone());
        thread::spawn(move || read_loop(tuios, sig_tx, stop, child, timing));
    }
    thread::spawn(move || load_loop(source, sig_rx, tx, timing));
    Stream { stop, child }
}

fn nap(total: Duration, stop: &AtomicBool) {
    let end = Instant::now() + total;
    while Instant::now() < end && !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(20).min(total));
    }
}

fn read_loop(tuios: Tuios, sig: Sender<Sig>, stop: Arc<AtomicBool>, slot: Arc<Mutex<Option<Child>>>, t: Timing) {
    // Last event seen, to resume from after a drop.
    let mut resume: Option<(u64, String)> = None;
    let mut backoff = t.backoff_min;
    // The first ack always re-reads: events between the start-up read and the ack would be lost.
    let mut need_resync = true;

    while !stop.load(Ordering::SeqCst) {
        let spawned = tuios.subscribe(TYPES, resume.as_ref().map(|(s, b)| (*s, b.as_str())));
        let mut child = match spawned {
            Ok(c) => c,
            Err(_) => {
                let _ = sig.send(Sig::Down);
                nap(backoff, &stop);
                backoff = (backoff * 2).min(t.backoff_max);
                need_resync = true;
                continue;
            }
        };
        let Some(out) = child.stdout.take() else { continue };
        if let Ok(mut s) = slot.lock() {
            *s = Some(child);
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }

        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let Some(l) = classify(&line) else { continue };
            match l.kind {
                Kind::Ack => {
                    backoff = t.backoff_min;
                    let _ = sig.send(Sig::Up);
                    if need_resync {
                        let _ = sig.send(Sig::Resync);
                        need_resync = false;
                    }
                }
                Kind::Change => {
                    let _ = sig.send(Sig::Change);
                }
                Kind::Gap => {
                    let _ = sig.send(Sig::Resync);
                }
                Kind::Ignore => {}
            }
            if let (Some(seq), Some(boot)) = (l.seq, l.boot) {
                resume = Some((seq, boot));
            }
        }

        // The stream ended: tuios restarted, the daemon went away, or the child died.
        if let Ok(mut s) = slot.lock()
            && let Some(mut c) = s.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = sig.send(Sig::Down);
        need_resync = true;
        nap(backoff, &stop);
        backoff = (backoff * 2).min(t.backoff_max);
    }
}

fn load_loop(source: Source, sig: std::sync::mpsc::Receiver<Sig>, tx: Sender<Msg>, t: Timing) {
    let mut co = Coalescer::new(t.quiet, t.cap);
    loop {
        // Sleep until a signal arrives or the coalesced read is due. With nothing pending that is
        // "until a signal arrives": no timer, no polling.
        let received = match co.deadline() {
            Some(d) => sig.recv_timeout(d.saturating_duration_since(Instant::now())),
            None => sig.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(Sig::Change) => co.note(Instant::now()),
            Ok(Sig::Resync) => co.now(Instant::now()),
            Ok(Sig::Up) => {
                if tx.send(Msg::Link(Link::Live)).is_err() {
                    return;
                }
            }
            Ok(Sig::Down) => {
                if tx.send(Msg::Link(Link::Reconnecting)).is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if co.take_if_due(Instant::now()) {
            let agents = source.load().map_err(|e| format!("{e:#}"));
            if tx.send(Msg::Agents(agents)).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;

    const FAST: Timing = Timing {
        quiet: Duration::from_millis(100),
        cap: Duration::from_millis(300),
        backoff_min: Duration::from_millis(60),
        backoff_max: Duration::from_millis(200),
    };

    /// A fake `tuios` in a temp dir. `list-agents` prints the fixture and counts the call.
    /// Each `subscribe` is connection N: it logs its arguments to `args.N`, then prints `out.N`
    /// line by line (a line `sleep X` waits), then stays open for 30 s unless `out.N` ends with
    /// `exit`. A missing `out.N` just stays open.
    struct Fake {
        dir: PathBuf,
    }

    impl Fake {
        fn new(name: &str, conns: &[&str]) -> Fake {
            let dir = std::env::temp_dir().join(format!("sirens-fake-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/agents_fixture.json");
            let script = format!(
                r#"#!/bin/sh
D="{dir}"
case "$1" in
  list-agents) echo x >> "$D/reads"; cat "{fixture}" ;;
  subscribe)
    n=$(( $(cat "$D/conn" 2>/dev/null || echo 0) + 1 )); echo $n > "$D/conn"
    echo "$@" > "$D/args.$n"; echo $$ > "$D/pid.$n"
    if [ -f "$D/out.$n" ]; then
      while IFS= read -r line; do
        case "$line" in
          "sleep "*) sleep "${{line#sleep }}" ;;
          exit) exit 0 ;;
          *) printf '%s\n' "$line" ;;
        esac
      done < "$D/out.$n"
    fi
    exec sleep 30 ;;
esac
"#,
                dir = dir.display(),
            );
            let bin = dir.join("tuios");
            fs::write(&bin, script).unwrap();
            std::process::Command::new("chmod").arg("+x").arg(&bin).status().unwrap();
            for (i, c) in conns.iter().enumerate() {
                fs::write(dir.join(format!("out.{}", i + 1)), c).unwrap();
            }
            Fake { dir }
        }

        fn tuios(&self) -> Tuios {
            Tuios::with_bin(self.dir.join("tuios").to_string_lossy())
        }

        fn reads(&self) -> usize {
            fs::read_to_string(self.dir.join("reads")).map_or(0, |s| s.lines().count())
        }

        fn args(&self, n: usize) -> String {
            fs::read_to_string(self.dir.join(format!("args.{n}"))).unwrap_or_default()
        }

        fn source(&self) -> Source {
            Source::Tuios(self.tuios())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn drain(rx: &Receiver<Msg>, how_long: Duration) -> Vec<Msg> {
        let end = Instant::now() + how_long;
        let mut v = Vec::new();
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(m) => v.push(m),
                Err(_) => break,
            }
        }
        v
    }

    fn links(msgs: &[Msg]) -> Vec<Link> {
        msgs.iter().filter_map(|m| if let Msg::Link(l) = m { Some(*l) } else { None }).collect()
    }

    fn agent_reads(msgs: &[Msg]) -> usize {
        msgs.iter().filter(|m| matches!(m, Msg::Agents(Ok(a)) if a.len() == 17)).count()
    }

    const ACK: &str = r#"{"boot_id":"b1","seq":100,"type":"subscribed"}"#;

    fn change(seq: u64) -> String {
        format!(r#"{{"boot_id":"b1","seq":{seq},"type":"agent-state","session":"alpha","window":"w","state":"working"}}"#)
    }

    #[test]
    fn start_up_reads_once_and_then_idles() {
        let fake = Fake::new("idle", &[&format!("{ACK}\n")]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        let msgs = drain(&rx, Duration::from_millis(900));
        assert_eq!(links(&msgs), vec![Link::Live]);
        assert_eq!(agent_reads(&msgs), 1, "one read for the ack, then silence");
        assert_eq!(fake.reads(), 1);
    }

    #[test]
    fn twenty_events_in_a_burst_cost_one_read() {
        let burst: String = (101..121).map(|s| change(s) + "\n").collect();
        let fake = Fake::new("burst", &[&format!("{ACK}\nsleep 0.5\n{burst}")]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        let msgs = drain(&rx, Duration::from_millis(1300));
        // One read for the ack, one for the whole burst.
        assert_eq!(fake.reads(), 2, "reads");
        assert_eq!(agent_reads(&msgs), 2);
    }

    #[test]
    fn noise_in_the_stream_causes_no_read() {
        let noise = r#"{"boot_id":"b1","seq":101,"type":"agent-activity","entry":{"kind":"tool","tool":"Bash"}}"#;
        let fake = Fake::new("noise", &[&format!("{ACK}\nsleep 0.3\n{noise}\n{noise}\n{noise}\n")]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        drain(&rx, Duration::from_millis(900));
        assert_eq!(fake.reads(), 1, "only the start-up read");
    }

    #[test]
    fn a_subagent_start_causes_a_read() {
        let ev = r#"{"boot_id":"b1","seq":101,"type":"agent-activity","entry":{"kind":"subagent_start"}}"#;
        let fake = Fake::new("sub", &[&format!("{ACK}\nsleep 0.4\n{ev}\n")]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        drain(&rx, Duration::from_millis(1000));
        assert_eq!(fake.reads(), 2);
    }

    #[test]
    fn a_gap_line_triggers_a_read_at_once() {
        let gap = r#"{"type":"gap","reason":"evicted","boot_id":"b1"}"#;
        let fake = Fake::new("gap", &[&format!("{ACK}\nsleep 0.4\n{gap}\n")]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        drain(&rx, Duration::from_millis(900));
        assert_eq!(fake.reads(), 2);
    }

    #[test]
    fn a_dropped_stream_reconnects_resuming_from_the_last_seq_and_re_reads() {
        let c1 = format!("{ACK}\n{}\nexit\n", change(101));
        let c2 = format!("{}\n", ACK.replace("100", "101"));
        let fake = Fake::new("resume", &[&c1, &c2]);
        let (tx, rx) = channel();
        let _s = start(fake.tuios(), fake.source(), tx, FAST);
        let msgs = drain(&rx, Duration::from_millis(1500));
        assert_eq!(links(&msgs), vec![Link::Live, Link::Reconnecting, Link::Live]);
        assert!(fake.args(2).contains("--after-seq 101 --boot-id b1"), "args: {}", fake.args(2));
        assert!(fake.args(1).contains("--types") && !fake.args(1).contains("--after-seq"));
        // Start-up read, then the change, then the reconnect: at least a read after the reconnect.
        assert!(fake.reads() >= 2, "reads {}", fake.reads());
    }

    #[test]
    fn a_missing_tuios_shows_reconnecting_and_keeps_trying() {
        let (tx, rx) = channel();
        let _s = start(Tuios::with_bin("/nonexistent/tuios"), Source::Tuios(Tuios::with_bin("/nonexistent/tuios")), tx, FAST);
        let msgs = drain(&rx, Duration::from_millis(500));
        let l = links(&msgs);
        assert!(l.len() >= 2 && l.iter().all(|x| *x == Link::Reconnecting), "{l:?}");
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    }

    fn pid_file(dir: &Path, n: usize) -> Option<String> {
        fs::read_to_string(dir.join(format!("pid.{n}"))).ok().map(|s| s.trim().to_string())
    }

    #[test]
    fn dropping_the_stream_kills_the_subscribe_child() {
        let fake = Fake::new("kill", &[&format!("{ACK}\n")]);
        let (tx, rx) = channel();
        let s = start(fake.tuios(), fake.source(), tx, FAST);
        drain(&rx, Duration::from_millis(400));
        let pid = pid_file(&fake.dir, 1).expect("child started");
        assert!(alive(&pid));
        drop(s);
        thread::sleep(Duration::from_millis(300));
        assert!(!alive(&pid), "child {pid} still running");
    }
}
