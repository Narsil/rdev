use crate::rdev::{Button, EventType, Key, SimulateError};
use crate::windows::keycodes::code_from_key;
use std::convert::TryFrom;
use std::mem::size_of;
use std::sync::OnceLock;
use winapi::ctypes::{c_int, c_short};
use winapi::shared::minwindef::{DWORD, UINT, WORD};
use winapi::shared::ntdef::LONG;
use winapi::shared::windef::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use winapi::um::libloaderapi::{GetModuleHandleA, GetProcAddress};
use winapi::um::winuser::{
    GetSystemMetrics, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, INPUT_u, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SendInput, WHEEL_DELTA,
};
/// Not defined in win32 but define here for clarity
static KEYEVENTF_KEYDOWN: DWORD = 0;

/// Keys that live in the "extended" part of the keyboard. They must be sent with
/// `KEYEVENTF_EXTENDEDKEY`, otherwise Windows interprets them as their keypad
/// counterpart (e.g. `UpArrow` becomes `Kp8` when NumLock is off, `KpReturn` becomes
/// `Return`).
fn is_extended_key(key: Key) -> bool {
    matches!(
        key,
        Key::KpReturn
            | Key::KpDivide
            | Key::ControlRight
            | Key::AltGr
            | Key::MetaLeft
            | Key::MetaRight
            | Key::Insert
            | Key::Delete
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::UpArrow
            | Key::DownArrow
            | Key::LeftArrow
            | Key::RightArrow
            | Key::NumLock
            | Key::PrintScreen
    )
}

/// Converts a pixel coordinate on the virtual desktop into the 0..=65535 range
/// expected by `SendInput` with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
///
/// Windows maps a normalized value `n` back to `origin + n * size / 65536`
/// (truncated), so rounding up here lands exactly on the requested pixel.
fn normalize_absolute(pixel: f64, origin: i32, size: i32) -> LONG {
    let offset = pixel.floor() - origin as f64;
    let normalized = (offset * 65536.0 / size as f64).ceil();
    normalized.clamp(0.0, 65535.0) as LONG
}

type SetThreadDpiAwarenessContextFn =
    unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> DPI_AWARENESS_CONTEXT;

/// `SetThreadDpiAwarenessContext` only exists on Windows 10 1607 and later, so it is
/// looked up at runtime instead of being linked directly.
fn set_thread_dpi_awareness_context() -> Option<SetThreadDpiAwarenessContextFn> {
    static FUNCTION: OnceLock<Option<SetThreadDpiAwarenessContextFn>> = OnceLock::new();
    *FUNCTION.get_or_init(|| unsafe {
        let user32 = GetModuleHandleA(c"user32.dll".as_ptr());
        if user32.is_null() {
            return None;
        }
        let function = GetProcAddress(user32, c"SetThreadDpiAwarenessContext".as_ptr());
        if function.is_null() {
            return None;
        }
        Some(std::mem::transmute::<
            *mut winapi::shared::minwindef::__some_function,
            SetThreadDpiAwarenessContextFn,
        >(function))
    })
}

/// Makes the current thread per-monitor DPI aware for as long as it is alive.
///
/// Low level hooks report physical pixel coordinates, while `GetSystemMetrics` returns
/// DPI-virtualized values for DPI unaware processes. Without this guard, simulating a
/// `MouseMove` received from `listen` lands on the wrong pixel as soon as display
/// scaling is not 100%.
struct PerMonitorDpiAwareness(Option<(SetThreadDpiAwarenessContextFn, DPI_AWARENESS_CONTEXT)>);

impl PerMonitorDpiAwareness {
    fn new() -> Self {
        let previous = set_thread_dpi_awareness_context().and_then(|set_context| unsafe {
            let mut previous = set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            if previous.is_null() {
                // V2 is only available on Windows 10 1703 and later.
                previous = set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            }
            (!previous.is_null()).then_some((set_context, previous))
        });
        PerMonitorDpiAwareness(previous)
    }
}

impl Drop for PerMonitorDpiAwareness {
    fn drop(&mut self) {
        if let Some((set_context, previous)) = self.0 {
            unsafe {
                set_context(previous);
            }
        }
    }
}

fn sim_mouse_event(flags: DWORD, data: DWORD, dx: LONG, dy: LONG) -> Result<(), SimulateError> {
    let mut union: INPUT_u = unsafe { std::mem::zeroed() };
    let inner_union = unsafe { union.mi_mut() };
    *inner_union = MOUSEINPUT {
        dx,
        dy,
        mouseData: data,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    let mut input = [INPUT {
        type_: INPUT_MOUSE,
        u: union,
    }; 1];
    let value = unsafe {
        SendInput(
            input.len() as UINT,
            input.as_mut_ptr(),
            size_of::<INPUT>() as c_int,
        )
    };
    if value != 1 {
        Err(SimulateError)
    } else {
        Ok(())
    }
}

fn sim_keyboard_event(flags: DWORD, vk: WORD, scan: WORD) -> Result<(), SimulateError> {
    let mut union: INPUT_u = unsafe { std::mem::zeroed() };
    let inner_union = unsafe { union.ki_mut() };
    *inner_union = KEYBDINPUT {
        wVk: vk,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    };
    let mut input = [INPUT {
        type_: INPUT_KEYBOARD,
        u: union,
    }; 1];
    let value = unsafe {
        SendInput(
            input.len() as UINT,
            input.as_mut_ptr(),
            size_of::<INPUT>() as c_int,
        )
    };
    if value != 1 {
        Err(SimulateError)
    } else {
        Ok(())
    }
}

pub fn simulate(event_type: &EventType) -> Result<(), SimulateError> {
    match event_type {
        EventType::KeyPress(key) => {
            let code = code_from_key(*key).ok_or(SimulateError)?;
            let extended = if is_extended_key(*key) {
                KEYEVENTF_EXTENDEDKEY
            } else {
                0
            };
            sim_keyboard_event(KEYEVENTF_KEYDOWN | extended, code, 0)
        }
        EventType::KeyRelease(key) => {
            let code = code_from_key(*key).ok_or(SimulateError)?;
            let extended = if is_extended_key(*key) {
                KEYEVENTF_EXTENDEDKEY
            } else {
                0
            };
            sim_keyboard_event(KEYEVENTF_KEYUP | extended, code, 0)
        }
        EventType::ButtonPress(button) => match button {
            Button::Left => sim_mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0),
            Button::Middle => sim_mouse_event(MOUSEEVENTF_MIDDLEDOWN, 0, 0, 0),
            Button::Right => sim_mouse_event(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0),
            Button::Unknown(code) => sim_mouse_event(MOUSEEVENTF_XDOWN, (*code).into(), 0, 0),
        },
        EventType::ButtonRelease(button) => match button {
            Button::Left => sim_mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0),
            Button::Middle => sim_mouse_event(MOUSEEVENTF_MIDDLEUP, 0, 0, 0),
            Button::Right => sim_mouse_event(MOUSEEVENTF_RIGHTUP, 0, 0, 0),
            Button::Unknown(code) => sim_mouse_event(MOUSEEVENTF_XUP, (*code).into(), 0, 0),
        },
        EventType::Wheel { delta_x, delta_y } => {
            if *delta_x != 0 {
                sim_mouse_event(
                    MOUSEEVENTF_HWHEEL,
                    (c_short::try_from(*delta_x).map_err(|_| SimulateError)? * WHEEL_DELTA) as u32,
                    0,
                    0,
                )?;
            }

            if *delta_y != 0 {
                sim_mouse_event(
                    MOUSEEVENTF_WHEEL,
                    (c_short::try_from(*delta_y).map_err(|_| SimulateError)? * WHEEL_DELTA) as u32,
                    0,
                    0,
                )?;
            }
            Ok(())
        }
        EventType::MouseMove { x, y } => {
            if !x.is_finite() || !y.is_finite() {
                return Err(SimulateError);
            }
            let (left, top, width, height) = {
                let _dpi = PerMonitorDpiAwareness::new();
                unsafe {
                    (
                        GetSystemMetrics(SM_XVIRTUALSCREEN),
                        GetSystemMetrics(SM_YVIRTUALSCREEN),
                        GetSystemMetrics(SM_CXVIRTUALSCREEN),
                        GetSystemMetrics(SM_CYVIRTUALSCREEN),
                    )
                }
            };
            if width <= 0 || height <= 0 {
                return Err(SimulateError);
            }

            sim_mouse_event(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                0,
                normalize_absolute(*x, left, width),
                normalize_absolute(*y, top, height),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdev::Key;

    #[test]
    fn absolute_coordinates_roundtrip_to_same_pixel() {
        // Windows maps a normalized coordinate `n` back to the pixel
        // `origin + n * size / 65536` (truncated).
        for (origin, size) in [(0, 1920), (-1920, 3840), (0, 2560), (-1280, 4480)] {
            for pixel in [origin, origin + 1, origin + size / 2, origin + size - 1] {
                let n = normalize_absolute(pixel as f64, origin, size);
                assert!((0..=65535).contains(&n), "{n} out of range");
                let back = origin + (n as i64 * size as i64 / 65536) as i32;
                assert_eq!(back, pixel, "origin={origin} size={size}");
            }
        }
    }

    #[test]
    fn extended_keys_are_flagged() {
        assert!(is_extended_key(Key::KpReturn));
        assert!(is_extended_key(Key::UpArrow));
        assert!(is_extended_key(Key::ControlRight));
        assert!(!is_extended_key(Key::Return));
        assert!(!is_extended_key(Key::KeyA));
    }
}
