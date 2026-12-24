use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, CString};

const MAX_CONTROLS: usize = 64;
const MAX_MENU_ITEMS: usize = 64;
const MAX_FORMATS: usize = 64;
const MAX_FPS: usize = 16;
const NAME_LEN: usize = 64;

const CTRL_BOOLEAN: i32 = 1;
const CTRL_MENU: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMenuItem {
    value: i64,
    label: [c_char; NAME_LEN],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CControl {
    id: u32,
    kind: i32,
    min: i64,
    max: i64,
    step: i64,
    default_value: i64,
    current_value: i64,
    menu_start: i32,
    menu_count: i32,
    name: [c_char; NAME_LEN],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CFormat {
    width: u32,
    height: u32,
    fps_count: i32,
    fps: [u32; MAX_FPS],
}

unsafe extern "C" {
    fn camerino_v4l2_query(
        device: *const c_char,
        controls: *mut CControl,
        max_controls: c_int,
        control_count: *mut c_int,
        menu: *mut CMenuItem,
        max_menu: c_int,
        menu_count: *mut c_int,
        formats: *mut CFormat,
        max_formats: c_int,
        format_count: *mut c_int,
        errbuf: *mut c_char,
        errbuf_len: c_int,
    ) -> c_int;
    fn camerino_v4l2_apply(
        device: *const c_char,
        names: *const *const c_char,
        values: *const i64,
        count: c_int,
        errbuf: *mut c_char,
        errbuf_len: c_int,
    ) -> c_int;
}

fn c_chars_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn bytes_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuChoice {
    pub value: i64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Integer,
    Boolean,
    Menu(Vec<MenuChoice>),
}

#[derive(Clone, Debug)]
pub struct CameraControl {
    pub name: String,
    pub kind: ControlKind,
    pub min: i64,
    pub max: i64,
    pub step: i64,
    pub default_value: i64,
    pub current_value: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraFormatOption {
    pub width: u32,
    pub height: u32,
    pub fps: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct CameraCapabilities {
    pub controls: Vec<CameraControl>,
    pub formats: Vec<CameraFormatOption>,
}

impl CameraCapabilities {
    pub fn resolution(&self, width: u32, height: u32) -> Option<&CameraFormatOption> {
        self.formats
            .iter()
            .find(|f| f.width == width && f.height == height)
    }

    pub fn supports_format(&self, width: u32, height: u32, fps: u32) -> bool {
        self.resolution(width, height)
            .is_some_and(|f| f.fps.contains(&fps))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlDisplay {
    pub unit: &'static str,
    pub digits: u32,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

impl CameraControl {
    pub fn display_spec(&self) -> ControlDisplay {
        match self.name.as_str() {
            "white_balance_temperature" => ControlDisplay {
                unit: "K",
                digits: 0,
                min: self.min as f64,
                max: self.max as f64,
                step: self.step.max(1) as f64,
            },
            "exposure_time_absolute" => ControlDisplay {
                unit: "ms",
                digits: 1,
                min: self.min as f64 / 10.0,
                max: self.max as f64 / 10.0,
                step: self.step.max(1) as f64 / 10.0,
            },
            "zoom_absolute" => ControlDisplay {
                unit: "×",
                digits: 2,
                min: self.min as f64 / 100.0,
                max: self.max as f64 / 100.0,
                step: self.step.max(1) as f64 / 100.0,
            },
            _ => {
                let span = (self.max - self.min).max(1) as f64;
                let step_pct = self.step.max(1) as f64 * 100.0 / span;
                let mut digits = 0u32;
                let mut resolution = 1.0f64;
                while resolution > step_pct && digits < 3 {
                    resolution /= 10.0;
                    digits += 1;
                }
                ControlDisplay {
                    unit: "%",
                    digits,
                    min: 0.0,
                    max: 100.0,
                    step: step_pct,
                }
            }
        }
    }

    pub fn raw_to_display(&self, raw: i64) -> f64 {
        match self.name.as_str() {
            "white_balance_temperature" => raw as f64,
            "exposure_time_absolute" => raw as f64 / 10.0,
            "zoom_absolute" => raw as f64 / 100.0,
            _ => {
                let span = (self.max - self.min).max(1) as f64;
                (raw - self.min) as f64 * 100.0 / span
            }
        }
    }

    pub fn display_to_raw(&self, display: f64) -> i64 {
        let raw = match self.name.as_str() {
            "white_balance_temperature" => display,
            "exposure_time_absolute" => display * 10.0,
            "zoom_absolute" => display * 100.0,
            _ => {
                let span = (self.max - self.min).max(1) as f64;
                self.min as f64 + display * span / 100.0
            }
        };
        self.snap_raw(raw)
    }

    pub fn snap_raw(&self, raw: f64) -> i64 {
        let min = self.min as f64;
        let max = self.max as f64;
        let step = self.step.max(1) as f64;
        let clamped = raw.clamp(min, max);
        let snapped = min + ((clamped - min) / step).round() * step;
        snapped.clamp(min, max).round() as i64
    }
}

pub fn query(device_path: &str) -> Result<CameraCapabilities, String> {
    if device_path.is_empty() {
        return Err("No camera device path".to_string());
    }
    let c_path = CString::new(device_path).map_err(|e| e.to_string())?;
    let zero_control: CControl = unsafe { std::mem::zeroed() };
    let zero_menu: CMenuItem = unsafe { std::mem::zeroed() };
    let zero_format: CFormat = unsafe { std::mem::zeroed() };
    let mut raw_controls = vec![zero_control; MAX_CONTROLS];
    let mut raw_menu = vec![zero_menu; MAX_MENU_ITEMS];
    let mut raw_formats = vec![zero_format; MAX_FORMATS];
    let mut control_count: c_int = 0;
    let mut menu_count: c_int = 0;
    let mut format_count: c_int = 0;
    let mut errbuf = [0u8; 256];

    let res = unsafe {
        camerino_v4l2_query(
            c_path.as_ptr(),
            raw_controls.as_mut_ptr(),
            MAX_CONTROLS as c_int,
            &mut control_count,
            raw_menu.as_mut_ptr(),
            MAX_MENU_ITEMS as c_int,
            &mut menu_count,
            raw_formats.as_mut_ptr(),
            MAX_FORMATS as c_int,
            &mut format_count,
            errbuf.as_mut_ptr() as *mut c_char,
            errbuf.len() as c_int,
        )
    };
    if res != 0 {
        let msg = bytes_to_string(&errbuf);
        return Err(if msg.is_empty() {
            format!("Failed to query camera controls on {device_path}")
        } else {
            msg
        });
    }

    let cc = (control_count.max(0) as usize).min(raw_controls.len());
    let mc = (menu_count.max(0) as usize).min(raw_menu.len());
    let fc = (format_count.max(0) as usize).min(raw_formats.len());

    let mut controls = Vec::with_capacity(cc);
    for raw in &raw_controls[..cc] {
        let kind = match raw.kind {
            CTRL_BOOLEAN => ControlKind::Boolean,
            CTRL_MENU => {
                let start = raw.menu_start.max(0) as usize;
                let count = raw.menu_count.max(0) as usize;
                let end = start.saturating_add(count).min(mc);
                let choices = if start < end {
                    raw_menu[start..end]
                        .iter()
                        .map(|m| MenuChoice {
                            value: m.value,
                            label: c_chars_to_string(&m.label),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                ControlKind::Menu(choices)
            }
            _ => ControlKind::Integer,
        };
        controls.push(CameraControl {
            name: c_chars_to_string(&raw.name),
            kind,
            min: raw.min,
            max: raw.max,
            step: raw.step.max(1),
            default_value: raw.default_value,
            current_value: raw.current_value,
        });
    }

    let mut formats = Vec::with_capacity(fc);
    for raw in &raw_formats[..fc] {
        let n = (raw.fps_count.max(0) as usize).min(MAX_FPS);
        let mut fps: Vec<u32> = raw.fps[..n].iter().copied().filter(|f| *f > 0).collect();
        fps.sort_unstable_by(|a, b| b.cmp(a));
        fps.dedup();
        formats.push(CameraFormatOption {
            width: raw.width,
            height: raw.height,
            fps,
        });
    }
    formats.sort_by_key(|f| (f.width as u64 * f.height as u64, f.width, f.height));

    Ok(CameraCapabilities { controls, formats })
}

pub fn apply(device_path: &str, controls: &BTreeMap<String, i64>) -> Result<(), String> {
    if controls.is_empty() {
        return Ok(());
    }
    if device_path.is_empty() {
        return Err("No camera device path".to_string());
    }
    let c_path = CString::new(device_path).map_err(|e| e.to_string())?;
    let mut c_names = Vec::with_capacity(controls.len());
    let mut ptrs = Vec::with_capacity(controls.len());
    let mut values = Vec::with_capacity(controls.len());
    for (name, value) in controls {
        let c_name = CString::new(name.as_str()).map_err(|e| e.to_string())?;
        ptrs.push(c_name.as_ptr());
        values.push(*value);
        c_names.push(c_name);
    }
    let mut errbuf = [0u8; 256];
    let res = unsafe {
        camerino_v4l2_apply(
            c_path.as_ptr(),
            ptrs.as_ptr(),
            values.as_ptr(),
            values.len() as c_int,
            errbuf.as_mut_ptr() as *mut c_char,
            errbuf.len() as c_int,
        )
    };
    if res != 0 {
        let msg = bytes_to_string(&errbuf);
        return Err(if msg.is_empty() {
            format!("Failed to apply camera controls on {device_path}")
        } else {
            msg
        });
    }
    Ok(())
}

pub fn control_label(name: &str) -> String {
    match name {
        "brightness" => "Brightness".to_string(),
        "contrast" => "Contrast".to_string(),
        "saturation" => "Saturation".to_string(),
        "hue" => "Hue".to_string(),
        "gamma" => "Gamma".to_string(),
        "gain" => "Gain".to_string(),
        "sharpness" => "Sharpness".to_string(),
        "backlight_compensation" => "Backlight Compensation".to_string(),
        "white_balance_automatic" => "Auto White Balance".to_string(),
        "white_balance_temperature" => "White Balance Temperature".to_string(),
        "power_line_frequency" => "Power Line Frequency".to_string(),
        "auto_exposure" => "Exposure Mode".to_string(),
        "exposure_time_absolute" => "Exposure Time".to_string(),
        "exposure_dynamic_framerate" => "Dynamic Framerate".to_string(),
        "focus_automatic_continuous" => "Continuous Autofocus".to_string(),
        "focus_absolute" => "Focus".to_string(),
        "zoom_absolute" => "Zoom".to_string(),
        "zoom_continuous" => "Zoom (continuous)".to_string(),
        _ => {
            let mut words = name.split('_').filter(|w| !w.is_empty());
            let mut out = String::new();
            if let Some(first) = words.next() {
                let mut chars = first.chars();
                if let Some(c) = chars.next() {
                    out.extend(c.to_uppercase());
                    out.push_str(chars.as_str());
                }
            }
            for word in words {
                out.push(' ');
                let mut chars = word.chars();
                if let Some(c) = chars.next() {
                    out.extend(c.to_uppercase());
                    out.push_str(chars.as_str());
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int_control(name: &str, min: i64, max: i64, step: i64) -> CameraControl {
        CameraControl {
            name: name.to_string(),
            kind: ControlKind::Integer,
            min,
            max,
            step,
            default_value: min,
            current_value: min,
        }
    }

    #[test]
    fn display_specs_match_device_units_and_steps() {
        let brightness = int_control("brightness", 0, 255, 1);
        let spec = brightness.display_spec();
        assert_eq!(spec.unit, "%");
        assert_eq!(spec.digits, 1);
        assert!((spec.step - 100.0 / 255.0).abs() < 1e-9);
        assert_eq!(brightness.display_to_raw(50.2), 128);
        assert_eq!(brightness.display_to_raw(100.0), 255);
        assert_eq!(brightness.display_to_raw(999.0), 255);
        assert_eq!(brightness.display_to_raw(-10.0), 0);

        let focus = int_control("focus_absolute", 0, 1023, 1);
        assert_eq!(focus.display_spec().digits, 2);
        assert_eq!(focus.display_to_raw(50.05), 512);

        let contrast = int_control("contrast", 0, 100, 1);
        assert_eq!(contrast.display_spec().digits, 0);

        let exposure = int_control("exposure_time_absolute", 10, 2500, 1);
        let spec = exposure.display_spec();
        assert_eq!((spec.unit, spec.digits), ("ms", 1));
        assert_eq!(spec.min, 1.0);
        assert_eq!(spec.max, 250.0);
        assert_eq!(exposure.raw_to_display(312), 31.2);
        assert_eq!(exposure.display_to_raw(31.2), 312);
        assert_eq!(exposure.display_to_raw(30.0), 300);

        let zoom = int_control("zoom_absolute", 100, 150, 1);
        let spec = zoom.display_spec();
        assert_eq!((spec.unit, spec.digits), ("×", 2));
        assert_eq!(zoom.raw_to_display(125), 1.25);
        assert_eq!(zoom.display_to_raw(1.25), 125);
        assert_eq!(zoom.display_to_raw(1.256), 126);

        let wb = int_control("white_balance_temperature", 2800, 6500, 10);
        let spec = wb.display_spec();
        assert_eq!((spec.unit, spec.digits, spec.step), ("K", 0, 10.0));
        assert_eq!(wb.display_to_raw(4615.0), 4620);
        assert_eq!(wb.display_to_raw(100.0), 2800);
    }
}
