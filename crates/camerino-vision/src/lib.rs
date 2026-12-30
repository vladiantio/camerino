use std::ffi::{c_char, c_int, CStr};

pub const INPUT_WIDTH: u32 = 256;
pub const INPUT_HEIGHT: u32 = 144;
pub const MASK_WIDTH: u32 = 256;
pub const MASK_HEIGHT: u32 = 144;
pub const RGB_BYTES: usize = (INPUT_WIDTH * INPUT_HEIGHT * 3) as usize;
const INPUT_FLOATS: usize = (3 * INPUT_WIDTH * INPUT_HEIGHT) as usize;
const MASK_BYTES: usize = (MASK_WIDTH * MASK_HEIGHT) as usize;

/// MediaPipe Selfie Segmentation landscape ONNX, Apache-2.0. See assets/NOTICE.
const MODEL: &[u8] = include_bytes!("../assets/selfie_segmentation_landscape.onnx");

#[repr(C)]
struct CamerinoVisionSession {
    _private: [u8; 0],
}

extern "C" {
    fn camerino_vision_last_error() -> *const c_char;
    fn camerino_vision_session_create(
        model_data: *const u8,
        model_len: usize,
    ) -> *mut CamerinoVisionSession;
    fn camerino_vision_session_run(
        session: *mut CamerinoVisionSession,
        input: *const f32,
        input_len: usize,
        output: *mut f32,
        output_len: usize,
        errbuf: *mut c_char,
        errlen: usize,
    ) -> c_int;
    fn camerino_vision_session_destroy(session: *mut CamerinoVisionSession);
}

pub struct Mask {
    pub width: u32,
    pub height: u32,
    /// Row-major R8 mask, top row first, 0 = background, 255 = foreground.
    pub data: Vec<u8>,
}

pub struct Session {
    ptr: *mut CamerinoVisionSession,
    input: Vec<f32>,
    output: Vec<f32>,
}

// The session is only accessed by one worker thread at a time (behind a Mutex
// in the engine); raw ORT handles are not tied to a thread.
unsafe impl Send for Session {}

impl Session {
    pub fn new() -> Result<Self, String> {
        let ptr = unsafe { camerino_vision_session_create(MODEL.as_ptr(), MODEL.len()) };
        if ptr.is_null() {
            return Err(last_error());
        }
        Ok(Self {
            ptr,
            input: vec![0.0; INPUT_FLOATS],
            output: vec![0.0; MASK_BYTES],
        })
    }

    /// Runs segmentation on a tightly packed RGB8 image of INPUT_WIDTH×INPUT_HEIGHT.
    pub fn segment_rgb(&mut self, rgb: &[u8]) -> Result<Mask, String> {
        if rgb.len() != RGB_BYTES {
            return Err(format!(
                "invalid RGB frame size: expected {RGB_BYTES}, got {}",
                rgb.len()
            ));
        }
        let pixels = (INPUT_WIDTH * INPUT_HEIGHT) as usize;
        for i in 0..pixels {
            let p = i * 3;
            self.input[i] = rgb[p] as f32 * (1.0 / 255.0);
            self.input[pixels + i] = rgb[p + 1] as f32 * (1.0 / 255.0);
            self.input[2 * pixels + i] = rgb[p + 2] as f32 * (1.0 / 255.0);
        }
        let mut errbuf = [0 as c_char; 768];
        let rc = unsafe {
            camerino_vision_session_run(
                self.ptr,
                self.input.as_ptr(),
                self.input.len(),
                self.output.as_mut_ptr(),
                self.output.len(),
                errbuf.as_mut_ptr(),
                errbuf.len(),
            )
        };
        if rc != 0 {
            let msg = unsafe { CStr::from_ptr(errbuf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(if msg.is_empty() { last_error() } else { msg });
        }
        let mut data = Vec::with_capacity(MASK_BYTES);
        for &value in &self.output {
            let v = if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            };
            data.push((v * 255.0).round() as u8);
        }
        Ok(Mask {
            width: MASK_WIDTH,
            height: MASK_HEIGHT,
            data,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { camerino_vision_session_destroy(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

fn last_error() -> String {
    let msg = unsafe { CStr::from_ptr(camerino_vision_last_error()) }
        .to_string_lossy()
        .into_owned();
    if msg.is_empty() {
        "background removal inference failed".to_string()
    } else {
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_model_runs_and_missing_library_reports_error() {
        let mut session = Session::new().expect("system ONNX Runtime should load");
        let rgb = vec![96u8; RGB_BYTES];
        let mask = session.segment_rgb(&rgb).expect("inference should run");
        assert_eq!(mask.width, MASK_WIDTH);
        assert_eq!(mask.height, MASK_HEIGHT);
        assert_eq!(mask.data.len(), MASK_BYTES);
        let second = session
            .segment_rgb(&rgb)
            .expect("inference should be repeatable");
        assert_eq!(mask.data, second.data);
        drop(session);

        std::env::set_var("CAMERINO_ORT_LIB", "/nonexistent/libonnxruntime-missing.so");
        let err = Session::new().err().expect("missing library should fail");
        std::env::remove_var("CAMERINO_ORT_LIB");
        assert!(
            err.contains("failed to load ONNX Runtime"),
            "unexpected error: {err}"
        );
    }
}
