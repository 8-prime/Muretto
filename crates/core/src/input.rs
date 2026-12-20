//! Wheels, pedals and gamepads as the game sees them, live. On Windows they
//! are read here; on Linux by a small program run in the game's Proton
//! prefix, because only there do devices and axes carry the numbers the game
//! will use.

use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

pub use muretto_input_probe::{AXES, Device, Event, State};

use crate::{Error, Install, Result, install::Runtime};

/// Where live input comes from. Tests stand in for the hardware.
pub trait Source: Send + Sync {
    fn watch(&self, install: &Install) -> Result<Monitor>;
}

/// The devices plugged into this machine.
pub struct DirectInput;

/// What devices do, as it happens. Dropping it stops the watching.
pub struct Monitor {
    events: Receiver<Event>,
    /// Whatever keeps the other side going.
    _running: Box<dyn Send>,
}

impl Monitor {
    pub fn new(events: Receiver<Event>, running: impl Send + 'static) -> Self {
        Self {
            events,
            _running: Box::new(running),
        }
    }

    /// The next thing that happened, if anything has. Fails once nothing
    /// more will come.
    pub fn next(&self) -> Result<Option<Event>> {
        match self.events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(stopped()),
        }
    }
}

/// What is plugged in and where everything on it is, as far as is known.
#[derive(Debug, Default)]
pub struct Live {
    devices: Vec<Device>,
    states: Vec<Option<State>>,
}

impl Live {
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Devices(devices) => {
                self.states = vec![None; devices.len()];
                self.devices = devices;
            }
            Event::Moved(index, state) => {
                // Wine shows zeros for a device until it first moves, and
                // only then where its pedals really are.
                if let Some(slot) = self.states.get_mut(index as usize)
                    && (slot.is_some() || state != State::default())
                {
                    *slot = Some(state);
                }
            }
        }
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// `None` until the device has moved.
    pub fn state(&self, device: u32) -> Option<&State> {
        self.states.get(device as usize)?.as_ref()
    }
}

/// How far a wheel turns from lock to lock, in degrees, when its Linux
/// driver says.
pub fn rotation(device: &Device) -> Option<u32> {
    let id = device.product.get(..8)?;
    let (product, vendor) = id.split_at(4);
    std::fs::read_dir("/sys/bus/hid/devices")
        .ok()?
        .flatten()
        .filter(|entry| {
            // Like `0003:044F:B669.0005`.
            let name = entry.file_name().to_string_lossy().to_uppercase();
            name.contains(&format!(":{vendor}:{product}."))
        })
        .find_map(|entry| {
            let range = std::fs::read_to_string(entry.path().join("range")).ok()?;
            range.trim().parse().ok().filter(|&degrees| degrees > 0)
        })
}

/// Why a wheel that is plugged in does not show up, when that can be told.
pub fn hidden_wheel() -> Option<&'static str> {
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    std::fs::read_dir("/sys/bus/usb/devices")
        .ok()?
        .flatten()
        .any(|entry| {
            read(entry.path().join("idVendor")).trim() == "044f"
                && read(entry.path().join("idProduct")).trim() == "b664"
        })
        .then_some(
            "A Thrustmaster TX is plugged in, but it is in its Xbox mode, where games on Linux cannot see it. Switch it to PC mode with tmdrv; it goes back every time it is unplugged.",
        )
}

fn stopped() -> Error {
    Error::Launch("Reading the wheel stopped unexpectedly.".to_owned())
}

/// What is plugged in right now, in the game's order. Waits at most
/// `patience` for the answer.
pub fn devices(source: &dyn Source, install: &Install, patience: Duration) -> Result<Vec<Device>> {
    let monitor = source.watch(install)?;
    let until = Instant::now() + patience;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match monitor.events.recv_timeout(left) {
            Ok(Event::Devices(devices)) => return Ok(devices),
            Ok(Event::Moved(..)) => {}
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                return Err(stopped());
            }
        }
    }
}

impl Source for DirectInput {
    fn watch(&self, install: &Install) -> Result<Monitor> {
        match &install.runtime {
            #[cfg(windows)]
            Runtime::Native => Ok(native::watch()),
            #[cfg(not(windows))]
            Runtime::Native => Err(Error::Launch(
                "Wheels can only be read on Windows or through Proton.".to_owned(),
            )),
            Runtime::Proton { .. } => proton::watch(install),
        }
    }
}

mod proton {
    use std::{
        io::{BufRead as _, BufReader},
        path::PathBuf,
        process::Stdio,
    };

    use super::*;
    use crate::{io_err, launch};

    /// Built from `crates/input-probe` by `cargo make probe`.
    const PROBE: &[u8] = include_bytes!("../assets/input-probe.exe");

    /// The program on disk, where Wine can run it.
    fn unpacked() -> Result<PathBuf> {
        let dir = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("muretto");
        let path = dir.join("input-probe.exe");
        if std::fs::read(&path).is_ok_and(|bytes| bytes == PROBE) {
            return Ok(path);
        }
        std::fs::create_dir_all(&dir).map_err(io_err(&dir))?;
        // Moved into place whole: another one may be starting right now.
        let partial = dir.join(format!("input-probe-{}.part", std::process::id()));
        std::fs::write(&partial, PROBE).map_err(io_err(&partial))?;
        std::fs::rename(&partial, &path).map_err(io_err(&path))?;
        Ok(path)
    }

    pub fn watch(install: &Install) -> Result<Monitor> {
        // `runinprefix`, unlike the `run` the game is started with, leaves
        // out Proton's stand-in for Steam, which keeps a program's output to
        // itself. The prefix and how Wine reads devices are the same.
        let mut command = launch::proton(install, "runinprefix")?;
        let mut child = command
            .arg(unpacked()?)
            // With this set, Proton sends the output to a log instead.
            .env_remove("PROTON_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::Launch(format!("Could not start Proton: {e}")))?;
        // The program stops when this end of its input closes.
        let input = child.stdin.take();
        let output = child.stdout.take().expect("the output is piped");
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n').map_while(|l| l.ok()) {
                if let Some(event) = Event::parse(&String::from_utf8_lossy(&line))
                    && sender.send(event).is_err()
                {
                    break;
                }
            }
            drop(sender);
            let _ = child.wait();
        });
        Ok(Monitor::new(events, input))
    }
}

#[cfg(windows)]
mod native {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use muretto_input_probe::directinput;

    use super::*;

    struct Running(Arc<AtomicBool>);

    impl Drop for Running {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    pub fn watch() -> Monitor {
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, events) = mpsc::channel();
        std::thread::spawn({
            let stop = stop.clone();
            move || directinput::watch(&stop, &mut |event| drop(sender.send(event)))
        });
        Monitor::new(events, Running(stop))
    }
}
