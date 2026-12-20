//! Reading devices through DirectInput the way `acs.exe` does. The game's
//! steps, taken from its code: list the attached game controllers, give each
//! the `c_dfDIJoystick2` data format and a range of ±10000, and read
//! `DIJOYSTATE2`. Anything done differently here could number an axis
//! differently.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::HumanInterfaceDevice::{
            DI8DEVCLASS_GAMECTRL, DIDATAFORMAT, DIDEVICEINSTANCEW, DIDF_ABSAXIS,
            DIEDFL_ATTACHEDONLY, DIOBJECTDATAFORMAT, DIPH_DEVICE, DIPROPHEADER, DIPROPRANGE,
            DISCL_BACKGROUND, DISCL_NONEXCLUSIVE, DirectInput8Create, GUID_RxAxis, GUID_RyAxis,
            GUID_RzAxis, GUID_Slider, GUID_XAxis, GUID_YAxis, GUID_ZAxis, IDirectInput8W,
            IDirectInputDevice8W,
        },
        Foundation::HWND,
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
            WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
        },
    },
    core::{BOOL, GUID, Interface as _, Result, w},
};

use crate::{AXES, Device, Event, State};

/// How often devices are read: each frame of the meters that show it.
const READ_EVERY: Duration = Duration::from_millis(16);
/// How often to look for something plugged in or out.
const LIST_EVERY: Duration = Duration::from_secs(2);

const DIRECTINPUT_VERSION: u32 = 0x0800;
/// `DIPROP_RANGE`, a number standing where a GUID's address would.
const RANGE_PROPERTY: *const GUID = std::ptr::without_provenance(4);
const RANGE: i32 = 10_000;

/// Any object of a kind, whether or not the device has one.
const ANY_AXIS: u32 = 0x80FF_FF03;
const ANY_BUTTON: u32 = 0x80FF_FF0C;

const BUTTONS: usize = 128;
const OBJECTS: usize = AXES + BUTTONS;
/// In `DIJOYSTATE2` four hats stand between the axes and the buttons.
const BUTTONS_AT: usize = AXES * 4 + 4 * 4;

/// The part of `DIJOYSTATE2` the game binds to: positions and buttons.
#[repr(C)]
struct Reading {
    axes: [i32; AXES],
    hats: [u32; 4],
    buttons: [u8; BUTTONS],
}

struct Opened {
    device: IDirectInputDevice8W,
    last: Option<State>,
}

/// Hands `event` what is plugged in, then every movement, until `stop` is
/// set. Blocks meanwhile.
pub fn watch(stop: &AtomicBool, event: &mut dyn FnMut(Event)) -> Result<()> {
    // SAFETY: plain calls into DirectInput and the window manager, with
    // structures that outlive them. Interfaces stay on this thread.
    unsafe {
        let module = GetModuleHandleW(None)?;
        let mut input: Option<IDirectInput8W> = None;
        DirectInput8Create(
            module.into(),
            DIRECTINPUT_VERSION,
            &IDirectInput8W::IID,
            (&raw mut input).cast::<*mut c_void>(),
            None,
        )?;
        let input = input.expect("DirectInput hands over an interface when it succeeds");
        // Devices are opened on behalf of a window; nobody sees this one.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("Muretto input"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let result = run(&input, window, stop, event);
        let _ = DestroyWindow(window);
        result
    }
}

/// # Safety
/// `window` belongs to this thread.
unsafe fn run(
    input: &IDirectInput8W,
    window: HWND,
    stop: &AtomicBool,
    event: &mut dyn FnMut(Event),
) -> Result<()> {
    unsafe {
        let mut listed = list(input)?;
        loop {
            event(Event::Devices(
                listed.iter().map(|(device, _)| device.clone()).collect(),
            ));
            let mut opened: Vec<Option<Opened>> = listed
                .iter()
                .map(|(_, id)| open(input, window, id).ok())
                .collect();
            let mut looked = Instant::now();
            loop {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                for (device, index) in opened.iter_mut().zip(0..) {
                    if let Some(state) = device.as_mut().and_then(|device| moved(device)) {
                        event(Event::Moved(index, state));
                    }
                }
                // Plugging in and out is told to windows, this one included.
                let mut message = MSG::default();
                while PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&raw const message);
                }
                std::thread::sleep(READ_EVERY);
                if looked.elapsed() >= LIST_EVERY {
                    let now = list(input)?;
                    if now != listed {
                        listed = now;
                        break;
                    }
                    looked = Instant::now();
                }
            }
        }
    }
}

/// The attached game controllers in DirectInput's order, each with the id it
/// is opened by.
unsafe fn list(input: &IDirectInput8W) -> Result<Vec<(Device, GUID)>> {
    unsafe extern "system" fn found(instance: *mut DIDEVICEINSTANCEW, list: *mut c_void) -> BOOL {
        // SAFETY: DirectInput passes a description that is valid for this
        // call, and `list` back as it was given below.
        let (instance, list) = unsafe { (&*instance, &mut *list.cast::<Vec<(Device, GUID)>>()) };
        let name = instance.tszInstanceName;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let device = Device {
            index: list.len() as u32,
            product: format!("{:?}", instance.guidProduct),
            instance: format!("{:?}", instance.guidInstance),
            name: String::from_utf16_lossy(&name[..end]).trim().to_owned(),
        };
        list.push((device, instance.guidInstance));
        true.into()
    }
    let mut devices: Vec<(Device, GUID)> = Vec::new();
    unsafe {
        input.EnumDevices(
            DI8DEVCLASS_GAMECTRL,
            Some(found),
            (&raw mut devices).cast(),
            DIEDFL_ATTACHEDONLY,
        )?;
    }
    Ok(devices)
}

unsafe fn open(input: &IDirectInput8W, window: HWND, id: &GUID) -> Result<Opened> {
    let axes: [*const GUID; AXES] = [
        &GUID_XAxis,
        &GUID_YAxis,
        &GUID_ZAxis,
        &GUID_RxAxis,
        &GUID_RyAxis,
        &GUID_RzAxis,
        &GUID_Slider,
        &GUID_Slider,
    ];
    let mut objects: [DIOBJECTDATAFORMAT; OBJECTS] = std::array::from_fn(|n| DIOBJECTDATAFORMAT {
        pguid: axes.get(n).copied().unwrap_or(std::ptr::null()),
        dwOfs: if n < AXES {
            n * 4
        } else {
            BUTTONS_AT + n - AXES
        } as u32,
        dwType: if n < AXES { ANY_AXIS } else { ANY_BUTTON },
        dwFlags: 0,
    });
    let mut format = DIDATAFORMAT {
        dwSize: size_of::<DIDATAFORMAT>() as u32,
        dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
        dwFlags: DIDF_ABSAXIS,
        dwDataSize: size_of::<Reading>() as u32,
        dwNumObjs: OBJECTS as u32,
        rgodf: objects.as_mut_ptr(),
    };
    let mut range = DIPROPRANGE {
        diph: DIPROPHEADER {
            dwSize: size_of::<DIPROPRANGE>() as u32,
            dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
            dwObj: 0,
            dwHow: DIPH_DEVICE,
        },
        lMin: -RANGE,
        lMax: RANGE,
    };
    unsafe {
        let mut device = None;
        input.CreateDevice(id, &raw mut device, None)?;
        let device = device.expect("DirectInput hands over a device when it succeeds");
        device.SetDataFormat(&raw mut format)?;
        // Shared, where the game takes the device for itself, so that it
        // still can while this is looking.
        device.SetCooperativeLevel(window, DISCL_BACKGROUND | DISCL_NONEXCLUSIVE)?;
        device.SetProperty(RANGE_PROPERTY, &raw mut range.diph)?;
        // Reading acquires it again when this does not work yet.
        let _ = device.Acquire();
        Ok(Opened { device, last: None })
    }
}

/// Where everything on the device is, if that changed since last asked.
unsafe fn moved(opened: &mut Opened) -> Option<State> {
    let mut reading = Reading {
        axes: [0; AXES],
        hats: [0; 4],
        buttons: [0; BUTTONS],
    };
    unsafe {
        let read = opened.device.Poll().and_then(|()| {
            opened
                .device
                .GetDeviceState(size_of::<Reading>() as u32, (&raw mut reading).cast())
        });
        if read.is_err() {
            let _ = opened.device.Acquire();
            return None;
        }
    }
    let state = State {
        axes: reading.axes.map(|axis| axis as f32 / RANGE as f32),
        buttons: reading
            .buttons
            .iter()
            .zip(0..)
            .filter(|(button, _)| **button & 0x80 != 0)
            .fold(0, |bits, (_, n)| bits | 1 << n),
    };
    (opened.last.as_ref() != Some(&state)).then(|| {
        opened.last = Some(state.clone());
        state
    })
}
