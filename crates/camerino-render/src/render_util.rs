use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr;

extern "C" {
    fn camerino_render_text(
        text: *const c_char,
        font_family: *const c_char,
        font_size: f32,
        color_hex: *const c_char,
        max_width: f32,
        out_bgra: *mut *mut u8,
        out_w: *mut c_int,
        out_h: *mut c_int,
    ) -> c_int;
    fn camerino_load_image_rgba(
        path: *const c_char,
        out_rgba: *mut *mut u8,
        out_w: *mut c_int,
        out_h: *mut c_int,
    ) -> c_int;
    fn camerino_decode_image_memory(
        data: *const u8,
        len: usize,
        out_rgba: *mut *mut u8,
        out_w: *mut c_int,
        out_h: *mut c_int,
    ) -> c_int;
    fn camerino_free_buf(p: *mut c_void);
}

pub struct RenderedText {
    pub bgra_premultiplied: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn render_text(
    text: &str,
    font_family: &str,
    font_size: f32,
    color: &str,
    max_width: f32,
) -> Option<RenderedText> {
    let c_text = CString::new(text).ok()?;
    let c_family = CString::new(font_family).ok()?;
    let c_color = CString::new(color).ok()?;
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let ok = unsafe {
        camerino_render_text(
            c_text.as_ptr(),
            c_family.as_ptr(),
            font_size,
            c_color.as_ptr(),
            max_width,
            &mut ptr_out,
            &mut w,
            &mut h,
        )
    };
    if ok == 0 || ptr_out.is_null() || w <= 0 || h <= 0 {
        return None;
    }
    let len = (w as usize) * (h as usize) * 4;
    let data = unsafe {
        let slice = std::slice::from_raw_parts(ptr_out, len);
        let v = slice.to_vec();
        camerino_free_buf(ptr_out as *mut c_void);
        v
    };
    Some(RenderedText {
        bgra_premultiplied: data,
        width: w as u32,
        height: h as u32,
    })
}

pub struct LoadedImage {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn load_image(path: &str) -> Option<LoadedImage> {
    let c_path = CString::new(path).ok()?;
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let ok = unsafe { camerino_load_image_rgba(c_path.as_ptr(), &mut ptr_out, &mut w, &mut h) };
    if ok == 0 || ptr_out.is_null() || w <= 0 || h <= 0 {
        return None;
    }
    let len = (w as usize) * (h as usize) * 4;
    let data = unsafe {
        let slice = std::slice::from_raw_parts(ptr_out, len);
        let v = slice.to_vec();
        camerino_free_buf(ptr_out as *mut c_void);
        v
    };
    Some(LoadedImage {
        rgba: data,
        width: w as u32,
        height: h as u32,
    })
}

pub fn decode_image_memory(data: &[u8]) -> Option<LoadedImage> {
    if data.is_empty() {
        return None;
    }
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut w: c_int = 0;
    let mut h: c_int = 0;
    let ok = unsafe {
        camerino_decode_image_memory(data.as_ptr(), data.len(), &mut ptr_out, &mut w, &mut h)
    };
    if ok == 0 || ptr_out.is_null() || w <= 0 || h <= 0 {
        return None;
    }
    let len = (w as usize) * (h as usize) * 4;
    let rgba = unsafe {
        let slice = std::slice::from_raw_parts(ptr_out, len);
        let v = slice.to_vec();
        camerino_free_buf(ptr_out as *mut c_void);
        v
    };
    Some(LoadedImage {
        rgba,
        width: w as u32,
        height: h as u32,
    })
}

pub fn color_to_rgb(hex: &str) -> [u8; 4] {
    let mut out = [0u8, 0, 0, 255];
    let s = hex.trim().trim_start_matches('#');
    if s.len() >= 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            out[0] = r;
            out[1] = g;
            out[2] = b;
        }
    }
    if s.len() >= 8 {
        if let Ok(a) = u8::from_str_radix(&s[6..8], 16) {
            out[3] = a;
        }
    }
    out
}
