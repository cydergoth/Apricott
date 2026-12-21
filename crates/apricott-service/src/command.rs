//! Runs the shell commands Command modules ask for.
//!
//! Each runs with `sh -c` in its own transient systemd scope, so an app a
//! command starts lives on when the service restarts (the tray opens the rack
//! the same way). Without systemd-run it runs as a plain child. The exit
//! status goes to the service log.

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::control::CommandRun;

static SEQ: AtomicU32 = AtomicU32::new(0);

pub fn spawn(run: CommandRun) {
    let r = std::thread::Builder::new().name("apricott-command".into()).spawn(move || run_blocking(run));
    if let Err(e) = r {
        log::error!("command: can't start a thread: {e}");
    }
}

fn run_blocking(run: CommandRun) {
    let unit = format!("apricott-command-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    let mut scoped = Command::new("systemd-run");
    scoped.args(["--user", "--scope", "--collect", "--quiet", "--unit", &unit, "--", "sh", "-c", &run.cmd]);
    // the session's display vars as they are now (the service can start before
    // the session hands them to systemd)
    for (k, v) in crate::tray::session_display_env() {
        scoped.env(k, v);
    }
    let child = prepare(&mut scoped, &run).spawn().or_else(|e| {
        log::warn!("command: systemd-run failed ({e}), running {:?} directly", run.title);
        prepare(&mut Command::new("sh").args(["-c", &run.cmd]), &run).spawn()
    });
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            log::error!("command {:?}: can't run it: {e}", run.title);
            return;
        }
    };
    log::info!("command {:?} ({}): running: {}", run.title, if run.on { "on" } else { "off" }, run.cmd);
    match child.wait() {
        Ok(s) if s.success() => log::info!("command {:?}: done", run.title),
        Ok(s) => log::warn!("command {:?}: {s}", run.title),
        Err(e) => log::warn!("command {:?}: {e}", run.title),
    }
}

fn prepare<'a>(c: &'a mut Command, run: &CommandRun) -> &'a mut Command {
    c.env("APRICOTT_STATE", if run.on { "on" } else { "off" })
        .env("APRICOTT_COMMAND_NAME", &run.title)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
}
