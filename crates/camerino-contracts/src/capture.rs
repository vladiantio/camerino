pub type CpuFrameCallback = Box<dyn Fn(&[u8], u32, u32, i32, u32) + Send + 'static>;
pub type DmaFrameCallback = Box<dyn Fn(i32, u32, u32, i32, u32, u32, u64) + Send + 'static>;

#[derive(Clone, Debug)]
pub struct CaptureRequest {
    pub remote_fd: Option<i32>,
    pub target_id: Option<u32>,
    pub target_object: String,
    pub modifiers: Vec<u64>,
    pub width_hint: u32,
    pub height_hint: u32,
    pub fixed_format: Option<(u32, u32, u32)>,
}

pub trait CaptureStream: Send {
    fn stop(&mut self);
}

/// Video capture backend seam. Portal selection and camera controls stay in
/// their dedicated modules; this trait creates the frame-producing stream.
pub trait CaptureBackend: Send + Sync {
    fn start_capture(
        &self,
        request: CaptureRequest,
        cpu_callback: CpuFrameCallback,
        dma_callback: DmaFrameCallback,
    ) -> Result<Box<dyn CaptureStream>, String>;
}
