//! Binding a wheel by using it: [`Capture`] watches what the player turns,
//! presses and pushes, and [`bind`] writes it down the way the game reads it.
//!
//! The game takes `JOY` for a place in DirectInput's list and looks at
//! neither the names nor the ids in `[CONTROLLERS]`. Whatever is plugged in
//! or out changes the places, so [`reconcile`] keeps the numbers pointing at
//! the devices they were meant for.

use std::time::{Duration, Instant};

use crate::{
    Install, Result,
    ini::Ini,
    input::{self, Device, Live, State},
    launch, lenient,
};

use super::{
    CONTROLS,
    controls::{ACTIONS, Action, Axis, InputMethod},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    Axis(Axis),
    Button(&'static Action),
}

impl Control {
    pub fn label(self) -> &'static str {
        match self {
            Control::Axis(axis) => axis.label(),
            Control::Button(action) => action.label,
        }
    }

    fn section(self) -> &'static str {
        match self {
            Control::Axis(axis) => axis.section(),
            Control::Button(action) => action.section,
        }
    }
}

/// What the player used for a control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bound {
    /// `from` at rest `to` as far as it went; for steering, to the left.
    Axis {
        device: u32,
        axis: u32,
        from: f32,
        to: f32,
    },
    Button {
        device: u32,
        button: u32,
    },
}

/// An axis that is spoken for: its device, its number, and which way it
/// goes. Two pedals can share one axis and push it in opposite directions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Taken {
    device: u32,
    axis: u32,
    /// Either way when zero.
    towards: f32,
}

/// Steering counts as turned after this much of the axis: about an eighth
/// of a turn on a 900° wheel.
const TURNED: f32 = 0.12;
/// A pedal counts as pressed after this much.
const PRESSED: f32 = 0.3;
/// How near to where it started a pedal must come back, as a share of its
/// travel, and for how long, before its travel is taken.
const RETURNED: f32 = 0.15;
const SETTLED: Duration = Duration::from_millis(300);
/// Cut off both ends of a pedal's travel, so that a foot resting on it does
/// nothing and a full press always reaches the end.
const MARGIN: f32 = 0.02;

/// Watches for the player to use one control.
#[derive(Debug)]
pub struct Capture {
    control: Control,
    taken: Vec<Taken>,
    watched: Vec<Option<Watched>>,
    /// A pedal that was pressed and has come back, and since when.
    returned: Option<(u32, u32, Instant)>,
}

#[derive(Debug, Clone)]
struct Watched {
    start: State,
    now: State,
    low: [f32; input::AXES],
    high: [f32; input::AXES],
}

impl Watched {
    /// How far an axis went from where it started, with its direction.
    fn travel(&self, axis: usize) -> f32 {
        let start = self.start.axes[axis];
        let (up, down) = (self.high[axis] - start, self.low[axis] - start);
        if up >= -down { up } else { down }
    }
}

impl Capture {
    pub fn new(control: Control, taken: Vec<Taken>) -> Self {
        Self {
            control,
            taken,
            watched: Vec::new(),
            returned: None,
        }
    }

    pub fn control(&self) -> Control {
        self.control
    }

    /// Looks at where everything is now. Call it on every movement, and a
    /// few times a second besides: a pedal has to lie still for a moment.
    /// Returns what the player used once that is clear.
    pub fn update(&mut self, live: &Live, now: Instant) -> Option<Bound> {
        self.watched.resize(live.devices().len(), None);
        let mut released = None;
        for (index, watched) in self.watched.iter_mut().enumerate() {
            let Some(state) = live.state(index as u32) else {
                continue;
            };
            let watched = watched.get_or_insert_with(|| Watched {
                start: state.clone(),
                now: state.clone(),
                low: state.axes,
                high: state.axes,
            });
            for axis in 0..input::AXES {
                watched.low[axis] = watched.low[axis].min(state.axes[axis]);
                watched.high[axis] = watched.high[axis].max(state.axes[axis]);
            }
            // Letting go counts rather than pressing. Some wheels hold a
            // button down all the time to say which mode they are in, and a
            // device may first speak up with the button already pressed.
            let up = watched.now.buttons & !state.buttons;
            if up != 0 {
                released = released.or(Some(Bound::Button {
                    device: index as u32,
                    button: up.trailing_zeros(),
                }));
            }
            watched.now = state.clone();
        }
        match self.control {
            Control::Button(_) => released,
            Control::Axis(Axis::Steering) => {
                let (device, axis, travel) = self.furthest()?;
                let from = self.watched[device as usize].as_ref()?.start.axes[axis as usize];
                (travel.abs() >= TURNED).then_some(Bound::Axis {
                    device,
                    axis,
                    from,
                    to: from + travel,
                })
            }
            Control::Axis(_) => self.pedal(now),
        }
    }

    /// The pedal that was pressed all the way and let go, once it lies
    /// still again.
    fn pedal(&mut self, now: Instant) -> Option<Bound> {
        let (device, axis, travel) = self.furthest()?;
        let watched = self.watched[device as usize].as_ref()?;
        let n = axis as usize;
        let left = (watched.now.axes[n] - watched.start.axes[n]) / travel;
        if travel.abs() < PRESSED || left > RETURNED {
            self.returned = None;
            return None;
        }
        match self.returned {
            Some((d, a, since)) if (d, a) == (device, axis) => {
                if now.duration_since(since) < SETTLED {
                    return None;
                }
            }
            _ => {
                self.returned = Some((device, axis, now));
                return None;
            }
        }
        // It may have been on its way already when the device first spoke
        // up, so the rest is wherever it has been furthest back.
        let (from, to) = if travel > 0. {
            (watched.low[n], watched.high[n])
        } else {
            (watched.high[n], watched.low[n])
        };
        Some(Bound::Axis {
            device,
            axis,
            from,
            to,
        })
    }

    /// The axis not spoken for that went furthest, and how far.
    fn furthest(&self) -> Option<(u32, u32, f32)> {
        let mut best: Option<(u32, u32, f32)> = None;
        for (device, watched) in self.watched.iter().enumerate() {
            let Some(watched) = watched else { continue };
            for axis in 0..input::AXES {
                let travel = watched.travel(axis);
                let (device, axis) = (device as u32, axis as u32);
                let taken = self.taken.iter().any(|taken| {
                    (taken.device, taken.axis) == (device, axis) && taken.towards * travel >= 0.
                });
                if !taken && travel != 0. && best.is_none_or(|(.., far)| travel.abs() > far.abs()) {
                    best = Some((device, axis, travel));
                }
            }
        }
        best
    }

    /// How far the player has got, 0 to 1: a pedal's share of all its axis
    /// could do, or the wheel's of what it has to turn.
    pub fn progress(&self) -> f32 {
        let Some((device, axis, travel)) = self.furthest() else {
            return 0.;
        };
        let full = match self.control {
            Control::Button(_) => return 0.,
            Control::Axis(Axis::Steering) => TURNED,
            Control::Axis(_) => {
                let start = self.watched[device as usize]
                    .as_ref()
                    .map_or(0., |watched| watched.start.axes[axis as usize]);
                1. + start.abs()
            }
        };
        (travel.abs() / full).clamp(0., 1.)
    }
}

/// The axes bound to `axes` in `ini`, to keep them out of the next capture.
pub fn taken(ini: &Ini, axes: &[Axis]) -> Vec<Taken> {
    axes.iter()
        .filter_map(|&axis| {
            let (device, index) = place(ini, axis.section(), "AXLE")?;
            let number = |key| ini.get_number(axis.section(), key).unwrap_or(0.) as f32;
            let towards = match axis {
                Axis::Steering => 0.,
                _ => number("MAX") - number("MIN"),
            };
            Some(Taken {
                device,
                axis: index,
                towards,
            })
        })
        .collect()
}

/// The device and the axis or button a section names, when it is bound.
fn place(ini: &Ini, section: &str, key: &str) -> Option<(u32, u32)> {
    let number = |key| {
        ini.get_number(section, key)
            .filter(|&n| n >= 0.)
            .map(|n| n as u32)
    };
    Some((number("JOY")?, number(key)?))
}

/// Writes down what the player used for `control`, found while `devices`
/// were plugged in.
pub fn bind(ini: &mut Ini, control: Control, bound: Bound, devices: &[Device]) {
    reconcile(ini, devices);
    let section = control.section();
    match (control, bound) {
        (
            Control::Axis(control),
            Bound::Axis {
                device,
                axis,
                from,
                to,
            },
        ) => {
            ini.set(section, "JOY", device).set(section, "AXLE", axis);
            if control == Axis::Steering {
                // Left is where the axis goes down, unless the wheel has it
                // the other way round.
                let scale = ini.get_number(section, "SCALE").unwrap_or(1.).abs();
                let scale = if scale == 0. { 1. } else { scale };
                ini.set(section, "SCALE", if to <= from { scale } else { -scale });
                let rotation = devices
                    .iter()
                    .find(|d| d.index == device)
                    .and_then(input::rotation);
                if let Some(degrees) = rotation {
                    ini.set(section, "LOCK", degrees);
                }
                return;
            }
            let margin = (to - from) * MARGIN;
            ini.set(section, "MIN", rounded(from + margin)).set(
                section,
                "MAX",
                rounded(to - margin),
            );
            if control == Axis::Handbrake {
                ini.set(section, "BUTTON", -1);
            }
        }
        (Control::Button(_), Bound::Button { device, button }) => {
            ini.set(section, "JOY", device)
                .set(section, "BUTTON", button);
            // Only the handbrake can be either.
            if ini.get(section, "AXLE").is_some() {
                ini.set(section, "AXLE", -1);
            }
        }
        _ => {}
    }
}

fn rounded(value: f32) -> f64 {
    (f64::from(value) * 1000.).round() / 1000.
}

/// Takes the wheel off `control`. Its key and gamepad button stay.
pub fn unbind(ini: &mut Ini, control: Control) {
    let section = control.section();
    ini.set(section, "JOY", -1);
    for key in ["AXLE", "BUTTON"] {
        if ini.get(section, key).is_some() {
            ini.set(section, key, -1);
        }
    }
}

/// The other actions on the same button as `action`.
pub fn sharing(ini: &Ini, action: &Action) -> Vec<&'static str> {
    let Some(here) = place(ini, action.section, "BUTTON") else {
        return Vec::new();
    };
    ACTIONS
        .iter()
        .filter(|other| other.section != action.section)
        .filter(|other| place(ini, other.section, "BUTTON") == Some(here))
        .map(|other| other.label)
        .collect()
}

/// What the game makes of an axis as it stands: −1 to 1 for steering, 0 to
/// 1 for pedals. `None` while it is not bound or its device is silent.
pub fn axis_value(ini: &Ini, axis: Axis, live: &Live) -> Option<f32> {
    let section = axis.section();
    let (device, index) = place(ini, section, "AXLE")?;
    let value = *live.state(device)?.axes.get(index as usize)?;
    let number = |key, otherwise| ini.get_number(section, key).unwrap_or(otherwise) as f32;
    if axis == Axis::Steering {
        return Some((value * number("SCALE", 1.)).clamp(-1., 1.));
    }
    let (min, max) = (number("MIN", -1.), number("MAX", 1.));
    Some(if min == max {
        0.
    } else {
        ((value - min) / (max - min)).clamp(0., 1.)
    })
}

/// Whether the button `action` is bound to is held down.
pub fn button_down(ini: &Ini, action: &Action, live: &Live) -> bool {
    place(ini, action.section, "BUTTON").is_some_and(|(device, button)| {
        live.state(device)
            .is_some_and(|state| state.pressed(button))
    })
}

/// Numbers the bindings by the devices plugged in now, in the order the
/// game will find them. Returns whether that changed anything.
///
/// A bound device that is missing goes after the others, where the game
/// finds nothing: better than its bindings landing on somebody else's axes.
pub fn reconcile(ini: &mut Ini, present: &[Device]) -> bool {
    struct Known {
        number: u32,
        product: String,
        name: String,
    }
    let before = ini.clone();
    let known: Vec<Known> = (0..32)
        .filter_map(|number| {
            let read = |key: &str| {
                let value = ini.get("CONTROLLERS", &format!("{key}{number}"));
                value.unwrap_or_default().trim().to_owned()
            };
            let (product, name) = (read("PGUID"), read("CON"));
            (!product.is_empty() || !name.is_empty()).then_some(Known {
                number,
                product,
                name,
            })
        })
        .collect();

    let sections: Vec<String> = ini.section_names().map(str::to_owned).collect();
    let joy = |ini: &Ini, section: &str| {
        ini.get_number(section, "JOY")
            .filter(|&n| n >= 0.)
            .map(|n| n as u32)
    };

    // The product settles it; the name does for files without one. Two of
    // the same keep their order.
    let mut left: Vec<&Device> = present.iter().collect();
    let mut moved: Vec<Option<u32>> = vec![None; known.len()];
    for by_product in [true, false] {
        for (known, moved) in known.iter().zip(&mut moved) {
            if moved.is_some() {
                continue;
            }
            let at = left.iter().position(|device| {
                if by_product {
                    !known.product.is_empty() && device.product.eq_ignore_ascii_case(&known.product)
                } else {
                    !known.name.is_empty() && device.name.trim().eq_ignore_ascii_case(&known.name)
                }
            });
            *moved = at.map(|at| left.remove(at).index);
        }
    }

    let mut listed: Vec<(String, String)> = present
        .iter()
        .map(|device| (device.product.clone(), device.name.clone()))
        .collect();
    for (known, moved) in known.iter().zip(&mut moved) {
        let bound = sections
            .iter()
            .any(|section| joy(ini, section) == Some(known.number));
        if moved.is_none() && bound {
            *moved = Some(listed.len() as u32);
            listed.push((known.product.clone(), known.name.clone()));
        }
    }

    for section in &sections {
        let Some(number) = joy(ini, section) else {
            continue;
        };
        let place = known.iter().position(|known| known.number == number);
        if let Some(moved) = place.and_then(|place| moved[place]) {
            ini.set(section, "JOY", moved);
        }
    }
    ini.clear("CONTROLLERS");
    for (number, (product, name)) in listed.iter().enumerate() {
        ini.set("CONTROLLERS", &format!("PGUID{number}"), product)
            .set("CONTROLLERS", &format!("CON{number}"), name);
    }
    *ini != before
}

/// How long a start waits to hear what is plugged in.
const PATIENCE: Duration = Duration::from_secs(8);

/// Before a start: makes the player's wheel bindings fit what is plugged in
/// now. Does nothing for players without a bound wheel.
pub fn follow_devices(install: &Install, source: &dyn input::Source) -> Result<()> {
    let path = install.cfg_dir().join(CONTROLS);
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(());
    };
    let mut ini = Ini::parse(&lenient::decode(&bytes));
    let bound = ini
        .section_names()
        .any(|section| ini.get_number(section, "JOY").is_some_and(|n| n >= 0.));
    if InputMethod::of(&ini) != InputMethod::Wheel || !bound {
        return Ok(());
    }
    let devices = input::devices(source, install, PATIENCE)?;
    if !devices.is_empty() && reconcile(&mut ini, &devices) {
        launch::write(&path, &ini.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{input::Event, settings::controls};

    const WHEEL: &str = "B669044F-0000-0000-0000-504944564944";
    const PAD: &str = "02EA045E-0000-0000-0000-504944564944";

    fn device(index: u32, product: &str, name: &str) -> Device {
        Device {
            index,
            product: product.to_owned(),
            instance: format!("{index}"),
            name: name.to_owned(),
        }
    }

    fn wheel(index: u32) -> Device {
        device(index, WHEEL, "Thrustmaster TX Racing Wheel")
    }

    fn pad(index: u32) -> Device {
        device(index, PAD, "Controller (Xbox One For Windows)")
    }

    fn action(label: &str) -> &'static Action {
        ACTIONS.iter().find(|a| a.label == label).unwrap()
    }

    /// A wheel like the player's: steering on X, pedals on Z and Rz that
    /// rest at the top.
    struct Rig {
        live: Live,
        state: State,
        clock: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let mut live = Live::default();
            live.apply(Event::Devices(vec![pad(0), wheel(1)]));
            // As Wine has it before the first movement.
            live.apply(Event::Moved(0, State::default()));
            live.apply(Event::Moved(1, State::default()));
            let mut state = State::default();
            state.axes[2] = 1.;
            state.axes[3] = 1.;
            Self {
                live,
                state,
                clock: Instant::now(),
            }
        }

        fn change(&mut self, capture: &mut Capture, change: impl Fn(&mut State)) -> Option<Bound> {
            change(&mut self.state);
            self.live.apply(Event::Moved(1, self.state.clone()));
            self.clock += Duration::from_millis(16);
            capture.update(&self.live, self.clock)
        }

        fn wait(&mut self, capture: &mut Capture) -> Option<Bound> {
            self.clock += Duration::from_secs(1);
            capture.update(&self.live, self.clock)
        }

        fn press(&mut self, capture: &mut Capture, axis: usize, positions: &[f32]) -> Bound {
            for &at in positions {
                assert_eq!(self.change(capture, |s| s.axes[axis] = at), None, "at {at}");
            }
            self.wait(capture)
                .expect("the pedal was pressed and let go")
        }
    }

    #[test]
    fn a_wheel_is_set_up_by_using_it() {
        let mut rig = Rig::new();
        let mut ini = Ini::parse(
            "[HEADER]\nINPUT_METHOD=WHEEL\n[STEER]\nJOY=-1\nAXLE=-1\nSCALE=1\nLOCK=900\n\
             [THROTTLE]\nJOY=-1\nAXLE=-1\n[BRAKES]\nJOY=-1\nAXLE=-1\nGAMMA=2.4\n\
             [GEARUP]\nJOY=-1\nBUTTON=-1\nKEY=0x20\n",
        );
        let devices = rig.live.devices().to_vec();

        let steering = Control::Axis(Axis::Steering);
        let mut capture = Capture::new(steering, Vec::new());
        // The pedals jump from nowhere to where they rest. That is the
        // device waking up, not somebody pressing them.
        assert_eq!(rig.change(&mut capture, |s| s.axes[0] = -0.01), None);
        assert_eq!(rig.change(&mut capture, |s| s.axes[0] = -0.08), None);
        assert!(capture.progress() > 0.5);
        let bound = rig.change(&mut capture, |s| s.axes[0] = -0.2).unwrap();
        bind(&mut ini, steering, bound, &devices);
        assert_eq!(ini.get("STEER", "JOY"), Some("1"));
        assert_eq!(ini.get("STEER", "AXLE"), Some("0"));
        assert_eq!(ini.get("STEER", "SCALE"), Some("1"));
        assert_eq!(axis_value(&ini, Axis::Steering, &rig.live), Some(-0.2));

        // This throttle never gets past the middle of its axis. The wheel
        // swings back meanwhile and is left out of it.
        let throttle = Control::Axis(Axis::Throttle);
        let mut capture = Capture::new(throttle, taken(&ini, &[Axis::Steering]));
        rig.change(&mut capture, |s| s.axes[0] = 0.9);
        let bound = rig.press(&mut capture, 2, &[0.9, 0.5, 0.14, 0.6, 0.99, 1.]);
        bind(&mut ini, throttle, bound, &devices);
        assert_eq!(ini.get("THROTTLE", "AXLE"), Some("2"));
        assert_eq!(ini.get("THROTTLE", "MIN"), Some("0.983"));
        assert_eq!(ini.get("THROTTLE", "MAX"), Some("0.157"));
        rig.state.axes[2] = 0.14;
        rig.live.apply(Event::Moved(1, rig.state.clone()));
        assert_eq!(axis_value(&ini, Axis::Throttle, &rig.live), Some(1.));

        // The throttle is still coming back while the brake is asked for.
        let brake = Control::Axis(Axis::Brake);
        let mut capture = Capture::new(brake, taken(&ini, &[Axis::Steering]));
        rig.change(&mut capture, |s| s.axes[2] = 0.8);
        rig.change(&mut capture, |s| s.axes[2] = 1.);
        let bound = rig.press(&mut capture, 3, &[0.2, -1., 0.4, 1.]);
        bind(&mut ini, brake, bound, &devices);
        assert_eq!(ini.get("BRAKES", "AXLE"), Some("3"));
        assert_eq!(ini.get("BRAKES", "MIN"), Some("0.96"));
        assert_eq!(ini.get("BRAKES", "GAMMA"), Some("2.4"));

        let up = Control::Button(action("Shift up"));
        let mut capture = Capture::new(up, Vec::new());
        assert_eq!(rig.change(&mut capture, |s| s.buttons = 0b10), None);
        let bound = rig.change(&mut capture, |s| s.buttons = 0).unwrap();
        bind(&mut ini, up, bound, &devices);
        assert_eq!(ini.get("GEARUP", "BUTTON"), Some("1"));
        assert_eq!(ini.get("GEARUP", "KEY"), Some("0x20"));
        assert_eq!(ini.get("CONTROLLERS", "PGUID1"), Some(WHEEL));
        assert!(!button_down(&ini, action("Shift up"), &rig.live));

        unbind(&mut ini, up);
        assert_eq!(ini.get("GEARUP", "JOY"), Some("-1"));
        assert_eq!(ini.get("GEARUP", "BUTTON"), Some("-1"));
    }

    #[test]
    fn a_wheel_that_counts_up_to_the_left_is_turned_around() {
        let mut rig = Rig::new();
        let control = Control::Axis(Axis::Steering);
        let mut capture = Capture::new(control, Vec::new());
        rig.change(&mut capture, |s| s.axes[0] = 0.01);
        let bound = rig.change(&mut capture, |s| s.axes[0] = 0.2).unwrap();
        let mut ini = Ini::parse("[STEER]\nSCALE=1\n");
        bind(&mut ini, control, bound, &[]);
        assert_eq!(ini.get("STEER", "SCALE"), Some("-1"));
        assert_eq!(axis_value(&ini, Axis::Steering, &rig.live), Some(-0.2));
    }

    #[test]
    fn two_pedals_on_one_axis_are_told_apart() {
        let mut rig = Rig::new();
        let mut ini = Ini::new();
        let devices = rig.live.devices().to_vec();
        let throttle = Control::Axis(Axis::Throttle);
        let mut capture = Capture::new(throttle, Vec::new());
        rig.change(&mut capture, |s| s.axes[1] = 0.);
        let bound = rig.press(&mut capture, 1, &[-0.5, -1., 0.]);
        bind(&mut ini, throttle, bound, &devices);

        let brake = Control::Axis(Axis::Brake);
        let mut capture = Capture::new(brake, taken(&ini, &[Axis::Throttle]));
        rig.change(&mut capture, |s| s.axes[1] = 0.);
        // The wrong pedal does nothing.
        rig.change(&mut capture, |s| s.axes[1] = -1.);
        rig.change(&mut capture, |s| s.axes[1] = 0.);
        assert_eq!(rig.wait(&mut capture), None);
        let mut capture = Capture::new(brake, taken(&ini, &[Axis::Throttle]));
        rig.change(&mut capture, |s| s.axes[1] = 0.);
        let bound = rig.press(&mut capture, 1, &[0.5, 1., 0.]);
        assert!(matches!(bound, Bound::Axis { axis: 1, to, .. } if to == 1.));
    }

    #[test]
    fn a_pedal_that_wakes_the_device_up_is_measured_from_its_rest() {
        let mut rig = Rig::new();
        let mut capture = Capture::new(Control::Axis(Axis::Throttle), Vec::new());
        // Already on its way down in the first report.
        let bound = rig.press(&mut capture, 2, &[0.8, 0.1, -1., 0.7, 1.]);
        assert_eq!(
            bound,
            Bound::Axis {
                device: 1,
                axis: 2,
                from: 1.,
                to: -1.
            }
        );
    }

    #[test]
    fn a_handbrake_is_an_axis_or_a_button() {
        let mut ini = Ini::parse("[HANDBRAKE]\nJOY=-1\nBUTTON=-1\nAXLE=-1\nMIN=-1\nMAX=1\n");
        let button = Control::Button(action("Handbrake"));
        let pull = Bound::Axis {
            device: 0,
            axis: 4,
            from: -1.,
            to: 1.,
        };
        bind(
            &mut ini,
            button,
            Bound::Button {
                device: 0,
                button: 6,
            },
            &[],
        );
        assert!(controls::axis(&ini, Axis::Handbrake).bound_to.is_none());
        bind(&mut ini, Control::Axis(Axis::Handbrake), pull, &[]);
        assert_eq!(ini.get("HANDBRAKE", "BUTTON"), Some("-1"));
        assert_eq!(ini.get("HANDBRAKE", "AXLE"), Some("4"));
        unbind(&mut ini, button);
        assert!(controls::axis(&ini, Axis::Handbrake).bound_to.is_none());
    }

    #[test]
    fn buttons_shared_by_actions_are_named() {
        let ini = Ini::parse(
            "[GEARUP]\nJOY=0\nBUTTON=1\n[ACTION_HORN]\nJOY=0\nBUTTON=1\n[DRS]\nJOY=1\nBUTTON=1\n",
        );
        assert_eq!(sharing(&ini, action("Shift up")), ["Horn"]);
        assert!(sharing(&ini, action("DRS")).is_empty());
        assert!(sharing(&ini, action("KERS")).is_empty());
    }

    #[test]
    fn bindings_follow_their_device_to_its_new_place() {
        let mut ini = Ini::parse(&format!(
            "[CONTROLLERS]\nPGUID0={WHEEL}\nCON0=Thrustmaster TX Racing Wheel\n\
             [STEER]\nJOY=0\n[SHIFTER]\nJOY=0\n[CLUTCH]\nJOY=-1\n"
        ));
        assert!(!reconcile(&mut ini.clone(), &[wheel(0)]));

        assert!(reconcile(&mut ini, &[pad(0), wheel(1)]));
        assert_eq!(ini.get("STEER", "JOY"), Some("1"));
        assert_eq!(ini.get("SHIFTER", "JOY"), Some("1"));
        assert_eq!(ini.get("CLUTCH", "JOY"), Some("-1"));
        assert_eq!(controls::devices(&ini).len(), 2);

        // Unplugged, the wheel does not hand its bindings to the pad.
        assert!(!reconcile(&mut ini, &[pad(0)]));
        assert_eq!(ini.get("STEER", "JOY"), Some("1"));
        assert!(reconcile(&mut ini, &[]));
        assert_eq!(ini.get("STEER", "JOY"), Some("0"));
        // The pad, which nothing is bound to, is forgotten.
        assert_eq!(controls::devices(&ini).len(), 1);
        assert!(reconcile(&mut ini, &[pad(0), wheel(1)]));
        assert_eq!(ini.get("STEER", "JOY"), Some("1"));
    }

    #[test]
    fn devices_without_an_id_are_known_by_name_and_twins_by_order() {
        let mut ini = Ini::parse(
            "[CONTROLLERS]\nCON0=thrustmaster tx racing wheel\n[STEER]\nJOY=0\n[DRS]\nJOY=3\n",
        );
        reconcile(&mut ini, &[pad(0), wheel(1)]);
        assert_eq!(ini.get("STEER", "JOY"), Some("1"));
        // Nothing says what this one was.
        assert_eq!(ini.get("DRS", "JOY"), Some("3"));

        let mut ini = Ini::parse(&format!(
            "[CONTROLLERS]\nPGUID0={WHEEL}\nPGUID1={WHEEL}\n[STEER]\nJOY=1\n"
        ));
        reconcile(&mut ini, &[wheel(0), pad(1), wheel(2)]);
        assert_eq!(ini.get("STEER", "JOY"), Some("2"));
    }
}
