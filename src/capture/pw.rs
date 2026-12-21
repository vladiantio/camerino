use std::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub struct CamerinoCapture {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoNode {
    pub id: u32,
    pub name: [c_char; 160],
    pub description: [c_char; 200],
}

fn c_chars_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn bytes_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

impl VideoNode {
    pub fn name_string(&self) -> String {
        c_chars_to_string(&self.name)
    }
    pub fn description_string(&self) -> String {
        c_chars_to_string(&self.description)
    }
}

type CaptureFn = Box<dyn Fn(&[u8], u32, u32, i32, u32) + Send + 'static>;

extern "C" {
    fn camerino_pw_capture_start(
        remote_fd: c_int,
        target_object: *const c_char,
        width_hint: c_int,
        height_hint: c_int,
        cb: Option<extern "C" fn(*mut c_void, *const u8, c_int, c_int, c_int, u32)>,
        user: *mut c_void,
        errbuf: *mut c_char,
        errbuf_len: c_int,
    ) -> *mut CamerinoCapture;
    fn camerino_pw_capture_stop(cap: *mut CamerinoCapture);
    fn camerino_pw_list_video_sources(out: *mut VideoNode, max: c_int) -> c_int;
}

extern "C" fn capture_trampoline(
    user: *mut c_void,
    data: *const u8,
    width: c_int,
    height: c_int,
    stride: c_int,
    fourcc: u32,
) {
    if user.is_null() || data.is_null() || width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let cb = &*(user as *const CaptureFn);
        let stride_usize = stride.max(width * 4) as usize;
        let len = stride_usize * height as usize;
        let slice = std::slice::from_raw_parts(data, len);
        cb(slice, width as u32, height as u32, stride, fourcc);
    }
}

pub struct PwCapture {
    ptr: *mut CamerinoCapture,
    user: *mut CaptureFn,
}

unsafe impl Send for PwCapture {}

impl PwCapture {
    pub fn start<F>(
        remote_fd: Option<i32>,
        target_object: &str,
        width_hint: u32,
        height_hint: u32,
        callback: F,
    ) -> Result<Self, String>
    where
        F: Fn(&[u8], u32, u32, i32, u32) + Send + 'static,
    {
        let boxed: CaptureFn = Box::new(callback);
        let user = Box::into_raw(Box::new(boxed));
        let c_target = std::ffi::CString::new(target_object).map_err(|e| e.to_string())?;
        let mut errbuf = [0u8; 256];
        let ptr = unsafe {
            camerino_pw_capture_start(
                remote_fd.unwrap_or(-1),
                c_target.as_ptr(),
                width_hint as c_int,
                height_hint as c_int,
                Some(capture_trampoline),
                user as *mut c_void,
                errbuf.as_mut_ptr() as *mut c_char,
                errbuf.len() as c_int,
            )
        };
        if ptr.is_null() {
            unsafe {
                drop(Box::from_raw(user));
            }
            let msg = bytes_to_string(&errbuf);
            return Err(if msg.is_empty() {
                "PipeWire capture failed".to_string()
            } else {
                msg
            });
        }
        Ok(Self { ptr, user })
    }

    fn cleanup(&mut self) {
        if !self.ptr.is_null() {
            unsafe { camerino_pw_capture_stop(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
        if !self.user.is_null() {
            unsafe {
                drop(Box::from_raw(self.user));
            }
            self.user = std::ptr::null_mut();
        }
    }
}

impl Drop for PwCapture {
    fn drop(&mut self) {
        self.cleanup();
    }
}

pub fn list_video_sources() -> Vec<VideoNode> {
    let mut out = [VideoNode {
        id: 0,
        name: [0; 160],
        description: [0; 200],
    }; 16];
    let n = unsafe { camerino_pw_list_video_sources(out.as_mut_ptr(), out.len() as c_int) };
    let n = (n.max(0) as usize).min(out.len());
    out[..n].to_vec()
}
