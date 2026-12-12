use libloading::Library;
use serde::Serialize;
use std::ffi::{c_char, c_void, CStr};

type Handle = *mut c_void;
type Swap = unsafe extern "C" fn(Handle, Handle, *const i32, i32) -> u32;
type ErrorCode = unsafe extern "C" fn() -> i32;
type GetProc = unsafe extern "C" fn(*const c_char) -> *const c_void;

#[derive(Default, Serialize)]
pub(super) struct Support {
    khr_advertised: bool,
    ext_advertised: bool,
    selected: Option<&'static str>,
}

struct Endpoint {
    _egl: Library,
    display: Handle,
    surface: Handle,
    call: Swap,
    error: ErrorCode,
    name: &'static str,
}

impl Endpoint {
    unsafe fn open(support: &mut Support) -> Option<Self> {
        let egl = Library::new("libEGL.so.1")
            .or_else(|_| Library::new("libEGL.so"))
            .ok()?;
        let display = egl
            .get::<unsafe extern "C" fn() -> Handle>(b"eglGetCurrentDisplay\0")
            .ok()?();
        let surface = egl
            .get::<unsafe extern "C" fn(i32) -> Handle>(b"eglGetCurrentSurface\0")
            .ok()?(0x3059); // EGL_DRAW
        if display.is_null() || surface.is_null() {
            return None;
        }
        let query = egl
            .get::<unsafe extern "C" fn(Handle, i32) -> *const c_char>(b"eglQueryString\0")
            .ok()?;
        let list = query(display, 0x3055); // EGL_EXTENSIONS
        if list.is_null() {
            return None;
        }
        let extensions = CStr::from_ptr(list).to_bytes();
        let has = |name| {
            extensions
                .split(|&separator| separator == b' ')
                .any(|token| token == name)
        };
        support.khr_advertised = has(&b"EGL_KHR_swap_buffers_with_damage"[..]);
        support.ext_advertised = has(&b"EGL_EXT_swap_buffers_with_damage"[..]);
        let error = *egl.get(b"eglGetError\0").ok()?;
        let get_proc = egl.get::<GetProc>(b"eglGetProcAddress\0").ok();
        for (advertised, name, symbol) in [
            (
                support.khr_advertised,
                "KHR",
                c"eglSwapBuffersWithDamageKHR",
            ),
            (
                support.ext_advertised,
                "EXT",
                c"eglSwapBuffersWithDamageEXT",
            ),
        ] {
            if !advertised {
                continue;
            }
            let call = match egl.get::<Swap>(symbol.to_bytes_with_nul()) {
                Ok(found) => *found,
                Err(_) => {
                    let ptr = get_proc
                        .as_ref()
                        .map(|get| get(symbol.as_ptr()))
                        .unwrap_or(std::ptr::null());
                    if ptr.is_null() {
                        continue;
                    }
                    std::mem::transmute::<*const c_void, Swap>(ptr)
                }
            };
            support.selected = Some(name);
            return Some(Self {
                _egl: egl,
                display,
                surface,
                call,
                error,
                name,
            });
        }
        None
    }
}

#[derive(Serialize)]
pub(super) struct Report {
    path: &'static str,
    egl_rect_xywh: Option<[i32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    egl_error: Option<i32>,
}

pub(super) struct DamageSwap {
    pub support: Support,
    endpoint: Option<Endpoint>,
    pending: [i32; 4], // GL and EGL both use a bottom-left origin.
    first: bool,
}

impl DamageSwap {
    pub fn new() -> Self {
        let mut support = Support::default();
        let endpoint = unsafe { Endpoint::open(&mut support) };
        Self {
            support,
            endpoint,
            pending: [0; 4],
            first: true,
        }
    }

    pub fn changed(&mut self, bounds: [i32; 4]) {
        if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
            return;
        }
        let old = self.pending;
        self.pending = if old[0] >= old[2] || old[1] >= old[3] {
            bounds
        } else {
            [
                old[0].min(bounds[0]),
                old[1].min(bounds[1]),
                old[2].max(bounds[2]),
                old[3].max(bounds[3]),
            ]
        };
    }

    fn rectangle(&self, width: i32, height: i32) -> [i32; 4] {
        if self.first {
            return [0, 0, width, height];
        }
        let [left, bottom, right, top] = self.pending;
        if right > left && top > bottom {
            [left, bottom, right - left, top - bottom]
        }
        // Zero rectangles mean FULL damage in EGL. A conservative one-pixel
        // hint submits an unchanged image and still elicits presentation feedback.
        else {
            [0, 0, 1, 1]
        }
    }

    pub fn swap(&mut self, width: i32, height: i32, fallback: impl FnOnce()) -> Report {
        let rect = self.rectangle(width, height);
        self.first = false;
        self.pending = [0; 4];
        let mut error = None;
        if let Some(api) = self.endpoint.as_ref() {
            if unsafe { (api.call)(api.display, api.surface, rect.as_ptr(), 1) } != 0 {
                return Report {
                    path: api.name,
                    egl_rect_xywh: Some(rect),
                    egl_error: None,
                };
            }
            error = Some(unsafe { (api.error)() });
            self.endpoint = None;
        }
        fallback();
        Report {
            path: "SDL",
            egl_rect_xywh: None,
            egl_error: error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn damage_follows_posted_frames_and_uses_lower_left_coordinates() {
        let mut state = DamageSwap {
            support: Support::default(),
            endpoint: None,
            pending: [0; 4],
            first: true,
        };
        state.changed([50, 10, 120, 30]);
        assert_eq!(state.rectangle(1920, 1080), [0, 0, 1920, 1080]);
        let mut swaps = 0;
        assert_eq!(state.swap(1920, 1080, || swaps += 1).path, "SDL");
        assert_eq!(swaps, 1);
        assert_eq!(state.rectangle(1920, 1080), [0, 0, 1, 1]);
        state.changed([50, 10, 120, 30]);
        state.changed([70, 35, 130, 45]);
        state.changed([0; 4]);
        assert_eq!(state.rectangle(1920, 1080), [50, 10, 80, 35]);
        state.swap(1920, 1080, || swaps += 1);
        assert_eq!(state.rectangle(1920, 1080), [0, 0, 1, 1]);
    }
}
