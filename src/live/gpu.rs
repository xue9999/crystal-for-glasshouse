use std::collections::VecDeque;
use std::ffi::{c_char, CStr};

use serde::Serialize;

use crate::platform::Window;
use crate::Result;

const TIME_ELAPSED_EXT: u32 = 0x88bf;
const QUERY_COUNTER_BITS_EXT: u32 = 0x8864;
const QUERY_RESULT_EXT: u32 = 0x8866;
const QUERY_RESULT_AVAILABLE_EXT: u32 = 0x8867;
const GPU_DISJOINT_EXT: u32 = 0x8fbb;
const QUERY_COUNT: usize = 16;

type GetInteger = unsafe extern "C" fn(u32, *mut i32);
type DeleteQueries = unsafe extern "C" fn(i32, *const u32);
type BeginQuery = unsafe extern "C" fn(u32, u32);
type EndQuery = unsafe extern "C" fn(u32);
type QueryAvailable = unsafe extern "C" fn(u32, u32, *mut u32);
type QueryResult = unsafe extern "C" fn(u32, u32, *mut u64);

#[derive(Serialize)]
pub struct GpuTiming {
    pub frame: u64,
    pub elapsed_ns: u64,
}

struct Query {
    id: u32,
    frame: u64,
    valid: bool,
}

/// Keep this timer inside the lifetime of the current GLES context.
pub struct GpuTimer {
    get_integer: GetInteger,
    delete: DeleteQueries,
    begin: BeginQuery,
    end: EndQuery,
    available: QueryAvailable,
    result: QueryResult,
    ids: [u32; QUERY_COUNT],
    free: Vec<u32>,
    pending: VecDeque<Query>,
    active: Option<Query>,
}

impl GpuTimer {
    pub fn new(window: &Window) -> Result<Option<Self>> {
        macro_rules! function {
            ($symbol:literal, $kind:ty) => {{
                let address = window.get_proc_address($symbol);
                if address.is_null() {
                    return Ok(None);
                }
                unsafe { std::mem::transmute::<_, $kind>(address) }
            }};
        }
        let get_integer = function!("glGetIntegerv", GetInteger);
        let get_string = function!(
            "glGetStringi",
            unsafe extern "C" fn(u32, u32) -> *const c_char
        );
        let mut extension_count = 0;
        unsafe { get_integer(glow::NUM_EXTENSIONS, &mut extension_count) };
        let supported = (0..extension_count.max(0) as u32).any(|index| {
            let value = unsafe { get_string(glow::EXTENSIONS, index) };
            !value.is_null() && unsafe { CStr::from_ptr(value) == c"GL_EXT_disjoint_timer_query" }
        });
        if !supported {
            return Ok(None);
        }
        let generate = function!("glGenQueriesEXT", unsafe extern "C" fn(i32, *mut u32));
        let delete = function!("glDeleteQueriesEXT", DeleteQueries);
        let begin = function!("glBeginQueryEXT", BeginQuery);
        let end = function!("glEndQueryEXT", EndQuery);
        let get_query = function!("glGetQueryivEXT", unsafe extern "C" fn(u32, u32, *mut i32));
        let available = function!("glGetQueryObjectuivEXT", QueryAvailable);
        let result = function!("glGetQueryObjectui64vEXT", QueryResult);
        let get_error = function!("glGetError", unsafe extern "C" fn() -> u32);
        let mut counter_bits = 0;
        unsafe { get_query(TIME_ELAPSED_EXT, QUERY_COUNTER_BITS_EXT, &mut counter_bits) };
        if counter_bits <= 0 {
            return Ok(None);
        }
        let mut ids = [0; QUERY_COUNT];
        unsafe { generate(ids.len() as i32, ids.as_mut_ptr()) };
        let error = unsafe { get_error() };
        if ids.contains(&0) || error != glow::NO_ERROR {
            unsafe { delete(ids.len() as i32, ids.as_ptr()) };
            return Err(
                format!("GLES GPU timing query allocation failed (GL 0x{error:04x})").into(),
            );
        }
        // A disjoint flag from work before timing started must not poison the first query.
        let mut disjoint = 0;
        unsafe { get_integer(GPU_DISJOINT_EXT, &mut disjoint) };
        Ok(Some(Self {
            get_integer,
            delete,
            begin,
            end,
            available,
            result,
            ids,
            free: ids.into(),
            pending: VecDeque::with_capacity(QUERY_COUNT),
            active: None,
        }))
    }

    /// False means the GPU still holds every query slot around in-flight work.
    pub fn begin(&mut self, frame: u64) -> bool {
        debug_assert!(self.active.is_none());
        let Some(id) = self.free.pop() else {
            return false;
        };
        unsafe { (self.begin)(TIME_ELAPSED_EXT, id) };
        self.active = Some(Query {
            id,
            frame,
            valid: true,
        });
        true
    }

    pub fn end(&mut self) {
        if let Some(query) = self.active.take() {
            unsafe { (self.end)(TIME_ELAPSED_EXT) };
            self.pending.push_back(query);
        }
    }

    pub fn poll(&mut self, out: &mut Vec<GpuTiming>) {
        debug_assert!(self.active.is_none());
        let mut checked_disjoint = false;
        while let Some(query) = self.pending.front() {
            let mut ready = 0;
            unsafe { (self.available)(query.id, QUERY_RESULT_AVAILABLE_EXT, &mut ready) };
            if ready == 0 {
                return;
            }
            if !checked_disjoint {
                let mut disjoint = 0;
                unsafe { (self.get_integer)(GPU_DISJOINT_EXT, &mut disjoint) };
                checked_disjoint = true;
                if disjoint != 0 {
                    // Pending work may have crossed the disjoint even if it is still in flight.
                    for query in &mut self.pending {
                        query.valid = false;
                    }
                }
            }
            let query = self.pending.pop_front().unwrap();
            if query.valid {
                let mut elapsed_ns = 0;
                unsafe { (self.result)(query.id, QUERY_RESULT_EXT, &mut elapsed_ns) };
                if elapsed_ns > 0 {
                    out.push(GpuTiming {
                        frame: query.frame,
                        elapsed_ns,
                    });
                }
            }
            self.free.push(query.id);
        }
    }
}

impl Drop for GpuTimer {
    fn drop(&mut self) {
        self.end();
        unsafe { (self.delete)(self.ids.len() as i32, self.ids.as_ptr()) };
    }
}
