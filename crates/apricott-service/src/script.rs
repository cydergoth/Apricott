//! Runs Script modules' commands and keeps their output for the DATA port.
//!
//! A script runs with `sh -c` on its module's timer, at a press on its IN
//! input, or at the panel's RUN button; never twice at once. Its stdout
//! becomes the module's data properties (see `data::script_props`); stderr of
//! a failed run goes to the service log. A run that takes too long is killed
//! with its whole process group.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use apricott_common::control::ScriptConfig;
use apricott_common::data::ScriptStatus;
use apricott_common::module::AudioKind;

use crate::service_state::ServiceState;

// the most stdout / stderr kept from one run
const MAX_OUT: u64 = 64 * 1024;

struct Done {
    uid: u64,
    cmd: String,
    stdout: String,
    status: ScriptStatus,
}

pub struct ScriptRunner {
    tx: Sender<Done>,
    rx: Receiver<Done>,
    // when each last started, for its timer
    started: HashMap<u64, Instant>,
    running: HashSet<u64>,
    // the RUN count and the command last seen
    tests: HashMap<u64, u32>,
    cmds: HashMap<u64, String>,
    loads: u64,
    /// Longest a run may take; None: from the module's interval.
    pub timeout: Option<Duration>,
}

impl Default for ScriptRunner {
    fn default() -> Self {
        let (tx, rx) = channel();
        ScriptRunner {
            tx,
            rx,
            started: HashMap::new(),
            running: HashSet::new(),
            tests: HashMap::new(),
            cmds: HashMap::new(),
            loads: 0,
            timeout: None,
        }
    }
}

// a run's time limit: its interval, at least 10 s and at most 2 min
fn limit(every_s: u32) -> Duration {
    Duration::from_secs(u64::from(every_s).clamp(10, 120))
}

impl ScriptRunner {
    /// Take finished runs and start the ones due. `presses`: Script modules
    /// pressed at IN this tick. True when any output changed.
    pub fn tick(&mut self, state: &mut ServiceState, presses: &[u64]) -> bool {
        let now = Instant::now();
        let mut changed = false;
        while let Ok(d) = self.rx.try_recv() {
            self.running.remove(&d.uid);
            // a run of a command since edited is old news
            if self.cmds.get(&d.uid) == Some(&d.cmd) {
                state.script_out.insert(d.uid, (d.stdout, d.status));
                changed = true;
            }
        }
        // the RUN count seen first (at start or load) runs nothing
        if self.loads != state.loads {
            self.loads = state.loads;
            self.tests.clear();
        }

        let mut seen = HashSet::new();
        let mut starts = Vec::new();
        for m in state.modules.values().filter(|m| m.audio_kind == AudioKind::Script) {
            let c = ScriptConfig::parse(&m.device_name);
            seen.insert(m.uid);
            // a new command starts over: old output goes, and a timed one runs now
            if self.cmds.get(&m.uid).is_some_and(|old| *old != c.cmd) {
                self.started.remove(&m.uid);
                if state.script_out.remove(&m.uid).is_some() {
                    changed = true;
                }
            }
            self.cmds.insert(m.uid, c.cmd.clone());
            let tested = self.tests.insert(m.uid, c.test).is_some_and(|t| t != c.test);
            if c.cmd.trim().is_empty() || self.running.contains(&m.uid) {
                continue;
            }
            let due = c.every_s > 0
                && self.started.get(&m.uid).is_none_or(|t| now.duration_since(*t) >= Duration::from_secs(c.every_s.into()));
            if due || tested || presses.contains(&m.uid) {
                starts.push((m.uid, c.cmd.clone(), c.title().to_string(), self.timeout.unwrap_or_else(|| limit(c.every_s))));
            }
        }
        self.started.retain(|u, _| seen.contains(u));
        self.tests.retain(|u, _| seen.contains(u));
        self.cmds.retain(|u, _| seen.contains(u));
        let before = state.script_out.len();
        state.script_out.retain(|u, _| seen.contains(u));
        changed |= state.script_out.len() != before;

        for (uid, cmd, title, timeout) in starts {
            self.running.insert(uid);
            self.started.insert(uid, now);
            // the first run shows RUNNING; later ones keep the last output meanwhile
            if !state.script_out.contains_key(&uid) {
                state.script_out.insert(uid, (String::new(), ScriptStatus::Running));
                changed = true;
            }
            let tx = self.tx.clone();
            let r = std::thread::Builder::new().name("apricott-script".into()).spawn(move || {
                let (stdout, status) = run(&cmd, &title, timeout);
                let _ = tx.send(Done { uid, cmd, stdout, status });
            });
            if let Err(e) = r {
                self.running.remove(&uid);
                state.script_out.insert(uid, (String::new(), ScriptStatus::Failed(e.to_string())));
            }
        }
        changed
    }
}

// read a pipe to its end (keeping MAX_OUT bytes) on a thread of its own
fn reader(pipe: Option<impl Read + Send + 'static>) -> Receiver<String> {
    let (tx, rx) = channel();
    if let Some(mut p) = pipe {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = p.by_ref().take(MAX_OUT).read_to_end(&mut buf);
            let _ = std::io::copy(&mut p, &mut std::io::sink());
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
    }
    rx
}

fn run(cmd: &str, title: &str, timeout: Duration) -> (String, ScriptStatus) {
    let child = Command::new("sh")
        .args(["-c", cmd])
        .env("APRICOTT_SCRIPT_NAME", title)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // its own process group, so a timeout kills everything it started
        .process_group(0)
        .spawn();
    let mut child: Child = match child {
        Ok(c) => c,
        Err(e) => {
            log::warn!("script {title:?}: can't run it: {e}");
            return (String::new(), ScriptStatus::Failed(e.to_string()));
        }
    };
    let out = reader(child.stdout.take());
    let err = reader(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => break ScriptStatus::Ok,
            Ok(Some(s)) => break s.code().map(ScriptStatus::Exit).unwrap_or(ScriptStatus::Killed),
            Ok(None) if Instant::now() >= deadline => {
                // SAFETY: plain syscall; the group is the child's own (process_group(0))
                unsafe {
                    libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                }
                let _ = child.wait();
                break ScriptStatus::Timeout;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break ScriptStatus::Failed(e.to_string()),
        }
    };
    // a background process it left behind may hold the pipes open: don't wait long
    let grace = Duration::from_millis(500);
    let stdout = out.recv_timeout(grace).unwrap_or_default();
    let stderr = err.recv_timeout(grace).unwrap_or_default();
    if status != ScriptStatus::Ok {
        let e: String = stderr.trim().chars().take(500).collect();
        log::warn!("script {title:?}: {status:?}{}{e}", if e.is_empty() { "" } else { ": " });
    }
    (stdout, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use apricott_common::control::{self, ScriptConfig};

    fn setup() -> ServiceState {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        ServiceState::new()
    }

    fn add_script(s: &mut ServiceState, c: &ScriptConfig) -> u64 {
        let uid = rand_uid();
        let x = 160 * s.modules.len() as i32;
        s.add_module_placed("Script", uid, [x, 0]).unwrap();
        let id = s.module_by_uid(uid).unwrap();
        s.set_device_name(id, c.to_json());
        uid
    }

    fn rand_uid() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(9_000_000);
        N.fetch_add(1, Ordering::Relaxed)
    }

    fn set(s: &mut ServiceState, uid: u64, c: &ScriptConfig) {
        let id = s.module_by_uid(uid).unwrap();
        s.set_device_name(id, c.to_json());
    }

    // tick until the uid's status isn't RUNNING (or give up)
    fn settle(r: &mut ScriptRunner, s: &mut ServiceState, uid: u64) -> (String, ScriptStatus) {
        for _ in 0..300 {
            r.tick(s, &[]);
            if let Some(o) = s.script_out.get(&uid).filter(|o| o.1 != ScriptStatus::Running && !r.running.contains(&uid)) {
                return o.clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("script never finished");
    }

    fn props(s: &ServiceState, uid: u64) -> Vec<apricott_common::data::Prop> {
        crate::dataprops::props(s, uid, control::DATA_JACK)
    }

    #[test]
    fn timed_script_publishes_its_output() {
        let mut s = setup();
        let mut r = ScriptRunner::default();
        let uid = add_script(&mut s, &ScriptConfig { name: "Greeting".into(), cmd: "echo hello; echo $APRICOTT_SCRIPT_NAME".into(), every_s: 60, test: 0 });
        r.tick(&mut s, &[]);
        assert_eq!(props(&s, uid).iter().find(|p| p.id == "status").unwrap().value, "RUNNING");
        assert_eq!(settle(&mut r, &mut s, uid), ("hello\nGreeting\n".to_string(), ScriptStatus::Ok));
        let p = props(&s, uid);
        assert_eq!(p[0].value, "hello");
        assert_eq!(p[0].label, "Greeting");
        assert_eq!(p[1].value, "Greeting");
        // published to the GUI even with nothing wired
        assert!(crate::dataprops::entries(&s).iter().any(|(k, _)| *k == (uid, control::DATA_JACK)));
        // not due again for a minute
        r.tick(&mut s, &[]);
        assert!(!r.running.contains(&uid));
    }

    #[test]
    fn manual_script_runs_on_press_and_run_button_only() {
        let mut s = setup();
        let mut r = ScriptRunner::default();
        let mut c = ScriptConfig { cmd: "date +%N".into(), test: 3, ..Default::default() };
        let uid = add_script(&mut s, &c);
        for _ in 0..3 {
            r.tick(&mut s, &[]);
        }
        assert!(s.script_out.get(&uid).is_none(), "manual: nothing at start");
        r.tick(&mut s, &[uid]);
        let first = settle(&mut r, &mut s, uid).0;
        c.test += 1;
        set(&mut s, uid, &c);
        let second = settle(&mut r, &mut s, uid).0;
        assert_ne!(first, second, "RUN ran it again");
        // a new command drops the old output
        c.cmd = "echo new".into();
        set(&mut s, uid, &c);
        r.tick(&mut s, &[]);
        assert!(s.script_out.get(&uid).is_none());
    }

    #[test]
    fn failures_and_timeouts() {
        let mut s = setup();
        let mut r = ScriptRunner::default();
        let uid = add_script(&mut s, &ScriptConfig { cmd: "echo partial; exit 3".into(), every_s: 60, ..Default::default() });
        let (out, st) = settle(&mut r, &mut s, uid);
        assert_eq!((out.as_str(), st), ("partial\n", ScriptStatus::Exit(3)));
        let st = props(&s, uid).into_iter().find(|p| p.id == "status").unwrap();
        assert_eq!((st.value.as_str(), st.on), ("EXIT 3", Some(false)));

        r.timeout = Some(Duration::from_millis(200));
        let slow = add_script(&mut s, &ScriptConfig { cmd: "sleep 30 & sleep 30".into(), every_s: 60, ..Default::default() });
        let t = Instant::now();
        assert_eq!(settle(&mut r, &mut s, slow).1, ScriptStatus::Timeout);
        assert!(t.elapsed() < Duration::from_secs(3), "killed, background child too");
    }
}
