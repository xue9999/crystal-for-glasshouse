use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

pub mod feedback;
pub mod frame_callback;
mod lifecycle;

const SDL_INIT_VIDEO: u32 = 0x20;
const SDL_INIT_EVENTS: u32 = 0x4000;
const SDL_WINDOW_FULLSCREEN: u32 = 1;
const SDL_WINDOW_OPENGL: u32 = 2;
const SDL_WINDOW_SHOWN: u32 = 4;
const SDL_QUIT: u32 = 0x100;
const SDL_WINDOWEVENT: u32 = 0x200;
const SDL_WINDOWEVENT_LEAVE: u8 = 11;
const SDL_WINDOWEVENT_FOCUS_LOST: u8 = 13;
const SDL_WINDOWEVENT_CLOSE: u8 = 14;
const SDL_KEYDOWN: u32 = 0x300;
const SDL_MOUSEMOTION: u32 = 0x400;
const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
const SDL_MOUSEBUTTONUP: u32 = 0x402;
const SDL_MOUSEWHEEL: u32 = 0x403;
const SDL_MOUSEWHEEL_FLIPPED: i32 = 1;
const SDL_BUTTON_LEFT: u8 = 1;
const SDL_TOUCH_MOUSEID: u32 = u32::MAX;
const SDLK_AC_BACK: i32 = 0x4000_010e;
const SDL_SCANCODE_MASK: i32 = 1 << 30;
const SDL_SCANCODE_RETURN: i32 = 40;
const SDL_SCANCODE_KP_ENTER: i32 = 88;
const SDL_SCANCODE_RIGHT: i32 = 79;
const SDL_SCANCODE_LEFT: i32 = 80;
const SDL_SCANCODE_DOWN: i32 = 81;
const SDL_SCANCODE_UP: i32 = 82;
const SDL_WEBOS_SCANCODE_CURSOR_HIDE: i32 = 485;
const SDLK_RIGHT: i32 = SDL_SCANCODE_MASK | SDL_SCANCODE_RIGHT;
const SDLK_LEFT: i32 = SDL_SCANCODE_MASK | SDL_SCANCODE_LEFT;
const SDLK_DOWN: i32 = SDL_SCANCODE_MASK | SDL_SCANCODE_DOWN;
const SDLK_UP: i32 = SDL_SCANCODE_MASK | SDL_SCANCODE_UP;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlKey {
    Quit,
    Select,
    Right,
    Left,
    Down,
    Up,
}

fn control_key(scan: i32, key: i32) -> Option<ControlKey> {
    match (scan, key) {
        (482, _) | (_, 8 | 27 | SDLK_AC_BACK) => Some(ControlKey::Quit),
        (SDL_SCANCODE_RETURN | SDL_SCANCODE_KP_ENTER, _) | (_, 13) => Some(ControlKey::Select),
        (SDL_SCANCODE_RIGHT, _) | (_, SDLK_RIGHT) => Some(ControlKey::Right),
        (SDL_SCANCODE_LEFT, _) | (_, SDLK_LEFT) => Some(ControlKey::Left),
        (SDL_SCANCODE_DOWN, _) | (_, SDLK_DOWN) => Some(ControlKey::Down),
        (SDL_SCANCODE_UP, _) | (_, SDLK_UP) => Some(ControlKey::Up),
        _ => None,
    }
}

fn keyboard_fields(event: &[u8], webos: bool) -> (i32, i32, u8) {
    let standard_scan = i32::from_ne_bytes(event[16..20].try_into().unwrap());
    let next_field = i32::from_ne_bytes(event[20..24].try_into().unwrap());
    // The C6H's SDL puts the key state and repeat together before a shifted keysym.
    // Its stock right/left events carry scan codes 79 and 80 at offset 20.
    let shifted_keysym = webos && event[16] == 1 && standard_scan > 512;
    if shifted_keysym {
        (
            next_field,
            i32::from_ne_bytes(event[24..28].try_into().unwrap()),
            event[17],
        )
    } else {
        (standard_scan, next_field, event[13])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveInput {
    Key(ControlKey),
    PointerMove {
        position: [i32; 2],
        held: bool,
        timestamp_ms: u32,
    },
    PointerButton {
        position: [i32; 2],
        pressed: bool,
    },
    PointerWheel(ControlKey),
    PointerLeave,
}

fn keyboard_input(event: &[u8], webos: bool, live: bool) -> Option<LiveInput> {
    let (scan, key, repeat) = keyboard_fields(event, webos);
    if live && webos && scan == SDL_WEBOS_SCANCODE_CURSOR_HIDE {
        return Some(LiveInput::PointerLeave);
    }
    control_key(scan, key)
        .filter(|key| live || *key != ControlKey::Select)
        .filter(|key| {
            repeat == 0 || *key == ControlKey::Quit || (live && *key != ControlKey::Select)
        })
        .map(LiveInput::Key)
}

fn pointer_input(event_type: u32, event: &[u8]) -> Option<LiveInput> {
    if event_type == SDL_WINDOWEVENT && event[12] == SDL_WINDOWEVENT_LEAVE {
        return Some(LiveInput::PointerLeave);
    }
    // Both SDL2 variants use the standard mouse layout. Ignore emulated touches.
    let read = |offset| i32::from_ne_bytes(event[offset..offset + 4].try_into().unwrap());
    if read(12) as u32 == SDL_TOUCH_MOUSEID {
        return None;
    }
    let position = [read(20), read(24)];
    match event_type {
        SDL_MOUSEMOTION => Some(LiveInput::PointerMove {
            position,
            held: read(16) & 1 != 0,
            timestamp_ms: read(4) as u32,
        }),
        SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP if event[16] == SDL_BUTTON_LEFT => {
            Some(LiveInput::PointerButton {
                position,
                pressed: event_type == SDL_MOUSEBUTTONDOWN,
            })
        }
        SDL_MOUSEWHEEL => {
            let (horizontal, vertical) = (read(16), read(20));
            let forward = if horizontal.unsigned_abs() > vertical.unsigned_abs() {
                horizontal.signum()
            } else {
                -vertical.signum()
            };
            if forward == 0 {
                return None;
            }
            let flipped = read(24) == SDL_MOUSEWHEEL_FLIPPED;
            let key = if (forward > 0) ^ flipped {
                ControlKey::Right
            } else {
                ControlKey::Left
            };
            Some(LiveInput::PointerWheel(key))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_standard_and_c6h_directional_events() {
        let mut standard = [0u8; 64];
        standard[16..20].copy_from_slice(&SDL_SCANCODE_RIGHT.to_ne_bytes());
        standard[20..24].copy_from_slice(&SDLK_RIGHT.to_ne_bytes());
        assert_eq!(
            keyboard_input(&standard, false, false),
            Some(LiveInput::Key(ControlKey::Right))
        );
        assert_eq!(
            keyboard_input(&standard, true, false),
            Some(LiveInput::Key(ControlKey::Right))
        );

        let mut c6h = [0u8; 64];
        c6h[16..20].copy_from_slice(&38600705_i32.to_ne_bytes());
        c6h[20..24].copy_from_slice(&SDL_SCANCODE_LEFT.to_ne_bytes());
        assert_eq!(
            keyboard_input(&c6h, true, false),
            Some(LiveInput::Key(ControlKey::Left))
        );
        assert_eq!(keyboard_input(&c6h, false, false), None);
        c6h[17] = 1;
        assert_eq!(keyboard_input(&c6h, true, false), None);
        assert_eq!(
            keyboard_input(&c6h, true, true),
            Some(LiveInput::Key(ControlKey::Left))
        );
    }

    #[test]
    fn reads_mouse_motion_and_primary_click_in_window_coordinates() {
        let mut event = [0u8; 64];
        event[4..8].copy_from_slice(&u32::MAX.to_ne_bytes());
        event[20..24].copy_from_slice(&692_i32.to_ne_bytes());
        event[24..28].copy_from_slice(&829_i32.to_ne_bytes());
        assert_eq!(
            pointer_input(SDL_MOUSEMOTION, &event),
            Some(LiveInput::PointerMove {
                position: [692, 829],
                held: false,
                timestamp_ms: u32::MAX,
            })
        );
        event[16] = SDL_BUTTON_LEFT;
        assert_eq!(
            pointer_input(SDL_MOUSEMOTION, &event),
            Some(LiveInput::PointerMove {
                position: [692, 829],
                held: true,
                timestamp_ms: u32::MAX,
            })
        );
        assert_eq!(
            pointer_input(SDL_MOUSEBUTTONDOWN, &event),
            Some(LiveInput::PointerButton {
                position: [692, 829],
                pressed: true
            })
        );
        assert_eq!(
            pointer_input(SDL_MOUSEBUTTONUP, &event),
            Some(LiveInput::PointerButton {
                position: [692, 829],
                pressed: false
            })
        );
        event[16] = 3;
        assert_eq!(pointer_input(SDL_MOUSEBUTTONUP, &event), None);
        event[16] = SDL_BUTTON_LEFT;
        event[12..16].copy_from_slice(&SDL_TOUCH_MOUSEID.to_ne_bytes());
        assert_eq!(pointer_input(SDL_MOUSEBUTTONUP, &event), None);
    }

    #[test]
    fn held_confirm_does_not_repeat() {
        let mut event = [0u8; 64];
        event[16..20].copy_from_slice(&SDL_SCANCODE_RETURN.to_ne_bytes());
        assert_eq!(
            keyboard_input(&event, false, true),
            Some(LiveInput::Key(ControlKey::Select))
        );
        assert_eq!(keyboard_input(&event, false, false), None);
        event[13] = 1;
        assert_eq!(keyboard_input(&event, false, true), None);
    }

    #[test]
    fn wheel_down_advances_home_and_respects_the_reported_direction() {
        let mut event = [0u8; 64];
        assert_eq!(pointer_input(SDL_MOUSEWHEEL, &event), None);
        event[20..24].copy_from_slice(&(-1_i32).to_ne_bytes());
        assert_eq!(
            pointer_input(SDL_MOUSEWHEEL, &event),
            Some(LiveInput::PointerWheel(ControlKey::Right))
        );
        event[24..28].copy_from_slice(&SDL_MOUSEWHEEL_FLIPPED.to_ne_bytes());
        assert_eq!(
            pointer_input(SDL_MOUSEWHEEL, &event),
            Some(LiveInput::PointerWheel(ControlKey::Left))
        );
        event[16..20].copy_from_slice(&(-2_i32).to_ne_bytes());
        assert_eq!(
            pointer_input(SDL_MOUSEWHEEL, &event),
            Some(LiveInput::PointerWheel(ControlKey::Right))
        );
    }
}

const SDL_GL_RED_SIZE: i32 = 0;
const SDL_GL_GREEN_SIZE: i32 = 1;
const SDL_GL_BLUE_SIZE: i32 = 2;
const SDL_GL_ALPHA_SIZE: i32 = 3;
const SDL_GL_DOUBLEBUFFER: i32 = 5;
const SDL_GL_DEPTH_SIZE: i32 = 6;
const SDL_GL_STENCIL_SIZE: i32 = 7;
const SDL_GL_CONTEXT_MAJOR_VERSION: i32 = 17;
const SDL_GL_CONTEXT_MINOR_VERSION: i32 = 18;
const SDL_GL_CONTEXT_PROFILE_MASK: i32 = 21;
const SDL_GL_CONTEXT_PROFILE_ES: i32 = 4;

const WEBOS_TARGET: bool = cfg!(all(target_os = "linux", target_arch = "arm"));

struct Sdl {
    _library: Library,
    init: unsafe extern "C" fn(u32) -> c_int,
    quit: unsafe extern "C" fn(),
    get_error: unsafe extern "C" fn() -> *const c_char,
    get_current_video_driver: unsafe extern "C" fn() -> *const c_char,
    set_hint: unsafe extern "C" fn(*const c_char, *const c_char) -> c_int,
    gl_set_attribute: unsafe extern "C" fn(c_int, c_int) -> c_int,
    create_window:
        unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void,
    destroy_window: unsafe extern "C" fn(*mut c_void),
    gl_create_context: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    gl_delete_context: unsafe extern "C" fn(*mut c_void),
    gl_get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
    get_window_size: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int),
    gl_get_drawable_size: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int),
    gl_set_swap_interval: unsafe extern "C" fn(c_int) -> c_int,
    gl_get_swap_interval: unsafe extern "C" fn() -> c_int,
    gl_swap_window: unsafe extern "C" fn(*mut c_void),
    poll_event: unsafe extern "C" fn(*mut c_void) -> c_int,
}

impl Sdl {
    fn open() -> Result<Self, String> {
        let names = if cfg!(target_os = "macos") {
            &["libSDL2-2.0.0.dylib", "libSDL2.dylib"][..]
        } else {
            &["libSDL2-2.0.so.0", "libSDL2.so"][..]
        };
        let library = if let Some(path) = std::env::var_os("LIQUID_GLASS_SDL2") {
            unsafe { Library::new(path) }.map_err(|error| error.to_string())?
        } else {
            names
                .iter()
                .find_map(|name| unsafe { Library::new(name) }.ok())
                .ok_or_else(|| format!("could not load SDL2 ({})", names.join(", ")))?
        };
        // These are public SDL2 symbols. Keep the library alive with their pointers.
        macro_rules! symbol {
            ($name:literal) => {
                *unsafe { library.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|error| format!("{}: {error}", $name))?
            };
        }
        Ok(Self {
            init: symbol!("SDL_Init"),
            quit: symbol!("SDL_Quit"),
            get_error: symbol!("SDL_GetError"),
            get_current_video_driver: symbol!("SDL_GetCurrentVideoDriver"),
            set_hint: symbol!("SDL_SetHint"),
            gl_set_attribute: symbol!("SDL_GL_SetAttribute"),
            create_window: symbol!("SDL_CreateWindow"),
            destroy_window: symbol!("SDL_DestroyWindow"),
            gl_create_context: symbol!("SDL_GL_CreateContext"),
            gl_delete_context: symbol!("SDL_GL_DeleteContext"),
            gl_get_proc_address: symbol!("SDL_GL_GetProcAddress"),
            get_window_size: symbol!("SDL_GetWindowSize"),
            gl_get_drawable_size: symbol!("SDL_GL_GetDrawableSize"),
            gl_set_swap_interval: symbol!("SDL_GL_SetSwapInterval"),
            gl_get_swap_interval: symbol!("SDL_GL_GetSwapInterval"),
            gl_swap_window: symbol!("SDL_GL_SwapWindow"),
            poll_event: symbol!("SDL_PollEvent"),
            _library: library,
        })
    }

    fn error(&self, operation: &str) -> String {
        let error = unsafe { (self.get_error)() };
        if error.is_null() {
            return operation.to_owned();
        }
        let error = unsafe { CStr::from_ptr(error) };
        format!("{operation}: {}", error.to_string_lossy())
    }
}

pub struct Window {
    sdl: Sdl,
    window: *mut c_void,
    context: *mut c_void,
    swap_interval_request_accepted: bool,
    lifecycle: Option<lifecycle::Registration>,
    lifecycle_failure: Option<String>,
}

impl Window {
    pub fn new(width: u32, height: u32, manifest: &std::path::Path) -> Result<Self, String> {
        let (width, height) = (
            i32::try_from(width).map_err(|_| "invalid window width")?,
            i32::try_from(height).map_err(|_| "invalid window height")?,
        );
        if width == 0 || height == 0 {
            return Err("window dimensions must be positive".into());
        }
        if WEBOS_TARGET {
            if std::env::var_os("EGL_PLATFORM").is_none() {
                std::env::set_var("EGL_PLATFORM", "wayland");
            }
            if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
                std::env::set_var("XDG_RUNTIME_DIR", "/tmp/xdg");
            }
        }

        let managed_launch = WEBOS_TARGET
            && std::env::args()
                .nth(1)
                .is_some_and(|argument| argument.starts_with('{'));
        let (lifecycle, lifecycle_failure) = if managed_launch {
            match lifecycle::Registration::register(manifest) {
                Ok(lifecycle) => (Some(lifecycle), None),
                Err(message) => (None, Some(message)),
            }
        } else {
            (None, None)
        };
        let sdl = Sdl::open()?;
        unsafe {
            if WEBOS_TARGET {
                (sdl.set_hint)(
                    c"SDL_WEBOS_ACCESS_POLICY_KEYS_BACK".as_ptr(),
                    c"true".as_ptr(),
                );
            }
            if (sdl.init)(SDL_INIT_VIDEO | SDL_INIT_EVENTS) != 0 {
                return Err(sdl.error("SDL_Init"));
            }
            let mut window = Self {
                sdl,
                window: ptr::null_mut(),
                context: ptr::null_mut(),
                swap_interval_request_accepted: false,
                lifecycle,
                lifecycle_failure,
            };
            for (attribute, value) in [
                (SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES),
                (SDL_GL_CONTEXT_MAJOR_VERSION, 3),
                (SDL_GL_CONTEXT_MINOR_VERSION, 0),
                (SDL_GL_RED_SIZE, 8),
                (SDL_GL_GREEN_SIZE, 8),
                (SDL_GL_BLUE_SIZE, 8),
                (SDL_GL_ALPHA_SIZE, 8),
                (SDL_GL_DOUBLEBUFFER, 1),
                (SDL_GL_DEPTH_SIZE, 0),
                (SDL_GL_STENCIL_SIZE, 0),
            ] {
                if (window.sdl.gl_set_attribute)(attribute, value) != 0 {
                    return Err(window
                        .sdl
                        .error(&format!("SDL_GL_SetAttribute({attribute}, {value})")));
                }
            }

            let mut flags = SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN;
            if WEBOS_TARGET {
                flags |= SDL_WINDOW_FULLSCREEN;
            }
            window.window =
                (window.sdl.create_window)(c"Crystal Preview".as_ptr(), 0, 0, width, height, flags);
            if window.window.is_null() {
                return Err(window.sdl.error("SDL_CreateWindow"));
            }
            window.context = (window.sdl.gl_create_context)(window.window);
            if window.context.is_null() {
                return Err(window.sdl.error("SDL_GL_CreateContext (OpenGL ES 3.0)"));
            }
            window.swap_interval_request_accepted = (window.sdl.gl_set_swap_interval)(1) == 0;
            if window.drawable_size().0 == 0 || window.drawable_size().1 == 0 {
                return Err(window.sdl.error("SDL_GL_GetDrawableSize"));
            }
            Ok(window)
        }
    }

    pub fn get_proc_address(&self, name: &str) -> *const c_void {
        CString::new(name)
            .map(|name| unsafe { (self.sdl.gl_get_proc_address)(name.as_ptr()) })
            .unwrap_or(ptr::null())
    }

    pub fn declare_opaque(&self) -> Option<serde_json::Value> {
        type Declare = unsafe extern "C" fn(*mut std::ffi::c_void, *mut i32) -> i32;
        let path = std::env::current_exe()
            .ok()?
            .with_file_name("frame-callback.so");
        let library = unsafe { libloading::Library::new(path) }.ok()?;
        let mut values = [-1_i32; 13];
        let result = unsafe {
            library.get::<Declare>(b"c6h_window_opaque\0").ok()?(self.window, values.as_mut_ptr())
        };
        Some(serde_json::json!({
            "result": result, "logical_size": &values[0..2], "drawable_size": &values[2..4],
            "egl_rgba_bits": &values[4..8], "egl_native_visual_id": values[8], "egl_buffer_bits": values[9],
            "egl_config_id": values[10], "sdl_alpha_bits": values[11], "wl_surface_id": values[12]
        }))
    }

    pub fn drawable_size(&self) -> (u32, u32) {
        let (mut width, mut height) = (0, 0);
        unsafe { (self.sdl.gl_get_drawable_size)(self.window, &mut width, &mut height) };
        (width.max(0) as u32, height.max(0) as u32)
    }

    pub fn logical_size(&self) -> (u32, u32) {
        let (mut width, mut height) = (0, 0);
        unsafe { (self.sdl.get_window_size)(self.window, &mut width, &mut height) };
        (width.max(0) as u32, height.max(0) as u32)
    }

    pub fn video_driver(&self) -> String {
        let driver = unsafe { (self.sdl.get_current_video_driver)() };
        if driver.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(driver) }
            .to_string_lossy()
            .into_owned()
    }

    /// Whether SDL accepted the request for a swap interval of one refresh.
    pub fn swap_interval_request_accepted(&self) -> bool {
        self.swap_interval_request_accepted
    }

    pub fn swap_interval(&self) -> i32 {
        unsafe { (self.sdl.gl_get_swap_interval)() }
    }

    pub fn swap(&self) {
        unsafe { (self.sdl.gl_swap_window)(self.window) };
    }

    pub fn lifecycle_status(&self) -> &str {
        match (&self.lifecycle, &self.lifecycle_failure) {
            (Some(lifecycle), _) => lifecycle.status(),
            (_, Some(message)) => message,
            _ => "standalone",
        }
    }

    pub fn quit_requested(&self) -> bool {
        self.poll_controls().contains(&ControlKey::Quit)
    }

    pub fn poll_controls(&self) -> Vec<ControlKey> {
        let mut controls = Vec::new();
        self.poll_events(false, |input| {
            if let LiveInput::Key(key) = input {
                controls.push(key);
            }
        });
        controls
    }

    pub fn poll_live_input(&self) -> Vec<LiveInput> {
        let mut events = Vec::new();
        self.poll_events(true, |input| events.push(input));
        events
    }

    fn poll_events(&self, live: bool, mut receive: impl FnMut(LiveInput)) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.pump();
        }
        // SDL_Event is a union. Provide an aligned buffer for both SDL layouts
        // and read only the fields used for window, keyboard and pointer events.
        let mut event = [0u64; 8];
        while unsafe { (self.sdl.poll_event)(event.as_mut_ptr().cast()) } == 1 {
            let bytes = unsafe { std::slice::from_raw_parts(event.as_ptr().cast::<u8>(), 64) };
            let event_type = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
            if event_type == SDL_QUIT
                || (event_type == SDL_WINDOWEVENT && bytes[12] == SDL_WINDOWEVENT_CLOSE)
                || (WEBOS_TARGET
                    && live
                    && event_type == SDL_WINDOWEVENT
                    && bytes[12] == SDL_WINDOWEVENT_FOCUS_LOST)
            {
                receive(LiveInput::Key(ControlKey::Quit));
                break;
            }
            let input = match event_type {
                SDL_KEYDOWN => keyboard_input(bytes, WEBOS_TARGET, live),
                _ if live => pointer_input(event_type, bytes),
                _ => None,
            };
            if let Some(input) = input {
                receive(input);
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_null() {
                (self.sdl.gl_delete_context)(self.context);
            }
            if !self.window.is_null() {
                (self.sdl.destroy_window)(self.window);
            }
            (self.sdl.quit)();
        }
    }
}
