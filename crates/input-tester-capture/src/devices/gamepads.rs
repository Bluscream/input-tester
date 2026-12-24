//! Game controllers through `gilrs`: gamepads, wheels, joysticks, pedals.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use gilrs::{Axis, Button, EventType, Gamepad, Gilrs, MappingSource, ev::Code};
use input_tester_core::device::{
    ControlEvent, DeviceId, DeviceInfo, DeviceKind, GAMEPAD_AXES, GAMEPAD_BUTTONS,
};

use super::DeviceEvent;

/// How long one blocking wait for controller events lasts before re-checking for shutdown.
/// `gilrs` has no way to wake a blocked wait, so this bounds how long `drop` can take.
const WAIT: Duration = Duration::from_millis(250);

pub(super) struct Monitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub(super) fn start(sink: Sender<DeviceEvent>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("gamepads".into())
            .spawn(move || run(&sink, &flag))
            .inspect_err(|e| tracing::warn!("controller monitor not started: {e}"))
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
            tracing::error!("controller monitor panicked");
        }
    }
}

fn id_of(id: gilrs::GamepadId) -> DeviceId {
    DeviceId(format!("pad:{}", usize::from(id)))
}

fn added(pad: &Gamepad<'_>) -> DeviceEvent {
    let standard = pad.mapping_source() != MappingSource::None;
    let kind = DeviceKind::guess_controller(pad.name(), standard);
    let (buttons, axes) = if standard && kind == DeviceKind::Gamepad {
        (GAMEPAD_BUTTONS.to_vec(), GAMEPAD_AXES.to_vec())
    } else {
        (Vec::new(), Vec::new()) // raw devices list their controls as they report them
    };
    DeviceEvent::Added {
        info: DeviceInfo {
            id: id_of(pad.id()),
            kind,
            name: pad.name().to_owned(),
            backend: "gilrs",
            vendor_id: pad.vendor_id(),
            product_id: pad.product_id(),
        },
        buttons,
        axes,
    }
}

/// On Windows, gilrs gives `XInput`-capable pads an all-zero UUID (`RawGameController` devices
/// get a real one). Those pads are read through `XInput` instead, so they are skipped here.
fn handled_elsewhere(pad: &Gamepad<'_>) -> bool {
    cfg!(windows) && pad.uuid() == [0; 16]
}

fn button_name(button: Button, code: Code) -> String {
    match button {
        Button::Unknown => format!("Button {}", code.into_u32()),
        b => format!("{b:?}"),
    }
}

fn axis_name(axis: Axis, code: Code) -> String {
    match axis {
        Axis::Unknown => format!("Axis {}", code.into_u32()),
        a => format!("{a:?}"),
    }
}

fn run(sink: &Sender<DeviceEvent>, stop: &AtomicBool) {
    let mut gilrs = match Gilrs::new() {
        Ok(g) => g,
        Err(e) => {
            tracing::warn!("controller support unavailable: {e}");
            return;
        }
    };
    tracing::info!("controller monitor started (gilrs)");
    for (_, pad) in gilrs.gamepads() {
        if !handled_elsewhere(&pad) && sink.send(added(&pad)).is_err() {
            return;
        }
    }
    while !stop.load(Ordering::SeqCst) {
        let Some(ev) = gilrs.next_event_blocking(Some(WAIT)) else {
            continue;
        };
        if handled_elsewhere(&gilrs.gamepad(ev.id)) {
            continue;
        }
        let id = id_of(ev.id);
        let out = match ev.event {
            EventType::Connected => added(&gilrs.gamepad(ev.id)),
            EventType::Disconnected => DeviceEvent::Removed(id),
            EventType::ButtonPressed(b, c) => button(id, b, c, true, 1.0),
            EventType::ButtonReleased(b, c) => button(id, b, c, false, 0.0),
            EventType::ButtonChanged(b, v, c) => button(id, b, c, v > 0.5, v),
            EventType::AxisChanged(a, v, c) => DeviceEvent::Input(
                id,
                ControlEvent::Axis {
                    name: axis_name(a, c),
                    value: v,
                },
            ),
            _ => continue,
        };
        if sink.send(out).is_err() {
            return; // receiver gone: the app is shutting down
        }
    }
}

fn button(id: DeviceId, b: Button, c: Code, pressed: bool, value: f32) -> DeviceEvent {
    DeviceEvent::Input(
        id,
        ControlEvent::Button {
            name: button_name(b, c),
            pressed,
            value,
        },
    )
}
