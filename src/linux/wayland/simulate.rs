use crate::SimulateError;
use crate::linux::wayland::keycodes::ukey_from_key;
use crate::rdev::{Button, EventType};
use input_linux::{
    EventKind, EventTime, InputEvent, InputId, Key as UKey, KeyEvent, KeyState, RelativeAxis,
    RelativeEvent, SynchronizeEvent, SynchronizeKind, UInputHandle,
};
use libc::{O_NONBLOCK, input_event};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// The virtual uinput device, created lazily on the first simulated event.
static HANDLE: Mutex<Option<UInputHandle<File>>> = Mutex::new(None);

/// Number of hi-res wheel units for one wheel "click" (see linux/input-event-codes.h).
const WHEEL_HI_RES_UNITS: i64 = 120;

fn create_device() -> std::io::Result<UInputHandle<File>> {
    let file = OpenOptions::new()
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open("/dev/uinput")?;
    let uinput = UInputHandle::new(file);
    uinput.set_evbit(EventKind::Key)?;
    uinput.set_evbit(EventKind::Relative)?;
    // Enable all keys and relative axes
    for key in UKey::iter() {
        uinput.set_keybit(key)?;
    }
    for rel in RelativeAxis::iter() {
        uinput.set_relbit(rel)?;
    }

    let input_id = InputId {
        bustype: input_linux::sys::BUS_VIRTUAL,
        vendor: 0x1234,
        product: 0x5678,
        version: 1,
    };
    uinput.create(&input_id, b"rdev virtual input", 0, &[])?;
    Ok(uinput)
}

fn current_time() -> EventTime {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    EventTime::new(now.as_secs() as i64, now.subsec_micros() as i64)
}

fn key_event(time: EventTime, key: UKey, state: KeyState) -> input_event {
    InputEvent::from(KeyEvent::new(time, key, state)).into()
}

fn relative_event(time: EventTime, axis: RelativeAxis, value: i32) -> input_event {
    InputEvent::from(RelativeEvent::new(time, axis, value)).into()
}

fn sync_event(time: EventTime) -> input_event {
    InputEvent::from(SynchronizeEvent::new(time, SynchronizeKind::Report, 0)).into()
}

fn ukey_from_button(button: Button) -> Result<UKey, SimulateError> {
    match button {
        Button::Left => Ok(UKey::ButtonLeft),
        Button::Right => Ok(UKey::ButtonRight),
        Button::Middle => Ok(UKey::ButtonMiddle),
        Button::Unknown(_) => Err(SimulateError),
    }
}

/// The relative axis events describing a wheel movement, each axis being sent both as
/// a legacy (click) event and as a hi-res event so that every client understands it.
fn wheel_events(delta_x: i64, delta_y: i64) -> Result<Vec<(RelativeAxis, i32)>, SimulateError> {
    let mut events = Vec::with_capacity(4);
    let axes = [
        (
            delta_x,
            RelativeAxis::HorizontalWheel,
            RelativeAxis::HorizontalWheelHiRes,
        ),
        (delta_y, RelativeAxis::Wheel, RelativeAxis::WheelHiRes),
    ];
    for (delta, axis, hi_res_axis) in axes {
        if delta == 0 {
            continue;
        }
        let clicks = i32::try_from(delta).map_err(|_| SimulateError)?;
        let hi_res = delta
            .checked_mul(WHEEL_HI_RES_UNITS)
            .and_then(|value| i32::try_from(value).ok())
            .ok_or(SimulateError)?;
        events.push((axis, clicks));
        events.push((hi_res_axis, hi_res));
    }
    Ok(events)
}

fn events_for(event: &EventType, time: EventTime) -> Result<Vec<input_event>, SimulateError> {
    let mut events = match event {
        EventType::KeyPress(key) => {
            let ukey = ukey_from_key(*key).ok_or(SimulateError)?;
            vec![key_event(time, ukey, KeyState::PRESSED)]
        }
        EventType::KeyRelease(key) => {
            let ukey = ukey_from_key(*key).ok_or(SimulateError)?;
            vec![key_event(time, ukey, KeyState::RELEASED)]
        }
        EventType::ButtonPress(button) => {
            vec![key_event(
                time,
                ukey_from_button(*button)?,
                KeyState::PRESSED,
            )]
        }
        EventType::ButtonRelease(button) => {
            vec![key_event(
                time,
                ukey_from_button(*button)?,
                KeyState::RELEASED,
            )]
        }
        EventType::MouseMove { x, y } => {
            // uinput only knows relative motion here, x and y are a delta.
            if !x.is_finite() || !y.is_finite() {
                return Err(SimulateError);
            }
            vec![
                relative_event(time, RelativeAxis::X, *x as i32),
                relative_event(time, RelativeAxis::Y, *y as i32),
            ]
        }
        EventType::Wheel { delta_x, delta_y } => wheel_events(*delta_x, *delta_y)?
            .into_iter()
            .map(|(axis, value)| relative_event(time, axis, value))
            .collect(),
    };
    events.push(sync_event(time));
    Ok(events)
}

pub fn simulate(event: &EventType) -> Result<(), SimulateError> {
    let events = events_for(event, current_time())?;
    let mut handle = HANDLE.lock().unwrap_or_else(PoisonError::into_inner);
    if handle.is_none() {
        // Not having access to /dev/uinput is an error to report, not a reason to panic.
        *handle = Some(create_device().map_err(|_| SimulateError)?);
    }
    let handle = handle.as_ref().ok_or(SimulateError)?;
    handle.write(&events).map_err(|_| SimulateError)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_and_vertical_wheel_use_their_own_axes() {
        let events = wheel_events(2, -1).unwrap();
        assert_eq!(
            events,
            vec![
                (RelativeAxis::HorizontalWheel, 2),
                (RelativeAxis::HorizontalWheelHiRes, 240),
                (RelativeAxis::Wheel, -1),
                (RelativeAxis::WheelHiRes, -120),
            ]
        );
        assert!(wheel_events(0, 0).unwrap().is_empty());
        assert!(wheel_events(i64::MAX, 0).is_err());
    }

    #[test]
    fn unknown_keys_are_an_error() {
        let time = current_time();
        assert!(events_for(&EventType::KeyPress(crate::Key::Unknown(u32::MAX)), time).is_err());
        assert!(events_for(&EventType::ButtonPress(Button::Unknown(9)), time).is_err());
    }
}
