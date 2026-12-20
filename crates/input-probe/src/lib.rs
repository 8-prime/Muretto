//! What Assetto Corsa sees of the wheels, pedals and gamepads plugged in.
//!
//! The game knows a device only by its place in DirectInput's list, and an
//! axis by its place in DirectInput's joystick state. Under Proton neither
//! can be told from the Linux side: which of Wine's input backends serves a
//! device decides how its axes are numbered. So this asks DirectInput
//! itself. On Windows Muretto calls [`directinput::watch`]; on Linux it runs
//! the `input-probe` program in the game's Proton prefix, which prints the
//! same [`Event`]s a line each.

use std::fmt::{self, Display};

#[cfg(windows)]
pub mod directinput;

/// The axes of DirectInput's `DIJOYSTATE2`, in the game's order: X, Y, Z,
/// their rotations, and two sliders.
pub const AXES: usize = 8;

/// A device as the game would find it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Its place in DirectInput's list, which is what `JOY` means.
    pub index: u32,
    /// The product GUID as `[CONTROLLERS]` writes it: made from the USB
    /// product and vendor, so it stays the same from one day to the next.
    pub product: String,
    /// Tells two of the same product apart.
    pub instance: String,
    pub name: String,
}

/// Where everything on a device is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// −1 to 1, the scale `MIN` and `MAX` are written in.
    pub axes: [f32; AXES],
    /// One bit for each button, the first lowest.
    pub buttons: u128,
}

impl State {
    pub fn pressed(&self, button: u32) -> bool {
        button < 128 && self.buttons >> button & 1 == 1
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Everything plugged in. Comes first, and again whenever it changes.
    Devices(Vec<Device>),
    /// The device at this place in the list moved.
    Moved(u32, State),
}

/// How finely positions are passed on: the game's own ±10000.
const UNITS: f32 = 10_000.;

impl Display for Event {
    /// One line, without its end.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Event::Devices(devices) => {
                f.write_str("devices")?;
                for device in devices {
                    // Tabs part the fields, so none may be in a name.
                    let name = device.name.replace(char::is_control, " ");
                    write!(f, "\t{}\t{}\t{name}", device.product, device.instance)?;
                }
                Ok(())
            }
            Event::Moved(index, state) => {
                write!(f, "moved\t{index}\t{:x}", state.buttons)?;
                for axis in state.axes {
                    write!(f, "\t{:.0}", axis * UNITS)?;
                }
                Ok(())
            }
        }
    }
}

impl Event {
    /// Reads back a printed line. `None` for anything else: Wine and Proton
    /// have their own things to say on the same stream.
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.trim_end_matches(['\r', '\n']).split('\t');
        match fields.next()? {
            "devices" => {
                let fields: Vec<&str> = fields.collect();
                let (devices, rest) = fields.as_chunks::<3>();
                rest.is_empty().then(|| {
                    Event::Devices(
                        devices
                            .iter()
                            .zip(0..)
                            .map(|([product, instance, name], index)| Device {
                                index,
                                product: (*product).to_owned(),
                                instance: (*instance).to_owned(),
                                name: (*name).to_owned(),
                            })
                            .collect(),
                    )
                })
            }
            "moved" => {
                let index = fields.next()?.parse().ok()?;
                let buttons = u128::from_str_radix(fields.next()?, 16).ok()?;
                let mut axes = [0.; AXES];
                for axis in &mut axes {
                    *axis = fields.next()?.parse::<f32>().ok()? / UNITS;
                }
                fields
                    .next()
                    .is_none()
                    .then_some(Event::Moved(index, State { axes, buttons }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_the_trip_through_a_line() {
        let device = |index, name: &str| Device {
            index,
            product: "B669044F-0000-0000-0000-504944564944".to_owned(),
            instance: format!("9E573ED{index}-7734-11D2-8D4A-23903FB6BDF7"),
            name: name.to_owned(),
        };
        let mut state = State {
            buttons: 1 << 127 | 0b101,
            ..State::default()
        };
        state.axes[0] = -1.;
        state.axes[7] = 0.1403;
        for event in [
            Event::Devices(Vec::new()),
            Event::Devices(vec![
                device(0, "Thrustmaster TX Racing Wheel"),
                device(1, ""),
            ]),
            Event::Moved(1, state.clone()),
        ] {
            let line = event.to_string();
            assert!(!line.contains('\n'));
            assert_eq!(Event::parse(&format!("{line}\r\n")), Some(event));
        }
        assert!(state.pressed(0) && !state.pressed(1) && state.pressed(127));
        assert!(!state.pressed(128));
    }

    #[test]
    fn other_output_is_not_an_event() {
        for line in [
            "",
            "fsync: up and running.",
            "devices\tonly a product",
            "moved\t0\t0\t1\t2",
            "moved\t0\tzz\t0\t0\t0\t0\t0\t0\t0\t0",
        ] {
            assert_eq!(Event::parse(line), None, "{line}");
        }
    }
}
