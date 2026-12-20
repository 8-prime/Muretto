//! Keeping the screen on while the game runs. A wheel or gamepad does not
//! count as someone being there, and the game asks for nothing itself, so
//! the desktop would dim and lock in the middle of a race.

use std::sync::{Condvar, Mutex};

/// How many games are keeping the screen on.
static RUNNING: Mutex<usize> = Mutex::new(0);
static ENDED: Condvar = Condvar::new();

/// Keeps the screen on and unlocked until the process `id` ends.
pub fn while_running(id: u32) {
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    std::thread::spawn(move || {
        // Nothing to be done where the desktop has no way to ask: the game
        // runs all the same.
        let held = platform::hold();
        platform::wait_for(id);
        drop(held);
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        ENDED.notify_all();
    });
}

/// Blocks until no game is running any more. The desktop takes the request
/// back when the process that made it ends, so Muretto calls this before it
/// exits: closing its window must not bring the lock screen into the race.
pub fn outlast_games() {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    drop(ENDED.wait_while(running, |running| *running > 0));
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{collections::HashMap, time::Duration};

    use zbus::{blocking::Connection, zvariant::Value};

    const REASON: &str = "Assetto Corsa is running";

    /// The portal's flag for "the session does not go idle".
    const IDLE: u32 = 8;

    /// The request stands for as long as the connection it was made on.
    pub fn hold() -> Option<Connection> {
        let session = Connection::session().ok()?;
        let screen_saver = session.call_method(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            Some("org.freedesktop.ScreenSaver"),
            "Inhibit",
            &("Muretto", REASON),
        );
        if screen_saver.is_err() {
            // Desktops without that service have the portal.
            let options = HashMap::from([("reason", Value::from(REASON))]);
            session
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.Inhibit"),
                    "Inhibit",
                    &("", IDLE, options),
                )
                .ok()?;
        }
        Some(session)
    }

    pub fn wait_for(id: u32) {
        while alive(id) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Whether the process runs; one that ended and nobody has asked after
    /// yet still has an entry.
    pub fn alive(id: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{id}/stat")).is_ok_and(|stat| {
            // The name before the state is in brackets and may hold any.
            let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
            !state.starts_with(['Z', 'X'])
        })
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::{
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            },
            Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        },
    };

    /// The request stands for as long as the thread that made it, or until
    /// it takes it back.
    pub struct Held;

    pub fn hold() -> Held {
        // SAFETY: sets this thread's own state.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
        }
        Held
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: as above.
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }

    pub fn wait_for(id: u32) {
        // SAFETY: the handle is ours and closed once.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, id) {
                WaitForSingleObject(process, INFINITE);
                let _ = CloseHandle(process);
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    pub fn hold() {}
    pub fn wait_for(_: u32) {}
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{process::Command, time::Duration};

    #[test]
    fn a_game_that_ended_is_not_waited_for() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        assert!(platform::alive(child.id()));
        child.kill().unwrap();
        // Nobody has waited for it, so it is still listed.
        while platform::alive(child.id()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        child.wait().unwrap();
        assert!(!platform::alive(child.id()));
    }
}
