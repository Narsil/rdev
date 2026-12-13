use crate::rdev::{Event, EventType, GrabError};
use crate::windows::common::{
    HookError, KEYBOARD, convert, run_message_loop, set_key_hook, set_mouse_hook,
};
use std::cell::RefCell;
use std::ptr::null_mut;
use std::time::SystemTime;
use winapi::um::winuser::{CallNextHookEx, HC_ACTION};

type GrabCallback = Box<dyn FnMut(Event) -> Option<Event>>;

thread_local! {
    // Low level hooks are always called on the thread that installed them, so the
    // callback only ever needs to be reachable from that thread.
    static GLOBAL_CALLBACK: RefCell<Option<GrabCallback>> = const { RefCell::new(None) };
}

unsafe extern "system" fn raw_callback(code: i32, param: usize, lpdata: isize) -> isize {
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
            let blocked = GLOBAL_CALLBACK.with(|callback| {
                // `try_borrow_mut` protects against re-entrancy (the callback pumping
                // messages itself), in which case the event is simply passed along.
                match callback.try_borrow_mut() {
                    Ok(mut callback) => match callback.as_mut() {
                        Some(callback) => callback(event).is_none(),
                        None => false,
                    },
                    Err(_) => false,
                }
            });
            if blocked {
                // https://stackoverflow.com/questions/42756284/blocking-windows-mouse-click-using-setwindowshookex
                // Returning a non zero value prevents the event from reaching the rest of
                // the hook chain and the target window.
                return 1;
            }
        }
        CallNextHookEx(null_mut(), code, param, lpdata)
    }
}

impl From<HookError> for GrabError {
    fn from(error: HookError) -> Self {
        match error {
            HookError::Mouse(code) => GrabError::MouseHookError(code),
            HookError::Key(code) => GrabError::KeyHookError(code),
        }
    }
}

pub fn grab<T>(callback: T) -> Result<(), GrabError>
where
    T: FnMut(Event) -> Option<Event> + 'static,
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
