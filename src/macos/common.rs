#![allow(clippy::upper_case_acronyms)]
use crate::macos::keyboard::Keyboard;
use crate::rdev::{Button, Event, EventType};
use core::ptr::NonNull;
use objc2_core_foundation::CFMachPort;
use objc2_core_graphics::{CGEvent, CGEventField, CGEventFlags, CGEventType};
use std::convert::TryInto;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use crate::macos::keycodes::key_from_code_or_name;

use super::keycodes::key_from_special_key;

pub static LAST_FLAGS: Mutex<CGEventFlags> = Mutex::new(CGEventFlags(0));
pub static KEYBOARD_STATE: LazyLock<Mutex<Keyboard>> =
    LazyLock::new(|| Mutex::new(Keyboard::new().expect("Keyboard::new never fails on macOS")));

pub fn set_is_main_thread(b: bool) {
    KEYBOARD_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set_is_main_thread(b);
}

/// macOS disables an event tap whose callback takes too long (or on some user input
/// such as secure text fields). It then sends a special event to the callback: the
/// tap has to be re-enabled or no event is ever delivered again.
///
/// Returns `true` if `event_type` was such a notification.
pub fn reenable_tap_if_disabled(event_type: CGEventType, tap: Option<&CFMachPort>) -> bool {
    if event_type == CGEventType::TapDisabledByTimeout
        || event_type == CGEventType::TapDisabledByUserInput
    {
        if let Some(tap) = tap {
            CGEvent::tap_enable(tap, true);
        }
        return true;
    }
    false
}

fn other_button(cg_event: NonNull<CGEvent>) -> Option<Button> {
    let number = unsafe {
        CGEvent::integer_value_field(
            Some(cg_event.as_ref()),
            CGEventField::MouseEventButtonNumber,
        )
    };
    // 0 and 1 are the left and right buttons, 2 is the middle (center) button.
    match number {
        2 => Some(Button::Middle),
        number => Some(Button::Unknown(number.try_into().ok()?)),
    }
}

pub unsafe fn convert(
    _type: CGEventType,
    cg_event: NonNull<CGEvent>,
    keyboard_state: &mut Keyboard,
) -> Option<Event> {
    unsafe {
        let option_type = match _type {
            CGEventType::LeftMouseDown => Some(EventType::ButtonPress(Button::Left)),
            CGEventType::LeftMouseUp => Some(EventType::ButtonRelease(Button::Left)),
            CGEventType::RightMouseDown => Some(EventType::ButtonPress(Button::Right)),
            CGEventType::RightMouseUp => Some(EventType::ButtonRelease(Button::Right)),
            CGEventType::OtherMouseDown => Some(EventType::ButtonPress(other_button(cg_event)?)),
            CGEventType::OtherMouseUp => Some(EventType::ButtonRelease(other_button(cg_event)?)),
            CGEventType::MouseMoved => {
                let point = CGEvent::location(Some(cg_event.as_ref()));
                // let point = cg_event.location();
                Some(EventType::MouseMove {
                    x: point.x,
                    y: point.y,
                })
            }
            CGEventType::LeftMouseDragged => {
                let point = CGEvent::location(Some(cg_event.as_ref()));
                Some(EventType::MouseMove {
                    x: point.x,
                    y: point.y,
                })
            }
            CGEventType::RightMouseDragged | CGEventType::OtherMouseDragged => {
                let point = CGEvent::location(Some(cg_event.as_ref()));
                Some(EventType::MouseMove {
                    x: point.x,
                    y: point.y,
                })
            }
            CGEventType::KeyDown => {
                // println!("Received {cg_event:?}");
                let code = CGEvent::integer_value_field(
                    Some(cg_event.as_ref()),
                    CGEventField::KeyboardEventKeycode,
                );
                let flags = CGEvent::flags(Some(cg_event.as_ref()));
                let name = keyboard_state.create_string_for_key(code, flags);
                let key = key_from_code_or_name(code.try_into().ok()?, name.as_deref());
                Some(EventType::KeyPress(key))
            }
            CGEventType::KeyUp => {
                let code = CGEvent::integer_value_field(
                    Some(cg_event.as_ref()),
                    CGEventField::KeyboardEventKeycode,
                );
                let flags = CGEvent::flags(Some(cg_event.as_ref()));
                let name = keyboard_state.create_string_for_key(code, flags);
                let key = key_from_code_or_name(code.try_into().ok()?, name.as_deref());
                Some(EventType::KeyRelease(key))
            }
            CGEventType::FlagsChanged => {
                let code = CGEvent::integer_value_field(
                    Some(cg_event.as_ref()),
                    CGEventField::KeyboardEventKeycode,
                );
                let code = code.try_into().ok()?;
                let flags = CGEvent::flags(Some(cg_event.as_ref()));
                let key = key_from_code_or_name(code, None);

                // Determine if this is a press or release based on flag changes
                let mut global_flags = LAST_FLAGS.lock().unwrap_or_else(PoisonError::into_inner);
                if flags.contains(CGEventFlags::MaskShift)
                    && !global_flags.contains(CGEventFlags::MaskShift)
                {
                    *global_flags = flags;
                    Some(EventType::KeyPress(key))
                } else if !flags.contains(CGEventFlags::MaskShift)
                    && global_flags.contains(CGEventFlags::MaskShift)
                {
                    *global_flags = flags;
                    Some(EventType::KeyRelease(key))
                } else if flags.contains(CGEventFlags::MaskControl)
                    && !global_flags.contains(CGEventFlags::MaskControl)
                {
                    *global_flags = flags;
                    Some(EventType::KeyPress(key))
                } else if !flags.contains(CGEventFlags::MaskControl)
                    && global_flags.contains(CGEventFlags::MaskControl)
                {
                    *global_flags = flags;
                    Some(EventType::KeyRelease(key))
                } else if flags.contains(CGEventFlags::MaskAlternate)
                    && !global_flags.contains(CGEventFlags::MaskAlternate)
                {
                    *global_flags = flags;
                    Some(EventType::KeyPress(key))
                } else if !flags.contains(CGEventFlags::MaskAlternate)
                    && global_flags.contains(CGEventFlags::MaskAlternate)
                {
                    *global_flags = flags;
                    Some(EventType::KeyRelease(key))
                } else if flags.contains(CGEventFlags::MaskCommand)
                    && !global_flags.contains(CGEventFlags::MaskCommand)
                {
                    *global_flags = flags;
                    Some(EventType::KeyPress(key))
                } else if !flags.contains(CGEventFlags::MaskCommand)
                    && global_flags.contains(CGEventFlags::MaskCommand)
                {
                    *global_flags = flags;
                    Some(EventType::KeyRelease(key))
                } else {
                    None
                }
            }
            CGEventType::ScrollWheel => {
                let delta_y = CGEvent::integer_value_field(
                    Some(cg_event.as_ref()),
                    CGEventField::ScrollWheelEventDeltaAxis1,
                );
                let delta_x = CGEvent::integer_value_field(
                    Some(cg_event.as_ref()),
                    CGEventField::ScrollWheelEventDeltaAxis2,
                );
                Some(EventType::Wheel { delta_x, delta_y })
            }
            CGEventType(14) => {
                // Core graphics doesnt support NX_SYSDEFINED yet

                let subtype =
                    CGEvent::integer_value_field(Some(cg_event.as_ref()), CGEventField(99));
                let data1 =
                    CGEvent::integer_value_field(Some(cg_event.as_ref()), CGEventField(149));
                let key_flags = data1 & 0x0000ffff;
                let key_pressed = ((key_flags & 0xff00) >> 8) == 0xa;
                let _key_repeat = (key_flags & 0x1) == 0x1;
                let key_code = (data1 & 0xffff0000) >> 16;

                // Mouse buttons like middle click/back/forward are subtype 7
                // Subtype 8 means keyboard event
                if subtype != 8 {
                    return None;
                }

                // println!("Received {key_code:?}");
                if let Some(code) = key_from_special_key(key_code.try_into().ok()?) {
                    if key_pressed {
                        Some(EventType::KeyPress(code))
                    } else {
                        Some(EventType::KeyRelease(code))
                    }
                } else {
                    // If we don't handle the key avoid creating an event since it can create duplicates with other keys
                    None
                }
            }
            _ev => {
                // println!("Received {_ev:?}");
                None
            }
        };
        if let Some(event_type) = option_type {
            let name = match event_type {
                EventType::KeyPress(_) => {
                    let code = CGEvent::integer_value_field(
                        Some(cg_event.as_ref()),
                        CGEventField::KeyboardEventKeycode,
                    );
                    let flags = CGEvent::flags(Some(cg_event.as_ref()));
                    keyboard_state.create_string_for_key(code, flags)
                }
                _ => None,
            };
            return Some(Event {
                event_type,
                time: SystemTime::now(),
                name,
            });
        }
    }
    None
}
