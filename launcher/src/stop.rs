//! `phpxe-desktop stop <app id>`: ends an app that's running (its windows, or in the tray). Each of its processes
//! (every unpacked copy's `.running`) is asked to quit through its control channel (`app.quit`, what the tray's Quit
//! does), given a few seconds, then ended (SIGTERM); `--force` kills one that still won't stop. For xe-control's
//! Stop button. Nothing of the app's is touched: its files and what it saved stay.

use crate::manifest;
use crate::platform;
use anyhow::{Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long an app gets to leave after it's asked, then after SIGTERM, then after SIGKILL.
const ASKED: Duration = Duration::from_secs(8);
const TERMINATED: Duration = Duration::from_secs(5);
const KILLED: Duration = Duration::from_secs(3);

pub fn command(id: &str, json: bool, force: bool) -> Result<()> {
    if !manifest::valid_id(id) {
        bail!("\"{id}\" isn't an app id");
    }
    let dir = crate::cache::folder(id);
    let found = crate::cache::users(&dir);
    let asked: Vec<u32> = found.iter().copied().filter(|&pid| ask_quit(id, pid)).collect();
    let mut left = wait_gone(&found, if asked.is_empty() { Duration::ZERO } else { ASKED });
    let terminated = left.clone();
    if !left.is_empty() {
        for &pid in &left {
            platform::terminate(pid, false);
        }
        left = wait_gone(&left, TERMINATED);
    }
    let mut killed = Vec::new();
    if !left.is_empty() && force {
        killed = left.clone();
        for &pid in &left {
            platform::terminate(pid, true);
        }
        left = wait_gone(&left, KILLED);
    }
    let running = crate::cache::running(&dir);
    if json {
        println!("{}", serde_json::json!({ "id": id, "found": found, "asked": asked, "terminated": terminated, "killed": killed, "left": left, "running": running }));
        return Ok(());
    }
    if found.is_empty() {
        println!("{id} isn't running.");
    } else if running {
        let pids = crate::cache::users(&dir);
        bail!("{id} is still running (pid {}): phpxe-desktop stop {id} --force ends it for good", pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", "));
    } else {
        println!("{id} stopped ({} asked to quit, {} ended).", asked.len(), terminated.len());
    }
    Ok(())
}

/// Asks one process of the app to quit through its control channel (the profile's, when it runs one; a development
/// run's channel has another name, so both are tried: platform.rs). True when it answered.
fn ask_quit(id: &str, pid: u32) -> bool {
    platform::control_paths_of(id, pid).iter().any(|p| send_quit(p))
}

fn send_quit(path: &Path) -> bool {
    let Ok(mut conn) = platform::control_connect(path) else { return false };
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
    if conn.write_all(b"{\"cmd\":\"app.quit\"}\n").is_err() {
        return false;
    }
    let mut line = String::new();
    let _ = BufReader::new(conn).read_line(&mut line);
    line.contains("\"ok\":true")
}

/// The pids still there once `wait` is over (checked ten times a second).
fn wait_gone(pids: &[u32], wait: Duration) -> Vec<u32> {
    let deadline = Instant::now() + wait;
    loop {
        let left: Vec<u32> = pids.iter().copied().filter(|&pid| platform::process_alive(pid)).collect();
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
