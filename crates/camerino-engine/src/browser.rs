use super::*;
use camerino_render::gl::GlEngine;
use std::ffi::{c_char, c_int, CStr};

pub const BROWSER_MODIFIER_CONTROL: u32 = 1 << 0;
pub const BROWSER_MODIFIER_SHIFT: u32 = 1 << 1;
pub const BROWSER_MODIFIER_ALT: u32 = 1 << 2;
pub const BROWSER_MODIFIER_META: u32 = 1 << 3;
pub const BROWSER_MODIFIER_CAPS_LOCK: u32 = 1 << 4;
pub const BROWSER_MODIFIER_POINTER_BUTTON1: u32 = 1 << 8;
pub const BROWSER_MODIFIER_POINTER_BUTTON2: u32 = 1 << 9;
pub const BROWSER_MODIFIER_POINTER_BUTTON3: u32 = 1 << 10;
pub const BROWSER_MODIFIER_POINTER_BUTTON4: u32 = 1 << 11;
pub const BROWSER_MODIFIER_POINTER_BUTTON5: u32 = 1 << 12;

pub const BROWSER_POINTER_MOVE: i32 = 0;
pub const BROWSER_POINTER_ENTER: i32 = 1;
pub const BROWSER_POINTER_LEAVE: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserScriptDialogKind {
    Alert,
    Confirm,
    Prompt,
    BeforeUnload,
}

#[derive(Clone, Debug)]
pub enum BrowserUiEvent {
    Cursor {
        source_id: String,
        name: Option<String>,
    },
    ScriptDialog {
        source_id: String,
        id: i32,
        kind: BrowserScriptDialogKind,
        message: String,
        default_text: String,
    },
    Auth {
        source_id: String,
        id: i32,
        host: String,
        port: u16,
        realm: String,
        is_proxy: bool,
        retry: bool,
    },
    FileChooser {
        source_id: String,
        id: i32,
        multiple: bool,
    },
}

fn push_browser_event(user: *mut c_void, event: BrowserWebEvent) {
    if user.is_null() {
        return;
    }
    let shared_cell = unsafe { &*(user as *const RefCell<BrowserShared>) };
    if let Ok(mut shared) = shared_cell.try_borrow_mut() {
        shared.events.push(event);
    }
}

fn cstr_or_empty(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

pub(crate) extern "C" fn browser_cursor_callback(
    user: *mut c_void,
    name: *const c_char,
    bytes: *const u8,
    width: c_int,
    height: c_int,
    stride: c_int,
    hotspot_x: c_int,
    hotspot_y: c_int,
) {
    let _ = (width, height, stride, hotspot_x, hotspot_y);
    if !bytes.is_null() {
        push_browser_event(user, BrowserWebEvent::Cursor(None));
    } else if !name.is_null() {
        let name = cstr_or_empty(name);
        push_browser_event(user, BrowserWebEvent::Cursor(Some(name)));
    }
}

pub(crate) extern "C" fn browser_script_dialog_callback(
    user: *mut c_void,
    id: c_int,
    dialog_type: c_int,
    message: *const c_char,
    default_text: *const c_char,
) {
    let kind = match dialog_type {
        0 => BrowserScriptDialogKind::Alert,
        1 => BrowserScriptDialogKind::Confirm,
        2 => BrowserScriptDialogKind::Prompt,
        3 => BrowserScriptDialogKind::BeforeUnload,
        _ => BrowserScriptDialogKind::Alert,
    };
    push_browser_event(
        user,
        BrowserWebEvent::ScriptDialog {
            id,
            kind,
            message: cstr_or_empty(message),
            default_text: cstr_or_empty(default_text),
        },
    );
}

pub(crate) extern "C" fn browser_auth_callback(
    user: *mut c_void,
    id: c_int,
    host: *const c_char,
    port: c_int,
    realm: *const c_char,
    is_proxy: c_int,
    retry: c_int,
) {
    push_browser_event(
        user,
        BrowserWebEvent::Auth {
            id,
            host: cstr_or_empty(host),
            port: port.clamp(0, u16::MAX as c_int) as u16,
            realm: cstr_or_empty(realm),
            is_proxy: is_proxy != 0,
            retry: retry != 0,
        },
    );
}

pub(crate) extern "C" fn browser_file_chooser_callback(
    user: *mut c_void,
    id: c_int,
    select_multiple: c_int,
) {
    push_browser_event(
        user,
        BrowserWebEvent::FileChooser {
            id,
            multiple: select_multiple != 0,
        },
    );
}

fn checker_pixels(width: u32, height: u32) -> Vec<u8> {
    const TILE: u32 = 16;
    const LIGHT: [u8; 4] = [0xc8, 0xc8, 0xc8, 0xff];
    const DARK: [u8; 4] = [0xa0, 0xa0, 0xa0, 0xff];
    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let color = if ((x / TILE) + (y / TILE)).is_multiple_of(2) {
                LIGHT
            } else {
                DARK
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    pixels
}

pub(crate) struct BrowserInteraction {
    target: GlTarget,
    checker_texture: u32,
    ring: PreviewDmabufRing,
    width: u32,
    height: u32,
    rendered_seq: Option<u64>,
    gl: Rc<GlEngine>,
}

impl BrowserInteraction {
    fn new(gl: Rc<GlEngine>, width: u32, height: u32) -> Self {
        let target = gl.target_new(width, height);
        let ring = PreviewDmabufRing::new(gl.clone(), width, height);
        let pixels = checker_pixels(width, height);
        let checker_texture = gl.texture_create(width, height, &pixels);
        Self {
            target,
            checker_texture,
            ring,
            width,
            height,
            rendered_seq: None,
            gl,
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        if self.width == width && self.height == height {
            return;
        }
        self.target.resize(width, height);
        self.ring.resize(width, height);
        if self.checker_texture != 0 {
            self.gl.texture_destroy(self.checker_texture);
        }
        let pixels = checker_pixels(width, height);
        self.checker_texture = self.gl.texture_create(width, height, &pixels);
        self.width = width;
        self.height = height;
        self.rendered_seq = None;
    }
}

impl Drop for BrowserInteraction {
    fn drop(&mut self) {
        if self.checker_texture != 0 {
            self.gl.texture_destroy(self.checker_texture);
            self.checker_texture = 0;
        }
    }
}

impl Engine {
    fn browser_view(&self, source_id: &str) -> Option<&WebView> {
        self.sources
            .get(source_id)
            .and_then(|rt| rt.browser.as_ref())
            .map(|browser| &browser.view)
    }

    pub fn browser_available(&self, source_id: &str) -> bool {
        self.browser_view(source_id).is_some()
            || self.profile.source(source_id).is_some_and(|source| {
                matches!(source.kind, SourceKind::Browser { .. })
                    && source.shuts_down_when_not_visible()
            })
    }

    pub fn open_browser_interaction(&mut self, source_id: &str) {
        self.browser_interactions_open.insert(source_id.to_string());
        if let Some(interaction) = self.browser_interactions.get_mut(source_id) {
            interaction.rendered_seq = None;
        }
        self.update_source_activity();
    }

    pub fn close_browser_interaction(&mut self, source_id: &str) {
        self.browser_interactions_open.remove(source_id);
        self.browser_interactions.remove(source_id);
        self.update_source_activity();
    }

    /// Renders the Browser Source's live frame over a neutral checkerboard into
    /// its interaction target. Returns the page size when a new frame was
    /// rendered, or None when the page has not produced damage since the last
    /// call.
    pub fn render_browser_interaction(&mut self, source_id: &str) -> Option<(u32, u32)> {
        let rt = self.sources.get(source_id)?;
        let browser = rt.browser.as_ref()?;
        let Ok(gpu) = browser.shared.try_borrow() else {
            return None;
        };
        let width = gpu.target.width.max(1);
        let height = gpu.target.height.max(1);
        let seq = gpu.seq;
        if let Some(interaction) = self.browser_interactions.get(source_id) {
            if interaction.width == width
                && interaction.height == height
                && interaction.rendered_seq == Some(seq)
            {
                return None;
            }
        }
        let gl = self.gl.clone();
        gl.make_current();
        if !self.browser_interactions.contains_key(source_id) {
            let interaction = BrowserInteraction::new(gl.clone(), width, height);
            self.browser_interactions
                .insert(source_id.to_string(), interaction);
        }
        let interaction = self.browser_interactions.get_mut(source_id)?;
        interaction.resize(width, height);
        gl.bind_target(Some(&interaction.target));
        gl.clear(0.16, 0.16, 0.16, 1.0);
        gl.draw_texture(
            &interaction.target,
            interaction.checker_texture,
            width as f32,
            height as f32,
            0.0,
            0.0,
            width as f32,
            height as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0,
            1.0,
        );
        gl.draw_target_ex(
            &interaction.target,
            &gpu.target,
            0.0,
            0.0,
            width as f32,
            height as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_FLIP | FLAG_PREMULT,
            1.0,
        );
        interaction.rendered_seq = Some(seq);
        Some((width, height))
    }

    pub fn export_browser_interaction_dmabuf(
        &mut self,
        source_id: &str,
    ) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        let Some(interaction) = self.browser_interactions.get_mut(source_id) else {
            return Err(PreviewExportError::Unavailable);
        };
        interaction.ring.export(&interaction.target)
    }

    pub fn read_browser_interaction(&mut self, source_id: &str) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let interaction = self.browser_interactions.get(source_id)?;
        let width = interaction.target.width;
        let height = interaction.target.height;
        let mut buf = vec![0u8; (width * height * 4) as usize];
        if self.gl.read_target(&interaction.target, &mut buf) {
            Some((buf, width, height))
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn browser_pointer_move(
        &self,
        source_id: &str,
        kind: i32,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        modifiers: u32,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.pointer_move(kind, x, y, delta_x, delta_y, modifiers);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn browser_pointer_button(
        &self,
        source_id: &str,
        pressed: bool,
        button: u32,
        x: f64,
        y: f64,
        modifiers: u32,
        press_count: u32,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.pointer_button(pressed, button, x, y, modifiers, press_count);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn browser_scroll(
        &self,
        source_id: &str,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        modifiers: u32,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.scroll(x, y, delta_x, delta_y, precise, modifiers);
        }
    }

    pub fn browser_key(
        &self,
        source_id: &str,
        pressed: bool,
        keycode: u32,
        keyval: u32,
        modifiers: u32,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.key(pressed, keycode, keyval, modifiers);
        }
    }

    pub fn browser_insert_text(&self, source_id: &str, text: &str) {
        if let Some(view) = self.browser_view(source_id) {
            view.insert_text(text);
        }
    }

    pub fn browser_set_focus(&self, source_id: &str, focused: bool) {
        if let Some(view) = self.browser_view(source_id) {
            view.set_focus(focused);
        }
    }

    pub fn browser_go_back(&self, source_id: &str) {
        if let Some(view) = self.browser_view(source_id) {
            view.go_back();
        }
    }

    pub fn browser_go_forward(&self, source_id: &str) {
        if let Some(view) = self.browser_view(source_id) {
            view.go_forward();
        }
    }

    pub fn respond_browser_script_dialog(
        &self,
        source_id: &str,
        id: i32,
        confirmed: bool,
        text: Option<&str>,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.script_dialog_response(id, confirmed, text);
        }
    }

    pub fn respond_browser_auth(
        &self,
        source_id: &str,
        id: i32,
        credentials: Option<(&str, &str)>,
    ) {
        if let Some(view) = self.browser_view(source_id) {
            view.auth_response(id, credentials);
        }
    }

    pub fn respond_browser_file_chooser(&self, source_id: &str, id: i32, files: Option<&[String]>) {
        if let Some(view) = self.browser_view(source_id) {
            view.file_chooser_response(id, files);
        }
    }

    pub fn drain_browser_ui_events(&mut self) -> Vec<BrowserUiEvent> {
        let mut events = Vec::new();
        for (source_id, rt) in &self.sources {
            let Some(browser) = rt.browser.as_ref() else {
                continue;
            };
            let Ok(mut shared) = browser.shared.try_borrow_mut() else {
                continue;
            };
            for event in shared.events.drain(..) {
                let event = match event {
                    BrowserWebEvent::Cursor(name) => BrowserUiEvent::Cursor {
                        source_id: source_id.clone(),
                        name,
                    },
                    BrowserWebEvent::ScriptDialog {
                        id,
                        kind,
                        message,
                        default_text,
                    } => BrowserUiEvent::ScriptDialog {
                        source_id: source_id.clone(),
                        id,
                        kind,
                        message,
                        default_text,
                    },
                    BrowserWebEvent::Auth {
                        id,
                        host,
                        port,
                        realm,
                        is_proxy,
                        retry,
                    } => BrowserUiEvent::Auth {
                        source_id: source_id.clone(),
                        id,
                        host,
                        port,
                        realm,
                        is_proxy,
                        retry,
                    },
                    BrowserWebEvent::FileChooser { id, multiple } => BrowserUiEvent::FileChooser {
                        source_id: source_id.clone(),
                        id,
                        multiple,
                    },
                };
                events.push(event);
            }
        }
        events
    }

    pub fn set_browser_clipboard_text(&mut self, text: String) {
        self.browser_clipboard_text = Some(text.clone());
        if let Some(engine) = self.web_engine.as_ref() {
            engine.set_clipboard_text(&text);
        }
    }

    pub fn take_browser_clipboard_write(&mut self) -> Option<String> {
        self.web_engine
            .as_ref()
            .and_then(|engine| engine.take_clipboard_write())
    }

    pub fn start_clear_browser_data(&mut self) -> Result<(), String> {
        self.ensure_web_engine()?;
        let Some(engine) = self.web_engine.as_ref() else {
            return Err("Failed to initialize WPE WebKit platform".to_string());
        };
        engine.clear_data();
        self.browser_clear_in_progress = true;
        self.browser_data_cleared_notice = false;
        Ok(())
    }

    pub(crate) fn poll_browser_clear_data(&mut self) {
        if !self.browser_clear_in_progress {
            return;
        }
        let done = self
            .web_engine
            .as_ref()
            .is_some_and(|engine| engine.poll_data_cleared());
        if !done {
            return;
        }
        self.browser_clear_in_progress = false;
        let browser_ids: Vec<String> = self
            .profile
            .sources
            .iter()
            .filter(|source| matches!(source.kind, SourceKind::Browser { .. }))
            .map(|source| source.id.clone())
            .collect();
        for id in &browser_ids {
            if let Some(rt) = self.sources.remove(id) {
                self.drop_runtime(rt);
            }
            self.browser_interactions.remove(id);
            self.browser_seen.remove(id);
        }
        let profile = self.profile.clone();
        self.sync_sources(&profile);
        self.update_source_activity();
        self.browser_data_cleared_notice = true;
    }

    pub fn browser_clear_in_progress(&self) -> bool {
        self.browser_clear_in_progress
    }

    pub fn take_browser_data_cleared_notice(&mut self) -> bool {
        std::mem::take(&mut self.browser_data_cleared_notice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checker_alternates_tiles_and_is_opaque() {
        let pixels = checker_pixels(32, 32);
        assert_eq!(pixels.len(), 32 * 32 * 4);
        assert!(pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 0xff));
        let first = &pixels[0..4];
        let next_tile = &pixels[16 * 4..16 * 4 + 4];
        assert_ne!(first, next_tile);
        let below_tile = &pixels[(16 * 32) * 4..(16 * 32) * 4 + 4];
        assert_ne!(first, below_tile);
        let diagonal_tile = &pixels[((16 * 32) + 16) * 4..((16 * 32) + 16) * 4 + 4];
        assert_eq!(first, diagonal_tile);
    }
}
