use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, ToolTip, Tray};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    ToggleRecord,
    ToggleStream,
    Quit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub recording: bool,
    pub streaming: bool,
    pub stream_reconnecting: bool,
    pub recording_time: String,
    pub streaming_time: String,
}

struct CamerinoTray {
    action_tx: Sender<TrayAction>,
    state: TrayState,
}

fn tooltip_text(state: &TrayState) -> String {
    let stream_text = if state.stream_reconnecting {
        format!("Reconnecting {}", state.streaming_time)
    } else {
        format!("Streaming {}", state.streaming_time)
    };
    match (state.recording, state.streaming) {
        (false, false) => "Idle".to_string(),
        (true, false) => format!("Recording {}", state.recording_time),
        (false, true) => stream_text,
        (true, true) => format!("Recording {} · {}", state.recording_time, stream_text),
    }
}

impl Tray for CamerinoTray {
    fn id(&self) -> String {
        "camerino".to_string()
    }

    fn title(&self) -> String {
        "Camerino".to_string()
    }

    fn status(&self) -> ksni::Status {
        ksni::Status::Active
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![make_icon(self.state.recording, self.state.streaming)]
    }

    fn tool_tip(&self) -> ToolTip {
        let icon = make_icon(self.state.recording, self.state.streaming);
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: vec![icon],
            title: "Camerino".to_string(),
            description: tooltip_text(&self.state),
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.action_tx.send(TrayAction::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let open_tx = self.action_tx.clone();
        let rec_tx = self.action_tx.clone();
        let stream_tx = self.action_tx.clone();
        let quit_tx = self.action_tx.clone();
        let record_label = if self.state.recording {
            "Stop Recording"
        } else {
            "Start Recording"
        };
        let stream_label = if self.state.streaming {
            "Stop Streaming"
        } else {
            "Start Streaming"
        };
        vec![
            StandardItem {
                label: "Open".to_string(),
                activate: Box::new(move |_t| {
                    let _ = open_tx.send(TrayAction::Open);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: record_label.to_string(),
                activate: Box::new(move |_t| {
                    let _ = rec_tx.send(TrayAction::ToggleRecord);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: stream_label.to_string(),
                activate: Box::new(move |_t| {
                    let _ = stream_tx.send(TrayAction::ToggleStream);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".to_string(),
                activate: Box::new(move |_t| {
                    let _ = quit_tx.send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct TrayManager {
    tx: Sender<TrayAction>,
    rx: Receiver<TrayAction>,
    handle: Option<Handle<CamerinoTray>>,
    state: TrayState,
    visible: bool,
    last_attempt: Option<Instant>,
}

impl Default for TrayManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayManager {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            handle: None,
            state: TrayState::default(),
            visible: false,
            last_attempt: None,
        }
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(a) = self.rx.try_recv() {
            actions.push(a);
        }
        actions
    }

    /// Ensures the tray visibility matches `want_visible` and updates its state.
    pub fn set_state(&mut self, want_visible: bool, state: TrayState) {
        if want_visible {
            if let Some(handle) = self.handle.as_ref() {
                if self.state != state {
                    let new_state = state.clone();
                    let _ = handle.update(move |tray| {
                        tray.state = new_state;
                    });
                }
                self.visible = true;
            } else {
                let should_try = self
                    .last_attempt
                    .map(|t| t.elapsed() >= Duration::from_secs(5))
                    .unwrap_or(true);
                if should_try {
                    self.last_attempt = Some(Instant::now());
                    let tray = CamerinoTray {
                        action_tx: self.tx.clone(),
                        state: state.clone(),
                    };
                    match tray.spawn() {
                        Ok(handle) => {
                            self.handle = Some(handle);
                            self.visible = true;
                        }
                        Err(e) => {
                            if self.visible {
                                eprintln!("camerino: tray icon unavailable: {e}");
                            }
                            self.visible = false;
                        }
                    }
                }
            }
        } else if self.handle.is_some() {
            if let Some(handle) = self.handle.take() {
                handle.shutdown().wait();
            }
            self.visible = false;
        }
        self.state = state;
    }

    pub fn shutdown(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
        self.visible = false;
    }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[allow(clippy::too_many_arguments)]
fn put_pixel(buf: &mut [u8], size: i32, x: i32, y: i32, r: f32, g: f32, b: f32, a: f32) {
    if x < 0 || y < 0 || x >= size || y >= size {
        return;
    }
    let a = a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let idx = ((y * size + x) * 4) as usize;
    let da = buf[idx] as f32 / 255.0;
    let dr = buf[idx + 1] as f32 / 255.0;
    let dg = buf[idx + 2] as f32 / 255.0;
    let db = buf[idx + 3] as f32 / 255.0;
    let out_a = a + da * (1.0 - a);
    let out_r = (r * a + dr * da * (1.0 - a)) / out_a.max(1e-6);
    let out_g = (g * a + dg * da * (1.0 - a)) / out_a.max(1e-6);
    let out_b = (b * a + db * da * (1.0 - a)) / out_a.max(1e-6);
    buf[idx] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    buf[idx + 1] = (out_r * 255.0).round().clamp(0.0, 255.0) as u8;
    buf[idx + 2] = (out_g * 255.0).round().clamp(0.0, 255.0) as u8;
    buf[idx + 3] = (out_b * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (px - cx).abs() - (hw - r);
    let dy = (py - cy).abs() - (hh - r);
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - r
}

fn make_icon(recording: bool, streaming: bool) -> Icon {
    let size = 32i32;
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let white = (0.90f32, 0.93f32, 0.96f32);
    // Camera body
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let body = rounded_rect_sdf(px, py, 14.0, 18.5, 11.0, 7.5, 3.0);
            let bump = rounded_rect_sdf(px, py, 24.5, 14.0, 3.5, 2.8, 1.4);
            let d = body.min(bump);
            if d < 0.8 {
                let alpha = ((0.8 - d) / 1.2).clamp(0.0, 1.0) * 0.95;
                put_pixel(&mut buf, size, x, y, white.0, white.1, white.2, alpha);
            }
        }
    }
    // Lens
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = ((px - 13.5).powi(2) + (py - 18.5).powi(2)).sqrt() - 4.0;
            if d < 0.7 {
                let alpha = ((0.7 - d) / 1.0).clamp(0.0, 1.0);
                put_pixel(&mut buf, size, x, y, 0.10, 0.15, 0.22, alpha * 0.95);
            }
            let d2 = ((px - 13.5).powi(2) + (py - 18.5).powi(2)).sqrt() - 1.7;
            if d2 < 0.6 {
                let alpha = ((0.6 - d2) / 1.0).clamp(0.0, 1.0) * 0.65;
                put_pixel(&mut buf, size, x, y, white.0, white.1, white.2, alpha);
            }
        }
    }
    // Recording badge (bottom-right red dot)
    if recording && !streaming {
        draw_badge_dot(&mut buf, size, 25.0, 25.0, 6.2, (1.0, 0.27, 0.30));
    } else if streaming && !recording {
        draw_badge_stream(&mut buf, size, 25.0, 25.0, (1.0, 0.63, 0.22));
    } else if recording && streaming {
        draw_badge_dot(&mut buf, size, 21.5, 26.0, 4.4, (1.0, 0.27, 0.30));
        draw_badge_dot(&mut buf, size, 28.0, 22.5, 4.4, (1.0, 0.63, 0.22));
    }
    Icon {
        width: size,
        height: size,
        data: buf,
    }
}

fn draw_badge_dot(buf: &mut [u8], size: i32, cx: f32, cy: f32, r: f32, color: (f32, f32, f32)) {
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            if d < r + 2.0 {
                let ring = ((d - (r + 1.1)).abs() - 0.9).max(0.0);
                let ring_alpha = (1.0 - ring).clamp(0.0, 1.0) * 0.95;
                put_pixel(buf, size, x, y, 0.08, 0.10, 0.13, ring_alpha * 0.8);
            }
            if d < r {
                let alpha = (r - d + 0.6).clamp(0.0, 1.0);
                put_pixel(buf, size, x, y, color.0, color.1, color.2, alpha);
            }
        }
    }
}

fn draw_badge_stream(buf: &mut [u8], size: i32, cx: f32, cy: f32, color: (f32, f32, f32)) {
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - (cx - 1.0);
            let dy = py - (cy + 1.0);
            let d = (dx * dx + dy * dy).sqrt();
            let angle = dy.atan2(dx).to_degrees();
            // Dot
            if d < 2.6 {
                let alpha = (2.6 - d + 0.6).clamp(0.0, 1.0);
                put_pixel(buf, size, x, y, color.0, color.1, color.2, alpha);
            }
            // Waves opening up-left (toward camera body)
            let in_sector = angle > -170.0 && angle < -80.0;
            if in_sector {
                for (ring_r, width) in [(6.0f32, 1.2f32), (9.5f32, 1.2f32)] {
                    let ring = (d - ring_r).abs();
                    if ring < width {
                        let alpha = (width - ring).clamp(0.0, 1.0);
                        put_pixel(buf, size, x, y, color.0, color.1, color.2, alpha);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_shows_reconnecting_state() {
        let idle = TrayState::default();
        assert_eq!(tooltip_text(&idle), "Idle");
        let streaming = TrayState {
            streaming: true,
            streaming_time: "00:12".to_string(),
            ..Default::default()
        };
        assert_eq!(tooltip_text(&streaming), "Streaming 00:12");
        let reconnecting = TrayState {
            stream_reconnecting: true,
            ..streaming
        };
        assert_eq!(tooltip_text(&reconnecting), "Reconnecting 00:12");
        let both = TrayState {
            recording: true,
            recording_time: "01:00".to_string(),
            ..reconnecting
        };
        assert_eq!(tooltip_text(&both), "Recording 01:00 · Reconnecting 00:12");
    }
}
