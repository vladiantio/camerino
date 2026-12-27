use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr;

#[repr(C)]
pub struct CamerinoPulseRec {
    _private: [u8; 0],
}

#[repr(C)]
pub struct CamerinoPulsePlay {
    _private: [u8; 0],
}

type CCb = extern "C" fn(*mut c_void, *const f32, c_int);

extern "C" {
    fn camerino_pulse_record_start(
        source: *const c_char,
        rate: c_int,
        channels: c_int,
        cb: Option<CCb>,
        user: *mut c_void,
    ) -> *mut CamerinoPulseRec;
    fn camerino_pulse_record_stop(rec: *mut CamerinoPulseRec);
    fn camerino_pulse_play_start(
        sink: *const c_char,
        rate: c_int,
        channels: c_int,
    ) -> *mut CamerinoPulsePlay;
    fn camerino_pulse_play_write(play: *mut CamerinoPulsePlay, samples: *const f32, frames: c_int);
    fn camerino_pulse_play_stop(play: *mut CamerinoPulsePlay);
}

type RecClosure = Box<dyn Fn(&[f32]) + Send + 'static>;

extern "C" fn rec_trampoline(user: *mut c_void, samples: *const f32, frames: c_int) {
    if user.is_null() || samples.is_null() || frames <= 0 {
        return;
    }
    unsafe {
        let cb = &*(user as *const RecClosure);
        let slice = std::slice::from_raw_parts(samples, (frames as usize) * 2);
        cb(slice);
    }
}

pub struct PulseRecorder {
    ptr: *mut CamerinoPulseRec,
    user: *mut RecClosure,
}

// The underlying C recorder is used from its own thread; the closure is Send.
unsafe impl Send for PulseRecorder {}

impl PulseRecorder {
    pub fn start<F>(source: Option<&str>, rate: u32, callback: F) -> Option<Self>
    where
        F: Fn(&[f32]) + Send + 'static,
    {
        let c_source = source.and_then(|s| CString::new(s).ok());
        let user: *mut RecClosure = Box::into_raw(Box::new(Box::new(callback)));
        let ptr = unsafe {
            camerino_pulse_record_start(
                c_source.as_ref().map(|s| s.as_ptr()).unwrap_or(ptr::null()),
                rate as c_int,
                2,
                Some(rec_trampoline),
                user as *mut c_void,
            )
        };
        if ptr.is_null() {
            unsafe {
                drop(Box::from_raw(user));
            }
            return None;
        }
        Some(Self { ptr, user })
    }

    pub fn stop(mut self) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_pulse_record_stop(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
        if !self.user.is_null() {
            unsafe {
                drop(Box::from_raw(self.user));
            }
            self.user = ptr::null_mut();
        }
    }
}

impl Drop for PulseRecorder {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_pulse_record_stop(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
        if !self.user.is_null() {
            unsafe {
                drop(Box::from_raw(self.user));
            }
            self.user = ptr::null_mut();
        }
    }
}

pub struct PulsePlayer {
    ptr: *mut CamerinoPulsePlay,
}

unsafe impl Send for PulsePlayer {}

impl PulsePlayer {
    pub fn start(sink: Option<&str>, rate: u32) -> Option<Self> {
        let c_sink = sink.and_then(|s| CString::new(s).ok());
        let ptr = unsafe {
            camerino_pulse_play_start(
                c_sink.as_ref().map(|s| s.as_ptr()).unwrap_or(ptr::null()),
                rate as c_int,
                2,
            )
        };
        if ptr.is_null() {
            return None;
        }
        Some(Self { ptr })
    }

    pub fn write(&self, samples: &[f32]) {
        if self.ptr.is_null() || samples.is_empty() {
            return;
        }
        let frames = samples.len() / 2;
        unsafe {
            camerino_pulse_play_write(self.ptr, samples.as_ptr(), frames as c_int);
        }
    }
}

impl Drop for PulsePlayer {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_pulse_play_stop(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
    }
}
