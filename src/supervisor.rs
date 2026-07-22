//! Supervisor ("watchdog"): launches the relay and **automatically restarts** it if it stops
//! or stops responding. This is what makes the relay "unkillable" WITHOUT a system service or
//! admin rights: a small process, in **pure std** (no dependencies, minimal surface — the
//! dumber it is, the more reliable it is), that watches a child process.
//!
//! Two failure signals are covered:
//! 1. **process exit** (crash, panic, failed *bind*) → detected via `try_wait`, triggers a restart;
//! 2. **freeze**: the process is still alive but no longer accepts connections on its port → after
//!    a few consecutive probe failures, it's killed (which triggers a clean restart).
//!
//! Between restarts: a bounded exponential **backoff** (prevents runaway restarts if the relay
//! crashes right after launch), reset to zero once the relay has run healthily for long enough.
//! The child relay is launched **without a window** on Windows.
//!
//! What a user-level watchdog does NOT cover (and what a real system service would): running
//! before login, and surviving if the supervisor itself is killed. This tradeoff is accepted
//! deliberately to stay admin-rights-free (see `docs/RELAY_DESIGN.md`).

use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::config::Config;

/// Base delay before the first restart, doubled on each fast failure…
const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// …up to this ceiling.
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// A relay that stays up at least this long is considered "healthy" → backoff resets to zero.
const HEALTHY_AFTER: Duration = Duration::from_secs(45);
/// Interval between child checks (exit status + liveness probe). Shorter = faster restarts.
const TICK: Duration = Duration::from_secs(1);
/// Grace period given to the relay to start up before we begin probing its port.
const STARTUP_GRACE: Duration = Duration::from_secs(10);
/// Consecutive probe failures before the relay is declared frozen.
const UNHEALTHY_STRIKES: u32 = 3;

/// Launches the relay under supervision. Loops until the supervisor itself is killed.
pub fn run() -> anyhow::Result<()> {
    crate::telemetry::init();
    let exe = std::env::current_exe().context("locating the relay executable")?;
    let port = Config::load()?.port;
    tracing::info!("supervisor started (relay on port {port}) — auto-restart enabled");

    // On Windows, child processes are attached to a "kill on close" Job Object: if the
    // supervisor dies (even if killed forcibly), the OS terminates the children — no orphan
    // left squatting the port. On Unix, systemd/launchd kill the process tree instead.
    #[cfg(windows)]
    let job = create_kill_on_close_job();

    let mut backoff = Backoff::new();
    loop {
        // If the port already responds, an instance is already holding the relay (either ours,
        // or an orphan that survived a killed supervisor): don't launch a 2nd one that would
        // just fail to bind in a loop. Wait and re-check on the next tick.
        if port_alive(port) {
            tracing::info!("relay already active on port {port} — not starting a new instance");
            std::thread::sleep(TICK);
            continue;
        }
        let started = Instant::now();
        match spawn_relay(&exe) {
            Ok(child) => {
                #[cfg(windows)]
                if let Some(job) = &job {
                    use std::os::windows::io::AsRawHandle;
                    // Best-effort: a failed assignment only costs us the kill-on-close guarantee.
                    let _ = job.assign_process(child.as_raw_handle() as _);
                }
                let why = supervise_once(child, port);
                let uptime = started.elapsed();
                if uptime >= HEALTHY_AFTER {
                    backoff.reset(); // stayed up: next restart can happen quickly
                }
                let delay = backoff.next_delay();
                tracing::warn!(
                    "relay stopped ({why}, after {}s) — restarting in {}s",
                    uptime.as_secs(),
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
            Err(e) => {
                let delay = backoff.next_delay();
                tracing::error!(
                    "failed to launch the relay: {e} — retrying in {}s",
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
        }
    }
}

/// Watches a child process until it exits (or until we kill it for being frozen). Returns why.
fn supervise_once(mut child: Child, port: u16) -> &'static str {
    let start = Instant::now();
    let mut strikes = 0u32;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => return "process exited",
            Ok(None) => {} // still alive
            Err(_) => return "process status unreadable",
        }
        // Liveness probe (once past the startup grace period): does the port still respond?
        if start.elapsed() >= STARTUP_GRACE {
            if port_alive(port) {
                strikes = 0;
            } else {
                strikes += 1;
                if strikes >= UNHEALTHY_STRIKES {
                    let _ = child.kill();
                    let _ = child.wait();
                    return "frozen (port unresponsive)";
                }
            }
        }
        std::thread::sleep(TICK);
    }
}

/// Does the relay accept a connection on its port? Simple, dependency-free liveness signal.
fn port_alive(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()
}

/// Launches the relay (`aeryth run`) as a child process — WITHOUT a window on Windows.
fn spawn_relay(exe: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.arg("run");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without this flag, a console binary launched from a windowless parent opens one.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
}

/// Creates a Windows Job Object that terminates its processes when its last handle closes (i.e.
/// when the supervisor dies). Best-effort: returns `None` if creation fails.
#[cfg(windows)]
fn create_kill_on_close_job() -> Option<win32job::Job> {
    let job = win32job::Job::create().ok()?;
    let mut info = job.query_extended_limit_info().ok()?;
    info.limit_kill_on_job_close();
    job.set_extended_limit_info(&info).ok()?;
    Some(job)
}

/// Bounded exponential backoff: 1s, 2s, 4s… capped at `BACKOFF_MAX`, reset to zero after a healthy run.
struct Backoff {
    current: Duration,
}

impl Backoff {
    fn new() -> Self {
        Self {
            current: BACKOFF_BASE,
        }
    }

    fn reset(&mut self) {
        self.current = BACKOFF_BASE;
    }

    /// Returns the current delay, then doubles it (bounded) for next time.
    fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = (self.current * 2).min(BACKOFF_MAX);
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::{Backoff, Duration};

    #[test]
    fn backoff_doubles_then_caps_then_resets() {
        let mut b = Backoff::new();
        assert_eq!(b.next_delay(), Duration::from_secs(1));
        assert_eq!(b.next_delay(), Duration::from_secs(2));
        assert_eq!(b.next_delay(), Duration::from_secs(4));
        assert_eq!(b.next_delay(), Duration::from_secs(8));
        assert_eq!(b.next_delay(), Duration::from_secs(16));
        assert_eq!(b.next_delay(), Duration::from_secs(30)); // 32 → capped at 30
        assert_eq!(b.next_delay(), Duration::from_secs(30)); // stays at the cap
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_secs(1)); // back to the start
    }
}
