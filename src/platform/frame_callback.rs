use std::ffi::{c_int, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::NonNull;

use libloading::Library;

use super::Window;

type Callback = unsafe extern "C" fn(*mut c_void);
type Request = unsafe extern "C" fn(*mut c_void, u64);
type Poll = unsafe extern "C" fn(*mut c_void) -> c_int;

pub struct FrameCallback {
    handle: NonNull<c_void>,
    request: Request,
    poll: Poll,
    close: Callback,
    _log: File,
    _library: Library,
}

impl FrameCallback {
    pub fn open(window: &Window, output: &Path) -> Option<Self> {
        let path = std::env::current_exe()
            .ok()?
            .with_file_name("frame-callback.so");
        if !path.is_file() {
            return None;
        }
        let log = File::create(output.join("frame-callback.jsonl")).ok()?;
        unsafe {
            let library = Library::new(path).ok()?;
            let open = *library
                .get::<unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void>(
                    b"c6h_callback_open\0",
                )
                .ok()?;
            let request = *library.get::<Request>(b"c6h_callback_request\0").ok()?;
            let poll = *library.get::<Poll>(b"c6h_callback_poll\0").ok()?;
            let close = *library.get::<Callback>(b"c6h_callback_close\0").ok()?;
            Some(Self {
                handle: NonNull::new(open(window.window, log.as_raw_fd()))?,
                request,
                poll,
                close,
                _log: log,
                _library: library,
            })
        }
    }

    pub fn request(&self, frame: u64) {
        unsafe { (self.request)(self.handle.as_ptr(), frame) };
    }

    pub fn ready(&self) -> Option<bool> {
        match unsafe { (self.poll)(self.handle.as_ptr()) } {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }
}

impl Drop for FrameCallback {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle.as_ptr()) };
    }
}
