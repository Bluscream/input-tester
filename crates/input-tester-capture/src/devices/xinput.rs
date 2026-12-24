//! Xbox controllers through `XInput` (Windows).
//!
//! Windows.Gaming.Input (the gilrs backend) was seen delivering no readings at all for a
//! Bluetooth Xbox pad, even with the app focused; `XInput` reads it reliably and needs no focus.
//! `XInput` has no event API — `XInputGetState` is the only interface — so connected slots are
//! polled at a fixed rate; empty slots are re-checked slowly because the call is expensive
//! for them.
#![allow(unsafe_code)] // FFI to xinput1_4 is the whole purpose of this module.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use input_tester_core::device::{
    ControlEvent, DeviceId, DeviceInfo, DeviceKind, GAMEPAD_AXES, xbox_model,
};
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};

use super::DeviceEvent;

const SLOTS: u32 = 4;
const POLL: Duration = Duration::from_millis(8);
const RESCAN: Duration = Duration::from_secs(1);
const ERROR_SUCCESS: u32 = 0;
/// Axis changes smaller than this are sensor noise, not input.
const AXIS_EPSILON: f32 = 0.01;

/// `XInput` button bits, named like gilrs buttons so all gamepads read the same.
const BUTTONS: [(u16, &str); 14] = [
    (0x1000, "South"),
    (0x2000, "East"),
    (0x4000, "West"),
    (0x8000, "North"),
    (0x0100, "LeftTrigger"),
    (0x0200, "RightTrigger"),
    (0x0020, "Select"),
    (0x0010, "Start"),
    (0x0040, "LeftThumb"),
    (0x0080, "RightThumb"),
    (0x0001, "DPadUp"),
    (0x0002, "DPadDown"),
    (0x0004, "DPadLeft"),
    (0x0008, "DPadRight"),
];

/// Every control an `XInput` pad reports (the Guide button is not exposed by `XInput`).
const XINPUT_BUTTONS: &[&str] = &[
    "South",
    "East",
    "West",
    "North",
    "LeftTrigger",
    "RightTrigger",
    "LeftTrigger2",
    "RightTrigger2",
    "Select",
    "Start",
    "LeftThumb",
    "RightThumb",
    "DPadUp",
    "DPadDown",
    "DPadLeft",
    "DPadRight",
];

pub(super) struct Monitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub(super) fn start(sink: Sender<DeviceEvent>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("xinput".into())
            .spawn(move || run(&sink, &flag))
            .inspect_err(|e| tracing::warn!("xinput monitor not started: {e}"))
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::error!("xinput monitor panicked");
        }
    }
}

/// What was last reported for one slot.
#[derive(Clone, Copy, Default)]
struct Last {
    buttons: u16,
    triggers: [u8; 2],
    sticks: [f32; 4],
}

fn id(slot: u32) -> DeviceId {
    DeviceId(format!("xinput:{slot}"))
}

fn read(slot: u32) -> Option<XINPUT_STATE> {
    // SAFETY: XINPUT_STATE is plain data; all-zero is valid and the call fills it in.
    let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
    // SAFETY: `state` is a valid, writable XINPUT_STATE for the duration of the call.
    let rc = unsafe { XInputGetState(slot, &raw mut state) };
    (rc == ERROR_SUCCESS).then_some(state)
}

fn run(sink: &Sender<DeviceEvent>, stop: &AtomicBool) {
    tracing::info!("xinput monitor started");
    let mut last: [Option<Last>; SLOTS as usize] = [None; SLOTS as usize];
    let mut next_scan = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        let scan = Instant::now() >= next_scan;
        if scan {
            next_scan = Instant::now() + RESCAN;
        }
        for slot in 0..SLOTS {
            let Some(entry) = last.get_mut(slot as usize) else {
                continue;
            };
            // Empty slots are only probed on a rescan.
            if entry.is_none() && !scan {
                continue;
            }
            let ok = match (read(slot), entry.as_mut()) {
                (Some(state), Some(prev)) => diff(sink, slot, prev, &state),
                (Some(state), None) => {
                    let mut prev = Last::default();
                    let ok = sink.send(added(slot)).is_ok() && diff(sink, slot, &mut prev, &state);
                    *entry = Some(prev);
                    ok
                }
                (None, Some(_)) => {
                    *entry = None;
                    sink.send(DeviceEvent::Removed(id(slot))).is_ok()
                }
                (None, None) => true,
            };
            if !ok {
                return; // receiver gone: the app is shutting down
            }
        }
        thread::sleep(POLL);
    }
}

fn added(slot: u32) -> DeviceEvent {
    // XInput does not name the model; if all Microsoft pads present are the same model, that
    // is this one (with mixed models a slot cannot be matched to its device).
    let pids = super::raw_input::microsoft_controller_pids();
    let models: Vec<&str> = pids.iter().filter_map(|p| xbox_model(*p)).collect();
    let (model, product_id) = match (
        models.first(),
        models.iter().all(|m| Some(m) == models.first()),
    ) {
        (Some(m), true) => (
            *m,
            pids.iter().copied().find(|p| xbox_model(*p) == Some(*m)),
        ),
        _ => ("Xbox Controller", None),
    };
    tracing::info!(slot, model, ?pids, "xinput controller connected");
    DeviceEvent::Added {
        info: DeviceInfo {
            id: id(slot),
            kind: DeviceKind::Gamepad,
            name: format!("{model} (player {})", slot + 1),
            backend: "xinput",
            vendor_id: product_id.map(|_| 0x045E),
            product_id,
        },
        buttons: XINPUT_BUTTONS.to_vec(),
        axes: GAMEPAD_AXES.to_vec(),
    }
}

/// Sends events for everything that changed since `prev`; returns `false` if the app is gone.
fn diff(sink: &Sender<DeviceEvent>, slot: u32, prev: &mut Last, state: &XINPUT_STATE) -> bool {
    let pad = state.Gamepad;
    let mut events = Vec::new();
    let changed = prev.buttons ^ pad.wButtons;
    for (bit, name) in BUTTONS {
        if changed & bit != 0 {
            let pressed = pad.wButtons & bit != 0;
            let value = if pressed { 1.0 } else { 0.0 };
            events.push(ControlEvent::Button {
                name: name.to_owned(),
                pressed,
                value,
            });
        }
    }
    for (i, (raw, name)) in [
        (pad.bLeftTrigger, "LeftTrigger2"),
        (pad.bRightTrigger, "RightTrigger2"),
    ]
    .into_iter()
    .enumerate()
    {
        if prev.triggers[i] != raw {
            let value = f32::from(raw) / 255.0;
            events.push(ControlEvent::Button {
                name: name.to_owned(),
                pressed: value > 0.5,
                value,
            });
        }
    }
    let sticks = [pad.sThumbLX, pad.sThumbLY, pad.sThumbRX, pad.sThumbRY];
    for (i, (raw, name)) in sticks.into_iter().zip(GAMEPAD_AXES).enumerate() {
        let value = (f32::from(raw) / 32767.0).clamp(-1.0, 1.0);
        if (value - prev.sticks[i]).abs() >= AXIS_EPSILON {
            prev.sticks[i] = value;
            events.push(ControlEvent::Axis {
                name: (*name).to_owned(),
                value,
            });
        }
    }
    prev.buttons = pad.wButtons;
    prev.triggers = [pad.bLeftTrigger, pad.bRightTrigger];
    events
        .into_iter()
        .all(|e| sink.send(DeviceEvent::Input(id(slot), e)).is_ok())
}
