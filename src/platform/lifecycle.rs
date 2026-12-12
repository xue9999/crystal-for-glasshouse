use libloading::Library;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

#[repr(C)]
struct BusError {
    code: c_int,
    message: *mut c_char,
    file: *const c_char,
    line: c_int,
    function: *const c_char,
    padding: *mut c_void,
    magic: c_ulong,
}

type ReplyFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> bool;
type GetPayload = unsafe extern "C" fn(*mut c_void) -> *const c_char;

struct Reply {
    get_payload: GetPayload,
    message: Option<String>,
}

unsafe extern "C" fn receive(
    _handle: *mut c_void,
    message: *mut c_void,
    context: *mut c_void,
) -> bool {
    let reply = unsafe { &mut *context.cast::<Reply>() };
    if reply.message.is_none() {
        let payload = unsafe { (reply.get_payload)(message) };
        if !payload.is_null() {
            reply.message = Some(
                unsafe { CStr::from_ptr(payload) }
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    true
}

pub struct Registration {
    _luna: Library,
    _glib: Library,
    unregister: unsafe extern "C" fn(*mut c_void, *mut BusError) -> bool,
    unref: unsafe extern "C" fn(*mut c_void),
    iteration: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    handle: *mut c_void,
    context: *mut c_void,
    reply: Box<UnsafeCell<Reply>>,
}

impl Registration {
    pub fn register(manifest: &Path) -> Result<Self, String> {
        let contents = std::fs::read(manifest).map_err(|error| error.to_string())?;
        let metadata: serde_json::Value =
            serde_json::from_slice(&contents).map_err(|error| error.to_string())?;
        let app_id = metadata["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("application manifest has no ID")?;
        let app_id = CString::new(app_id).map_err(|error| error.to_string())?;
        let luna =
            unsafe { Library::new("libluna-service2.so.3") }.map_err(|error| error.to_string())?;
        let glib =
            unsafe { Library::new("libglib-2.0.so.0") }.map_err(|error| error.to_string())?;
        macro_rules! symbol {
            ($library:ident, $name:literal) => {
                *unsafe { $library.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|error| format!("{}: {error}", $name))?
            };
        }
        let register: unsafe extern "C" fn(*const c_char, *mut *mut c_void, *mut BusError) -> bool =
            symbol!(luna, "LSRegister");
        let attach: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut BusError) -> bool =
            symbol!(luna, "LSGmainContextAttach");
        let call: unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const c_char,
            ReplyFn,
            *mut c_void,
            *mut c_ulong,
            *mut BusError,
        ) -> bool = symbol!(luna, "LSCall");
        let init_error: unsafe extern "C" fn(*mut BusError) -> bool = symbol!(luna, "LSErrorInit");
        let free_error: unsafe extern "C" fn(*mut BusError) = symbol!(luna, "LSErrorFree");
        let context_new: unsafe extern "C" fn() -> *mut c_void =
            symbol!(glib, "g_main_context_new");
        let mut registration = Self {
            unregister: symbol!(luna, "LSUnregister"),
            unref: symbol!(glib, "g_main_context_unref"),
            iteration: symbol!(glib, "g_main_context_iteration"),
            reply: Box::new(UnsafeCell::new(Reply {
                get_payload: symbol!(luna, "LSMessageGetPayload"),
                message: None,
            })),
            handle: ptr::null_mut(),
            context: unsafe { context_new() },
            _luna: luna,
            _glib: glib,
        };
        let request = |name, action: &mut dyn FnMut(&mut BusError) -> bool| {
            let mut error = std::mem::MaybeUninit::uninit();
            unsafe { init_error(error.as_mut_ptr()) };
            let mut error = unsafe { error.assume_init() };
            let result = if action(&mut error) {
                Ok(())
            } else if error.message.is_null() {
                Err(format!("{name}: LS2 error {}", error.code))
            } else {
                let message = unsafe { CStr::from_ptr(error.message) }.to_string_lossy();
                Err(format!("{name}: {message}"))
            };
            unsafe { free_error(&mut error) };
            result
        };
        request("LSRegister", &mut |error| unsafe {
            register(app_id.as_ptr(), &mut registration.handle, error)
        })?;
        request("LSGmainContextAttach", &mut |error| unsafe {
            attach(registration.handle, registration.context, error)
        })?;
        let mut token = 0;
        request("registerApp", &mut |error| unsafe {
            call(
                registration.handle,
                c"luna://com.webos.applicationManager/registerApp".as_ptr(),
                c"{}".as_ptr(),
                receive,
                registration.reply.get().cast(),
                &mut token,
                error,
            )
        })?;

        let deadline = Instant::now() + Duration::from_millis(800);
        while registration.reply().is_none() && Instant::now() < deadline {
            registration.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(message) = registration.reply() {
            let response: serde_json::Value =
                serde_json::from_str(message).map_err(|error| error.to_string())?;
            if response["returnValue"].as_bool() == Some(false) {
                return Err(format!("registerApp rejected: {}", response["errorText"]));
            }
        }
        Ok(registration)
    }

    fn reply(&self) -> Option<&str> {
        // The GLib context dispatch runs on this thread. Callers drop this
        // reference before pumping the next event.
        unsafe { (*self.reply.get()).message.as_deref() }
    }

    pub fn status(&self) -> &'static str {
        if self.reply().is_some() {
            "acknowledged"
        } else {
            "reply pending"
        }
    }

    pub fn pump(&self) {
        unsafe { (self.iteration)(self.context, 0) };
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                (self.unregister)(self.handle, ptr::null_mut());
            }
            if !self.context.is_null() {
                (self.unref)(self.context);
            }
        }
    }
}
