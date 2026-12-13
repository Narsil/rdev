#![allow(improper_ctypes_definitions)]
use crate::macos::common::*;
use crate::rdev::{Event, ListenError};
use core::ptr::NonNull;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventTapCallBack, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, kCGEventMaskForAllEvents,
};
use objc2_foundation::NSAutoreleasePool;
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

type ListenCallback = Box<dyn FnMut(Event)>;

thread_local! {
    // The tap callback runs on the run loop of the thread that called `listen`, so
    // thread local storage is enough and avoids racing on a global.
    static GLOBAL_CALLBACK: RefCell<Option<ListenCallback>> = const { RefCell::new(None) };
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
        GLOBAL_CALLBACK.with(|callback| {
            if let Ok(mut callback) = callback.try_borrow_mut()
                && let Some(callback) = callback.as_mut()
            {
                callback(event);
            }
        });
    }
    cg_event.as_ptr()
}

pub fn listen<T>(callback: T) -> Result<(), ListenError>
where
    T: FnMut(Event) + 'static,
{
    GLOBAL_CALLBACK.with(|cb| *cb.borrow_mut() = Some(Box::new(callback)));
    let result = unsafe { run() };
    GLOBAL_CALLBACK.with(|cb| cb.borrow_mut().take());
    TAP.with(|tap| tap.borrow_mut().take());
    result
}

unsafe fn run() -> Result<(), ListenError> {
    unsafe {
        let _pool = NSAutoreleasePool::new();
        let callback: CGEventTapCallBack = Some(raw_callback);
        let tap = CGEvent::tap_create(
            CGEventTapLocation::HIDEventTap, // HID, Session, AnnotatedSession,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            kCGEventMaskForAllEvents.into(),
            callback,
            null_mut(),
        )
        .ok_or(ListenError::EventTapError)?;
        let loop_ = CFMachPort::new_run_loop_source(None, Some(&tap), 0)
            .ok_or(ListenError::LoopSourceError)?;

        let current_loop = CFRunLoop::current().ok_or(ListenError::LoopSourceError)?;
        current_loop.add_source(Some(&loop_), kCFRunLoopCommonModes);

        CGEvent::tap_enable(&tap, true);
        TAP.with(|t| *t.borrow_mut() = Some(tap));
        CFRunLoop::run();
    }
    Ok(())
}
