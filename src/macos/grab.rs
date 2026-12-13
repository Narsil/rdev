#![allow(improper_ctypes_definitions)]
use crate::macos::common::*;
use crate::rdev::{Event, GrabError};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventTapCallBack, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, kCGEventMaskForAllEvents,
};
use objc2_foundation::NSAutoreleasePool;
use std::cell::RefCell;
use std::os::raw::c_void;
use std::ptr::{NonNull, null_mut};

type GrabCallback = Box<dyn FnMut(Event) -> Option<Event>>;

thread_local! {
    // The tap callback runs on the run loop of the thread that called `grab`, so
    // thread local storage is enough and avoids racing on a global.
    static GLOBAL_CALLBACK: RefCell<Option<GrabCallback>> = const { RefCell::new(None) };
    static TAP: RefCell<Option<CFRetained<CFMachPort>>> = const { RefCell::new(None) };
}

#[link(name = "Cocoa", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C-unwind" fn raw_callback(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    cg_event: NonNull<CGEvent>,
    _user_info: *mut c_void,
) -> *mut CGEvent {
    if TAP.with(|tap| reenable_tap_if_disabled(event_type, tap.borrow().as_deref())) {
        return cg_event.as_ptr();
    }
    let opt = KEYBOARD_STATE.lock();
    if let Ok(mut keyboard) = opt
        && let Some(event) = unsafe { convert(event_type, cg_event, &mut keyboard) }
    {
        // Release the keyboard lock before running user code.
        drop(keyboard);
        let blocked = GLOBAL_CALLBACK.with(|callback| match callback.try_borrow_mut() {
            Ok(mut callback) => match callback.as_mut() {
                Some(callback) => callback(event).is_none(),
                None => false,
            },
            Err(_) => false,
        });
        if blocked {
            // Returning NULL is the documented way to delete an event from an active
            // tap. Changing its type to `Null` is not enough for every event, mouse
            // moves for instance still went through.
            return null_mut();
        }
    }
    cg_event.as_ptr()
}

pub fn grab<T>(callback: T) -> Result<(), GrabError>
where
    T: FnMut(Event) -> Option<Event> + 'static,
{
    GLOBAL_CALLBACK.with(|cb| *cb.borrow_mut() = Some(Box::new(callback)));
    let result = unsafe { run() };
    GLOBAL_CALLBACK.with(|cb| cb.borrow_mut().take());
    TAP.with(|tap| tap.borrow_mut().take());
    result
}

unsafe fn run() -> Result<(), GrabError> {
    unsafe {
        let _pool = NSAutoreleasePool::new();
        let callback: CGEventTapCallBack = Some(raw_callback);
        let tap = CGEvent::tap_create(
            CGEventTapLocation::HIDEventTap, // HID, Session, AnnotatedSession,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            kCGEventMaskForAllEvents.into(),
            callback,
            null_mut(),
        )
        .ok_or(GrabError::EventTapError)?;
        let loop_ = CFMachPort::new_run_loop_source(None, Some(&tap), 0)
            .ok_or(GrabError::LoopSourceError)?;

        let current_loop = CFRunLoop::current().ok_or(GrabError::LoopSourceError)?;
        current_loop.add_source(Some(&loop_), kCFRunLoopCommonModes);

        CGEvent::tap_enable(&tap, true);
        TAP.with(|t| *t.borrow_mut() = Some(tap));
        CFRunLoop::run();
    }
    Ok(())
}
