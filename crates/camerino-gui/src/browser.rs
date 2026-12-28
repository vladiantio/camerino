use super::*;
use camerino_engine::{
    BrowserScriptDialogKind, BrowserUiEvent, BROWSER_MODIFIER_ALT, BROWSER_MODIFIER_CAPS_LOCK,
    BROWSER_MODIFIER_CONTROL, BROWSER_MODIFIER_META, BROWSER_MODIFIER_POINTER_BUTTON1,
    BROWSER_MODIFIER_POINTER_BUTTON2, BROWSER_MODIFIER_POINTER_BUTTON3,
    BROWSER_MODIFIER_POINTER_BUTTON4, BROWSER_MODIFIER_POINTER_BUTTON5, BROWSER_MODIFIER_SHIFT,
    BROWSER_POINTER_ENTER, BROWSER_POINTER_LEAVE, BROWSER_POINTER_MOVE,
};
use gio::prelude::*;
use glib::translate::IntoGlib;

thread_local! {
    static BROWSER_WINDOWS: RefCell<HashMap<String, BrowserInteractionWindow>> =
        RefCell::new(HashMap::new());
    static BROWSER_CLIPBOARD_CONNECTED: Cell<bool> = const { Cell::new(false) };
}

struct BrowserInteractionWindow {
    window: gtk4::Window,
    picture: gtk4::Picture,
    profile_name: String,
}

#[derive(Clone, Copy, Debug)]
struct ContentMap {
    scale: f64,
    offset_x: f64,
    offset_y: f64,
    page_w: f64,
    page_h: f64,
}

fn content_map(widget_w: f64, widget_h: f64, page_w: f64, page_h: f64) -> ContentMap {
    if widget_w <= 0.0 || widget_h <= 0.0 || page_w <= 0.0 || page_h <= 0.0 {
        return ContentMap {
            scale: 0.0,
            offset_x: 0.0,
            offset_y: 0.0,
            page_w,
            page_h,
        };
    }
    let scale = (widget_w / page_w).min(widget_h / page_h);
    let content_w = page_w * scale;
    let content_h = page_h * scale;
    ContentMap {
        scale,
        offset_x: (widget_w - content_w) * 0.5,
        offset_y: (widget_h - content_h) * 0.5,
        page_w,
        page_h,
    }
}

impl ContentMap {
    fn to_page(self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.scale <= 0.0 {
            return None;
        }
        let px = (x - self.offset_x) / self.scale;
        let py = (y - self.offset_y) / self.scale;
        if px < 0.0 || py < 0.0 || px > self.page_w || py > self.page_h {
            return None;
        }
        Some((px.clamp(0.0, self.page_w), py.clamp(0.0, self.page_h)))
    }

    fn to_page_clamped(self, x: f64, y: f64) -> (f64, f64) {
        if self.scale <= 0.0 {
            return (0.0, 0.0);
        }
        let px = (x - self.offset_x) / self.scale;
        let py = (y - self.offset_y) / self.scale;
        (px.clamp(0.0, self.page_w), py.clamp(0.0, self.page_h))
    }
}

fn initial_window_size(page_w: u32, page_h: u32, monitor: Option<(i32, i32)>) -> (i32, i32) {
    let page_w = page_w.max(16) as f64;
    let page_h = page_h.max(16) as f64;
    let (avail_w, avail_h) = match monitor {
        Some((w, h)) if w > 0 && h > 0 => (
            ((w as f64) - 80.0).max(160.0),
            ((h as f64) - 120.0).max(120.0),
        ),
        _ => (page_w, page_h),
    };
    let scale = (avail_w / page_w).min(avail_h / page_h).min(1.0);
    let width = (page_w * scale).round().max(160.0) as i32;
    let height = (page_h * scale).round().max(120.0) as i32;
    (width, height)
}

fn primary_monitor_size() -> Option<(i32, i32)> {
    let display = gtk4::gdk::Display::default()?;
    let monitors = display.monitors();
    let monitor = monitors.item(0)?.downcast::<gtk4::gdk::Monitor>().ok()?;
    let geometry = monitor.geometry();
    Some((geometry.width(), geometry.height()))
}

fn wpe_button(button: u32) -> u32 {
    match button {
        1 => 1,
        2 => 2,
        3 => 3,
        _ => 0,
    }
}

fn wpe_button_modifier(button: u32) -> u32 {
    match button {
        1 => BROWSER_MODIFIER_POINTER_BUTTON1,
        2 => BROWSER_MODIFIER_POINTER_BUTTON2,
        3 => BROWSER_MODIFIER_POINTER_BUTTON3,
        4 => BROWSER_MODIFIER_POINTER_BUTTON4,
        5 => BROWSER_MODIFIER_POINTER_BUTTON5,
        _ => 0,
    }
}

fn gdk_modifiers(state: gtk4::gdk::ModifierType) -> u32 {
    let mut modifiers = 0u32;
    if state.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
        modifiers |= BROWSER_MODIFIER_CONTROL;
    }
    if state.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
        modifiers |= BROWSER_MODIFIER_SHIFT;
    }
    if state.contains(gtk4::gdk::ModifierType::ALT_MASK) {
        modifiers |= BROWSER_MODIFIER_ALT;
    }
    if state.contains(gtk4::gdk::ModifierType::SUPER_MASK)
        || state.contains(gtk4::gdk::ModifierType::META_MASK)
    {
        modifiers |= BROWSER_MODIFIER_META;
    }
    if state.contains(gtk4::gdk::ModifierType::LOCK_MASK) {
        modifiers |= BROWSER_MODIFIER_CAPS_LOCK;
    }
    if state.contains(gtk4::gdk::ModifierType::BUTTON1_MASK) {
        modifiers |= BROWSER_MODIFIER_POINTER_BUTTON1;
    }
    if state.contains(gtk4::gdk::ModifierType::BUTTON2_MASK) {
        modifiers |= BROWSER_MODIFIER_POINTER_BUTTON2;
    }
    if state.contains(gtk4::gdk::ModifierType::BUTTON3_MASK) {
        modifiers |= BROWSER_MODIFIER_POINTER_BUTTON3;
    }
    if state.contains(gtk4::gdk::ModifierType::BUTTON4_MASK) {
        modifiers |= BROWSER_MODIFIER_POINTER_BUTTON4;
    }
    if state.contains(gtk4::gdk::ModifierType::BUTTON5_MASK) {
        modifiers |= BROWSER_MODIFIER_POINTER_BUTTON5;
    }
    modifiers
}

fn browser_parent_window(source_id: &str) -> Option<gtk4::Window> {
    if let Some(window) = BROWSER_WINDOWS.with(|cell| {
        cell.borrow()
            .get(source_id)
            .map(|entry| entry.window.clone())
    }) {
        return Some(window);
    }
    ui_window().map(|window| window.upcast::<gtk4::Window>())
}

fn read_clipboard_text(clipboard: &gtk4::gdk::Clipboard, app_rc: Rc<RefCell<App>>) {
    clipboard.read_text_async(None::<&gio::Cancellable>, move |result| {
        let text = match result {
            Ok(Some(text)) => text.to_string(),
            _ => String::new(),
        };
        if let Ok(mut app) = app_rc.try_borrow_mut() {
            app.engine.set_browser_clipboard_text(text);
        }
    });
}

fn ensure_clipboard_listener(app_rc: &Rc<RefCell<App>>) {
    if BROWSER_CLIPBOARD_CONNECTED.with(|flag| flag.replace(true)) {
        return;
    }
    let Some(display) = gtk4::gdk::Display::default() else {
        BROWSER_CLIPBOARD_CONNECTED.with(|flag| flag.set(false));
        return;
    };
    let clipboard = display.clipboard();
    read_clipboard_text(&clipboard, app_rc.clone());
    let app_rc_changed = app_rc.clone();
    clipboard.connect_changed(move |clipboard| {
        read_clipboard_text(clipboard, app_rc_changed.clone());
    });
}

fn install_pointer_controllers(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    picture: &gtk4::Picture,
    page_size: &Rc<Cell<(u32, u32)>>,
) {
    let last_pos: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));
    let pressed: Rc<Cell<u32>> = Rc::new(Cell::new(0));

    let motion = gtk4::EventControllerMotion::new();
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let picture_c = picture.clone();
        let page_size = page_size.clone();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        motion.connect_enter(move |controller, x, y| {
            let (pw, ph) = page_size.get();
            let map = content_map(
                picture_c.width() as f64,
                picture_c.height() as f64,
                pw as f64,
                ph as f64,
            );
            if let Some((px, py)) = map.to_page(x, y) {
                last.set(Some((px, py)));
                let modifiers = gdk_modifiers(controller.current_event_state()) | pressed.get();
                app_rc.borrow().engine.browser_pointer_move(
                    &id,
                    BROWSER_POINTER_ENTER,
                    px,
                    py,
                    0.0,
                    0.0,
                    modifiers,
                );
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let picture_c = picture.clone();
        let page_size = page_size.clone();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        motion.connect_motion(move |controller, x, y| {
            let (pw, ph) = page_size.get();
            let map = content_map(
                picture_c.width() as f64,
                picture_c.height() as f64,
                pw as f64,
                ph as f64,
            );
            let modifiers = gdk_modifiers(controller.current_event_state()) | pressed.get();
            let position = match map.to_page(x, y) {
                Some(pos) => Some(pos),
                None if pressed.get() != 0 => Some(map.to_page_clamped(x, y)),
                None => None,
            };
            let Some((px, py)) = position else {
                if let Some((lx, ly)) = last.take() {
                    app_rc.borrow().engine.browser_pointer_move(
                        &id,
                        BROWSER_POINTER_LEAVE,
                        lx,
                        ly,
                        0.0,
                        0.0,
                        modifiers,
                    );
                }
                return;
            };
            let (dx, dy) = match last.get() {
                Some((lx, ly)) => (px - lx, py - ly),
                None => (0.0, 0.0),
            };
            last.set(Some((px, py)));
            app_rc.borrow().engine.browser_pointer_move(
                &id,
                BROWSER_POINTER_MOVE,
                px,
                py,
                dx,
                dy,
                modifiers,
            );
        });
    }
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        motion.connect_leave(move |controller| {
            if pressed.get() != 0 {
                return;
            }
            if let Some((lx, ly)) = last.take() {
                let modifiers = gdk_modifiers(controller.current_event_state()) | pressed.get();
                app_rc.borrow().engine.browser_pointer_move(
                    &id,
                    BROWSER_POINTER_LEAVE,
                    lx,
                    ly,
                    0.0,
                    0.0,
                    modifiers,
                );
            }
        });
    }
    picture.add_controller(motion);

    let click = gtk4::GestureClick::new();
    click.set_button(0);
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let picture_c = picture.clone();
        let page_size = page_size.clone();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        click.connect_pressed(move |gesture, n_press, x, y| {
            let button = wpe_button(gesture.current_button());
            if button == 0 {
                return;
            }
            let (pw, ph) = page_size.get();
            let map = content_map(
                picture_c.width() as f64,
                picture_c.height() as f64,
                pw as f64,
                ph as f64,
            );
            let Some((px, py)) = map.to_page(x, y) else {
                return;
            };
            let button_modifier = wpe_button_modifier(button);
            let modifiers = gdk_modifiers(gesture.current_event_state()) | pressed.get();
            {
                let app = app_rc.borrow();
                app.engine.browser_pointer_move(
                    &id,
                    BROWSER_POINTER_MOVE,
                    px,
                    py,
                    0.0,
                    0.0,
                    modifiers,
                );
                app.engine.browser_pointer_button(
                    &id,
                    true,
                    button,
                    px,
                    py,
                    modifiers | button_modifier,
                    n_press.max(1) as u32,
                );
            }
            pressed.set(pressed.get() | button_modifier);
            last.set(Some((px, py)));
            picture_c.grab_focus();
        });
    }
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let picture_c = picture.clone();
        let page_size = page_size.clone();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        click.connect_released(move |gesture, n_press, x, y| {
            let button = wpe_button(gesture.current_button());
            if button == 0 {
                return;
            }
            let button_modifier = wpe_button_modifier(button);
            if pressed.get() & button_modifier == 0 {
                return;
            }
            let (pw, ph) = page_size.get();
            let map = content_map(
                picture_c.width() as f64,
                picture_c.height() as f64,
                pw as f64,
                ph as f64,
            );
            let (px, py) = map
                .to_page(x, y)
                .unwrap_or_else(|| map.to_page_clamped(x, y));
            let remaining = pressed.get() & !button_modifier;
            let modifiers =
                (gdk_modifiers(gesture.current_event_state()) & !button_modifier) | remaining;
            app_rc.borrow().engine.browser_pointer_button(
                &id,
                false,
                button,
                px,
                py,
                modifiers,
                n_press.max(1) as u32,
            );
            pressed.set(remaining);
            last.set(Some((px, py)));
        });
    }
    picture.add_controller(click);

    let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let last = last_pos.clone();
        let pressed = pressed.clone();
        scroll.connect_scroll(move |controller, dx, dy| {
            let Some((px, py)) = last.get() else {
                return glib::Propagation::Stop;
            };
            let precise = controller.unit() == gtk4::gdk::ScrollUnit::Surface;
            let modifiers = gdk_modifiers(controller.current_event_state()) | pressed.get();
            // WPE scroll deltas use the opposite sign of GTK's (positive = up/left).
            app_rc
                .borrow()
                .engine
                .browser_scroll(&id, px, py, -dx, -dy, precise, modifiers);
            glib::Propagation::Stop
        });
    }
    picture.add_controller(scroll);
}

fn install_keyboard_controllers(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    picture: &gtk4::Picture,
) {
    let key_controller = gtk4::EventControllerKey::new();
    let im_context = gtk4::IMMulticontext::new();
    im_context.set_client_widget(Some(picture));
    key_controller.set_im_context(Some(&im_context));
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        im_context.connect_commit(move |_, text| {
            if !text.is_empty() {
                app_rc.borrow().engine.browser_insert_text(&id, text);
            }
        });
    }
    let shortcut_keys: Rc<RefCell<HashSet<u32>>> = Rc::new(RefCell::new(HashSet::new()));
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let shortcut_keys = shortcut_keys.clone();
        key_controller.connect_key_pressed(move |_controller, keyval, keycode, state| {
            let control = state.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let alt = state.contains(gtk4::gdk::ModifierType::ALT_MASK);
            let name = keyval.name();
            let name = name.as_deref().unwrap_or("");
            let lower = keyval.to_unicode().map(|c| c.to_ascii_lowercase());
            let action = if control && !alt && lower == Some('r') || name == "F5" {
                Some(0u8)
            } else if alt && !control && name == "Left" {
                Some(1u8)
            } else if alt && !control && name == "Right" {
                Some(2u8)
            } else {
                None
            };
            if let Some(action) = action {
                {
                    let app = app_rc.borrow();
                    match action {
                        0 => app.engine.browser_reload(&id),
                        1 => app.engine.browser_go_back(&id),
                        _ => app.engine.browser_go_forward(&id),
                    }
                }
                shortcut_keys.borrow_mut().insert(keycode);
                return glib::Propagation::Stop;
            }
            let modifiers = gdk_modifiers(state);
            app_rc
                .borrow()
                .engine
                .browser_key(&id, true, keycode, keyval.into_glib(), modifiers);
            glib::Propagation::Stop
        });
    }
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let shortcut_keys = shortcut_keys.clone();
        key_controller.connect_key_released(move |_controller, keyval, keycode, state| {
            if shortcut_keys.borrow_mut().remove(&keycode) {
                return;
            }
            let modifiers = gdk_modifiers(state);
            app_rc
                .borrow()
                .engine
                .browser_key(&id, false, keycode, keyval.into_glib(), modifiers);
        });
    }
    picture.add_controller(key_controller);

    let focus = gtk4::EventControllerFocus::new();
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let im_context = im_context.clone();
        focus.connect_enter(move |_| {
            im_context.focus_in();
            app_rc.borrow().engine.browser_set_focus(&id, true);
        });
    }
    {
        let app_rc = app_rc.clone();
        let id = source_id.to_string();
        let im_context = im_context.clone();
        focus.connect_leave(move |_| {
            im_context.focus_out();
            app_rc.borrow().engine.browser_set_focus(&id, false);
        });
    }
    picture.add_controller(focus);
}

pub(crate) fn open_browser_interaction(app_rc: &Rc<RefCell<App>>, source_id: &str) {
    if let Some(window) = BROWSER_WINDOWS.with(|cell| {
        cell.borrow()
            .get(source_id)
            .map(|entry| entry.window.clone())
    }) {
        window.present();
        return;
    }
    let info = {
        let app = app_rc.borrow();
        app.profile
            .source(source_id)
            .and_then(|source| match &source.kind {
                SourceKind::Browser {
                    base_width,
                    base_height,
                    ..
                } if app.engine.browser_available(source_id) => Some((
                    source.name.clone(),
                    (*base_width).max(16),
                    (*base_height).max(16),
                    app.profile_name.clone(),
                )),
                _ => None,
            })
    };
    let Some((name, base_w, base_h, profile_name)) = info else {
        notify_error(app_rc, "Browser source is not available");
        return;
    };
    let (win_w, win_h) = initial_window_size(base_w, base_h, primary_monitor_size());
    let mut builder = gtk4::Window::builder()
        .title(format!("Interact — {name}"))
        .default_width(win_w)
        .default_height(win_h)
        .resizable(true);
    if let Some(application) = APPLICATION.with(|cell| cell.borrow().clone()) {
        builder = builder.application(&application);
    }
    let window = builder.build();
    let picture = gtk4::Picture::new();
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk4::ContentFit::Contain);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    picture.set_focusable(true);
    picture.add_css_class("browser-interact-picture");
    window.set_child(Some(&picture));

    let page_size = Rc::new(Cell::new((base_w, base_h)));
    let dmabuf_disabled = Rc::new(Cell::new(
        std::env::var("GSK_RENDERER")
            .map(|r| r.eq_ignore_ascii_case("cairo"))
            .unwrap_or(false),
    ));

    install_pointer_controllers(app_rc, source_id, &picture, &page_size);
    install_keyboard_controllers(app_rc, source_id, &picture);

    {
        let app_rc_tick = app_rc.clone();
        let source_id_tick = source_id.to_string();
        let picture_tick = picture.clone();
        let page_size_tick = page_size.clone();
        let dmabuf_disabled_tick = dmabuf_disabled.clone();
        let window_tick = window.clone();
        window.add_tick_callback(move |widget, _clock| {
            if !widget.is_mapped() || !widget.is_visible() {
                return glib::ControlFlow::Continue;
            }
            let dims = match app_rc_tick.try_borrow_mut() {
                Ok(mut app) => app.engine.render_browser_interaction(&source_id_tick),
                Err(_) => return glib::ControlFlow::Continue,
            };
            let Some((width, height)) = dims else {
                return glib::ControlFlow::Continue;
            };
            page_size_tick.set((width, height));
            let display = gtk4::prelude::WidgetExt::display(&window_tick);
            let formats = display.dmabuf_formats();
            let mut presented = false;
            if !dmabuf_disabled_tick.get() {
                let export = match app_rc_tick.try_borrow_mut() {
                    Ok(mut app) => app
                        .engine
                        .export_browser_interaction_dmabuf(&source_id_tick),
                    Err(_) => return glib::ControlFlow::Continue,
                };
                match export {
                    Ok(export) => {
                        if present_dmabuf_picture(&display, &formats, &picture_tick, export).is_ok()
                        {
                            presented = true;
                        } else {
                            dmabuf_disabled_tick.set(true);
                        }
                    }
                    Err(PreviewExportError::Busy) => {
                        presented = true;
                    }
                    Err(PreviewExportError::Unavailable) => {
                        dmabuf_disabled_tick.set(true);
                    }
                }
            }
            if !presented {
                let frame = match app_rc_tick.try_borrow_mut() {
                    Ok(mut app) => app.engine.read_browser_interaction(&source_id_tick),
                    Err(_) => return glib::ControlFlow::Continue,
                };
                if let Some((data, width, height)) = frame {
                    set_memory_picture(&picture_tick, data, width, height);
                }
            }
            glib::ControlFlow::Continue
        });
    }

    {
        let app_rc_close = app_rc.clone();
        let id_close = source_id.to_string();
        window.connect_close_request(move |_| {
            let removed = BROWSER_WINDOWS.with(|cell| cell.borrow_mut().remove(&id_close));
            if removed.is_some() {
                if let Ok(mut app) = app_rc_close.try_borrow_mut() {
                    app.engine.close_browser_interaction(&id_close);
                    app.engine.browser_set_focus(&id_close, false);
                }
            }
            glib::Propagation::Proceed
        });
    }

    BROWSER_WINDOWS.with(|cell| {
        cell.borrow_mut().insert(
            source_id.to_string(),
            BrowserInteractionWindow {
                window: window.clone(),
                picture: picture.clone(),
                profile_name,
            },
        );
    });
    app_rc
        .borrow_mut()
        .engine
        .open_browser_interaction(source_id);
    window.present();
    let picture_focus = picture.clone();
    glib::idle_add_local_once(move || {
        picture_focus.grab_focus();
    });
}

fn show_script_dialog(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    id: i32,
    kind: BrowserScriptDialogKind,
    message: &str,
    default_text: &str,
) {
    let Some(parent) = browser_parent_window(source_id) else {
        app_rc
            .borrow()
            .engine
            .respond_browser_script_dialog(source_id, id, false, None);
        return;
    };
    let (title, ok_label, cancel_label, use_entry, ok_destructive) = match kind {
        BrowserScriptDialogKind::Alert => ("JavaScript Alert", "Close", None, false, false),
        BrowserScriptDialogKind::Confirm => {
            ("JavaScript Confirm", "OK", Some("Cancel"), false, false)
        }
        BrowserScriptDialogKind::Prompt => ("JavaScript Prompt", "OK", Some("Cancel"), true, false),
        BrowserScriptDialogKind::BeforeUnload => {
            ("Leave site?", "Leave", Some("Stay"), false, true)
        }
    };
    let window = gtk4::Window::builder()
        .title(title)
        .transient_for(&parent)
        .modal(true)
        .default_width(400)
        .resizable(false)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);
    let msg = gtk4::Label::new(Some(if message.is_empty() { " " } else { message }));
    msg.set_wrap(true);
    msg.set_xalign(0.0);
    msg.set_max_width_chars(60);
    root.append(&msg);
    let entry = if use_entry {
        let entry = gtk4::Entry::new();
        entry.set_text(default_text);
        entry.set_activates_default(true);
        root.append(&entry);
        Some(entry)
    } else {
        None
    };
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    let cancel = cancel_label.map(gtk4::Button::with_label);
    if let Some(cancel) = &cancel {
        buttons.append(cancel);
    }
    let ok = gtk4::Button::with_label(ok_label);
    if ok_destructive {
        ok.add_css_class("destructive-action");
    } else {
        ok.add_css_class("suggested-action");
    }
    buttons.append(&ok);
    root.append(&buttons);
    window.set_child(Some(&root));

    let responded = Rc::new(Cell::new(false));
    let send: Rc<dyn Fn(bool, Option<String>)> = {
        let responded = responded.clone();
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        Rc::new(move |confirmed, text| {
            if responded.replace(true) {
                return;
            }
            app_rc.borrow().engine.respond_browser_script_dialog(
                &source_id,
                id,
                confirmed,
                text.as_deref(),
            );
        })
    };
    {
        let send = send.clone();
        let window = window.clone();
        let entry = entry.clone();
        ok.connect_clicked(move |_| {
            let text = entry.as_ref().map(|entry| entry.text().to_string());
            send(true, text);
            window.close();
        });
    }
    if let Some(cancel) = cancel {
        let send = send.clone();
        let window = window.clone();
        cancel.connect_clicked(move |_| {
            send(false, None);
            window.close();
        });
    }
    {
        let send = send.clone();
        let responded = responded.clone();
        window.connect_close_request(move |_| {
            if !responded.get() {
                send(false, None);
            }
            glib::Propagation::Proceed
        });
    }
    window.present();
    if let Some(entry) = entry {
        entry.grab_focus();
        entry.select_region(0, -1);
    } else {
        ok.grab_focus();
    }
}

fn show_auth_dialog(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    id: i32,
    host: &str,
    realm: &str,
    is_proxy: bool,
    retry: bool,
) {
    let Some(parent) = browser_parent_window(source_id) else {
        app_rc
            .borrow()
            .engine
            .respond_browser_auth(source_id, id, None);
        return;
    };
    let title = if is_proxy {
        "Proxy Authentication Required"
    } else {
        "Authentication Required"
    };
    let mut text = if is_proxy {
        format!("Sign in to proxy {host}")
    } else {
        format!("Sign in to {host}")
    };
    if !realm.is_empty() {
        text.push_str(&format!(" — {realm}"));
    }
    if retry {
        text.push_str("\n\nAuthentication failed. Try again.");
    }
    let window = gtk4::Window::builder()
        .title(title)
        .transient_for(&parent)
        .modal(true)
        .default_width(400)
        .resizable(false)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(16);
    root.set_margin_bottom(16);
    root.set_margin_start(16);
    root.set_margin_end(16);
    let msg = gtk4::Label::new(Some(&text));
    msg.set_wrap(true);
    msg.set_xalign(0.0);
    msg.set_max_width_chars(60);
    root.append(&msg);
    let username = gtk4::Entry::new();
    username.set_placeholder_text(Some("Username"));
    let password = gtk4::Entry::new();
    password.set_placeholder_text(Some("Password"));
    password.set_visibility(false);
    password.set_activates_default(true);
    root.append(&username);
    root.append(&password);
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::with_label("Cancel");
    let ok = gtk4::Button::with_label("Sign in");
    ok.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&ok);
    root.append(&buttons);
    window.set_child(Some(&root));

    let responded = Rc::new(Cell::new(false));
    type AuthResponseSender = Rc<dyn Fn(Option<(String, String)>)>;
    let send: AuthResponseSender = {
        let responded = responded.clone();
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        Rc::new(move |credentials| {
            if responded.replace(true) {
                return;
            }
            app_rc.borrow().engine.respond_browser_auth(
                &source_id,
                id,
                credentials.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
            );
        })
    };
    {
        let send = send.clone();
        let window = window.clone();
        let username = username.clone();
        let password = password.clone();
        ok.connect_clicked(move |_| {
            send(Some((
                username.text().to_string(),
                password.text().to_string(),
            )));
            window.close();
        });
    }
    {
        let send = send.clone();
        let window = window.clone();
        cancel.connect_clicked(move |_| {
            send(None);
            window.close();
        });
    }
    {
        let send = send.clone();
        let responded = responded.clone();
        window.connect_close_request(move |_| {
            if !responded.get() {
                send(None);
            }
            glib::Propagation::Proceed
        });
    }
    window.present();
    username.grab_focus();
}

fn show_file_chooser(app_rc: &Rc<RefCell<App>>, source_id: &str, id: i32, multiple: bool) {
    let Some(parent) = browser_parent_window(source_id) else {
        app_rc
            .borrow()
            .engine
            .respond_browser_file_chooser(source_id, id, None);
        return;
    };
    let dialog = gtk4::FileDialog::builder()
        .title(if multiple {
            "Choose Files"
        } else {
            "Choose File"
        })
        .modal(true)
        .build();
    if multiple {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        dialog.open_multiple(Some(&parent), None::<&gio::Cancellable>, move |result| {
            let files = match result {
                Ok(list) => {
                    let mut paths = Vec::new();
                    for index in 0..list.n_items() {
                        if let Some(obj) = list.item(index) {
                            if let Ok(file) = obj.downcast::<gio::File>() {
                                if let Some(path) = file.path() {
                                    paths.push(path.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                    if paths.is_empty() {
                        None
                    } else {
                        Some(paths)
                    }
                }
                Err(_) => None,
            };
            if let Ok(app) = app_rc.try_borrow() {
                app.engine
                    .respond_browser_file_chooser(&source_id, id, files.as_deref());
            }
        });
    } else {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
            let files = match result {
                Ok(file) => file
                    .path()
                    .map(|path| vec![path.to_string_lossy().into_owned()]),
                Err(_) => None,
            };
            if let Ok(app) = app_rc.try_borrow() {
                app.engine
                    .respond_browser_file_chooser(&source_id, id, files.as_deref());
            }
        });
    }
}

fn browser_windows_sync(app_rc: &Rc<RefCell<App>>) {
    if BROWSER_WINDOWS.with(|cell| cell.borrow().is_empty()) {
        return;
    }
    let (profile_name, browser_names) = {
        let app = app_rc.borrow();
        let mut names = HashMap::new();
        for source in &app.profile.sources {
            if matches!(source.kind, SourceKind::Browser { .. }) {
                names.insert(source.id.clone(), source.name.clone());
            }
        }
        (app.profile_name.clone(), names)
    };
    let mut close_ids = Vec::new();
    let mut titles = Vec::new();
    BROWSER_WINDOWS.with(|cell| {
        let map = cell.borrow();
        for (id, entry) in map.iter() {
            match browser_names.get(id) {
                Some(name) if entry.profile_name == profile_name => {
                    let title = format!("Interact — {name}");
                    if entry.window.title().as_deref() != Some(title.as_str()) {
                        titles.push((entry.window.clone(), title));
                    }
                }
                _ => close_ids.push(id.clone()),
            }
        }
    });
    for (window, title) in titles {
        window.set_title(Some(&title));
    }
    for id in close_ids {
        let entry = BROWSER_WINDOWS.with(|cell| cell.borrow_mut().remove(&id));
        if let Some(entry) = entry {
            if let Ok(mut app) = app_rc.try_borrow_mut() {
                app.engine.close_browser_interaction(&id);
                app.engine.browser_set_focus(&id, false);
            }
            entry.window.close();
        }
    }
}

fn poll_browser_events(app_rc: &Rc<RefCell<App>>) {
    let events = match app_rc.try_borrow_mut() {
        Ok(mut app) => app.engine.drain_browser_ui_events(),
        Err(_) => return,
    };
    for event in events {
        match event {
            BrowserUiEvent::Cursor { source_id, name } => {
                BROWSER_WINDOWS.with(|cell| {
                    if let Some(entry) = cell.borrow().get(&source_id) {
                        let cursor = name.as_deref().unwrap_or("default");
                        entry.picture.set_cursor_from_name(Some(cursor));
                    }
                });
            }
            BrowserUiEvent::ScriptDialog {
                source_id,
                id,
                kind,
                message,
                default_text,
            } => show_script_dialog(app_rc, &source_id, id, kind, &message, &default_text),
            BrowserUiEvent::Auth {
                source_id,
                id,
                host,
                port,
                realm,
                is_proxy,
                retry,
            } => {
                let host = if port == 0 || port == 80 || port == 443 || host.is_empty() {
                    host
                } else {
                    format!("{host}:{port}")
                };
                show_auth_dialog(app_rc, &source_id, id, &host, &realm, is_proxy, retry);
            }
            BrowserUiEvent::FileChooser {
                source_id,
                id,
                multiple,
            } => show_file_chooser(app_rc, &source_id, id, multiple),
        }
    }
}

pub fn tick_browser(app_rc: &Rc<RefCell<App>>) {
    ensure_clipboard_listener(app_rc);
    browser_windows_sync(app_rc);
    let clipboard_write = match app_rc.try_borrow_mut() {
        Ok(mut app) => app.engine.take_browser_clipboard_write(),
        Err(_) => None,
    };
    if let Some(text) = clipboard_write {
        if let Some(display) = gtk4::gdk::Display::default() {
            display.clipboard().set_text(&text);
        }
    }
    let cleared = match app_rc.try_borrow_mut() {
        Ok(mut app) => app.engine.take_browser_data_cleared_notice(),
        Err(_) => false,
    };
    if cleared {
        if let Some(overlay) = ui_toast_overlay() {
            toast(&overlay, "Browser data cleared");
        }
    }
    poll_browser_events(app_rc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_map_letterboxes_and_clamps() {
        let map = content_map(800.0, 800.0, 1280.0, 720.0);
        assert!(map.to_page(400.0, 0.0).is_none());
        let (px, py) = map.to_page(400.0, 400.0).unwrap();
        assert!((px - 640.0).abs() < 0.001);
        assert!((py - 360.0).abs() < 0.001);
        let (cx, cy) = map.to_page_clamped(-100.0, 2000.0);
        assert_eq!((cx, cy), (0.0, 720.0));
    }

    #[test]
    fn initial_window_size_fits_monitor_and_keeps_aspect() {
        let (w, h) = initial_window_size(1280, 720, Some((1920, 1080)));
        assert_eq!((w, h), (1280, 720));
        let (w, h) = initial_window_size(3840, 2160, Some((1920, 1080)));
        assert!(w <= 1840 && h <= 960);
        assert!((w as f64 / h as f64 - 16.0 / 9.0).abs() < 0.02);
        let (w, h) = initial_window_size(640, 480, Some((1920, 1080)));
        assert_eq!((w, h), (640, 480));
    }

    #[test]
    fn gdk_modifier_mapping_sets_expected_bits() {
        let state = gtk4::gdk::ModifierType::CONTROL_MASK
            | gtk4::gdk::ModifierType::SHIFT_MASK
            | gtk4::gdk::ModifierType::ALT_MASK
            | gtk4::gdk::ModifierType::LOCK_MASK;
        let mods = gdk_modifiers(state);
        assert_eq!(
            mods,
            BROWSER_MODIFIER_CONTROL
                | BROWSER_MODIFIER_SHIFT
                | BROWSER_MODIFIER_ALT
                | BROWSER_MODIFIER_CAPS_LOCK
        );
    }
}
