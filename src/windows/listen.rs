use crate::rdev::{Event, EventType, ListenError};
use crate::windows::common::{
    HookError, KEYBOARD, convert, run_message_loop, set_key_hook, set_mouse_hook,
};
use std::cell::RefCell;
use std::os::raw::c_int;
use std::ptr::null_mut;
use std::time::SystemTime;
use winapi::shared::minwindef::{LPARAM, LRESULT, WPARAM};
use winapi::um::winuser::{CallNextHookEx, HC_ACTION};

type ListenCallback = Box<dyn FnMut(Event)>;

thread_local! {
    // Low level hooks are always called on the thread that installed them, so the
    // callback only ever needs to be reachable from that thread.
    static GLOBAL_CALLBACK: RefCell<Option<ListenCallback>> = const { RefCell::new(None) };
}

impl From<HookError> for ListenError {
    fn from(error: HookError) -> Self {
        match error {
            HookError::Mouse(code) => ListenError::MouseHookError(code),
            HookError::Key(code) => ListenError::KeyHookError(code),
        }
    }
}

unsafe extern "system" fn raw_callback(code: c_int, param: WPARAM, lpdata: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION
            && let Some(event_type) = convert(param, lpdata)
        {
            let name = match &event_type {
                EventType::KeyPress(_key) => match KEYBOARD.lock() {
                    Ok(mut keyboard) => keyboard.get_name(lpdata),
                    Err(_) => None,
                },
                _ => None,
            };
            let event = Event {
                event_type,
                time: SystemTime::now(),
                name,
            };
            GLOBAL_CALLBACK.with(|callback| {
                // `try_borrow_mut` protects against re-entrancy (the callback pumping
                // messages itself), in which case the event is simply passed along.
                if let Ok(mut callback) = callback.try_borrow_mut()
                    && let Some(callback) = callback.as_mut()
                {
                    callback(event);
                }
            });
        }
        CallNextHookEx(null_mut(), code, param, lpdata)
    }
}

pub fn listen<T>(callback: T) -> Result<(), ListenError>
where
    T: FnMut(Event) + 'static,
{
    GLOBAL_CALLBACK.with(|cb| *cb.borrow_mut() = Some(Box::new(callback)));
    let result = unsafe {
        set_key_hook(raw_callback).and_then(|key_hook| {
            let mouse_hook = set_mouse_hook(raw_callback)?;
            run_message_loop();
            drop((key_hook, mouse_hook));
            Ok(())
        })
    };
    GLOBAL_CALLBACK.with(|cb| cb.borrow_mut().take());
    Ok(result?)
}
