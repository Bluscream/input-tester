//! Windows Raw Input: lists keyboards and mice (with hotplug) and reads each mouse separately.
//!
//! Keys are not read here: the keyboard hook swallows blocked keys before Raw Input sees them,
//! so per-keyboard attribution is impossible while blocking. Keyboards are listed only.
#![allow(unsafe_code)] // FFI to user32/hid/kernel32 is the whole purpose of this module.

use std::{
    collections::{HashMap, HashSet},
    mem::{size_of, zeroed},
    ptr,
    sync::{Mutex, PoisonError, mpsc},
    thread::{self, JoinHandle},
};

use input_tester_core::device::{
    ControlEvent, DeviceId, DeviceInfo, DeviceKind, MOUSE_BUTTONS, display_name, physical_kind,
};
use windows_sys::{
    Win32::{
        Devices::HumanInterfaceDevice::HidD_GetProductString,
        Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, WPARAM},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Input::{
                GetRawInputData, GetRawInputDeviceInfoW, GetRawInputDeviceList, HRAWINPUT,
                RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICELIST, RAWINPUTHEADER, RID_INPUT,
                RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDI_DEVICENAME, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
                RegisterRawInputDevices,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DEV_BROADCAST_DEVICEINTERFACE_W, DEVICE_NOTIFY_WINDOW_HANDLE,
                DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
                PostThreadMessageW, RegisterClassExW, RegisterDeviceNotificationW, WM_DEVICECHANGE,
                WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_QUIT, WNDCLASSEXW,
            },
        },
    },
    w,
};

use windows_sys::core::GUID;

use super::DeviceEvent;

const GIDC_ARRIVAL: usize = 1;
const GIDC_REMOVAL: usize = 2;
const MOUSE_MOVE_ABSOLUTE: u16 = 0x01;
const WHEEL_DELTA: i32 = 120;
/// Raw mouse button flags, paired down/up, in [`MOUSE_BUTTONS`] order.
const BUTTON_FLAGS: [(u16, u16); 5] = [
    (0x01, 0x02),
    (0x04, 0x08),
    (0x10, 0x20),
    (0x40, 0x80),
    (0x100, 0x200),
];
const RI_MOUSE_WHEEL: u16 = 0x400;
const RI_MOUSE_HWHEEL: u16 = 0x800;

/// Where the window procedure delivers events (one monitor per process).
static SINK: Mutex<Option<mpsc::Sender<DeviceEvent>>> = Mutex::new(None);

pub(super) struct Monitor {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub(super) fn start(sink: mpsc::Sender<DeviceEvent>) -> Result<Self, String> {
        *SINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("raw-input".into())
            .spawn(move || run(&ready_tx))
            .map_err(|e| e.to_string())?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("raw input thread exited during startup".into()),
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: posting to a thread id has no memory-safety preconditions.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::error!("raw input thread panicked");
        }
        *SINK.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

fn send(event: DeviceEvent) {
    if let Some(sink) = SINK.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        // A closed receiver means the app is shutting down.
        let _ = sink.send(event);
    }
}

fn run(ready: &mpsc::Sender<Result<u32, String>>) {
    let hwnd = match create_window() {
        Ok(h) => h,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // Usage page 1 (generic desktop), usage 2 = mouse. INPUTSINK keeps events coming while the
    // app is in the background; DEVNOTIFY delivers arrivals and removals.
    //
    // Keyboards (usage 6) are deliberately NOT registered: with raw keyboard input registered,
    // the process's low-level keyboard hook received no keys at all while its own window was in
    // front, which broke blocking and the exit combos. Keyboards are listed from the device
    // list instead, re-read on keyboard device-interface notifications.
    let devices = [2u16].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
        hwndTarget: hwnd,
    });
    // SAFETY: `devices` is a valid array of RAWINPUTDEVICE for the given count and size.
    #[allow(clippy::cast_possible_truncation)] // two small structs
    let ok = unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        )
    };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        // SAFETY: `hwnd` is the window created above on this thread.
        unsafe { DestroyWindow(hwnd) };
        let _ = ready.send(Err(format!("registering for raw input: {e}")));
        return;
    }
    register_keyboard_notifications(hwnd);
    // SAFETY: no preconditions.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    tracing::info!("raw input monitor started");
    list_existing();

    // SAFETY: MSG is plain data; all-zero is valid and GetMessageW fills it in.
    let mut msg: MSG = unsafe { zeroed() };
    // SAFETY: `msg` is valid and writable for each call; dispatching runs `wndproc`.
    while unsafe { GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe { DispatchMessageW(&raw const msg) };
    }
    // SAFETY: `hwnd` belongs to this thread and was not destroyed yet.
    unsafe { DestroyWindow(hwnd) };
}

fn create_window() -> Result<HWND, String> {
    // SAFETY: plain FFI with valid arguments; the class name and window procedure are
    // 'static, and HWND_MESSAGE makes a message-only window (never shown).
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let class = WNDCLASSEXW {
            #[allow(clippy::cast_possible_truncation)] // small struct
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: w!("InputTesterRawInput"),
            ..zeroed()
        };
        // A second registration (monitor restarted) fails harmlessly with "already exists".
        RegisterClassExW(&raw const class);
        let hwnd = CreateWindowExW(
            0,
            w!("InputTesterRawInput"),
            w!(""),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            Err(format!(
                "creating message window: {}",
                std::io::Error::last_os_error()
            ))
        } else {
            Ok(hwnd)
        }
    }
}

/// `GUID_DEVINTERFACE_KEYBOARD`: keyboard arrivals and removals arrive as `WM_DEVICECHANGE`.
const GUID_DEVINTERFACE_KEYBOARD: GUID = GUID::from_u128(0x884b96c3_56ef_11d1_bc8c_00a0c91405dd);
const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;

fn register_keyboard_notifications(hwnd: HWND) {
    let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
        #[allow(clippy::cast_possible_truncation)] // small struct
        dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
        dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE,
        dbcc_reserved: 0,
        dbcc_classguid: GUID_DEVINTERFACE_KEYBOARD,
        dbcc_name: [0],
    };
    // SAFETY: `filter` is a valid DEV_BROADCAST_DEVICEINTERFACE_W and `hwnd` is our window;
    // the registration lives as long as the window (it is released when the window goes).
    let handle = unsafe {
        RegisterDeviceNotificationW(
            hwnd,
            (&raw const filter).cast(),
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    };
    if handle.is_null() {
        tracing::warn!(
            "keyboard hotplug notifications unavailable: {}",
            std::io::Error::last_os_error()
        );
    }
}

/// Re-reads the device list: reports devices that appeared and removes ones that went away.
fn resync() {
    let present: HashSet<usize> = device_handles().into_iter().map(|h| h as usize).collect();
    let known: Vec<usize> = with_groups(|g| g.key_of_handle.keys().copied().collect());
    for gone in known.iter().filter(|h| !present.contains(h)) {
        if let Some(event) = remove(*gone as HANDLE) {
            send(event);
        }
    }
    for new in present.iter().filter(|h| !known.contains(h)) {
        if let Some(event) = describe(*new as HANDLE) {
            send(event);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_INPUT => on_input(lparam as HRAWINPUT),
        WM_DEVICECHANGE if matches!(wparam, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) => {
            resync();
        }
        WM_INPUT_DEVICE_CHANGE => match wparam {
            GIDC_ARRIVAL => {
                if let Some(event) = describe(lparam as HANDLE) {
                    send(event);
                }
            }
            GIDC_REMOVAL => {
                if let Some(event) = remove(lparam as HANDLE) {
                    send(event);
                }
            }
            _ => {}
        },
        _ => {}
    }
    // SAFETY: forwarding the unmodified message to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// One physical device: Windows reports each of its HID interfaces (keyboard, mouse, media keys,
/// macro keys) as a separate Raw Input device, so they are grouped by vendor and product id.
struct Group {
    id: DeviceId,
    handles: HashSet<usize>,
    has_mouse: bool,
    product: Option<String>,
    vendor_id: Option<u16>,
    product_id: Option<u16>,
}

#[derive(Default)]
struct Groups {
    by_key: HashMap<String, Group>,
    key_of_handle: HashMap<usize, String>,
}

static GROUPS: Mutex<Option<Groups>> = Mutex::new(None);

fn with_groups<T>(f: impl FnOnce(&mut Groups) -> T) -> T {
    let mut guard = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
    f(guard.get_or_insert_with(Groups::default))
}

/// The device id input from `handle` is reported under (its physical device's).
fn device_id(handle: HANDLE) -> DeviceId {
    let raw = handle as usize;
    with_groups(|g| {
        g.key_of_handle
            .get(&raw)
            .and_then(|key| g.by_key.get(key))
            .map(|group| group.id.clone())
    })
    .unwrap_or_else(|| DeviceId(format!("raw:{raw:x}")))
}

impl Group {
    fn added(&self) -> DeviceEvent {
        let kind = physical_kind(self.product.as_deref(), self.has_mouse);
        let buttons = if kind == DeviceKind::Mouse {
            MOUSE_BUTTONS.to_vec()
        } else {
            Vec::new()
        };
        DeviceEvent::Added {
            info: DeviceInfo {
                id: self.id.clone(),
                kind,
                name: display_name(
                    self.product.as_deref(),
                    kind,
                    self.vendor_id,
                    self.product_id,
                ),
                backend: "raw-input",
                vendor_id: self.vendor_id,
                product_id: self.product_id,
            },
            buttons,
            axes: Vec::new(),
        }
    }
}

/// Forgets an interface; reports the physical device as removed once its last one is gone,
/// or re-describes it otherwise.
fn remove(handle: HANDLE) -> Option<DeviceEvent> {
    let raw = handle as usize;
    with_groups(|g| {
        let key = g.key_of_handle.remove(&raw)?;
        let group = g.by_key.get_mut(&key)?;
        group.handles.remove(&raw);
        if group.handles.is_empty() {
            let id = group.id.clone();
            g.by_key.remove(&key);
            Some(DeviceEvent::Removed(id))
        } else {
            None
        }
    })
}

/// Product ids of the Microsoft (`045E`) HID game controllers currently present: `XInput` does
/// not say which model a pad is, so its name comes from these.
pub(super) fn microsoft_controller_pids() -> Vec<u16> {
    const RIM_TYPEHID: u32 = 2;
    let mut pids: Vec<u16> = device_handles()
        .into_iter()
        .filter(|h| device_type(*h) == Some(RIM_TYPEHID))
        .filter_map(device_path)
        .filter_map(|path| match vid_pid(&path) {
            (Some(0x045E), Some(pid)) => Some(pid),
            _ => None,
        })
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

fn device_handles() -> Vec<HANDLE> {
    let mut count = 0u32;
    #[allow(clippy::cast_possible_truncation)] // small struct
    let size = size_of::<RAWINPUTDEVICELIST>() as u32;
    // SAFETY: a null buffer asks only for the count.
    unsafe { GetRawInputDeviceList(ptr::null_mut(), &raw mut count, size) };
    // SAFETY: RAWINPUTDEVICELIST is plain data.
    let mut list = vec![unsafe { zeroed::<RAWINPUTDEVICELIST>() }; count as usize];
    // SAFETY: `list` has room for `count` entries.
    let got = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &raw mut count, size) };
    if got == u32::MAX {
        tracing::warn!(
            "listing raw input devices failed: {}",
            std::io::Error::last_os_error()
        );
        return Vec::new();
    }
    list.iter().take(got as usize).map(|d| d.hDevice).collect()
}

/// Reports every keyboard and mouse present at startup (arrivals cover later ones).
fn list_existing() {
    for handle in device_handles() {
        if let Some(event) = describe(handle) {
            send(event);
        }
    }
}

/// Registers a keyboard or mouse interface with its physical device and returns the device's
/// (possibly updated) `Added` event; `None` for other device types.
fn describe(handle: HANDLE) -> Option<DeviceEvent> {
    let path = device_path(handle)?;
    let is_mouse = match device_type(handle)? {
        RIM_TYPEKEYBOARD => false,
        RIM_TYPEMOUSE => true,
        _ => return None,
    };
    let (vendor_id, product_id) = vid_pid(&path);
    let raw = handle as usize;
    // Without a VID/PID (e.g. a PS/2 keyboard) the interface is its own device.
    let key = match (vendor_id, product_id) {
        (Some(v), Some(p)) => format!("usb:{v:04x}:{p:04x}"),
        _ => format!("raw:{raw:x}"),
    };
    let product = product_string(&path);
    Some(with_groups(|g| {
        g.key_of_handle.insert(raw, key.clone());
        let group = g.by_key.entry(key.clone()).or_insert_with(|| Group {
            id: DeviceId(key),
            handles: HashSet::new(),
            has_mouse: false,
            product: None,
            vendor_id,
            product_id,
        });
        group.handles.insert(raw);
        group.has_mouse |= is_mouse;
        if group.product.is_none() {
            group.product = product;
        }
        group.added()
    }))
}

fn device_type(handle: HANDLE) -> Option<u32> {
    // RIDI_DEVICEINFO returns RID_DEVICE_INFO whose first two u32s are cbSize and dwType.
    const RIDI_DEVICEINFO: u32 = 0x2000_000b;
    let mut buf = [0u32; 8];
    #[allow(clippy::cast_possible_truncation)] // 32 bytes
    let mut size = size_of::<[u32; 8]>() as u32;
    buf[0] = size;
    // SAFETY: `buf` is large enough for the header fields read and its size is passed.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            handle,
            RIDI_DEVICEINFO,
            buf.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    (got != u32::MAX && got != 0).then_some(buf[1])
}

fn device_path(handle: HANDLE) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: a null buffer asks only for the length (in characters).
    unsafe { GetRawInputDeviceInfoW(handle, RIDI_DEVICENAME, ptr::null_mut(), &raw mut len) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 units.
    let got = unsafe {
        GetRawInputDeviceInfoW(
            handle,
            RIDI_DEVICENAME,
            buf.as_mut_ptr().cast(),
            &raw mut len,
        )
    };
    if got == u32::MAX {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

use input_tester_core::device::usb_ids as vid_pid;

/// The device's USB product string, if the HID driver exposes one.
fn product_string(path: &str) -> Option<String> {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated; zero access rights suffice for HidD_* queries and do
    // not interfere with the system's own use of the device.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buf = [0u16; 128];
    #[allow(clippy::cast_possible_truncation)] // 256 bytes
    let bytes = size_of::<[u16; 128]>() as u32;
    // SAFETY: `handle` is open and `buf` holds `bytes` bytes.
    let ok = unsafe { HidD_GetProductString(handle, buf.as_mut_ptr().cast(), bytes) };
    // SAFETY: `handle` was opened above and is closed exactly once.
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let name = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn on_input(raw: HRAWINPUT) {
    // SAFETY: RAWINPUT is plain data; all-zero is valid.
    let mut data: RAWINPUT = unsafe { zeroed() };
    #[allow(clippy::cast_possible_truncation)] // small structs
    let mut size = size_of::<RAWINPUT>() as u32;
    #[allow(clippy::cast_possible_truncation)] // a 24-byte header
    let header = size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: `data` is a writable RAWINPUT of `size` bytes; mouse and keyboard packets fit.
    let got = unsafe {
        GetRawInputData(
            raw,
            RID_INPUT,
            (&raw mut data).cast(),
            &raw mut size,
            header,
        )
    };
    if got == u32::MAX || data.header.dwType != RIM_TYPEMOUSE || data.header.hDevice.is_null() {
        return;
    }
    // SAFETY: dwType is RIM_TYPEMOUSE, so the `mouse` member of the union is the valid one.
    let mouse = unsafe { data.data.mouse };
    // SAFETY: the button fields are the documented view of this union for RAWMOUSE.
    let (flags, button_data) = unsafe {
        (
            mouse.Anonymous.Anonymous.usButtonFlags,
            mouse.Anonymous.Anonymous.usButtonData,
        )
    };
    let id = device_id(data.header.hDevice);
    for ((down, up), name) in BUTTON_FLAGS.iter().zip(MOUSE_BUTTONS) {
        for (flag, pressed) in [(*down, true), (*up, false)] {
            if flags & flag != 0 {
                let value = if pressed { 1.0 } else { 0.0 };
                let event = ControlEvent::Button {
                    name: (*name).to_owned(),
                    pressed,
                    value,
                };
                send(DeviceEvent::Input(id.clone(), event));
            }
        }
    }
    #[allow(clippy::cast_possible_wrap)] // the wheel delta is a signed value in a u16 field
    let steps = i32::from(button_data as i16) / WHEEL_DELTA;
    if flags & RI_MOUSE_WHEEL != 0 && steps != 0 {
        send(DeviceEvent::Input(
            id.clone(),
            ControlEvent::Scroll {
                vertical: steps,
                horizontal: 0,
            },
        ));
    }
    if flags & RI_MOUSE_HWHEEL != 0 && steps != 0 {
        send(DeviceEvent::Input(
            id.clone(),
            ControlEvent::Scroll {
                vertical: 0,
                horizontal: steps,
            },
        ));
    }
    let relative = mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0;
    if relative && (mouse.lLastX != 0 || mouse.lLastY != 0) {
        send(DeviceEvent::Input(
            id,
            ControlEvent::Motion {
                dx: mouse.lLastX,
                dy: mouse.lLastY,
            },
        ));
    }
}
