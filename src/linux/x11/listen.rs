extern crate libc;
extern crate x11;
use super::common::{FALSE, convert};
use super::keyboard::Keyboard;
use crate::rdev::{Event, ListenError};
use std::cell::RefCell;
use std::os::raw::{c_char, c_int, c_uchar, c_uint, c_ulong};
use std::ptr::null;
use x11::xlib;
use x11::xrecord;

struct ListenState {
    keyboard: Keyboard,
    callback: Box<dyn FnMut(Event)>,
}

thread_local! {
    // `XRecordEnableContext` blocks and runs `record_callback` on the calling thread,
    // so the state only needs to be reachable from that thread.
    static STATE: RefCell<Option<ListenState>> = const { RefCell::new(None) };
}

pub fn listen<T>(callback: T) -> Result<(), ListenError>
where
    T: FnMut(Event) + 'static,
{
    let keyboard = Keyboard::new().ok_or(ListenError::KeyboardError)?;
    STATE.with(|state| {
        *state.borrow_mut() = Some(ListenState {
            keyboard,
            callback: Box::new(callback),
        })
    });
    let result = unsafe { record() };
    STATE.with(|state| state.borrow_mut().take());
    result
}

unsafe fn record() -> Result<(), ListenError> {
    unsafe {
        // Open displays
        let dpy_control = xlib::XOpenDisplay(null());
        if dpy_control.is_null() {
            return Err(ListenError::MissingDisplayError);
        }
        let extension_name = c"RECORD";
        let extension = xlib::XInitExtension(dpy_control, extension_name.as_ptr());
        if extension.is_null() {
            return Err(ListenError::XRecordExtensionError);
        }

        // Prepare record range
        let mut record_range = xrecord::XRecordAllocRange();
        if record_range.is_null() {
            return Err(ListenError::RecordContextError);
        }
        (*record_range).device_events.first = xlib::KeyPress as c_uchar;
        (*record_range).device_events.last = xlib::MotionNotify as c_uchar;

        // Create context
        let mut all_clients: c_ulong = xrecord::XRecordAllClients;
        let context = xrecord::XRecordCreateContext(
            dpy_control,
            0,
            &mut all_clients,
            1,
            &mut record_range,
            1,
        );
        // The server keeps its own copy of the range.
        xlib::XFree(record_range.cast());

        if context == 0 {
            return Err(ListenError::RecordContextError);
        }

        xlib::XSync(dpy_control, FALSE);
        // Run
        let result =
            xrecord::XRecordEnableContext(dpy_control, context, Some(record_callback), &mut 0);
        if result == 0 {
            return Err(ListenError::RecordContextEnablingError);
        }
    }
    Ok(())
}

// No idea how to do that properly relevant doc lives here:
// https://www.x.org/releases/X11R7.7/doc/libXtst/recordlib.html#Datum_Flags
// https://docs.rs/xproto/1.1.5/xproto/struct._xEvent__bindgen_ty_1.html
// 0.4.2: xproto was removed for some reason and contained the real structs
// but we can't use it anymore.
#[repr(C)]
struct XRecordDatum {
    type_: u8,
    code: u8,
    _rest: u64,
    _1: bool,
    _2: bool,
    _3: bool,
    root_x: i16,
    root_y: i16,
    event_x: i16,
    event_y: i16,
    state: u16,
}

unsafe extern "C" fn record_callback(
    _null: *mut c_char,
    raw_data: *mut xrecord::XRecordInterceptData,
) {
    unsafe {
        let Some(data) = raw_data.as_ref() else {
            return;
        };
        // Every intercepted datum (including StartOfData, EndOfData, ...) is owned by
        // us and has to be freed, not only the ones coming from the server.
        if data.category == xrecord::XRecordFromServer
            && !data.data.is_null()
            && data.data_len as usize * 4 >= std::mem::size_of::<XRecordDatum>()
        {
            // Cast binary data
            #[allow(clippy::cast_ptr_alignment)]
            let xdatum = &*(data.data as *const XRecordDatum);

            let code: c_uint = xdatum.code.into();
            let type_: c_int = xdatum.type_.into();

            let x = xdatum.root_x as f64;
            let y = xdatum.root_y as f64;

            STATE.with(|state| {
                if let Ok(mut state) = state.try_borrow_mut()
                    && let Some(state) = state.as_mut()
                    && let Some(event) = convert(&mut state.keyboard, code, type_, x, y)
                {
                    (state.callback)(event);
                }
            });
        }
        xrecord::XRecordFreeData(raw_data);
    }
}
