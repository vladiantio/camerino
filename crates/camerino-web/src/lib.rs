use camerino_contracts::gl::GlAccess;
use std::ffi::{c_char, c_int, c_void, CString};

#[repr(C)]
pub struct CamerinoWeb {
    _private: [u8; 0],
}

pub type WebFrameCallback = extern "C" fn(
    user: *mut c_void,
    web: *mut CamerinoWeb,
    width: c_int,
    height: c_int,
    egl_image: *mut c_void,
    shm_pixels: *const u8,
    stride: c_int,
);

type GlPrepareCallback = extern "C" fn(*mut c_void);

/// WebKit's GStreamer media backend picks the VA-API VP9 alpha decoder
/// (`vavp9alphadecodebin`), which outputs corrupt frames for transparent WebM
/// videos on this machine. Lower its rank so decodebin uses the libvpx software
/// alpha decoder (`vp9alphadecodebin`) instead, while other hardware decoders
/// keep their ranks.
pub fn configure_gstreamer_ranks() {
    const FEATURE: &str = "vavp9alphadecodebin:0";
    let mut value = std::env::var_os("GST_PLUGIN_FEATURE_RANK").unwrap_or_default();
    if !value.is_empty() {
        value.push(",");
    }
    value.push(FEATURE);
    std::env::set_var("GST_PLUGIN_FEATURE_RANK", value);
}

extern "C" {
    fn camerino_web_init(
        egl_display: *mut c_void,
        drm_card: *const c_char,
        drm_render: *const c_char,
        prepare_cb: Option<GlPrepareCallback>,
        prepare_user: *mut c_void,
    ) -> c_int;
    fn camerino_web_new(
        url: *const c_char,
        width: c_int,
        height: c_int,
        transparent: c_int,
        css: *const c_char,
        js: *const c_char,
        muted: c_int,
        cb: Option<WebFrameCallback>,
        user: *mut c_void,
    ) -> *mut CamerinoWeb;
    fn camerino_web_set_muted(web: *mut CamerinoWeb, muted: c_int);
    fn camerino_web_reload(web: *mut CamerinoWeb);
    fn camerino_web_destroy(web: *mut CamerinoWeb);
}

pub struct WebEngine;

impl WebEngine {
    pub fn init(access: GlAccess) -> Result<Self, String> {
        let card = CString::new(access.drm_card).map_err(|e| e.to_string())?;
        let render = CString::new(access.drm_render_node).map_err(|e| e.to_string())?;
        let ok = unsafe {
            camerino_web_init(
                access.egl_display,
                card.as_ptr(),
                render.as_ptr(),
                Some(access.make_current),
                access.user,
            )
        };
        if ok == 0 {
            Err("Failed to initialize WPE WebKit platform".to_string())
        } else {
            Ok(WebEngine)
        }
    }
}

pub struct WebView {
    ptr: *mut CamerinoWeb,
}

impl WebView {
    /// Creates a WPE web view whose frame callback receives `user`.
    ///
    /// # Safety
    /// `user` must stay valid until this `WebView` is dropped, and `cb` must
    /// only interpret it according to that lifetime.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn new(
        url: &str,
        width: u32,
        height: u32,
        transparent: bool,
        css: &str,
        js: &str,
        muted: bool,
        cb: WebFrameCallback,
        user: *mut c_void,
    ) -> Option<Self> {
        let c_url = CString::new(url).ok()?;
        let c_css = CString::new(css).ok()?;
        let c_js = CString::new(js).ok()?;
        let ptr = unsafe {
            camerino_web_new(
                c_url.as_ptr(),
                width as c_int,
                height as c_int,
                if transparent { 1 } else { 0 },
                c_css.as_ptr(),
                c_js.as_ptr(),
                if muted { 1 } else { 0 },
                Some(cb),
                user,
            )
        };
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_set_muted(self.ptr, if muted { 1 } else { 0 }) };
        }
    }

    pub fn reload(&self) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_reload(self.ptr) };
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_destroy(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}
