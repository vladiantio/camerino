use camerino_contracts::gl::GlAccess;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;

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
pub type WebCursorCallback = extern "C" fn(
    user: *mut c_void,
    name: *const c_char,
    bytes: *const u8,
    width: c_int,
    height: c_int,
    stride: c_int,
    hotspot_x: c_int,
    hotspot_y: c_int,
);
pub type WebScriptDialogCallback = extern "C" fn(
    user: *mut c_void,
    id: c_int,
    dialog_type: c_int,
    message: *const c_char,
    default_text: *const c_char,
);
pub type WebAuthCallback = extern "C" fn(
    user: *mut c_void,
    id: c_int,
    host: *const c_char,
    port: c_int,
    realm: *const c_char,
    is_proxy: c_int,
    retry: c_int,
);
pub type WebFileChooserCallback =
    extern "C" fn(user: *mut c_void, id: c_int, select_multiple: c_int);
pub type WebLoadStateCallback = extern "C" fn(user: *mut c_void, state: c_int);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WebCallbacks {
    pub frame: Option<WebFrameCallback>,
    pub cursor: Option<WebCursorCallback>,
    pub script_dialog: Option<WebScriptDialogCallback>,
    pub auth: Option<WebAuthCallback>,
    pub file_chooser: Option<WebFileChooserCallback>,
    pub load_state: Option<WebLoadStateCallback>,
    pub user: *mut c_void,
}

impl Default for WebCallbacks {
    fn default() -> Self {
        Self {
            frame: None,
            cursor: None,
            script_dialog: None,
            auth: None,
            file_chooser: None,
            load_state: None,
            user: std::ptr::null_mut(),
        }
    }
}

pub const MODIFIER_CONTROL: u32 = 1 << 0;
pub const MODIFIER_SHIFT: u32 = 1 << 1;
pub const MODIFIER_ALT: u32 = 1 << 2;
pub const MODIFIER_META: u32 = 1 << 3;
pub const MODIFIER_CAPS_LOCK: u32 = 1 << 4;

pub const POINTER_MOVE: i32 = 0;
pub const POINTER_ENTER: i32 = 1;
pub const POINTER_LEAVE: i32 = 2;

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
        data_dir: *const c_char,
        cache_dir: *const c_char,
    ) -> c_int;
    fn camerino_web_new(
        url: *const c_char,
        width: c_int,
        height: c_int,
        transparent: c_int,
        css: *const c_char,
        js: *const c_char,
        muted: c_int,
        callbacks: *const WebCallbacks,
    ) -> *mut CamerinoWeb;
    fn camerino_web_set_muted(web: *mut CamerinoWeb, muted: c_int);
    fn camerino_web_set_visible(web: *mut CamerinoWeb, visible: c_int);
    fn camerino_web_reload(web: *mut CamerinoWeb);
    fn camerino_web_load_uri(web: *mut CamerinoWeb, uri: *const c_char);
    fn camerino_web_load_html(
        web: *mut CamerinoWeb,
        content: *const c_char,
        base_uri: *const c_char,
    );
    fn camerino_web_go_back(web: *mut CamerinoWeb);
    fn camerino_web_go_forward(web: *mut CamerinoWeb);
    fn camerino_web_set_focus(web: *mut CamerinoWeb, focused: c_int);
    fn camerino_web_destroy(web: *mut CamerinoWeb);
    fn camerino_web_pointer_move(
        web: *mut CamerinoWeb,
        kind: c_int,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        modifiers: u32,
    );
    fn camerino_web_pointer_button(
        web: *mut CamerinoWeb,
        pressed: c_int,
        button: u32,
        x: f64,
        y: f64,
        modifiers: u32,
        press_count: u32,
    );
    fn camerino_web_scroll(
        web: *mut CamerinoWeb,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: c_int,
        modifiers: u32,
    );
    fn camerino_web_key(
        web: *mut CamerinoWeb,
        pressed: c_int,
        keycode: u32,
        keyval: u32,
        modifiers: u32,
    );
    fn camerino_web_insert_text(web: *mut CamerinoWeb, text: *const c_char);
    fn camerino_web_script_dialog_response(
        web: *mut CamerinoWeb,
        id: c_int,
        confirmed: c_int,
        text: *const c_char,
    );
    fn camerino_web_auth_response(
        web: *mut CamerinoWeb,
        id: c_int,
        use_credentials: c_int,
        username: *const c_char,
        password: *const c_char,
    );
    fn camerino_web_file_chooser_response(
        web: *mut CamerinoWeb,
        id: c_int,
        files: *const *const c_char,
        n_files: c_int,
    );
    fn camerino_web_clear_data();
    fn camerino_web_poll_data_cleared() -> c_int;
    fn camerino_web_set_clipboard_text(text: *const c_char);
    fn camerino_web_take_clipboard_write() -> *mut c_char;
    fn camerino_web_free_string(text: *mut c_char);
}

pub struct WebEngine;

impl WebEngine {
    pub fn init(access: GlAccess, data_dir: &Path, cache_dir: &Path) -> Result<Self, String> {
        let card = CString::new(access.drm_card).map_err(|e| e.to_string())?;
        let render = CString::new(access.drm_render_node).map_err(|e| e.to_string())?;
        let data =
            CString::new(data_dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let cache =
            CString::new(cache_dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let ok = unsafe {
            camerino_web_init(
                access.egl_display,
                card.as_ptr(),
                render.as_ptr(),
                Some(access.make_current),
                access.user,
                data.as_ptr(),
                cache.as_ptr(),
            )
        };
        if ok == 0 {
            Err("Failed to initialize WPE WebKit platform".to_string())
        } else {
            Ok(WebEngine)
        }
    }

    pub fn clear_data(&self) {
        unsafe { camerino_web_clear_data() };
    }

    pub fn poll_data_cleared(&self) -> bool {
        unsafe { camerino_web_poll_data_cleared() != 0 }
    }

    pub fn set_clipboard_text(&self, text: &str) {
        if let Ok(c_text) = CString::new(text) {
            unsafe { camerino_web_set_clipboard_text(c_text.as_ptr()) };
        }
    }

    pub fn take_clipboard_write(&self) -> Option<String> {
        unsafe {
            let ptr = camerino_web_take_clipboard_write();
            if ptr.is_null() {
                None
            } else {
                let text = CStr::from_ptr(ptr).to_string_lossy().into_owned();
                camerino_web_free_string(ptr);
                Some(text)
            }
        }
    }
}

pub struct WebView {
    ptr: *mut CamerinoWeb,
}

impl WebView {
    /// Creates a WPE web view whose callbacks receive `callbacks.user`.
    ///
    /// # Safety
    /// `callbacks.user` must stay valid until this `WebView` is dropped, and the
    /// callback functions must only interpret it according to that lifetime.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn new(
        url: &str,
        width: u32,
        height: u32,
        transparent: bool,
        css: &str,
        js: &str,
        muted: bool,
        callbacks: WebCallbacks,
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
                &callbacks,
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

    pub fn set_visible(&self, visible: bool) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_set_visible(self.ptr, if visible { 1 } else { 0 }) };
        }
    }

    pub fn reload(&self) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_reload(self.ptr) };
        }
    }

    pub fn load_uri(&self, uri: &str) {
        if !self.ptr.is_null() {
            if let Ok(c_uri) = CString::new(uri) {
                unsafe { camerino_web_load_uri(self.ptr, c_uri.as_ptr()) };
            }
        }
    }

    pub fn load_html(&self, html: &str) {
        if !self.ptr.is_null() {
            if let Ok(c_html) = CString::new(html) {
                unsafe { camerino_web_load_html(self.ptr, c_html.as_ptr(), std::ptr::null()) };
            }
        }
    }

    pub fn go_back(&self) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_go_back(self.ptr) };
        }
    }

    pub fn go_forward(&self) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_go_forward(self.ptr) };
        }
    }

    pub fn set_focus(&self, focused: bool) {
        if !self.ptr.is_null() {
            unsafe { camerino_web_set_focus(self.ptr, if focused { 1 } else { 0 }) };
        }
    }

    pub fn pointer_move(
        &self,
        kind: i32,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        modifiers: u32,
    ) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_web_pointer_move(
                    self.ptr,
                    kind as c_int,
                    x,
                    y,
                    delta_x,
                    delta_y,
                    modifiers,
                )
            };
        }
    }

    pub fn pointer_button(
        &self,
        pressed: bool,
        button: u32,
        x: f64,
        y: f64,
        modifiers: u32,
        press_count: u32,
    ) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_web_pointer_button(
                    self.ptr,
                    if pressed { 1 } else { 0 },
                    button,
                    x,
                    y,
                    modifiers,
                    press_count,
                )
            };
        }
    }

    pub fn scroll(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        modifiers: u32,
    ) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_web_scroll(
                    self.ptr,
                    x,
                    y,
                    delta_x,
                    delta_y,
                    if precise { 1 } else { 0 },
                    modifiers,
                )
            };
        }
    }

    pub fn key(&self, pressed: bool, keycode: u32, keyval: u32, modifiers: u32) {
        if !self.ptr.is_null() {
            unsafe {
                camerino_web_key(
                    self.ptr,
                    if pressed { 1 } else { 0 },
                    keycode,
                    keyval,
                    modifiers,
                )
            };
        }
    }

    pub fn insert_text(&self, text: &str) {
        if !self.ptr.is_null() {
            if let Ok(c_text) = CString::new(text) {
                unsafe { camerino_web_insert_text(self.ptr, c_text.as_ptr()) };
            }
        }
    }

    pub fn script_dialog_response(&self, id: i32, confirmed: bool, text: Option<&str>) {
        if !self.ptr.is_null() {
            let c_text = text.and_then(|t| CString::new(t).ok());
            let ptr = c_text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
            unsafe {
                camerino_web_script_dialog_response(
                    self.ptr,
                    id,
                    if confirmed { 1 } else { 0 },
                    ptr,
                )
            };
        }
    }

    pub fn auth_response(&self, id: i32, credentials: Option<(&str, &str)>) {
        if !self.ptr.is_null() {
            match credentials {
                Some((username, password)) => {
                    let c_user = CString::new(username).unwrap_or_default();
                    let c_pass = CString::new(password).unwrap_or_default();
                    unsafe {
                        camerino_web_auth_response(
                            self.ptr,
                            id,
                            1,
                            c_user.as_ptr(),
                            c_pass.as_ptr(),
                        )
                    };
                }
                None => unsafe {
                    camerino_web_auth_response(self.ptr, id, 0, std::ptr::null(), std::ptr::null())
                },
            }
        }
    }

    pub fn file_chooser_response(&self, id: i32, files: Option<&[String]>) {
        if !self.ptr.is_null() {
            match files {
                Some(files) if !files.is_empty() => {
                    let c_files: Vec<CString> = files
                        .iter()
                        .filter_map(|f| CString::new(f.as_str()).ok())
                        .collect();
                    let mut ptrs: Vec<*const c_char> = c_files.iter().map(|f| f.as_ptr()).collect();
                    ptrs.push(std::ptr::null());
                    unsafe {
                        camerino_web_file_chooser_response(
                            self.ptr,
                            id,
                            ptrs.as_ptr(),
                            c_files.len() as c_int,
                        )
                    };
                }
                _ => unsafe {
                    camerino_web_file_chooser_response(self.ptr, id, std::ptr::null(), 0)
                },
            }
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
