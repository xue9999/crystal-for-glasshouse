use std::ffi::{c_int, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::NonNull;

use libloading::Library;

use super::Window;

type Callback = unsafe extern "C" fn(*mut c_void);
type Request = unsafe extern "C" fn(*mut c_void, u64);

/// Optional instrumentation for the next SDL Wayland surface commit.
/// The sidecar is included only in instrumented webOS packages.
pub struct SurfaceAudit {
    handle: NonNull<c_void>,
    request_feedback: Request,
    poll_queue: Callback,
    close: Callback,
    _log: File,
    _library: Library,
}

impl SurfaceAudit {
    pub fn open(window: &Window, output: &Path) -> Option<Self> {
        let path = std::env::current_exe()
            .ok()?
            .with_file_name("presentation-feedback.so");
        if !path.is_file() {
            return None;
        }
        let log = File::create(output.join("presentation.jsonl")).ok()?;
        unsafe {
            let library = Library::new(path).ok()?;
            let open = *library
                .get::<unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void>(
                    b"c6h_feedback_open\0",
                )
                .ok()?;
            let request_feedback = *library.get::<Request>(b"c6h_feedback_request\0").ok()?;
            let poll_queue = *library.get::<Callback>(b"c6h_feedback_poll\0").ok()?;
            let close = *library.get::<Callback>(b"c6h_feedback_close\0").ok()?;
            Some(Self {
                handle: NonNull::new(open(window.window, log.as_raw_fd()))?,
                request_feedback,
                poll_queue,
                close,
                _log: log,
                _library: library,
            })
        }
    }

    pub fn request(&self, frame: u64) {
        unsafe { (self.request_feedback)(self.handle.as_ptr(), frame) };
    }

    pub fn poll(&self) {
        unsafe { (self.poll_queue)(self.handle.as_ptr()) };
    }
}

impl Drop for SurfaceAudit {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle.as_ptr()) };
    }
}
