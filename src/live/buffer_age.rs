use libloading::Library;
use std::ffi::{c_void, CStr};

type Handle = *mut c_void;
type QuerySurface = unsafe extern "C" fn(Handle, Handle, i32, *mut i32) -> u32;

/// Querying the current back buffer lets the driver wait for a drawable before motion sampling.
/// The presenter repaints the complete buffer even when EGL reports a positive age.
pub(super) struct BufferAge {
    _egl: Library,
    display: Handle,
    surface: Handle,
    query: QuerySurface,
}

impl BufferAge {
    pub fn new() -> Option<Self> {
        unsafe {
            let egl = Library::new("libEGL.so.1")
                .or_else(|_| Library::new("libEGL.so"))
                .ok()?;
            let display = egl
                .get::<unsafe extern "C" fn() -> Handle>(b"eglGetCurrentDisplay\0")
                .ok()?();
            let surface = egl
                .get::<unsafe extern "C" fn(i32) -> Handle>(b"eglGetCurrentSurface\0")
                .ok()?(0x3059); // EGL_DRAW
            let extensions = egl
                .get::<unsafe extern "C" fn(Handle, i32) -> *const i8>(b"eglQueryString\0")
                .ok()?(display, 0x3055);
            if display.is_null() || surface.is_null() || extensions.is_null() {
                return None;
            }
            if !CStr::from_ptr(extensions.cast())
                .to_bytes()
                .split(|&b| b == b' ')
                .any(|token| token == b"EGL_EXT_buffer_age" || token == b"EGL_KHR_partial_update")
            {
                return None;
            }
            let query = *egl.get(b"eglQuerySurface\0").ok()?;
            Some(Self {
                _egl: egl,
                display,
                surface,
                query,
            })
        }
    }

    pub fn read(&self) -> u32 {
        let mut age = 0;
        if unsafe { (self.query)(self.display, self.surface, 0x313D, &mut age) } != 0 {
            age.max(0) as u32
        } else {
            0
        }
    }
}
