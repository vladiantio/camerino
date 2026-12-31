use camerino_contracts::frame::{FramePool, VideoFrame};
use camerino_model::config::{ColorRange, ColorSpace, ScaleFilter, YuvConversionSpec};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const FLAG_PREMULT: c_int = 1;
pub const FLAG_SWIZZLE: c_int = 2;
pub const FLAG_FLIP: c_int = 4;
pub const FLAG_OPAQUE: c_int = 8;
pub const FLAG_COPY: c_int = 16;
pub const FLAG_MIRROR_H: c_int = 32;
pub const FLAG_MIRROR_V: c_int = 64;

fn scale_filter_code(filter: ScaleFilter) -> c_int {
    match filter {
        ScaleFilter::Nearest => 0,
        ScaleFilter::Area => 1,
        ScaleFilter::Bilinear => 2,
        ScaleFilter::Bicubic => 3,
    }
}

/// Target format kind for `camerino_gl_target_new_format`: opaque RGB8.
/// Exported as an X-like DRM format (no alpha) so `GtkGraphicsOffload` can
/// hand it to the compositor directly instead of sampling it through GSK.
pub const TARGET_RGB8: c_int = 3;
pub const TARGET_R8: c_int = 1;

#[repr(C)]
pub struct CamerinoGL {
    _private: [u8; 0],
}

#[repr(C)]
pub struct CamerinoTarget {
    _private: [u8; 0],
}

extern "C" {
    fn camerino_gl_create(render_node: *const c_char) -> *mut CamerinoGL;
    fn camerino_gl_destroy(gl: *mut CamerinoGL);
    fn camerino_gl_last_error() -> *const c_char;
    fn camerino_gl_make_current(gl: *mut CamerinoGL) -> c_int;
    fn camerino_gl_egl_display(gl: *mut CamerinoGL) -> *mut c_void;
    fn camerino_gl_drm_card(gl: *mut CamerinoGL) -> *const c_char;
    fn camerino_gl_drm_render_node(gl: *mut CamerinoGL) -> *const c_char;

    fn camerino_gl_target_new(gl: *mut CamerinoGL, w: c_int, h: c_int) -> *mut CamerinoTarget;
    fn camerino_gl_target_new_format(
        gl: *mut CamerinoGL,
        w: c_int,
        h: c_int,
        format_kind: c_int,
    ) -> *mut CamerinoTarget;
    fn camerino_gl_target_destroy(gl: *mut CamerinoGL, target: *mut CamerinoTarget);
    fn camerino_gl_target_resize(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        w: c_int,
        h: c_int,
    );

    fn camerino_gl_bind_target(gl: *mut CamerinoGL, target: *mut CamerinoTarget);
    fn camerino_gl_clear(gl: *mut CamerinoGL, r: f32, g: f32, b: f32, a: f32);
    fn camerino_gl_draw_rect(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
    );
    fn camerino_gl_draw_rect_rotated(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    );
    fn camerino_gl_draw_rect_stroke(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: f32,
        outer: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
    );
    fn camerino_gl_draw_rect_stroke_rotated(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: f32,
        outer: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    );
    fn camerino_gl_draw_shadow(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: c_int,
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        spread: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    );
    fn camerino_gl_draw_texture(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
    );
    fn camerino_gl_draw_texture_filtered(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: c_int,
    );
    fn camerino_gl_draw_target_ex(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        source: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
    );
    fn camerino_gl_draw_texture_filtered_rotated(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: c_int,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    );
    fn camerino_gl_draw_target_ex_filtered(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        source: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: c_int,
    );
    fn camerino_gl_draw_target_ex_filtered_rotated(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        source: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: c_int,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    );
    fn camerino_gl_draw_target_masked(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        source: *mut CamerinoTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        mask_x: f32,
        mask_y: f32,
        mask_w: f32,
        mask_h: f32,
        mask_radius: f32,
        mask_pivot_x: f32,
        mask_pivot_y: f32,
        mask_rot_deg: f32,
    );
    fn camerino_gl_filter_normalize(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        texture: u32,
        flags: c_int,
    );
    fn camerino_gl_filter_copy_region(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        texture: u32,
        src_w: f32,
        src_h: f32,
        src_x: f32,
        src_y: f32,
    );
    fn camerino_gl_filter_color_correction(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        brightness: f32,
        contrast: f32,
        saturation: f32,
        hue: f32,
        gamma: f32,
    );
    fn camerino_gl_filter_chroma_key(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        key_r: f32,
        key_g: f32,
        key_b: f32,
        similarity: f32,
        smoothness: f32,
        spill: f32,
    );
    fn camerino_gl_filter_blur(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        radius: f32,
        vertical: c_int,
    );
    fn camerino_gl_filter_mask_ema(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        raw_mask: u32,
        prev_mask: u32,
        k: f32,
        reset: c_int,
    );
    fn camerino_gl_filter_apply_mask(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        mask_texture: u32,
        feather: f32,
    );
    fn camerino_gl_texture_create_r8(
        gl: *mut CamerinoGL,
        w: c_int,
        h: c_int,
        pixels: *const c_void,
    ) -> u32;
    fn camerino_gl_texture_update_r8(
        gl: *mut CamerinoGL,
        texture: u32,
        w: c_int,
        h: c_int,
        pixels: *const c_void,
    );
    fn camerino_gl_filter_tint_alpha(
        gl: *mut CamerinoGL,
        dst: *mut CamerinoTarget,
        src: *mut CamerinoTarget,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    );
    fn camerino_gl_target_texture(target: *mut CamerinoTarget) -> u32;
    fn camerino_gl_texture_create(
        gl: *mut CamerinoGL,
        w: c_int,
        h: c_int,
        pixels: *const c_void,
    ) -> u32;
    fn camerino_gl_texture_update(
        gl: *mut CamerinoGL,
        texture: u32,
        w: c_int,
        h: c_int,
        pixels: *const c_void,
    );
    fn camerino_gl_texture_destroy(gl: *mut CamerinoGL, texture: u32);
    fn camerino_gl_texture_bind_egl_image(
        gl: *mut CamerinoGL,
        texture: u32,
        egl_image: *mut c_void,
    ) -> c_int;
    fn camerino_gl_texture_update_dmabuf(
        gl: *mut CamerinoGL,
        texture: u32,
        w: c_int,
        h: c_int,
        fourcc: u32,
        modifier: u64,
        fd: c_int,
        offset: c_int,
        stride: c_int,
    ) -> c_int;
    fn camerino_gl_query_dmabuf_modifiers(
        gl: *mut CamerinoGL,
        fourcc: u32,
        modifiers: *mut u64,
        max_modifiers: c_int,
    ) -> c_int;
    fn camerino_gl_has_dmabuf_export(gl: *mut CamerinoGL) -> c_int;
    fn camerino_gl_target_export_dmabuf(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        out_fourcc: *mut u32,
        out_modifier: *mut u64,
        out_fd: *mut c_int,
        out_stride: *mut c_int,
        out_offset: *mut c_int,
    ) -> c_int;
    fn camerino_gl_read_target(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        dst: *mut u8,
    ) -> c_int;
    fn camerino_gl_convert_yuv(
        gl: *mut CamerinoGL,
        src: *mut CamerinoTarget,
        y: *mut CamerinoTarget,
        u: *mut CamerinoTarget,
        color_space: c_int,
        color_range: c_int,
    ) -> c_int;
    fn camerino_gl_read_plane(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        dst: *mut u8,
    ) -> c_int;
    fn camerino_gl_async_readback_supported(gl: *mut CamerinoGL) -> c_int;
    fn camerino_gl_pbo_create(gl: *mut CamerinoGL, size: c_int) -> u32;
    fn camerino_gl_pbo_destroy(gl: *mut CamerinoGL, pbo: u32);
    fn camerino_gl_read_planes_to_pbo(
        gl: *mut CamerinoGL,
        y: *mut CamerinoTarget,
        u: *mut CamerinoTarget,
        pbo: u32,
        frame_len: c_int,
    ) -> *mut c_void;
    fn camerino_gl_sync_ready(gl: *mut CamerinoGL, sync: *mut c_void, timeout_ns: u64) -> c_int;
    fn camerino_gl_pbo_copy(gl: *mut CamerinoGL, pbo: u32, size: c_int, dst: *mut u8) -> c_int;
    fn camerino_gl_sync_destroy(gl: *mut CamerinoGL, sync: *mut c_void);
}

const PBO_RING_SLOTS: usize = 3;
const FRAME_POOL_MAX_BUFFERS: usize = 6;

struct PendingReadback {
    pbo: u32,
    sync: *mut c_void,
}

pub struct YuvFrameConverter {
    spec: YuvConversionSpec,
    width: u32,
    height: u32,
    frame_len: usize,
    gl: *mut CamerinoGL,
    y: GlTarget,
    u: GlTarget,
    pool: Arc<FramePool>,
    async_enabled: bool,
    free_pbos: Vec<u32>,
    pending: VecDeque<PendingReadback>,
}

impl YuvFrameConverter {
    pub fn new(gl: &GlEngine, spec: YuvConversionSpec) -> Option<Self> {
        let width = spec.width;
        let height = spec.height;
        if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return None;
        }
        gl.make_current();
        let y = gl.target_new_format(width, height, 1)?;
        let u = gl.target_new_format(width / 2, height / 2, 2)?;
        let frame_len = (width as usize) * (height as usize) * 3 / 2;
        let pool = FramePool::new(frame_len, FRAME_POOL_MAX_BUFFERS);
        let mut free_pbos = Vec::new();
        let mut async_enabled = unsafe { camerino_gl_async_readback_supported(gl.ptr) != 0 };
        if async_enabled {
            for _ in 0..PBO_RING_SLOTS {
                let pbo = unsafe { camerino_gl_pbo_create(gl.ptr, frame_len as c_int) };
                if pbo == 0 {
                    async_enabled = false;
                    break;
                }
                free_pbos.push(pbo);
            }
            if !async_enabled {
                for pbo in free_pbos.drain(..) {
                    unsafe { camerino_gl_pbo_destroy(gl.ptr, pbo) };
                }
            }
        }
        Some(Self {
            spec,
            width,
            height,
            frame_len,
            gl: gl.ptr,
            y,
            u,
            pool,
            async_enabled,
            free_pbos,
            pending: VecDeque::new(),
        })
    }

    fn render_planes(&self, gl: &GlEngine, source: &GlTarget) -> bool {
        gl.make_current();
        let color_space = match self.spec.color_space {
            ColorSpace::Bt709 => 0,
            ColorSpace::Bt601 => 1,
        };
        let color_range = match self.spec.color_range {
            ColorRange::Limited => 0,
            ColorRange::Full => 1,
        };
        unsafe {
            camerino_gl_convert_yuv(
                gl.ptr,
                source.ptr,
                self.y.ptr,
                self.u.ptr,
                color_space,
                color_range,
            ) != 0
        }
    }

    pub fn convert_sync(&self, gl: &GlEngine, source: &GlTarget) -> Option<Arc<VideoFrame>> {
        let mut buf = self.pool.take_buffer()?;
        if !self.render_planes(gl, source) {
            drop(self.pool.wrap(buf));
            return None;
        }
        let y_len = (self.width as usize) * (self.height as usize);
        let out_ptr = buf.as_mut_ptr();
        let read_y = unsafe { camerino_gl_read_plane(gl.ptr, self.y.ptr, out_ptr) != 0 };
        let read_u = read_y
            && unsafe { camerino_gl_read_plane(gl.ptr, self.u.ptr, out_ptr.add(y_len)) != 0 };
        if !read_y || !read_u {
            drop(self.pool.wrap(buf));
            return None;
        }
        Some(self.pool.wrap(buf))
    }

    pub fn queue(&mut self, gl: &GlEngine, source: &GlTarget) -> Option<Arc<VideoFrame>> {
        if !self.async_enabled {
            return self.convert_sync(gl, source);
        }
        let pbo = self.free_pbos.pop()?;
        if !self.render_planes(gl, source) {
            self.free_pbos.push(pbo);
            return None;
        }
        let sync = unsafe {
            camerino_gl_read_planes_to_pbo(
                gl.ptr,
                self.y.ptr,
                self.u.ptr,
                pbo,
                self.frame_len as c_int,
            )
        };
        if sync.is_null() {
            self.free_pbos.push(pbo);
            return None;
        }
        self.pending.push_back(PendingReadback { pbo, sync });
        None
    }

    fn finish_pending(
        &mut self,
        gl: &GlEngine,
        entry: PendingReadback,
        ready: bool,
        out: &mut Vec<Arc<VideoFrame>>,
    ) {
        if ready {
            if let Some(mut buf) = self.pool.take_buffer() {
                let copy_ok = unsafe {
                    camerino_gl_pbo_copy(
                        gl.ptr,
                        entry.pbo,
                        self.frame_len as c_int,
                        buf.as_mut_ptr(),
                    ) != 0
                };
                if copy_ok {
                    out.push(self.pool.wrap(buf));
                } else {
                    drop(self.pool.wrap(buf));
                }
            }
        }
        unsafe {
            camerino_gl_sync_destroy(gl.ptr, entry.sync);
        }
        self.free_pbos.push(entry.pbo);
    }

    pub fn poll_ready(&mut self, gl: &GlEngine) -> Vec<Arc<VideoFrame>> {
        gl.make_current();
        let mut out = Vec::new();
        while let Some(front) = self.pending.front() {
            let ready = unsafe { camerino_gl_sync_ready(gl.ptr, front.sync, 0) };
            if ready == 0 {
                break;
            }
            let entry = self.pending.pop_front().unwrap();
            self.finish_pending(gl, entry, ready > 0, &mut out);
        }
        out
    }

    pub fn flush(&mut self, gl: &GlEngine, timeout: Duration) -> Vec<Arc<VideoFrame>> {
        gl.make_current();
        let mut out = Vec::new();
        let deadline = Instant::now() + timeout;
        while let Some(front) = self.pending.front() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout_ns = remaining.as_nanos().min(u64::MAX as u128) as u64;
            let ready = unsafe { camerino_gl_sync_ready(gl.ptr, front.sync, timeout_ns) };
            if ready == 0 {
                break;
            }
            let entry = self.pending.pop_front().unwrap();
            self.finish_pending(gl, entry, ready > 0, &mut out);
        }
        out
    }
}

impl Drop for YuvFrameConverter {
    fn drop(&mut self) {
        if self.gl.is_null() {
            return;
        }
        unsafe {
            camerino_gl_make_current(self.gl);
            while let Some(entry) = self.pending.pop_front() {
                camerino_gl_sync_destroy(self.gl, entry.sync);
                camerino_gl_pbo_destroy(self.gl, entry.pbo);
            }
            for pbo in self.free_pbos.drain(..) {
                camerino_gl_pbo_destroy(self.gl, pbo);
            }
        }
    }
}

/// Makes the GL context owning `ptr` current on the calling thread.
///
/// # Safety
/// `ptr` must be a live pointer returned by [`GlEngine::raw`].
pub unsafe fn raw_make_current(ptr: *mut CamerinoGL) {
    camerino_gl_make_current(ptr);
}

pub extern "C" fn make_current_from_user(user: *mut c_void) {
    if !user.is_null() {
        unsafe { raw_make_current(user as *mut CamerinoGL) };
    }
}

pub fn last_gl_error() -> String {
    unsafe {
        let p = camerino_gl_last_error();
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

pub struct GlEngine {
    ptr: *mut CamerinoGL,
}

impl GlEngine {
    pub fn new(render_node: &str) -> Result<Self, String> {
        let c = CString::new(render_node).map_err(|e| e.to_string())?;
        let ptr = unsafe { camerino_gl_create(c.as_ptr()) };
        if ptr.is_null() {
            return Err(format!(
                "Failed to initialize OpenGL/EGL: {}",
                last_gl_error()
            ));
        }
        Ok(Self { ptr })
    }

    pub fn raw(&self) -> *mut CamerinoGL {
        self.ptr
    }

    pub fn gl_access(&self) -> camerino_contracts::gl::GlAccess {
        camerino_contracts::gl::GlAccess {
            egl_display: self.egl_display(),
            drm_card: self.drm_card(),
            drm_render_node: self.drm_render_node(),
            make_current: make_current_from_user,
            user: self.raw() as *mut c_void,
        }
    }

    pub fn make_current(&self) {
        unsafe {
            camerino_gl_make_current(self.ptr);
        }
    }

    pub fn egl_display(&self) -> *mut c_void {
        unsafe { camerino_gl_egl_display(self.ptr) }
    }

    pub fn drm_card(&self) -> String {
        unsafe {
            let p = camerino_gl_drm_card(self.ptr);
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    pub fn drm_render_node(&self) -> String {
        unsafe {
            let p = camerino_gl_drm_render_node(self.ptr);
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    pub fn target_new(&self, w: u32, h: u32) -> GlTarget {
        let ptr = unsafe { camerino_gl_target_new(self.ptr, w as c_int, h as c_int) };
        GlTarget {
            ptr,
            gl: self.ptr,
            width: w,
            height: h,
        }
    }

    pub fn target_new_format(&self, w: u32, h: u32, format_kind: c_int) -> Option<GlTarget> {
        let ptr =
            unsafe { camerino_gl_target_new_format(self.ptr, w as c_int, h as c_int, format_kind) };
        if ptr.is_null() {
            return None;
        }
        Some(GlTarget {
            ptr,
            gl: self.ptr,
            width: w,
            height: h,
        })
    }

    pub fn bind_target(&self, target: Option<&GlTarget>) {
        unsafe {
            camerino_gl_bind_target(self.ptr, target.map(|t| t.ptr).unwrap_or(ptr::null_mut()));
        }
    }

    pub fn clear(&self, r: f32, g: f32, b: f32, a: f32) {
        unsafe {
            camerino_gl_clear(self.ptr, r, g, b, a);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_rect(
        &self,
        target: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
    ) {
        unsafe {
            camerino_gl_draw_rect(self.ptr, target.ptr, x, y, w, h, radius, r, g, b, a, scale);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_rect_rotated(
        &self,
        target: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    ) {
        unsafe {
            camerino_gl_draw_rect_rotated(
                self.ptr,
                target.ptr,
                x,
                y,
                w,
                h,
                radius,
                r,
                g,
                b,
                a,
                scale,
                rot_deg,
                rot_pivot_x,
                rot_pivot_y,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_rect_stroke(
        &self,
        target: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: f32,
        outer: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
    ) {
        unsafe {
            camerino_gl_draw_rect_stroke(
                self.ptr, target.ptr, x, y, w, h, radius, inner, outer, r, g, b, a, scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_rect_stroke_rotated(
        &self,
        target: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: f32,
        outer: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    ) {
        unsafe {
            camerino_gl_draw_rect_stroke_rotated(
                self.ptr,
                target.ptr,
                x,
                y,
                w,
                h,
                radius,
                inner,
                outer,
                r,
                g,
                b,
                a,
                scale,
                rot_deg,
                rot_pivot_x,
                rot_pivot_y,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_shadow(
        &self,
        target: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        inner: bool,
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        spread: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        scale: f32,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    ) {
        unsafe {
            camerino_gl_draw_shadow(
                self.ptr,
                target.ptr,
                x,
                y,
                w,
                h,
                radius,
                if inner { 1 } else { 0 },
                offset_x,
                offset_y,
                blur,
                spread,
                r,
                g,
                b,
                a,
                scale,
                rot_deg,
                rot_pivot_x,
                rot_pivot_y,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_texture(
        &self,
        target: &GlTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
    ) {
        unsafe {
            camerino_gl_draw_texture(
                self.ptr, target.ptr, texture, tex_w, tex_h, x, y, w, h, crop_l, crop_t, crop_r,
                crop_b, opacity, flags, scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_texture_filtered(
        &self,
        target: &GlTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: ScaleFilter,
    ) {
        unsafe {
            camerino_gl_draw_texture_filtered(
                self.ptr,
                target.ptr,
                texture,
                tex_w,
                tex_h,
                x,
                y,
                w,
                h,
                corner_radius,
                crop_l,
                crop_t,
                crop_r,
                crop_b,
                opacity,
                flags,
                scale,
                scale_filter_code(scale_filter),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_texture_filtered_rotated(
        &self,
        target: &GlTarget,
        texture: u32,
        tex_w: f32,
        tex_h: f32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: ScaleFilter,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    ) {
        unsafe {
            camerino_gl_draw_texture_filtered_rotated(
                self.ptr,
                target.ptr,
                texture,
                tex_w,
                tex_h,
                x,
                y,
                w,
                h,
                corner_radius,
                crop_l,
                crop_t,
                crop_r,
                crop_b,
                opacity,
                flags,
                scale,
                scale_filter_code(scale_filter),
                rot_deg,
                rot_pivot_x,
                rot_pivot_y,
            );
        }
    }

    pub fn filter_normalize(&self, dst: &GlTarget, texture: u32, flags: c_int) {
        unsafe {
            camerino_gl_filter_normalize(self.ptr, dst.ptr, texture, flags);
        }
    }

    /// Copies a sub-rectangle of a target texture into `dst` at 1:1 scale.
    /// Coordinates use the source's GL texture space (origin bottom-left).
    pub fn filter_copy_region(
        &self,
        dst: &GlTarget,
        texture: u32,
        src_w: f32,
        src_h: f32,
        src_x: f32,
        src_y: f32,
    ) {
        unsafe {
            camerino_gl_filter_copy_region(self.ptr, dst.ptr, texture, src_w, src_h, src_x, src_y);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn filter_color_correction(
        &self,
        dst: &GlTarget,
        src: &GlTarget,
        brightness: f32,
        contrast: f32,
        saturation: f32,
        hue: f32,
        gamma: f32,
    ) {
        unsafe {
            camerino_gl_filter_color_correction(
                self.ptr, dst.ptr, src.ptr, brightness, contrast, saturation, hue, gamma,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn filter_chroma_key(
        &self,
        dst: &GlTarget,
        src: &GlTarget,
        key_r: f32,
        key_g: f32,
        key_b: f32,
        similarity: f32,
        smoothness: f32,
        spill: f32,
    ) {
        unsafe {
            camerino_gl_filter_chroma_key(
                self.ptr, dst.ptr, src.ptr, key_r, key_g, key_b, similarity, smoothness, spill,
            );
        }
    }

    pub fn filter_blur(&self, dst: &GlTarget, src: &GlTarget, radius: f32, vertical: bool) {
        unsafe {
            camerino_gl_filter_blur(self.ptr, dst.ptr, src.ptr, radius, vertical as c_int);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn filter_mask_ema(
        &self,
        dst: &GlTarget,
        src: &GlTarget,
        raw_mask: u32,
        prev_mask: u32,
        k: f32,
        reset: bool,
    ) {
        unsafe {
            camerino_gl_filter_mask_ema(
                self.ptr,
                dst.ptr,
                src.ptr,
                raw_mask,
                prev_mask,
                k,
                if reset { 1 } else { 0 },
            );
        }
    }

    pub fn filter_apply_mask(
        &self,
        dst: &GlTarget,
        src: &GlTarget,
        mask_texture: u32,
        feather: f32,
    ) {
        unsafe {
            camerino_gl_filter_apply_mask(self.ptr, dst.ptr, src.ptr, mask_texture, feather);
        }
    }

    pub fn texture_create_r8(&self, w: u32, h: u32, pixels: &[u8]) -> u32 {
        unsafe {
            camerino_gl_texture_create_r8(
                self.ptr,
                w as c_int,
                h as c_int,
                if pixels.is_empty() {
                    ptr::null()
                } else {
                    pixels.as_ptr() as *const c_void
                },
            )
        }
    }

    pub fn texture_update_r8(&self, texture: u32, w: u32, h: u32, pixels: &[u8]) {
        unsafe {
            camerino_gl_texture_update_r8(
                self.ptr,
                texture,
                w as c_int,
                h as c_int,
                if pixels.is_empty() {
                    ptr::null()
                } else {
                    pixels.as_ptr() as *const c_void
                },
            );
        }
    }

    pub fn filter_tint_alpha(
        &self,
        dst: &GlTarget,
        src: &GlTarget,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) {
        unsafe {
            camerino_gl_filter_tint_alpha(self.ptr, dst.ptr, src.ptr, r, g, b, a);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_target_ex(
        &self,
        target: &GlTarget,
        source: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
    ) {
        unsafe {
            camerino_gl_draw_target_ex(
                self.ptr, target.ptr, source.ptr, x, y, w, h, crop_l, crop_t, crop_r, crop_b,
                opacity, flags, scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_target_ex_filtered(
        &self,
        target: &GlTarget,
        source: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: ScaleFilter,
    ) {
        unsafe {
            camerino_gl_draw_target_ex_filtered(
                self.ptr,
                target.ptr,
                source.ptr,
                x,
                y,
                w,
                h,
                corner_radius,
                crop_l,
                crop_t,
                crop_r,
                crop_b,
                opacity,
                flags,
                scale,
                scale_filter_code(scale_filter),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_target_ex_filtered_rotated(
        &self,
        target: &GlTarget,
        source: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
        crop_l: f32,
        crop_t: f32,
        crop_r: f32,
        crop_b: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        scale_filter: ScaleFilter,
        rot_deg: f32,
        rot_pivot_x: f32,
        rot_pivot_y: f32,
    ) {
        unsafe {
            camerino_gl_draw_target_ex_filtered_rotated(
                self.ptr,
                target.ptr,
                source.ptr,
                x,
                y,
                w,
                h,
                corner_radius,
                crop_l,
                crop_t,
                crop_r,
                crop_b,
                opacity,
                flags,
                scale,
                scale_filter_code(scale_filter),
                rot_deg,
                rot_pivot_x,
                rot_pivot_y,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_target_masked(
        &self,
        target: &GlTarget,
        source: &GlTarget,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
        flags: c_int,
        scale: f32,
        mask_x: f32,
        mask_y: f32,
        mask_w: f32,
        mask_h: f32,
        mask_radius: f32,
        mask_pivot_x: f32,
        mask_pivot_y: f32,
        mask_rot_deg: f32,
    ) {
        unsafe {
            camerino_gl_draw_target_masked(
                self.ptr,
                target.ptr,
                source.ptr,
                x,
                y,
                w,
                h,
                opacity,
                flags,
                scale,
                mask_x,
                mask_y,
                mask_w,
                mask_h,
                mask_radius,
                mask_pivot_x,
                mask_pivot_y,
                mask_rot_deg,
            );
        }
    }

    pub fn texture_create(&self, w: u32, h: u32, pixels: &[u8]) -> u32 {
        unsafe {
            camerino_gl_texture_create(
                self.ptr,
                w as c_int,
                h as c_int,
                if pixels.is_empty() {
                    ptr::null()
                } else {
                    pixels.as_ptr() as *const c_void
                },
            )
        }
    }

    pub fn texture_update(&self, texture: u32, w: u32, h: u32, pixels: &[u8]) {
        unsafe {
            camerino_gl_texture_update(
                self.ptr,
                texture,
                w as c_int,
                h as c_int,
                if pixels.is_empty() {
                    ptr::null()
                } else {
                    pixels.as_ptr() as *const c_void
                },
            );
        }
    }

    pub fn texture_destroy(&self, texture: u32) {
        if texture != 0 {
            unsafe {
                camerino_gl_texture_destroy(self.ptr, texture);
            }
        }
    }

    /// Binds an existing EGLImage to `texture`.
    ///
    /// # Safety
    /// `egl_image` must be a valid `EGLImage` handle for the current EGL display.
    pub unsafe fn texture_bind_egl_image(&self, texture: u32, egl_image: *mut c_void) -> bool {
        unsafe { camerino_gl_texture_bind_egl_image(self.ptr, texture, egl_image) != 0 }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn texture_update_dmabuf(
        &self,
        texture: u32,
        w: u32,
        h: u32,
        fourcc: u32,
        modifier: u64,
        fd: i32,
        offset: u32,
        stride: u32,
    ) -> bool {
        unsafe {
            camerino_gl_texture_update_dmabuf(
                self.ptr,
                texture,
                w as c_int,
                h as c_int,
                fourcc,
                modifier,
                fd,
                offset as c_int,
                stride as c_int,
            ) != 0
        }
    }

    pub fn dmabuf_modifiers(&self, fourcc: u32) -> Vec<u64> {
        let mut buf = [0u64; 64];
        let n = unsafe {
            camerino_gl_query_dmabuf_modifiers(
                self.ptr,
                fourcc,
                buf.as_mut_ptr(),
                buf.len() as c_int,
            )
        };
        let n = n.clamp(0, buf.len() as c_int) as usize;
        buf[..n].to_vec()
    }

    pub fn has_dmabuf_export(&self) -> bool {
        unsafe { camerino_gl_has_dmabuf_export(self.ptr) != 0 }
    }

    pub fn export_target_dmabuf(&self, target: &GlTarget) -> Option<DmabufExport> {
        let mut fourcc = 0u32;
        let mut modifier = 0u64;
        let mut fd: c_int = -1;
        let mut stride: c_int = 0;
        let mut offset: c_int = 0;
        let ok = unsafe {
            camerino_gl_target_export_dmabuf(
                self.ptr,
                target.ptr,
                &mut fourcc,
                &mut modifier,
                &mut fd,
                &mut stride,
                &mut offset,
            )
        };
        if ok == 0 || fd < 0 {
            return None;
        }
        Some(DmabufExport {
            fourcc,
            modifier,
            fd,
            stride: stride.max(0) as u32,
            offset: offset.max(0) as u32,
        })
    }

    pub fn read_target(&self, target: &GlTarget, dst: &mut [u8]) -> bool {
        let need = target.width as usize * target.height as usize * 4;
        if dst.len() < need {
            return false;
        }
        unsafe { camerino_gl_read_target(self.ptr, target.ptr, dst.as_mut_ptr()) != 0 }
    }
}

impl Drop for GlEngine {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { camerino_gl_destroy(self.ptr) };
            self.ptr = ptr::null_mut();
        }
    }
}

pub struct DmabufExport {
    pub fourcc: u32,
    pub modifier: u64,
    pub fd: i32,
    pub stride: u32,
    pub offset: u32,
}

pub struct GlTarget {
    ptr: *mut CamerinoTarget,
    gl: *mut CamerinoGL,
    pub width: u32,
    pub height: u32,
}

impl GlTarget {
    pub fn texture_id(&self) -> u32 {
        unsafe { camerino_gl_target_texture(self.ptr) }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        let w = w.max(1);
        let h = h.max(1);
        if self.width == w && self.height == h {
            return;
        }
        unsafe {
            camerino_gl_target_resize(self.gl, self.ptr, w as c_int, h as c_int);
        }
        self.width = w;
        self.height = h;
    }
}

impl Drop for GlTarget {
    fn drop(&mut self) {
        if !self.ptr.is_null() && !self.gl.is_null() {
            unsafe { camerino_gl_target_destroy(self.gl, self.ptr) };
            self.ptr = ptr::null_mut();
        }
    }
}
