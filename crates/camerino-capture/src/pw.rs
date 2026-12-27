use camerino_contracts::capture::{
    CaptureBackend, CaptureRequest, CaptureStream, CpuFrameCallback, DmaFrameCallback,
};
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
    pub path: [c_char; 256],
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
    pub fn path_string(&self) -> String {
        c_chars_to_string(&self.path)
    }
}

type CaptureFn = Box<dyn Fn(&[u8], u32, u32, i32, u32) + Send + 'static>;
type DmaCaptureFn = Box<dyn Fn(i32, u32, u32, i32, u32, u32, u64) + Send + 'static>;

struct CaptureCallbacks {
    cpu: CaptureFn,
    dma: DmaCaptureFn,
}

extern "C" {
    fn camerino_pw_capture_start(
        remote_fd: c_int,
        target_id: c_int,
        target_object: *const c_char,
        modifiers: *const u64,
        n_modifiers: c_int,
        width_hint: c_int,
        height_hint: c_int,
        fixed_width: c_int,
        fixed_height: c_int,
        fixed_fps: c_int,
        cb: Option<extern "C" fn(*mut c_void, *const u8, c_int, c_int, c_int, u32)>,
        dma_cb: Option<extern "C" fn(*mut c_void, c_int, c_int, c_int, c_int, u32, u32, u64)>,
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
        let callbacks = &*(user as *const CaptureCallbacks);
        let stride_usize = stride.max(width * 4) as usize;
        let len = stride_usize * height as usize;
        let slice = std::slice::from_raw_parts(data, len);
        (callbacks.cpu)(slice, width as u32, height as u32, stride, fourcc);
    }
}

extern "C" fn dma_capture_trampoline(
    user: *mut c_void,
    fd: c_int,
    width: c_int,
    height: c_int,
    stride: c_int,
    offset: u32,
    drm_fourcc: u32,
    modifier: u64,
) {
    if user.is_null() || fd < 0 || width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let callbacks = &*(user as *const CaptureCallbacks);
        (callbacks.dma)(
            fd,
            width as u32,
            height as u32,
            stride,
            offset,
            drm_fourcc,
            modifier,
        );
    }
}

pub struct PwCapture {
    ptr: *mut CamerinoCapture,
    user: *mut CaptureCallbacks,
}

unsafe impl Send for PwCapture {}

impl PwCapture {
    #[allow(clippy::too_many_arguments)]
    pub fn start<F, G>(
        remote_fd: Option<i32>,
        target_id: Option<u32>,
        target_object: &str,
        modifiers: &[u64],
        width_hint: u32,
        height_hint: u32,
        fixed_format: Option<(u32, u32, u32)>,
        cpu_callback: F,
        dma_callback: G,
    ) -> Result<Self, String>
    where
        F: Fn(&[u8], u32, u32, i32, u32) + Send + 'static,
        G: Fn(i32, u32, u32, i32, u32, u32, u64) + Send + 'static,
    {
        let callbacks = CaptureCallbacks {
            cpu: Box::new(cpu_callback),
            dma: Box::new(dma_callback),
        };
        let user = Box::into_raw(Box::new(callbacks));
        let c_target = std::ffi::CString::new(target_object).map_err(|e| e.to_string())?;
        let mut errbuf = [0u8; 256];
        let ptr = unsafe {
            camerino_pw_capture_start(
                remote_fd.unwrap_or(-1),
                target_id.map(|id| id as c_int).unwrap_or(-1),
                c_target.as_ptr(),
                if modifiers.is_empty() {
                    std::ptr::null()
                } else {
                    modifiers.as_ptr()
                },
                modifiers.len().min(c_int::MAX as usize) as c_int,
                width_hint as c_int,
                height_hint as c_int,
                fixed_format.map(|f| f.0 as c_int).unwrap_or(0),
                fixed_format.map(|f| f.1 as c_int).unwrap_or(0),
                fixed_format.map(|f| f.2 as c_int).unwrap_or(0),
                Some(capture_trampoline),
                Some(dma_capture_trampoline),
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

    pub fn stop_now(&mut self) {
        self.cleanup();
        self.user = std::ptr::null_mut();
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
        path: [0; 256],
    }; 16];
    let n = unsafe { camerino_pw_list_video_sources(out.as_mut_ptr(), out.len() as c_int) };
    let n = (n.max(0) as usize).min(out.len());
    out[..n].to_vec()
}

impl CaptureStream for PwCapture {
    fn stop(&mut self) {
        self.cleanup();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PipeWireCaptureBackend;

impl CaptureBackend for PipeWireCaptureBackend {
    fn start_capture(
        &self,
        request: CaptureRequest,
        cpu_callback: CpuFrameCallback,
        dma_callback: DmaFrameCallback,
    ) -> Result<Box<dyn CaptureStream>, String> {
        let capture = PwCapture::start(
            request.remote_fd,
            request.target_id,
            &request.target_object,
            &request.modifiers,
            request.width_hint,
            request.height_hint,
            request.fixed_format,
            move |data, w, h, stride, fourcc| cpu_callback(data, w, h, stride, fourcc),
            move |fd, w, h, stride, offset, fourcc, modifier| {
                dma_callback(fd, w, h, stride, offset, fourcc, modifier)
            },
        )?;
        Ok(Box::new(capture))
    }
}
