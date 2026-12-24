use crate::config::{ColorRange, ColorSpace, ScaleFilter};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

pub const FLAG_PREMULT: c_int = 1;
pub const FLAG_SWIZZLE: c_int = 2;
pub const FLAG_FLIP: c_int = 4;
pub const FLAG_OPAQUE: c_int = 8;
pub const FLAG_COPY: c_int = 16;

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
        v: *mut CamerinoTarget,
        format: c_int,
        color_space: c_int,
        color_range: c_int,
        scale_filter: c_int,
        out_w: c_int,
        out_h: c_int,
    ) -> c_int;
    fn camerino_gl_read_plane(
        gl: *mut CamerinoGL,
        target: *mut CamerinoTarget,
        dst: *mut u8,
    ) -> c_int;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum YuvFormat {
    Nv12,
    I420,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct YuvConversionSpec {
    pub width: u32,
    pub height: u32,
    pub format: YuvFormat,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
    pub scale_filter: ScaleFilter,
}

pub struct YuvFrameConverter {
    width: u32,
    height: u32,
    format: YuvFormat,
    y: GlTarget,
    u: GlTarget,
    v: Option<GlTarget>,
}

impl YuvFrameConverter {
    pub fn new(gl: &GlEngine, width: u32, height: u32, format: YuvFormat) -> Option<Self> {
        if width < 2 || height < 2 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return None;
        }
        let y = gl.target_new_format(width, height, 1)?;
        let (u, v) = match format {
            YuvFormat::Nv12 => (gl.target_new_format(width / 2, height / 2, 2)?, None),
            YuvFormat::I420 => (
                gl.target_new_format(width / 2, height / 2, 1)?,
                Some(gl.target_new_format(width / 2, height / 2, 1)?),
            ),
        };
        Some(Self {
            width,
            height,
            format,
            y,
            u,
            v,
        })
    }

    pub fn convert(
        &self,
        gl: &GlEngine,
        source: &GlTarget,
        spec: &YuvConversionSpec,
    ) -> Option<Vec<u8>> {
        if spec.width != self.width || spec.height != self.height || spec.format != self.format {
            return None;
        }
        gl.make_current();
        let format = match self.format {
            YuvFormat::Nv12 => 0,
            YuvFormat::I420 => 1,
        };
        let color_space = match spec.color_space {
            ColorSpace::Bt709 => 0,
            ColorSpace::Bt601 => 1,
        };
        let color_range = match spec.color_range {
            ColorRange::Limited => 0,
            ColorRange::Full => 1,
        };
        let scale_filter = match spec.scale_filter {
            ScaleFilter::Nearest => 0,
            ScaleFilter::Area => 1,
            ScaleFilter::Bilinear => 2,
            ScaleFilter::Bicubic => 3,
        };
        let v_ptr = self.v.as_ref().map(|t| t.ptr).unwrap_or(ptr::null_mut());
        let ok = unsafe {
            camerino_gl_convert_yuv(
                gl.ptr,
                source.ptr,
                self.y.ptr,
                self.u.ptr,
                v_ptr,
                format,
                color_space,
                color_range,
                scale_filter,
                self.width as c_int,
                self.height as c_int,
            )
        };
        if ok == 0 {
            return None;
        }
        let y_len = (self.width as usize) * (self.height as usize);
        let chroma_len = y_len / 4;
        let mut out = vec![0u8; y_len + chroma_len * 2];
        let out_ptr = out.as_mut_ptr();
        let read_y = unsafe { camerino_gl_read_plane(gl.ptr, self.y.ptr, out_ptr) != 0 };
        if !read_y {
            return None;
        }
        let read_u = unsafe { camerino_gl_read_plane(gl.ptr, self.u.ptr, out_ptr.add(y_len)) != 0 };
        if !read_u {
            return None;
        }
        if let Some(v) = self.v.as_ref() {
            let read_v = unsafe {
                camerino_gl_read_plane(gl.ptr, v.ptr, out_ptr.add(y_len + chroma_len)) != 0
            };
            if !read_v {
                return None;
            }
        }
        Some(out)
    }
}

pub unsafe fn raw_make_current(ptr: *mut CamerinoGL) {
    camerino_gl_make_current(ptr);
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

    pub fn texture_bind_egl_image(&self, texture: u32, egl_image: *mut c_void) -> bool {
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
