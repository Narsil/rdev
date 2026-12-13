use crate::rdev::{Button, EventType, Key};
use crate::windows::keyboard::Keyboard;
use crate::windows::keycodes::key_from_code;
use std::convert::TryInto;
use std::os::raw::{c_int, c_short};
use std::ptr::null_mut;
use std::sync::{LazyLock, Mutex};
use winapi::shared::minwindef::{DWORD, HIWORD, LPARAM, LRESULT, WORD, WPARAM};
use winapi::shared::ntdef::LONG;
use winapi::shared::windef::HHOOK;
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::winuser::{
    DispatchMessageA, GetMessageA, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, MSG, MSLLHOOKSTRUCT,
    SetWindowsHookExA, TranslateMessage, UnhookWindowsHookEx, VK_RETURN, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WHEEL_DELTA, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};
pub const TRUE: i32 = 1;
pub const FALSE: i32 = 0;

pub(crate) static KEYBOARD: LazyLock<Mutex<Keyboard>> =
    LazyLock::new(|| Mutex::new(Keyboard::new().expect("Keyboard::new never fails on Windows")));

pub unsafe fn get_code(lpdata: LPARAM) -> DWORD {
    unsafe {
        let kb = *(lpdata as *const KBDLLHOOKSTRUCT);
        kb.vkCode
    }
}
pub unsafe fn get_scan_code(lpdata: LPARAM) -> DWORD {
    unsafe {
        let kb = *(lpdata as *const KBDLLHOOKSTRUCT);
        kb.scanCode
    }
}
pub unsafe fn get_flags(lpdata: LPARAM) -> DWORD {
    unsafe {
        let kb = *(lpdata as *const KBDLLHOOKSTRUCT);
        kb.flags
    }
}

/// Converts the virtual key code and flags of a low level keyboard hook into a [`Key`].
///
/// Windows reports the same virtual key (`VK_RETURN`) for both Enter keys, the keypad
/// one is only distinguishable by the `LLKHF_EXTENDED` flag.
pub fn key_from_hook(code: DWORD, flags: DWORD) -> Key {
    if code == VK_RETURN as DWORD && flags & LLKHF_EXTENDED != 0 {
        return Key::KpReturn;
    }
    key_from_code(code as u16)
}
pub unsafe fn get_point(lpdata: LPARAM) -> (LONG, LONG) {
    unsafe {
        let mouse = *(lpdata as *const MSLLHOOKSTRUCT);
        (mouse.pt.x, mouse.pt.y)
    }
}
// https://docs.microsoft.com/en-us/previous-versions/windows/desktop/legacy/ms644986(v=vs.85)
/// confusingly, this function returns a WORD (unsigned), but may be
/// interpreted as either signed or unsigned depending on context
pub unsafe fn get_delta(lpdata: LPARAM) -> WORD {
    unsafe {
        let mouse = *(lpdata as *const MSLLHOOKSTRUCT);
        HIWORD(mouse.mouseData)
    }
}
pub unsafe fn get_button_code(lpdata: LPARAM) -> WORD {
    unsafe {
        let mouse = *(lpdata as *const MSLLHOOKSTRUCT);
        HIWORD(mouse.mouseData)
    }
}

pub unsafe fn convert(param: WPARAM, lpdata: LPARAM) -> Option<EventType> {
    unsafe {
        match param.try_into() {
            Ok(WM_KEYDOWN) | Ok(WM_SYSKEYDOWN) => {
                let key = key_from_hook(get_code(lpdata), get_flags(lpdata));
                Some(EventType::KeyPress(key))
            }
            Ok(WM_KEYUP) | Ok(WM_SYSKEYUP) => {
                let key = key_from_hook(get_code(lpdata), get_flags(lpdata));
                Some(EventType::KeyRelease(key))
            }
            Ok(WM_LBUTTONDOWN) => Some(EventType::ButtonPress(Button::Left)),
            Ok(WM_LBUTTONUP) => Some(EventType::ButtonRelease(Button::Left)),
            Ok(WM_MBUTTONDOWN) => Some(EventType::ButtonPress(Button::Middle)),
            Ok(WM_MBUTTONUP) => Some(EventType::ButtonRelease(Button::Middle)),
            Ok(WM_RBUTTONDOWN) => Some(EventType::ButtonPress(Button::Right)),
            Ok(WM_RBUTTONUP) => Some(EventType::ButtonRelease(Button::Right)),
            Ok(WM_XBUTTONDOWN) => {
                let code = get_button_code(lpdata) as u8;
                Some(EventType::ButtonPress(Button::Unknown(code)))
            }
            Ok(WM_XBUTTONUP) => {
                let code = get_button_code(lpdata) as u8;
                Some(EventType::ButtonRelease(Button::Unknown(code)))
            }
            Ok(WM_MOUSEMOVE) => {
                let (x, y) = get_point(lpdata);
                Some(EventType::MouseMove {
                    x: x as f64,
                    y: y as f64,
                })
            }
            Ok(WM_MOUSEWHEEL) => {
                let delta = get_delta(lpdata) as c_short;
                Some(EventType::Wheel {
                    delta_x: 0,
                    delta_y: (delta / WHEEL_DELTA) as i64,
                })
            }
            Ok(WM_MOUSEHWHEEL) => {
                let delta = get_delta(lpdata) as c_short;
                Some(EventType::Wheel {
                    delta_x: (delta / WHEEL_DELTA) as i64,
                    delta_y: 0,
                })
            }
            _ => None,
        }
    }
}

type RawCallback = unsafe extern "system" fn(code: c_int, param: WPARAM, lpdata: LPARAM) -> LRESULT;
pub enum HookError {
    Mouse(DWORD),
    Key(DWORD),
}

/// An installed low level hook, removed again when dropped.
pub struct Hook(HHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
    }
}

pub unsafe fn set_key_hook(callback: RawCallback) -> Result<Hook, HookError> {
    unsafe {
        let hook = SetWindowsHookExA(WH_KEYBOARD_LL, Some(callback), null_mut(), 0);
        if hook.is_null() {
            return Err(HookError::Key(GetLastError()));
        }
        Ok(Hook(hook))
    }
}

pub unsafe fn set_mouse_hook(callback: RawCallback) -> Result<Hook, HookError> {
    unsafe {
        let hook = SetWindowsHookExA(WH_MOUSE_LL, Some(callback), null_mut(), 0);
        if hook.is_null() {
            return Err(HookError::Mouse(GetLastError()));
        }
        Ok(Hook(hook))
    }
}

/// Pumps the message queue of the current thread, which is what delivers events to
/// low level hooks. Returns when `WM_QUIT` is received (e.g. through
/// `PostThreadMessage`) or when `GetMessage` fails.
pub unsafe fn run_message_loop() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageA(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdev::Key;
    use winapi::um::winuser::{LLKHF_EXTENDED, VK_RETURN};

    #[test]
    fn keypad_return_is_distinguished_from_return() {
        assert_eq!(key_from_hook(VK_RETURN as u32, 0), Key::Return);
        assert_eq!(
            key_from_hook(VK_RETURN as u32, LLKHF_EXTENDED),
            Key::KpReturn
        );
    }
}
