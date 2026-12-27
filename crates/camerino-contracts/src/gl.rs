use std::ffi::c_void;

/// Callback matching the render crate's C-compatible GL make-current helper.
pub type MakeCurrentCallback = extern "C" fn(*mut c_void);

/// Opaque GL/EGL handoff from the render crate to the browser platform crate.
#[derive(Clone, Debug)]
pub struct GlAccess {
    pub egl_display: *mut c_void,
    pub drm_card: String,
    pub drm_render_node: String,
    pub make_current: MakeCurrentCallback,
    pub user: *mut c_void,
}
