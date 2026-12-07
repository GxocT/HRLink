//! Graceful shutdown on Windows console control events: closing the console window (the X
//! button), a Ctrl+C the console delivers as an event instead of a key, logoff and shutdown.
//! Without a handler, any of them kills the process instantly and leaves the BLE link
//! dangling — which is what makes the next instance see a stale disconnect.
//!
//! The handler does not perform the shutdown itself. It injects the same `cancel_app`
//! trigger the `q`/Ctrl+C key paths use, so the main flow does the real work: `join_threads`
//! cancels the actors (the BLE actor disconnects on its own cancel arm), joins the threads,
//! and signals "safe to go" once the BLE link is down and the session record has been
//! written. The handler waits a bounded time for that
//! signal, then exits: if the main loop is stuck, the disconnect has already landed, so the
//! exit is still BLE-clean.

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

/// `wincon.h` console control event types.
const CTRL_C_EVENT: u32 = 0;
const CTRL_CLOSE_EVENT: u32 = 2;
const CTRL_LOGOFF_EVENT: u32 = 5;
const CTRL_SHUTDOWN_EVENT: u32 = 6;

/// Bounded wait for the graceful shutdown to land before forcing the exit.
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// The shutdown target the handler injects its cancel into and waits on.
struct Shutdown {
    cancel: CancellationToken,
    /// Signalled by `App::join_threads` once the BLE link is down and the session record
    /// is written, i.e. the process is safe to exit. `Receiver` is not `Sync`, and the
    /// handler may run on a fresh OS thread, so it is locked.
    done_rx: Mutex<Receiver<()>>,
}

static SHUTDOWN: OnceLock<Shutdown> = OnceLock::new();

type CtrlHandler = extern "system" fn(u32) -> bool;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(HandlerRoutine: Option<CtrlHandler>, Add: i32) -> i32;
}

/// Installs the graceful-close handler. Call once per process, after `App::build`.
pub fn install(cancel: CancellationToken, done_rx: Receiver<()>) {
    if SHUTDOWN
        .set(Shutdown {
            cancel,
            done_rx: Mutex::new(done_rx),
        })
        .is_err()
    {
        return; // already installed in this process
    }
    let added = unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) };
    debug_assert_ne!(added, 0, "SetConsoleCtrlHandler failed");
}

extern "system" fn on_console_event(event: u32) -> bool {
    match event {
        CTRL_C_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            let shutdown = SHUTDOWN
                .get()
                .expect("console handler installed without a shutdown target");
            info!("Console control event {event}: starting graceful shutdown");
            shutdown.cancel.cancel();
            let completed = {
                let done_rx = shutdown.done_rx.lock().expect("console handler poisoned");
                done_rx.recv_timeout(GRACEFUL_SHUTDOWN_TIMEOUT).is_ok()
            };
            if completed {
                info!("Graceful shutdown complete; exiting");
            } else {
                error!(
                    "Graceful shutdown did not complete within {GRACEFUL_SHUTDOWN_TIMEOUT:?}; \
                    the BLE actor disconnects on its own cancel arm, so exiting anyway"
                );
            }
            std::process::exit(0);
        }
        // CTRL_BREAK_EVENT and anything else: keep the default behaviour.
        _ => false,
    }
}
